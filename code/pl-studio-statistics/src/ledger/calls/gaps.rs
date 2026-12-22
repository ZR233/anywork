//! Bounded durable admission-gap tracking (`statistics_admission_gaps`).
//!
//! Because bounded memory + unbounded writer stall + non-blocking Agent Loop cannot
//! mathematically guarantee zero fact loss, every rejected or panicked durable fact is
//! explicitly attributed, strictly bounded in both key count and bytes across `pending` +
//! `in_flight`, persisted atomically in a single SQLite transaction, and never masqueraded
//! as `LiveGap` or `Complete`.
//!
//! Two strictly separated rejection sources share one SQLite table and scope semantics:
//! 1. **Pre-tx non-replayable admission rejections** (`GapBuffer`): recorded once into
//!    `pending`, drained into an immutable `in_flight` batch with a monotonic `flush_id`,
//!    committed alongside `calls_meta.gap_flush_watermark`, and acknowledged ONLY after
//!    `tx.commit()` succeeds.
//! 2. **Transaction-internal material rejections** (`MaterialRejectionGap`): NEVER fed back
//!    into `GapBuffer::pending`. Applied directly inside the material batch's own SQLite
//!    transaction, guarded by durable `(ticket, sub_index)` in `statistics_material_gap_tickets`
//!    so rollbacks retry cleanly (`count == 1`), uncertain commits deduplicate (`count == 1`),
//!    and two genuinely distinct rejections sharing the same `record_id` both count (`count == 2`).
//!
//! Strict 3-tier scope collapse guarantees mathematically O(1) memory bounds:
//! - [`AdmissionGapScope::Agent`] `(session_id, agent_id, reason)` while within budget
//! - [`AdmissionGapScope::Session`] `(session_id, "", reason)` under the same global cap
//! - [`AdmissionGapScope::Global`] `("", "", reason)` fixed at most `AdmissionGapReason::COUNT` rows.
//!
//! `LiveGap` (`RecvError::Lagged`) is NOT representable by [`AdmissionGapReason`], so it can
//! never enter this table or pollute cumulative coverage.

use std::collections::{BTreeMap, VecDeque};

use anyhow::{Context, Result};
use sea_orm::ConnectionTrait;

use super::{CallAgentKey, statement};
use crate::{AdmissionGapReason, AdmissionGapScope, AdmissionGapSummary};

/// Maximum number of recent record IDs retained per `(session_id, agent_id, reason)` row.
pub(super) const MAX_RECENT_RECORD_IDS: usize = 16;

/// Hard byte limit on a single stored record ID; longer IDs collapse to [`TRUNCATED_ID_MARKER`].
pub(super) const MAX_RECORD_ID_BYTES: usize = 128;

/// Hard byte limit on total `recent_record_ids` bytes retained per bucket.
pub(super) const MAX_RECENT_IDS_BYTES: usize = 1024;

/// Placeholder stored when an oversized record ID is omitted to stay inside byte budgets.
pub(super) const TRUNCATED_ID_MARKER: &str = "<truncated>";

/// Combined key cap across `pending` + `in_flight` (reserving `AdmissionGapReason::COUNT` Global slots).
pub(super) const MAX_DIRTY_GAP_KEYS: usize = 4096;

/// Combined byte cap across `pending` + `in_flight` (key strings + IDs + fixed entry overhead).
pub(super) const MAX_DIRTY_GAP_BYTES: usize = 1024 * 1024;

/// Maximum number of durable material-rejection receipt tickets retained for idempotency.
const MAX_MATERIAL_GAP_RECEIPTS: i64 = 1024;

/// Estimated fixed struct overhead per dirty bucket for budget accounting.
const ENTRY_OVERHEAD_BYTES: usize = 96;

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

pub(super) const CREATE_RECEIPTS_TABLE_SQL: &str =
    "CREATE TABLE IF NOT EXISTS statistics_material_gap_tickets (
    ticket INTEGER NOT NULL,
    sub_index INTEGER NOT NULL,
    PRIMARY KEY(ticket, sub_index)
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
    pub(super) record_ids_bytes: usize,
}

