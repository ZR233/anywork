//! Historical gap rows are read-only evidence. New losses are typed, process-local and bounded.
//! A fresh process cannot reconstruct lost, uncommitted facts; no complete bill is promised.

use std::collections::BTreeMap;

use anyhow::{Context, Result, ensure};
use sea_orm::ConnectionTrait;

use super::{CallAgentKey, statement};
use crate::{AdmissionGapReason, AdmissionGapScope, AdmissionGapSummary};

const MAX_AGENT_REASON_KEYS: usize = 256;

// Frozen historical DDL: only pre-16 migration steps reference these definitions.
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

pub(super) fn scope_for_parts(session_id: &str, agent_id: &str) -> AdmissionGapScope {
    if session_id.is_empty() {
        AdmissionGapScope::Global
    } else if agent_id.is_empty() {
        AdmissionGapScope::Session
    } else {
        AdmissionGapScope::Agent
    }
}

/// The fixed global fallback bounds storage even when every rejection has a new Agent.
#[derive(Default)]
pub(super) struct GapBuffer {
    counts: BTreeMap<(String, String, AdmissionGapReason), AdmissionGapSummary>,
    reasons: BTreeMap<AdmissionGapReason, u64>,
}

impl GapBuffer {
    pub(super) fn record(&mut self, agent: Option<&CallAgentKey>, reason: AdmissionGapReason) {
        let total = self.reasons.entry(reason).or_default();
        *total = total.saturating_add(1);
        if total.is_power_of_two() {
            tracing::warn!(
                reason = reason.label(),
                count = *total,
                "call statistics facts discarded"
            );
        }
        let (session, member) = match agent {
            Some(agent) => (agent.session_id.as_str(), agent.agent_id.as_str()),
            None => ("", ""),
        };
        let key = (session.to_owned(), member.to_owned(), reason);
        let key = if self.counts.contains_key(&key) || self.counts.len() < MAX_AGENT_REASON_KEYS {
            key
        } else {
            (String::new(), String::new(), reason)
        };
        let now = crate::unix_seconds();
        let entry = self
            .counts
            .entry(key.clone())
            .or_insert_with(|| AdmissionGapSummary {
                scope: scope_for_parts(&key.0, &key.1),
                reason,
                count: 0,
                first_at: now,
                last_at: now,
                recent_record_ids: Vec::new(),
            });
        entry.count = entry.count.saturating_add(1);
        entry.last_at = now;
    }

    pub(super) fn snapshot_for_read(&self, agent: &CallAgentKey) -> Vec<AdmissionGapSummary> {
        self.counts
            .iter()
            .filter(|((session, member, _), _)| {
                session.is_empty()
                    || (session == &agent.session_id
                        && (member.is_empty() || member == &agent.agent_id))
            })
            .map(|(_, gap)| gap.clone())
            .collect()
    }

    pub(super) fn remove_agent(&mut self, agent: &CallAgentKey) {
        self.counts.retain(|(session, member, _), _| {
            session != &agent.session_id || member != &agent.agent_id
        });
    }

    #[cfg(test)]
    pub(super) fn tracked_key_count(&self) -> usize {
        self.counts.len()
    }
}

/// Merge historical durable evidence with this process's new losses. No new record IDs are
/// invented, and there is no cross-restart replay of uncommitted observations.
pub(super) fn merge_gap_snapshots(
    historical: Vec<AdmissionGapSummary>,
    current: Vec<AdmissionGapSummary>,
) -> Vec<AdmissionGapSummary> {
    let mut merged = BTreeMap::new();
    for gap in historical.into_iter().chain(current) {
        let key = (gap.scope, gap.reason);
        match merged.entry(key) {
            std::collections::btree_map::Entry::Vacant(slot) => {
                slot.insert(gap);
            }
            std::collections::btree_map::Entry::Occupied(mut slot) => {
                let entry: &mut AdmissionGapSummary = slot.get_mut();
                entry.count = entry.count.saturating_add(gap.count);
                entry.first_at = entry.first_at.min(gap.first_at);
                entry.last_at = entry.last_at.max(gap.last_at);
                for id in gap.recent_record_ids {
                    if !entry.recent_record_ids.contains(&id) {
                        entry.recent_record_ids.push(id);
                    }
                }
            }
        }
    }
    merged.into_values().collect()
}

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
        let reason = AdmissionGapReason::from_label(&label)
            .with_context(|| format!("unknown historical statistics gap reason: {label}"))?;
        let count = u64::try_from(row.try_get::<i64>("", "gap_count")?)?;
        ensure!(
            count > 0,
            "historical statistics gap has an invalid zero count"
        );
        let first_at: i64 = row.try_get("", "first_at")?;
        let last_at: i64 = row.try_get("", "last_at")?;
        let ids_json: String = row.try_get("", "recent_record_ids_json")?;
        let recent_record_ids: Vec<String> = serde_json::from_str(&ids_json)?;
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

    #[test]
    fn equal_looking_historical_and_live_losses_both_count() {
        let same = AdmissionGapSummary {
            scope: AdmissionGapScope::Agent,
            reason: AdmissionGapReason::Invalid,
            count: 1,
            first_at: 100,
            last_at: 100,
            recent_record_ids: Vec::new(),
        };
        let result = merge_gap_snapshots(vec![same.clone()], vec![same]);
        assert_eq!(result.len(), 1);
        assert_eq!(result[0].count, 2);
    }

    #[test]
    fn new_rejections_are_bounded_and_other_agents_see_global_overflow() {
        let mut gaps = GapBuffer::default();
        for i in 0..(MAX_AGENT_REASON_KEYS + 20) {
            gaps.record(
                Some(&CallAgentKey::new(format!("s{i}"), "a").unwrap()),
                AdmissionGapReason::QueueFull,
            );
        }
        assert!(gaps.tracked_key_count() <= MAX_AGENT_REASON_KEYS + AdmissionGapReason::COUNT);
        let untouched = CallAgentKey::new("unrelated", "a").unwrap();
        assert_eq!(
            gaps.snapshot_for_read(&untouched)[0].scope,
            AdmissionGapScope::Global
        );
        assert_eq!(gaps.snapshot_for_read(&untouched)[0].count, 20);
        gaps.remove_agent(&CallAgentKey::new("s0", "a").unwrap());
        assert!(
            gaps.snapshot_for_read(&CallAgentKey::new("s0", "a").unwrap())
                .iter()
                .all(|gap| gap.scope != AdmissionGapScope::Agent)
        );
    }
}
