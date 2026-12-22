//! Bounded durable admission-gap tracking (`statistics_admission_gaps`).
//!
//! Because bounded memory + unbounded writer stall + non-blocking Agent Loop cannot
//! mathematically guarantee zero fact loss, every rejected or panicked durable fact is
//! explicitly attributed, bounded in memory, persisted atomically in a single SQLite
//! transaction alongside `calls_meta.gap_flush_watermark`, and never masqueraded as
//! `LiveGap` or `Complete`.
//!
//! `LiveGap` (`RecvError::Lagged`) is NOT representable by [`AdmissionGapReason`], so it can
//! never enter this table or pollute cumulative coverage.
//!
//! Exact read-write synchronization protocol (single-writer, zero lock across `.await`):
//! - Each drained immutable batch receives a monotonic `flush_id` persisted in
//!   `calls_meta.gap_flush_watermark` in the **same** SQLite transaction as all row upserts.
//! - On commit failure, `tx` rolls back and the exact same immutable `in_flight` batch +
//!   `flush_id` is retained for work-driven backoff retry; uncertain commit outcomes are
//!   deduplicated by checking `current_watermark >= batch.flush_id` inside the transaction.
//! - Only after `tx.commit()` succeeds does `ack_flushed(flush_id)` clear `in_flight` and
//!   advance `last_acked_flush_id`. Empty entries are immediately removed from memory.
//! - Readers read `statistics_admission_gaps` and `gap_flush_watermark` (`W`) inside ONE
//!   SQLite read transaction, then inspect `(pending, in_flight, last_acked)` under a short
//!   lock. If `last_acked > W` (DB snapshot lagged behind memory ack), the reader retries the
//!   DB snapshot (bounded retries on the observer side only, never blocking the Agent Loop).
//!   Otherwise the exact total is `persisted + pending + in_flight (only flush_id > W)`.

use std::collections::{BTreeMap, VecDeque};

use anyhow::{Context, Result};
use sea_orm::ConnectionTrait;

use super::{CallAgentKey, statement};
use crate::{AdmissionGapReason, AdmissionGapSummary};

/// Maximum number of recent record IDs retained per `(session_id, agent_id, reason)` row.
pub(super) const MAX_RECENT_RECORD_IDS: usize = 16;

/// Bounded upper limit on distinct dirty `(session_id, agent_id, reason)` entries in `pending`.
/// Beyond this limit, new keys fold into the session-level `(session_id, "", reason)` bucket
/// so writer memory remains strictly bounded even under adversarial key cardinality.
pub(super) const MAX_DIRTY_GAP_KEYS: usize = 4096;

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
    pub(super) count: u64,
    pub(super) first_at: i64,
    pub(super) last_at: i64,
    pub(super) record_ids: VecDeque<String>,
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

#[derive(Debug, Clone)]
pub(super) struct InFlightGapBatch {
    pub(super) flush_id: u64,
    pub(super) rows: Vec<GapFlushRow>,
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

pub(super) struct GapBuffer {
    pending: BTreeMap<(String, String, AdmissionGapReason), PendingGap>,
    in_flight: Option<InFlightGapBatch>,
    next_flush_id: u64,
    last_acked_flush_id: u64,
}

impl Default for GapBuffer {
    fn default() -> Self {
        Self {
            pending: BTreeMap::new(),
            in_flight: None,
            next_flush_id: 1,
            last_acked_flush_id: 0,
        }
    }
}

impl GapBuffer {
    /// Seeds monotonic flush IDs from the durable `calls_meta.gap_flush_watermark` on open.
    pub(super) fn init_watermark(&mut self, watermark: u64) {
        self.last_acked_flush_id = watermark;
        self.next_flush_id = watermark.saturating_add(1).max(1);
    }

    pub(super) fn record(
        &mut self,
        agent: Option<&CallAgentKey>,
        reason: AdmissionGapReason,
        record_id: Option<&str>,
        now: i64,
    ) {
        let (session_id, mut agent_id) = key_parts(agent);
        let key = (session_id.clone(), agent_id.clone(), reason);
        if !self.pending.contains_key(&key) && self.pending.len() >= MAX_DIRTY_GAP_KEYS {
            // Bounded-memory overflow folds new keys into the session-level bucket.
            agent_id.clear();
        }
        let target_key = (session_id.clone(), agent_id.clone(), reason);
        let entry = self
            .pending
            .entry(target_key)
            .or_insert_with(|| PendingGap {
                session_id,
                agent_id,
                reason,
                count: 0,
                first_at: now,
                last_at: now,
                record_ids: VecDeque::new(),
            });
        entry.count = entry.count.saturating_add(1);
        entry.first_at = entry.first_at.min(now);
        entry.last_at = entry.last_at.max(now);
        if let Some(id) = record_id {
            push_bounded(&mut entry.record_ids, id);
        }
    }