impl PendingGap {
    fn byte_size(&self) -> usize {
        ENTRY_OVERHEAD_BYTES + self.session_id.len() + self.agent_id.len() + self.record_ids_bytes
    }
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

impl GapFlushRow {
    fn byte_size(&self) -> usize {
        ENTRY_OVERHEAD_BYTES
            + self.session_id.len()
            + self.agent_id.len()
            + self.record_ids.iter().map(String::len).sum::<usize>()
    }
}

/// One transaction-internal material rejection bound to its stable `(ticket, sub_index)` identity.
#[derive(Debug, Clone)]
pub(super) struct MaterialRejectionGap {
    pub(super) ticket: u64,
    pub(super) sub_index: u32,
    pub(super) session_id: String,
    pub(super) agent_id: String,
    pub(super) reason: AdmissionGapReason,
    pub(super) at: i64,
    pub(super) record_id: Option<String>,
}

#[derive(Debug, Clone)]
pub(super) struct InFlightGapBatch {
    pub(super) flush_id: u64,
    pub(super) rows: Vec<GapFlushRow>,
    pub(super) bytes: usize,
}

pub(super) fn scope_for_parts(session_id: &str, agent_id: &str) -> AdmissionGapScope {
    if session_id.is_empty() {
        AdmissionGapScope::Global
    } else if agent_id.is_empty() {
        AdmissionGapScope::Session
    } else {
        AdmissionGapScope::Agent
    }
}

fn normalize_record_id(record_id: &str) -> Option<&str> {
    if record_id.is_empty() {
        return None;
    }
    if record_id.len() > MAX_RECORD_ID_BYTES {
        Some(TRUNCATED_ID_MARKER)
    } else {
        Some(record_id)
    }
}

fn push_bounded(deque: &mut VecDeque<String>, current_bytes: &mut usize, record_id: &str) {
    let Some(id) = normalize_record_id(record_id) else {
        return;
    };
    if deque.iter().any(|existing| existing == id) {
        return;
    }
    while deque.len() >= MAX_RECENT_RECORD_IDS
        || (*current_bytes + id.len() > MAX_RECENT_IDS_BYTES && !deque.is_empty())
    {
        if let Some(removed) = deque.pop_front() {
            *current_bytes = current_bytes.saturating_sub(removed.len());
        }
    }
    if *current_bytes + id.len() <= MAX_RECENT_IDS_BYTES {
        *current_bytes += id.len();
        deque.push_back(id.to_owned());
    }
}

fn push_bounded_simple(deque: &mut VecDeque<String>, record_id: &str) {
    let mut bytes: usize = deque.iter().map(String::len).sum();
    push_bounded(deque, &mut bytes, record_id);
}

fn key_parts(agent: Option<&CallAgentKey>) -> (String, String) {
    match agent {
        Some(agent) => (agent.session_id.clone(), agent.agent_id.clone()),
        None => (String::new(), String::new()),
    }
}

pub(super) struct GapBuffer {
    pending: BTreeMap<(String, String, AdmissionGapReason), PendingGap>,
    pending_bytes: usize,
    in_flight: Option<InFlightGapBatch>,
    next_flush_id: u64,
    last_acked_flush_id: u64,
}

impl Default for GapBuffer {
    fn default() -> Self {
        Self {
            pending: BTreeMap::new(),
            pending_bytes: 0,
            in_flight: None,
            next_flush_id: 1,
            last_acked_flush_id: 0,
        }
    }
}

impl GapBuffer {
    /// Seeds monotonic flush IDs from durable `calls_meta.gap_flush_watermark` on open.
    pub(super) fn init_watermark(&mut self, watermark: u64) {
        self.last_acked_flush_id = watermark;
        self.next_flush_id = watermark.saturating_add(1).max(1);
    }

    fn total_keys(&self) -> usize {
        self.pending.len() + self.in_flight.as_ref().map_or(0, |batch| batch.rows.len())
    }

    fn total_bytes(&self) -> usize {
        self.pending_bytes + self.in_flight.as_ref().map_or(0, |batch| batch.bytes)
    }

