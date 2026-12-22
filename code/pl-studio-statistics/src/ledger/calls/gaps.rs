//! Bounded durable admission-gap tracking (`statistics_admission_gaps`).
//!
//! Because bounded memory + unbounded writer stall + non-blocking Agent Loop cannot
//! mathematically guarantee zero fact loss, every rejected or panicked durable fact is
//! explicitly attributed, bounded in memory, persisted atomically in `calls.sqlite`, and
//! never masqueraded as `LiveGap` or `Complete`.
//!
//! `LiveGap` (`RecvError::Lagged`) is NOT representable by [`AdmissionGapReason`], so it can
//! never enter this table or pollute cumulative coverage.
//!
//! Flushing uses an explicit `in_flight` delta so concurrent readers (`merge_for_agent`)
//! never observe a temporary visibility hole between taking dirty deltas and SQL commit.

use std::collections::{BTreeMap, VecDeque};

use anyhow::Result;
use sea_orm::ConnectionTrait;

use super::{CallAgentKey, statement};
use crate::{AdmissionGapReason, AdmissionGapSummary};

/// Maximum number of recent record IDs retained per `(session_id, agent_id, reason)` row.
pub(super) const MAX_RECENT_RECORD_IDS: usize = 16;

pub(super) const CREATE_TABLE_SQL: &str = "CREATE TABLE IF NOT EXISTS statistics_admission_gaps (
    session_id TEXT NOT NULL,
    agent_id TEXT NOT NULL,
    reason TEXT NOT NULL,
    gap_count INTEGER NOT NULL DEFAULT 0,
    first_at INTEGER NOT NULL,
    last_at INTEGER NOT NULL,
    recent_record_ids_json TEXT NOT NULL DEFAULT '[]',
    PRIMARY KEY(session_id, agent_id, reason)
) WITHOUT ROWID;";

#[derive(Debug, Clone)]
pub(super) struct PendingGap {
    pub(super) session_id: String,
    pub(super) agent_id: String,
    pub(super) reason: AdmissionGapReason,
    /// Delta not yet taken for SQL flush.
    pub(super) pending_count: u64,
    /// Delta currently being flushed inside an uncommitted SQL transaction (still visible to readers!).
    pub(super) in_flight_count: u64,
    pub(super) first_at: i64,
    pub(super) last_at: i64,
    /// Unflushed record IDs (bounded to [`MAX_RECENT_RECORD_IDS`]).
    pub(super) pending_record_ids: VecDeque<String>,
    /// Record IDs currently being flushed (bounded to [`MAX_RECENT_RECORD_IDS`]).
    pub(super) in_flight_record_ids: VecDeque<String>,
}

#[derive(Debug, Clone)]
pub(super) struct GapFlushRow {
    pub(super) session_id: String,
    pub(super) agent_id: String,
    pub(super) reason: AdmissionGapReason,
    pub(super) count_delta: u64,
    pub(super) first_at: i64,
    pub(super) last_at: i64,
    pub(super) record_ids: Vec<String>,
}

fn push_bounded(deque: &mut VecDeque<String>, record_id: &str) {
    if record_id.is_empty() {
        return;
    }
    if deque.iter().any(|existing| existing == record_id) {
        return;
    }
    if deque.len() >= MAX_RECENT_RECORD_IDS {
        deque.pop_front();
    }
    deque.push_back(record_id.to_owned());
}

fn key_parts(agent: Option<&CallAgentKey>) -> (String, String) {
    match agent {
        Some(agent) => (agent.session_id.clone(), agent.agent_id.clone()),
        None => (String::new(), String::new()),
    }
}

#[derive(Default)]
pub(super) struct GapBuffer {
    entries: BTreeMap<(String, String, AdmissionGapReason), PendingGap>,
}

impl GapBuffer {
    pub(super) fn record(
        &mut self,
        agent: Option<&CallAgentKey>,
        reason: AdmissionGapReason,
        record_id: Option<&str>,
        now: i64,
    ) {
        let (session_id, agent_id) = key_parts(agent);
        let entry = self
            .entries
            .entry((session_id.clone(), agent_id.clone(), reason))
            .or_insert_with(|| PendingGap {
                session_id,
                agent_id,
                reason,
                pending_count: 0,
                in_flight_count: 0,
                first_at: now,
                last_at: now,
                pending_record_ids: VecDeque::new(),
                in_flight_record_ids: VecDeque::new(),
            });
        entry.pending_count = entry.pending_count.saturating_add(1);
        entry.first_at = entry.first_at.min(now);
        entry.last_at = entry.last_at.max(now);
        if let Some(id) = record_id {
            push_bounded(&mut entry.pending_record_ids, id);
        }
    }

    pub(super) fn has_dirty(&self) -> bool {
        self.entries.values().any(|entry| entry.pending_count > 0)
    }