    pub(super) fn has_unflushed(&self) -> bool {
        self.in_flight.is_some() || !self.pending.is_empty()
    }

    #[cfg(test)]
    pub(super) fn tracked_key_count(&self) -> usize {
        self.pending.len() + self.in_flight.as_ref().map_or(0, |batch| batch.rows.len())
    }

    #[cfg(test)]
    pub(super) fn in_flight_flush_id(&self) -> Option<u64> {
        self.in_flight.as_ref().map(|batch| batch.flush_id)
    }

    /// Returns the active immutable `in_flight` batch (for retry) or drains `pending` into a
    /// fresh immutable batch with a monotonic `flush_id`. Extra `batch_rows` generated inside
    /// an ongoing material batch are folded into a fresh batch only when no prior batch is
    /// already in flight; otherwise callers should record them into `pending` first.
    pub(super) fn take_batch(&mut self, extra_rows: Vec<GapFlushRow>) -> Option<InFlightGapBatch> {
        if let Some(existing) = &self.in_flight {
            // Re-record any extra rows into `pending` so the in-flight batch stays strictly immutable.
            for row in extra_rows {
                let key = (row.session_id.clone(), row.agent_id.clone(), row.reason);
                let entry = self.pending.entry(key).or_insert_with(|| PendingGap {
                    session_id: row.session_id,
                    agent_id: row.agent_id,
                    reason: row.reason,
                    count: 0,
                    first_at: row.first_at,
                    last_at: row.last_at,
                    record_ids: VecDeque::new(),
                });
                entry.count = entry.count.saturating_add(row.count_delta);
                entry.first_at = entry.first_at.min(row.first_at);
                entry.last_at = entry.last_at.max(row.last_at);
                for id in row.record_ids {
                    push_bounded(&mut entry.record_ids, &id);
                }
            }
            return Some(existing.clone());
        }
        for row in extra_rows {
            if row.count_delta == 0 {
                continue;
            }
            let key = (row.session_id.clone(), row.agent_id.clone(), row.reason);
            let entry = self.pending.entry(key).or_insert_with(|| PendingGap {
                session_id: row.session_id,
                agent_id: row.agent_id,
                reason: row.reason,
                count: 0,
                first_at: row.first_at,
                last_at: row.last_at,
                record_ids: VecDeque::new(),
            });
            entry.count = entry.count.saturating_add(row.count_delta);
            entry.first_at = entry.first_at.min(row.first_at);
            entry.last_at = entry.last_at.max(row.last_at);
            for id in row.record_ids {
                push_bounded(&mut entry.record_ids, &id);
            }
        }
        if self.pending.is_empty() {
            return None;
        }
        let flush_id = self.next_flush_id;
        self.next_flush_id = self.next_flush_id.saturating_add(1);
        let rows: Vec<GapFlushRow> = std::mem::take(&mut self.pending)
            .into_values()
            .filter(|entry| entry.count > 0)
            .map(|entry| GapFlushRow {
                session_id: entry.session_id,
                agent_id: entry.agent_id,
                reason: entry.reason,
                count_delta: entry.count,
                first_at: entry.first_at,
                last_at: entry.last_at,
                record_ids: entry.record_ids.into_iter().collect(),
            })
            .collect();
        if rows.is_empty() {
            return None;
        }
        let batch = InFlightGapBatch { flush_id, rows };
        self.in_flight = Some(batch.clone());
        Some(batch)
    }

    /// Acknowledges a durably committed batch and immediately frees its memory.
    /// Duplicate or stale acks are idempotent no-ops.
    pub(super) fn ack_flushed(&mut self, flush_id: u64) {
        if self
            .in_flight
            .as_ref()
            .is_some_and(|batch| batch.flush_id == flush_id)
        {
            self.in_flight = None;
        }
        if flush_id > self.last_acked_flush_id {
            self.last_acked_flush_id = flush_id;
        }
    }