    /// Resolves a target bucket under the combined key & byte admission gate across
    /// `pending` + `in_flight`, reserving space for the fixed `AdmissionGapReason::COUNT`
    /// Global overflow buckets.
    fn resolve_target_key(
        &self,
        session_id: &str,
        agent_id: &str,
        reason: AdmissionGapReason,
    ) -> (String, String, AdmissionGapReason) {
        let non_global_key_limit = MAX_DIRTY_GAP_KEYS.saturating_sub(AdmissionGapReason::COUNT);
        let non_global_byte_limit = MAX_DIRTY_GAP_BYTES.saturating_sub(
            AdmissionGapReason::COUNT * (ENTRY_OVERHEAD_BYTES + MAX_RECENT_IDS_BYTES),
        );

        let can_allocate = |s: &str, a: &str| {
            let new_bytes = ENTRY_OVERHEAD_BYTES + s.len() + a.len();
            self.total_keys() < non_global_key_limit
                && self.total_bytes().saturating_add(new_bytes) <= non_global_byte_limit
        };

        // 1. Exact Agent scope (or Session if agent_id is empty, or Global if both empty).
        if !session_id.is_empty() && !agent_id.is_empty() {
            let exact = (session_id.to_owned(), agent_id.to_owned(), reason);
            if self.pending.contains_key(&exact) || can_allocate(session_id, agent_id) {
                return exact;
            }
        }
        // 2. Session scope under the SAME global key/byte cap.
        if !session_id.is_empty() {
            let session_key = (session_id.to_owned(), String::new(), reason);
            if self.pending.contains_key(&session_key) || can_allocate(session_id, "") {
                return session_key;
            }
        }
        // 3. Fixed O(1) Global overflow bucket (at most AdmissionGapReason::COUNT entries).
        (String::new(), String::new(), reason)
    }

    /// Records one pre-tx non-replayable admission gap through the single bounded gate.
    pub(super) fn record(
        &mut self,
        agent: Option<&CallAgentKey>,
        reason: AdmissionGapReason,
        record_id: Option<&str>,
        now: i64,
    ) {
        let (session_id, agent_id) = key_parts(agent);
        let current_total_bytes = self.total_bytes();
        let target_key = self.resolve_target_key(&session_id, &agent_id, reason);
        let is_new = !self.pending.contains_key(&target_key);
        let (target_session, target_agent, _) = target_key.clone();
        let entry = self
            .pending
            .entry(target_key)
            .or_insert_with(|| PendingGap {
                session_id: target_session,
                agent_id: target_agent,
                reason,
                count: 0,
                first_at: now,
                last_at: now,
                record_ids: VecDeque::new(),
                record_ids_bytes: 0,
            });
        let prev_bytes = if is_new { 0 } else { entry.byte_size() };
        entry.count = entry.count.saturating_add(1);
        entry.first_at = entry.first_at.min(now);
        entry.last_at = entry.last_at.max(now);
        if let Some(id) = record_id {
            let normalized_len = normalize_record_id(id).map_or(0, str::len);
            let room_ok = normalized_len > 0
                && entry.record_ids_bytes.saturating_add(normalized_len) <= MAX_RECENT_IDS_BYTES
                && current_total_bytes.saturating_add(normalized_len) <= MAX_DIRTY_GAP_BYTES;
            if room_ok {
                push_bounded(&mut entry.record_ids, &mut entry.record_ids_bytes, id);
            }
        }
        let next_bytes = entry.byte_size();
        self.pending_bytes = self
            .pending_bytes
            .saturating_sub(prev_bytes)
            .saturating_add(next_bytes);
    }

    pub(super) fn has_unflushed(&self) -> bool {
        self.in_flight.is_some() || !self.pending.is_empty()
    }

    #[cfg(test)]
    pub(super) fn tracked_key_count(&self) -> usize {
        self.total_keys()
    }

    #[cfg(test)]
    pub(super) fn tracked_byte_size(&self) -> usize {
        self.total_bytes()
    }