    /// Moves pending deltas into `in_flight` for SQL commit while keeping them visible to readers.
    pub(super) fn take_dirty(&mut self) -> Vec<GapFlushRow> {
        let mut rows = Vec::new();
        for entry in self.entries.values_mut() {
            if entry.pending_count == 0 {
                continue;
            }
            let record_ids: Vec<String> = entry.pending_record_ids.drain(..).collect();
            for id in &record_ids {
                push_bounded(&mut entry.in_flight_record_ids, id);
            }
            entry.in_flight_count = entry.in_flight_count.saturating_add(entry.pending_count);
            rows.push(GapFlushRow {
                session_id: entry.session_id.clone(),
                agent_id: entry.agent_id.clone(),
                reason: entry.reason,
                count_delta: entry.pending_count,
                first_at: entry.first_at,
                last_at: entry.last_at,
                record_ids,
            });
            entry.pending_count = 0;
        }
        rows
    }

    /// Clears `in_flight` deltas after their SQL transaction committed durably.
    pub(super) fn ack_flushed(&mut self, rows: &[GapFlushRow]) {
        for row in rows {
            let key = (row.session_id.clone(), row.agent_id.clone(), row.reason);
            if let Some(entry) = self.entries.get_mut(&key) {
                entry.in_flight_count = entry.in_flight_count.saturating_sub(row.count_delta);
                if entry.in_flight_count == 0 {
                    entry.in_flight_record_ids.clear();
                }
            }
        }
    }

    /// Restores deltas from `in_flight` back to `pending` if the SQL commit failed.
    pub(super) fn restore_dirty(&mut self, rows: Vec<GapFlushRow>) {
        for row in rows {
            let entry = self
                .entries
                .entry((row.session_id.clone(), row.agent_id.clone(), row.reason))
                .or_insert_with(|| PendingGap {
                    session_id: row.session_id,
                    agent_id: row.agent_id,
                    reason: row.reason,
                    pending_count: 0,
                    in_flight_count: 0,
                    first_at: row.first_at,
                    last_at: row.last_at,
                    pending_record_ids: VecDeque::new(),
                    in_flight_record_ids: VecDeque::new(),
                });
            entry.in_flight_count = entry.in_flight_count.saturating_sub(row.count_delta);
            if entry.in_flight_count == 0 {
                entry.in_flight_record_ids.clear();
            }
            entry.pending_count = entry.pending_count.saturating_add(row.count_delta);
            entry.first_at = entry.first_at.min(row.first_at);
            entry.last_at = entry.last_at.max(row.last_at);
            for id in row.record_ids {
                push_bounded(&mut entry.pending_record_ids, &id);
            }
        }
    }

    /// Snapshots pending + in-flight unacked gaps for `agent` BEFORE a SQLite read tx starts.
    pub(super) fn snapshot_unacked_for_agent(
        &self,
        agent: &CallAgentKey,
    ) -> Vec<AdmissionGapSummary> {
        self.entries
            .values()
            .filter(|entry| {
                entry.session_id == agent.session_id
                    && entry.agent_id == agent.agent_id
                    && entry.pending_count.saturating_add(entry.in_flight_count) > 0
            })
            .map(|entry| {
                let mut merged = VecDeque::new();
                for id in entry
                    .in_flight_record_ids
                    .iter()
                    .chain(entry.pending_record_ids.iter())
                {
                    push_bounded(&mut merged, id);
                }
                AdmissionGapSummary {
                    reason: entry.reason,
                    count: entry.pending_count.saturating_add(entry.in_flight_count),
                    first_at: entry.first_at,
                    last_at: entry.last_at,
                    recent_record_ids: merged.into_iter().collect(),
                }
            })
            .collect()
    }

    pub(super) fn remove_agent(&mut self, agent: &CallAgentKey) {
        self.entries.retain(|(session_id, agent_id, _), _| {
            !(session_id == &agent.session_id && agent_id == &agent.agent_id)
        });
    }
}

/// Merges a pre-tx unacked snapshot with persisted SQLite rows using exact reason union and
/// `max` count on overlap (zero visibility hole and zero double-count if a flush landed between
/// snapshotting and `tx.begin()`).
pub(super) fn merge_gap_snapshots(
    persisted: Vec<AdmissionGapSummary>,
    unacked: Vec<AdmissionGapSummary>,
) -> Vec<AdmissionGapSummary> {
    let mut by_reason: BTreeMap<AdmissionGapReason, AdmissionGapSummary> = persisted
        .into_iter()
        .map(|summary| (summary.reason, summary))
        .collect();
    for gap in unacked {
        let summary = by_reason
            .entry(gap.reason)
            .or_insert_with(|| AdmissionGapSummary {
                reason: gap.reason,
                count: 0,
                first_at: gap.first_at,
                last_at: gap.last_at,
                recent_record_ids: Vec::new(),
            });
        summary.count = summary.count.max(gap.count);
        summary.first_at = summary.first_at.min(gap.first_at);
        summary.last_at = summary.last_at.max(gap.last_at);
        let mut merged: VecDeque<String> = summary.recent_record_ids.drain(..).collect();
        for id in &gap.recent_record_ids {
            push_bounded(&mut merged, id);
        }
        summary.recent_record_ids = merged.into_iter().collect();
    }
    by_reason.into_values().collect()
}