    /// Snapshots unacked in-memory deltas for `agent` relative to a SQLite read snapshot taken
    /// at `watermark_w`.
    ///
    /// Returns `None` if `self.last_acked_flush_id > watermark_w`, meaning the SQLite snapshot
    /// lagged behind a committed + acked flush and the reader must retry a fresher snapshot.
    pub(super) fn snapshot_for_read(
        &self,
        agent: &CallAgentKey,
        watermark_w: u64,
    ) -> Option<Vec<AdmissionGapSummary>> {
        if self.last_acked_flush_id > watermark_w {
            return None;
        }
        let mut by_reason: BTreeMap<AdmissionGapReason, AdmissionGapSummary> = BTreeMap::new();
        let mut add = |reason: AdmissionGapReason,
                       count: u64,
                       first_at: i64,
                       last_at: i64,
                       ids: &[String]| {
            if count == 0 {
                return;
            }
            let summary = by_reason
                .entry(reason)
                .or_insert_with(|| AdmissionGapSummary {
                    reason,
                    count: 0,
                    first_at,
                    last_at,
                    recent_record_ids: Vec::new(),
                });
            summary.count = summary.count.saturating_add(count);
            summary.first_at = summary.first_at.min(first_at);
            summary.last_at = summary.last_at.max(last_at);
            let mut merged: VecDeque<String> = summary.recent_record_ids.drain(..).collect();
            for id in ids {
                push_bounded(&mut merged, id);
            }
            summary.recent_record_ids = merged.into_iter().collect();
        };
        if let Some(batch) = &self.in_flight
            && batch.flush_id > watermark_w
        {
            for row in &batch.rows {
                if row.session_id == agent.session_id && row.agent_id == agent.agent_id {
                    add(
                        row.reason,
                        row.count_delta,
                        row.first_at,
                        row.last_at,
                        &row.record_ids,
                    );
                }
            }
        }
        for entry in self.pending.values() {
            if entry.session_id == agent.session_id && entry.agent_id == agent.agent_id {
                let ids: Vec<String> = entry.record_ids.iter().cloned().collect();
                add(
                    entry.reason,
                    entry.count,
                    entry.first_at,
                    entry.last_at,
                    &ids,
                );
            }
        }
        Some(by_reason.into_values().collect())
    }