    #[cfg(test)]
    pub(super) fn in_flight_flush_id(&self) -> Option<u64> {
        self.in_flight.as_ref().map(|batch| batch.flush_id)
    }

    /// Returns the active immutable `in_flight` batch (for retry) or drains `pending` into a
    /// fresh immutable batch with a monotonic `flush_id`.
    ///
    /// Material-derived rejections are NEVER passed through here; they commit directly inside
    /// the material batch's own SQLite transaction via [`apply_material_rejections_in_tx`].
    pub(super) fn take_batch(&mut self) -> Option<InFlightGapBatch> {
        if let Some(existing) = &self.in_flight {
            return Some(existing.clone());
        }
        if self.pending.is_empty() {
            return None;
        }
        let flush_id = self.next_flush_id;
        self.next_flush_id = self.next_flush_id.saturating_add(1);
        self.pending_bytes = 0;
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
        let bytes = rows.iter().map(GapFlushRow::byte_size).sum();
        let batch = InFlightGapBatch {
            flush_id,
            rows,
            bytes,
        };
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

    /// Snapshots unacked in-memory deltas applicable to `agent` (its exact `Agent` rows plus
    /// matching `Session` and `Global` overflow rows) relative to SQLite watermark `W`.
    ///
    /// Returns `None` if `self.last_acked_flush_id > watermark_w` (DB snapshot lagged behind
    /// memory ack; caller retries a fresher snapshot).
    pub(super) fn snapshot_for_read(
        &self,
        agent: &CallAgentKey,
        watermark_w: u64,
    ) -> Option<Vec<AdmissionGapSummary>> {
        if self.last_acked_flush_id > watermark_w {
            return None;
        }
        let mut by_key: BTreeMap<(AdmissionGapScope, AdmissionGapReason), AdmissionGapSummary> =
            BTreeMap::new();
        let matches_agent = |s: &str, a: &str| {
            (s == agent.session_id && a == agent.agent_id)
                || (s == agent.session_id && a.is_empty())
                || (s.is_empty() && a.is_empty())
        };
        let mut add = |s: &str,
                       a: &str,
                       reason: AdmissionGapReason,
                       count: u64,
                       first_at: i64,
                       last_at: i64,
                       ids: &[String]| {
            if count == 0 || !matches_agent(s, a) {
                return;
            }
            let scope = scope_for_parts(s, a);
            let summary = by_key
                .entry((scope, reason))
                .or_insert_with(|| AdmissionGapSummary {
                    scope,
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
                push_bounded_simple(&mut merged, id);
            }
            summary.recent_record_ids = merged.into_iter().collect();
        };
        if let Some(batch) = &self.in_flight
            && batch.flush_id > watermark_w
        {
            for row in &batch.rows {
                add(
                    &row.session_id,
                    &row.agent_id,
                    row.reason,
                    row.count_delta,
                    row.first_at,
                    row.last_at,
                    &row.record_ids,
                );
            }
        }
        for entry in self.pending.values() {
            let ids: Vec<String> = entry.record_ids.iter().cloned().collect();
            add(
                &entry.session_id,
                &entry.agent_id,
                entry.reason,
                entry.count,
                entry.first_at,
                entry.last_at,
                &ids,
            );
        }
        Some(by_key.into_values().collect())
    }

    /// Removes ONLY this exact agent's `(session_id, agent_id)` entries from `pending` and
    /// `in_flight` — NEVER removes shared `Session` or `Global` buckets affecting siblings.
    pub(super) fn remove_agent(&mut self, agent: &CallAgentKey) {
        if agent.agent_id.is_empty() {
            return;
        }
        let mut removed_bytes = 0usize;
        self.pending.retain(|(session_id, agent_id, _), entry| {
            let remove = session_id == &agent.session_id && agent_id == &agent.agent_id;
            if remove {
                removed_bytes = removed_bytes.saturating_add(entry.byte_size());
            }
            !remove
        });
        self.pending_bytes = self.pending_bytes.saturating_sub(removed_bytes);
        if let Some(batch) = &mut self.in_flight {
            batch.rows.retain(|row| {
                !(row.session_id == agent.session_id && row.agent_id == agent.agent_id)
            });
            batch.bytes = batch.rows.iter().map(GapFlushRow::byte_size).sum();
        }
    }
}

/// Exact additive merge of committed SQLite gaps (`<= W`) with unacked deltas (`pending` +
/// `in_flight` where `flush_id > W`), keyed by `(scope, reason)` so `Session`/`Global` overflow
/// counts never masquerade as exact per-`Agent` counts.
pub(super) fn merge_gap_snapshots(
    persisted: Vec<AdmissionGapSummary>,
    unacked: Vec<AdmissionGapSummary>,
) -> Vec<AdmissionGapSummary> {
    let mut by_key: BTreeMap<(AdmissionGapScope, AdmissionGapReason), AdmissionGapSummary> =
        persisted
            .into_iter()
            .map(|summary| ((summary.scope, summary.reason), summary))
            .collect();
    for gap in unacked {
        let summary =
            by_key
                .entry((gap.scope, gap.reason))
                .or_insert_with(|| AdmissionGapSummary {
                    scope: gap.scope,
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
            push_bounded_simple(&mut merged, id);
        }
        summary.recent_record_ids = merged.into_iter().collect();
    }
    by_key.into_values().collect()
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

async fn upsert_single_row(tx: &impl ConnectionTrait, row: &GapFlushRow) -> Result<()> {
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
        push_bounded_simple(&mut ids, id);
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
    Ok(())
}

/// Atomically applies an immutable [`InFlightGapBatch`] and advances `gap_flush_watermark`
/// inside the caller's SQLite transaction.
///
/// Idempotent: if `gap_flush_watermark >= batch.flush_id` already (uncertain prior commit),
/// returns `Ok(false)` without double-applying any row increment. Deleted agents are skipped
/// while still advancing the watermark so retries never resurrect permanently deleted rows.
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
        upsert_single_row(tx, row).await?;
    }
    let watermark_sql = i64::try_from(batch.flush_id).unwrap_or(i64::MAX);
    tx.execute_raw(statement(
        "UPDATE calls_meta SET gap_flush_watermark=? WHERE id=1",
        vec![watermark_sql.into()],
    ))
    .await?;
    Ok(true)
}

/// Applies transaction-internal material rejections directly inside the material batch's own
/// SQLite transaction, deduplicated by stable `(ticket, sub_index)` in
/// `statistics_material_gap_tickets`.
///
/// - Never enters `GapBuffer::pending`, so batch rollback + requeue + retry counts exactly 1.
/// - Uncertain commit outcomes deduplicate on `(ticket, sub_index)` (`rows_affected == 0`).
/// - Two distinct rejections sharing the same `record_id` have distinct `(ticket, sub_index)`
///   and both count (`count == 2`).
pub(super) async fn apply_material_rejections_in_tx(
    tx: &impl ConnectionTrait,
    rejections: &[MaterialRejectionGap],
    is_deleted: impl Fn(&str, &str) -> bool,
) -> Result<()> {
    if rejections.is_empty() {
        return Ok(());
    }
    for rej in rejections {
        if !rej.agent_id.is_empty() && is_deleted(&rej.session_id, &rej.agent_id) {
            continue;
        }
        let ticket_sql = i64::try_from(rej.ticket).unwrap_or(i64::MAX);
        let sub_sql = i64::from(rej.sub_index);
        let inserted = tx
            .execute_raw(statement(
                "INSERT OR IGNORE INTO statistics_material_gap_tickets(ticket, sub_index)
                 VALUES(?, ?)",
                vec![ticket_sql.into(), sub_sql.into()],
            ))
            .await?;
        if inserted.rows_affected() == 0 {
            continue;
        }
        let record_ids = rej
            .record_id
            .as_deref()
            .and_then(normalize_record_id)
            .map(|id| vec![id.to_owned()])
            .unwrap_or_default();
        let row = GapFlushRow {
            session_id: rej.session_id.clone(),
            agent_id: rej.agent_id.clone(),
            reason: rej.reason,
            count_delta: 1,
            first_at: rej.at,
            last_at: rej.at,
            record_ids,
        };
        upsert_single_row(tx, &row).await?;
    }
    // Bound durable idempotency table to the most recent MAX_MATERIAL_GAP_RECEIPTS tickets.
    tx.execute_raw(statement(
        "DELETE FROM statistics_material_gap_tickets
         WHERE ticket < COALESCE((
             SELECT ticket FROM statistics_material_gap_tickets
             ORDER BY ticket DESC LIMIT 1 OFFSET ?
         ), 0)",
        vec![MAX_MATERIAL_GAP_RECEIPTS.into()],
    ))
    .await?;
    Ok(())
}

/// Reads all persisted gap rows applicable to `agent` (`Agent` + matching `Session` + `Global`),
/// tagging each summary with its exact [`AdmissionGapScope`].
pub(super) async fn read_agent_gaps(
    db: &impl ConnectionTrait,
    agent: &CallAgentKey,
) -> Result<Vec<AdmissionGapSummary>> {
    let rows = db
        .query_all_raw(statement(
            "SELECT session_id, agent_id, reason, gap_count, first_at, last_at, recent_record_ids_json
             FROM statistics_admission_gaps
             WHERE (session_id=? AND agent_id=?)
                OR (session_id=? AND agent_id='')
                OR (session_id='' AND agent_id='')
             ORDER BY
                CASE WHEN session_id='' AND agent_id='' THEN 2
                     WHEN agent_id='' THEN 1
                     ELSE 0 END,
                reason",
            vec![
                agent.session_id.clone().into(),
                agent.agent_id.clone().into(),
                agent.session_id.clone().into(),
            ],
        ))
        .await?;
    let mut result = Vec::with_capacity(rows.len());
    for row in rows {
        let session_id: String = row.try_get("", "session_id")?;
        let agent_id: String = row.try_get("", "agent_id")?;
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
            scope: scope_for_parts(&session_id, &agent_id),
            reason,
            count,
            first_at,
            last_at,
            recent_record_ids,
        });
    }
    Ok(result)
}

/// Deletes ONLY this agent's exact `(session_id, agent_id)` gap rows — NEVER deletes shared
/// `Session` or `Global` overflow rows affecting sibling agents.
pub(super) async fn delete_agent_gaps(
    db: &impl ConnectionTrait,
    agent: &CallAgentKey,
) -> Result<()> {
    if agent.agent_id.is_empty() {
        return Ok(());
    }
    db.execute_raw(statement(
        "DELETE FROM statistics_admission_gaps WHERE session_id=? AND agent_id=? AND agent_id<>''",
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
        db.execute_unprepared(CREATE_RECEIPTS_TABLE_SQL)
            .await
            .unwrap();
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
        let b1 = buf.take_batch().unwrap();
        assert_eq!(b1.flush_id, 1);
        let unacked_pre = buf.snapshot_for_read(&a, 0).unwrap();
        assert_eq!(merge_gap_snapshots(vec![], unacked_pre)[0].count, 10);

        let tx = db.begin().await.unwrap();
        assert!(flush_batch_in_tx(&tx, &b1, |_, _| false).await.unwrap());
        tx.commit().await.unwrap();
        let persisted = read_agent_gaps(&db, &a).await.unwrap();
        let w = read_gap_watermark(&db).await.unwrap();
        assert_eq!(w, 1);
        let unacked_mid = buf.snapshot_for_read(&a, w).unwrap();
        assert_eq!(
            merge_gap_snapshots(persisted.clone(), unacked_mid)[0].count,
            10
        );

        buf.record(Some(&a), AdmissionGapReason::QueueFull, Some("r10"), 200);
        buf.record(Some(&a), AdmissionGapReason::QueueFull, Some("r11"), 201);
        let unacked_with_new = buf.snapshot_for_read(&a, w).unwrap();
        assert_eq!(
            merge_gap_snapshots(persisted.clone(), unacked_with_new)[0].count,
            12
        );

        buf.ack_flushed(b1.flush_id);
        buf.ack_flushed(b1.flush_id);
        assert!(buf.snapshot_for_read(&a, 0).is_none());
        let unacked_post = buf.snapshot_for_read(&a, 1).unwrap();
        assert_eq!(merge_gap_snapshots(persisted, unacked_post)[0].count, 12);

        let b2 = buf.take_batch().unwrap();
        assert_eq!(b2.flush_id, 2);
        let tx = db.begin().await.unwrap();
        assert!(flush_batch_in_tx(&tx, &b2, |_, _| false).await.unwrap());
        tx.commit().await.unwrap();
        buf.ack_flushed(b2.flush_id);
        assert_eq!(buf.tracked_key_count(), 0);
        assert_eq!(buf.tracked_byte_size(), 0);
        let final_rows = read_agent_gaps(&db, &a).await.unwrap();
        assert_eq!(final_rows[0].scope, AdmissionGapScope::Agent);
        assert_eq!(final_rows[0].count, 12);
        assert_eq!(final_rows[0].first_at, 100);
        assert_eq!(final_rows[0].last_at, 201);
        assert_eq!(final_rows[0].recent_record_ids.len(), 12);
    }

    #[tokio::test]
    async fn material_rejection_retry_uncertain_commit_and_same_record_id_stay_exact() {
        let (_dir, db) = temp_db().await;
        let a = agent("s", "a");
        let r1 = MaterialRejectionGap {
            ticket: 7,
            sub_index: 0,
            session_id: "s".into(),
            agent_id: "a".into(),
            reason: AdmissionGapReason::Invalid,
            at: 100,
            record_id: Some("dup-id".into()),
        };

        // (a) Simulate rollback on outer tx failure -> retry counts exactly 1.
        let tx = db.begin().await.unwrap();
        apply_material_rejections_in_tx(&tx, std::slice::from_ref(&r1), |_, _| false)
            .await
            .unwrap();
        tx.rollback().await.unwrap();
        assert!(read_agent_gaps(&db, &a).await.unwrap().is_empty());

        let tx = db.begin().await.unwrap();
        apply_material_rejections_in_tx(&tx, std::slice::from_ref(&r1), |_, _| false)
            .await
            .unwrap();
        tx.commit().await.unwrap();
        assert_eq!(read_agent_gaps(&db, &a).await.unwrap()[0].count, 1);

        // (b) Uncertain commit replay with identical (ticket, sub_index) -> still 1.
        let tx = db.begin().await.unwrap();
        apply_material_rejections_in_tx(&tx, std::slice::from_ref(&r1), |_, _| false)
            .await
            .unwrap();
        tx.commit().await.unwrap();
        assert_eq!(read_agent_gaps(&db, &a).await.unwrap()[0].count, 1);

        // (c) Distinct rejection with SAME record_id (ticket=8) -> exact count 2!
        let r2 = MaterialRejectionGap {
            ticket: 8,
            ..r1.clone()
        };
        let tx = db.begin().await.unwrap();
        apply_material_rejections_in_tx(&tx, &[r2], |_, _| false)
            .await
            .unwrap();
        tx.commit().await.unwrap();
        assert_eq!(read_agent_gaps(&db, &a).await.unwrap()[0].count, 2);
    }

    #[tokio::test]
    async fn second_row_sql_fault_rolls_back_entire_batch_and_retry_is_idempotent() {
        let (_dir, db) = temp_db().await;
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
        let batch = buf.take_batch().unwrap();

        let tx = db.begin().await.unwrap();
        assert!(flush_batch_in_tx(&tx, &batch, |_, _| false).await.is_err());
        tx.rollback().await.unwrap();
        assert_eq!(read_gap_watermark(&db).await.unwrap(), 0);
        assert!(read_agent_gaps(&db, &a).await.unwrap().is_empty());
        assert_eq!(buf.in_flight_flush_id(), Some(batch.flush_id));

        db.execute_unprepared("DROP TRIGGER fail_b").await.unwrap();
        let retry = buf.take_batch().unwrap();
        assert_eq!(retry.flush_id, batch.flush_id);
        let tx = db.begin().await.unwrap();
        assert!(flush_batch_in_tx(&tx, &retry, |_, _| false).await.unwrap());
        tx.commit().await.unwrap();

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
        let batch = buf.take_batch().unwrap();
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

    #[tokio::test]
    async fn strict_three_tier_scope_collapse_bounds_keys_and_bytes_across_unbounded_sessions() {
        let (_dir, db) = temp_db().await;
        let mut buf = GapBuffer::default();
        let huge_id = "x".repeat(512);
        // Hold an in_flight batch while flooding 4096+ distinct Agents AND 4096+ distinct Sessions.
        buf.record(
            Some(&agent("held-s", "held-a")),
            AdmissionGapReason::QueueFull,
            Some(&huge_id),
            1,
        );
        let held = buf.take_batch().unwrap();
        assert_eq!(held.rows[0].record_ids[0], TRUNCATED_ID_MARKER);

        for i in 0..(MAX_DIRTY_GAP_KEYS + 500) {
            buf.record(
                Some(&agent(&format!("session-{i}"), &format!("agent-{i}"))),
                AdmissionGapReason::QueueFull,
                Some(&huge_id),
                10,
            );
        }
        // Re-hammer already-allocated buckets with fresh IDs; byte budget MUST never overshoot!
        for round in 0..20 {
            for i in 0..200 {
                buf.record(
                    Some(&agent(&format!("session-{i}"), &format!("agent-{i}"))),
                    AdmissionGapReason::QueueFull,
                    Some(&format!("id-{round}-{i}-{}", "z".repeat(80))),
                    20,
                );
            }
        }
        assert!(
            buf.tracked_key_count() <= MAX_DIRTY_GAP_KEYS,
            "keys={} exceeded {}",
            buf.tracked_key_count(),
            MAX_DIRTY_GAP_KEYS
        );
        assert!(
            buf.tracked_byte_size() <= MAX_DIRTY_GAP_BYTES,
            "bytes={} exceeded hard cap {}",
            buf.tracked_byte_size(),
            MAX_DIRTY_GAP_BYTES
        );
        // Commit held batch then pending overflow batch; verify Global scope is visible to siblings
        // and deleting one agent never deletes shared Global/Session rows.
        let tx = db.begin().await.unwrap();
        flush_batch_in_tx(&tx, &held, |_, _| false).await.unwrap();
        tx.commit().await.unwrap();
        buf.ack_flushed(held.flush_id);

        let overflow_batch = buf.take_batch().unwrap();
        let tx = db.begin().await.unwrap();
        flush_batch_in_tx(&tx, &overflow_batch, |_, _| false)
            .await
            .unwrap();
        tx.commit().await.unwrap();
        buf.ack_flushed(overflow_batch.flush_id);
        assert_eq!(buf.tracked_key_count(), 0);

        let victim = agent("session-0", "agent-0");
        let sibling = agent("session-1", "agent-1");
        let gaps_before = read_agent_gaps(&db, &victim).await.unwrap();
        assert!(
            gaps_before
                .iter()
                .any(|g| g.scope == AdmissionGapScope::Global),
            "expected Global overflow scope: {gaps_before:?}"
        );
        delete_agent_gaps(&db, &victim).await.unwrap();
        let sibling_gaps = read_agent_gaps(&db, &sibling).await.unwrap();
        assert!(
            sibling_gaps
                .iter()
                .any(|g| g.scope == AdmissionGapScope::Global),
            "deleting victim must never erase shared Global overflow gap: {sibling_gaps:?}"
        );
    }

    #[test]
    fn remove_agent_strips_in_flight_and_keeps_shared_session_and_global_buckets() {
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
        buf.record(None, AdmissionGapReason::WriterPanic, Some("g"), 3);
        let _ = buf.take_batch().unwrap();
        buf.remove_agent(&doomed);
        let retry = buf.take_batch().unwrap();
        assert_eq!(retry.rows.len(), 2);
        assert!(retry.rows.iter().all(|r| r.agent_id != "doomed"));
        assert!(retry.rows.iter().any(|r| r.session_id.is_empty()));
        buf.ack_flushed(retry.flush_id);
    }
}