pub(super) async fn upsert_gaps(db: &impl ConnectionTrait, rows: &[GapFlushRow]) -> Result<()> {
    for row in rows {
        if row.count_delta == 0 {
            continue;
        }
        let existing = db
            .query_one_raw(statement(
                "SELECT gap_count, first_at, last_at, recent_record_ids_json
                 FROM statistics_admission_gaps
                 WHERE session_id=? AND agent_id=? AND reason=?",
                vec![
                    row.session_id.clone().into(),
                    row.agent_id.clone().into(),
                    row.reason.label().into(),
                ],
            ))
            .await?;
        let (gap_count, first_at, last_at, mut ids) = if let Some(existing) = existing {
            let count = u64::try_from(existing.try_get::<i64>("", "gap_count")?)
                .unwrap_or(0)
                .saturating_add(row.count_delta);
            let first = existing.try_get::<i64>("", "first_at")?.min(row.first_at);
            let last = existing.try_get::<i64>("", "last_at")?.max(row.last_at);
            let json: String = existing.try_get("", "recent_record_ids_json")?;
            let ids: VecDeque<String> = serde_json::from_str(&json).unwrap_or_default();
            (count, first, last, ids)
        } else {
            (row.count_delta, row.first_at, row.last_at, VecDeque::new())
        };
        for id in &row.record_ids {
            push_bounded(&mut ids, id);
        }
        let ids_vec: Vec<String> = ids.into_iter().collect();
        let ids_json = serde_json::to_string(&ids_vec)?;
        let gap_count_sql = i64::try_from(gap_count).unwrap_or(i64::MAX);
        db.execute_raw(statement(
            "INSERT INTO statistics_admission_gaps(
                session_id, agent_id, reason, gap_count, first_at, last_at, recent_record_ids_json
             ) VALUES(?,?,?,?,?,?,?)
             ON CONFLICT(session_id, agent_id, reason) DO UPDATE SET
                gap_count=excluded.gap_count,
                first_at=excluded.first_at,
                last_at=excluded.last_at,
                recent_record_ids_json=excluded.recent_record_ids_json",
            vec![
                row.session_id.clone().into(),
                row.agent_id.clone().into(),
                row.reason.label().into(),
                gap_count_sql.into(),
                first_at.into(),
                last_at.into(),
                ids_json.into(),
            ],
        ))
        .await?;
    }
    Ok(())
}

pub(super) async fn read_agent_gaps(
    db: &impl ConnectionTrait,
    agent: &CallAgentKey,
) -> Result<Vec<AdmissionGapSummary>> {
    let rows = db
        .query_all_raw(statement(
            "SELECT reason, gap_count, first_at, last_at, recent_record_ids_json
             FROM statistics_admission_gaps
             WHERE session_id=? AND agent_id=?
             ORDER BY reason",
            vec![
                agent.session_id.clone().into(),
                agent.agent_id.clone().into(),
            ],
        ))
        .await?;
    let mut result = Vec::with_capacity(rows.len());
    for row in rows {
        let label: String = row.try_get("", "reason")?;
        let Some(reason) = AdmissionGapReason::from_label(&label) else {
            continue;
        };
        let count = u64::try_from(row.try_get::<i64>("", "gap_count")?).unwrap_or(0);
        let first_at: i64 = row.try_get("", "first_at")?;
        let last_at: i64 = row.try_get("", "last_at")?;
        let ids_json: String = row.try_get("", "recent_record_ids_json")?;
        let recent_record_ids: Vec<String> = serde_json::from_str(&ids_json).unwrap_or_default();
        result.push(AdmissionGapSummary {
            reason,
            count,
            first_at,
            last_at,
            recent_record_ids,
        });
    }
    Ok(result)
}

pub(super) async fn delete_agent_gaps(
    db: &impl ConnectionTrait,
    agent: &CallAgentKey,
) -> Result<()> {
    db.execute_raw(statement(
        "DELETE FROM statistics_admission_gaps WHERE session_id=? AND agent_id=?",
        vec![
            agent.session_id.clone().into(),
            agent.agent_id.clone().into(),
        ],
    ))
    .await?;
    Ok(())
}