    /// Removes all pending and in-flight entries belonging to a permanently deleted agent so
    /// subsequent retries can never resurrect gap rows for that agent.
    pub(super) fn remove_agent(&mut self, agent: &CallAgentKey) {
        self.pending.retain(|(session_id, agent_id, _), _| {
            !(session_id == &agent.session_id && agent_id == &agent.agent_id)
        });
        if let Some(batch) = &mut self.in_flight {
            batch.rows.retain(|row| {
                !(row.session_id == agent.session_id && row.agent_id == agent.agent_id)
            });
        }
    }
}

/// Exact additive merge of committed SQLite gaps (`<= W`) with unacked deltas (`pending` +
/// `in_flight` where `flush_id > W`). Guaranteed disjoint by [`GapBuffer::snapshot_for_read`].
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
        summary.count = summary.count.saturating_add(gap.count);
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

/// Reads the durable `gap_flush_watermark` inside the caller's read or write transaction.
pub(super) async fn read_gap_watermark(db: &impl ConnectionTrait) -> Result<u64> {
    let row = db
        .query_one_raw(statement(
            "SELECT gap_flush_watermark FROM calls_meta WHERE id=1",
            vec![],
        ))
        .await?
        .context("calls_meta row missing while reading gap_flush_watermark")?;
    let raw: i64 = row.try_get("", "gap_flush_watermark")?;
    Ok(u64::try_from(raw).unwrap_or(0))
}

/// Atomically applies an immutable [`InFlightGapBatch`] and advances `gap_flush_watermark`
/// inside the caller's SQLite transaction.
///
/// Idempotent: if `gap_flush_watermark >= batch.flush_id` already (uncertain prior commit),
/// returns `Ok(false)` without double-applying any row increment.
pub(super) async fn flush_batch_in_tx(
    tx: &impl ConnectionTrait,
    batch: &InFlightGapBatch,
    is_deleted: impl Fn(&str, &str) -> bool,
) -> Result<bool> {
    let current = read_gap_watermark(tx).await?;
    if current >= batch.flush_id {
        return Ok(false);
    }
    for row in &batch.rows {
        if row.count_delta == 0 || is_deleted(&row.session_id, &row.agent_id) {
            continue;
        }
        let existing = tx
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
        tx.execute_raw(statement(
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
    let watermark_sql = i64::try_from(batch.flush_id).unwrap_or(i64::MAX);
    tx.execute_raw(statement(
        "UPDATE calls_meta SET gap_flush_watermark=? WHERE id=1",
        vec![watermark_sql.into()],
    ))
    .await?;
    Ok(true)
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

#[cfg(test)]
mod tests {
    use super::*;
    use sea_orm::{Database, TransactionTrait};

    fn agent(s: &str, a: &str) -> CallAgentKey {
        CallAgentKey::new(s, a).unwrap()
    }

    async fn temp_db() -> (tempfile::TempDir, sea_orm::DatabaseConnection) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("gaps.sqlite");
        let opts = pl_studio_db_support::sqlite_file::sqlite_file_options(
            &path,
            pl_studio_db_support::sqlite_file::SqliteFileMode::Create,
            |o| o,
        )
        .await
        .unwrap();
        let db = Database::connect(opts).await.unwrap();
        db.execute_unprepared(
            "CREATE TABLE calls_meta (id INTEGER PRIMARY KEY CHECK (id = 1), gap_flush_watermark INTEGER NOT NULL DEFAULT 0);
             INSERT INTO calls_meta(id, gap_flush_watermark) VALUES(1, 0);",
        )
        .await
        .unwrap();
        db.execute_unprepared(CREATE_TABLE_SQL).await.unwrap();
        (dir, db)
    }

    #[tokio::test]
    async fn persisted_ten_plus_pending_two_equals_twelve_across_take_commit_ack_windows() {
        let (_dir, db) = temp_db().await;
        let a = agent("s", "a");
        let mut buf = GapBuffer::default();
        for i in 0..10 {
            buf.record(
                Some(&a),
                AdmissionGapReason::QueueFull,
                Some(&format!("r{i}")),
                100 + i,
            );
        }
        let b1 = buf.take_batch(Vec::new()).unwrap();
        assert_eq!(b1.flush_id, 1);
        // Before commit (W=0): reader sees persisted(0) + in_flight(10) = 10.
        let unacked_pre = buf.snapshot_for_read(&a, 0).unwrap();
        assert_eq!(merge_gap_snapshots(vec![], unacked_pre)[0].count, 10);

        // Commit batch 1 (W becomes 1).
        let tx = db.begin().await.unwrap();
        assert!(flush_batch_in_tx(&tx, &b1, |_, _| false).await.unwrap());
        tx.commit().await.unwrap();
        let persisted = read_agent_gaps(&db, &a).await.unwrap();
        let w = read_gap_watermark(&db).await.unwrap();
        assert_eq!(w, 1);
        // Window after commit, BEFORE ack: W=1 excludes in_flight(flush_id=1) -> exact 10 (no double-count!).
        let unacked_mid = buf.snapshot_for_read(&a, w).unwrap();
        assert_eq!(
            merge_gap_snapshots(persisted.clone(), unacked_mid)[0].count,
            10
        );

        // Add 2 new pending gaps BEFORE acking batch 1 -> exact 10 + 2 = 12!
        buf.record(Some(&a), AdmissionGapReason::QueueFull, Some("r10"), 200);
        buf.record(Some(&a), AdmissionGapReason::QueueFull, Some("r11"), 201);
        let unacked_with_new = buf.snapshot_for_read(&a, w).unwrap();
        assert_eq!(
            merge_gap_snapshots(persisted.clone(), unacked_with_new)[0].count,
            12
        );

        // Ack batch 1; stale snapshot W=0 now returns None (forces DB re-read!).
        buf.ack_flushed(b1.flush_id);
        buf.ack_flushed(b1.flush_id); // duplicate ack is idempotent
        assert!(buf.snapshot_for_read(&a, 0).is_none());
        let unacked_post = buf.snapshot_for_read(&a, 1).unwrap();
        assert_eq!(merge_gap_snapshots(persisted, unacked_post)[0].count, 12);

        // Commit & ack batch 2 -> memory reclaimed to 0 tracked keys!
        let b2 = buf.take_batch(Vec::new()).unwrap();
        assert_eq!(b2.flush_id, 2);
        let tx = db.begin().await.unwrap();
        assert!(flush_batch_in_tx(&tx, &b2, |_, _| false).await.unwrap());
        tx.commit().await.unwrap();
        buf.ack_flushed(b2.flush_id);
        assert_eq!(buf.tracked_key_count(), 0);
        let final_rows = read_agent_gaps(&db, &a).await.unwrap();
        assert_eq!(final_rows[0].count, 12);
        assert_eq!(final_rows[0].first_at, 100);
        assert_eq!(final_rows[0].last_at, 201);
        assert_eq!(final_rows[0].recent_record_ids.len(), 12);
    }

    #[tokio::test]
    async fn second_row_sql_fault_rolls_back_entire_batch_and_retry_is_idempotent() {
        let (_dir, db) = temp_db().await;
        // Inject a trigger that rejects agent 'b' on the first insert attempt.
        db.execute_unprepared(
            "CREATE TRIGGER fail_b BEFORE INSERT ON statistics_admission_gaps
             WHEN NEW.agent_id = 'b'
             BEGIN SELECT RAISE(ABORT, 'injected fault on row 2'); END;",
        )
        .await
        .unwrap();
        let a = agent("s", "a");
        let b = agent("s", "b");
        let mut buf = GapBuffer::default();
        buf.record(Some(&a), AdmissionGapReason::Conflict, Some("a1"), 10);
        buf.record(Some(&b), AdmissionGapReason::Conflict, Some("b1"), 20);
        let batch = buf.take_batch(Vec::new()).unwrap();

        let tx = db.begin().await.unwrap();
        assert!(flush_batch_in_tx(&tx, &batch, |_, _| false).await.is_err());
        tx.rollback().await.unwrap();
        // Nothing persisted and batch remains immutable in_flight with same flush_id.
        assert_eq!(read_gap_watermark(&db).await.unwrap(), 0);
        assert!(read_agent_gaps(&db, &a).await.unwrap().is_empty());
        assert_eq!(buf.in_flight_flush_id(), Some(batch.flush_id));

        // Remove fault and retry the exact same batch.
        db.execute_unprepared("DROP TRIGGER fail_b").await.unwrap();
        let retry = buf.take_batch(Vec::new()).unwrap();
        assert_eq!(retry.flush_id, batch.flush_id);
        let tx = db.begin().await.unwrap();
        assert!(flush_batch_in_tx(&tx, &retry, |_, _| false).await.unwrap());
        tx.commit().await.unwrap();

        // Simulate uncertain outcome: re-running flush_batch_in_tx with same flush_id is a no-op.
        let tx = db.begin().await.unwrap();
        assert!(!flush_batch_in_tx(&tx, &retry, |_, _| false).await.unwrap());
        tx.commit().await.unwrap();
        buf.ack_flushed(retry.flush_id);

        assert_eq!(read_agent_gaps(&db, &a).await.unwrap()[0].count, 1);
        assert_eq!(read_agent_gaps(&db, &b).await.unwrap()[0].count, 1);
        assert_eq!(buf.tracked_key_count(), 0);
    }

    #[tokio::test]
    async fn flush_skips_deleted_agent_without_resurrecting_gap_row() {
        let (_dir, db) = temp_db().await;
        let doomed = agent("s", "doomed");
        let kept = agent("s", "kept");
        let mut buf = GapBuffer::default();
        buf.record(
            Some(&doomed),
            AdmissionGapReason::PostLeaseRejected,
            Some("d1"),
            1,
        );
        buf.record(
            Some(&kept),
            AdmissionGapReason::PostLeaseRejected,
            Some("k1"),
            2,
        );
        let batch = buf.take_batch(Vec::new()).unwrap();
        let tx = db.begin().await.unwrap();
        assert!(
            flush_batch_in_tx(&tx, &batch, |s, a| s == "s" && a == "doomed")
                .await
                .unwrap()
        );
        tx.commit().await.unwrap();
        buf.ack_flushed(batch.flush_id);
        assert!(read_agent_gaps(&db, &doomed).await.unwrap().is_empty());
        assert_eq!(read_agent_gaps(&db, &kept).await.unwrap()[0].count, 1);
        assert_eq!(read_gap_watermark(&db).await.unwrap(), batch.flush_id);
    }

    #[test]
    fn remove_agent_strips_in_flight_and_keys_stay_bounded() {
        let mut buf = GapBuffer::default();
        let doomed = agent("s", "doomed");
        let kept = agent("s", "kept");
        buf.record(
            Some(&doomed),
            AdmissionGapReason::PostLeaseRejected,
            Some("x"),
            1,
        );
        buf.record(
            Some(&kept),
            AdmissionGapReason::PostLeaseRejected,
            Some("y"),
            2,
        );
        let _ = buf.take_batch(Vec::new()).unwrap();
        buf.remove_agent(&doomed);
        let retry = buf.take_batch(Vec::new()).unwrap();
        assert_eq!(retry.rows.len(), 1);
        assert_eq!(retry.rows[0].agent_id, "kept");
        buf.ack_flushed(retry.flush_id);

        for i in 0..(MAX_DIRTY_GAP_KEYS + 50) {
            buf.record(
                Some(&agent("flood", &format!("a-{i}"))),
                AdmissionGapReason::QueueFull,
                None,
                10,
            );
        }
        assert!(buf.tracked_key_count() <= MAX_DIRTY_GAP_KEYS + 1);
    }
}
