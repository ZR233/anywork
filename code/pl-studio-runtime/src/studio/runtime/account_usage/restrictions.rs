//! Pure quota restriction state transitions, scoping and bounded recovery backoff.

use std::collections::{BTreeMap, BTreeSet};

use pl_studio_storage::settings::payload::{
    AccountQuotaRecoveryState, AccountQuotaRestrictionSource,
};

use crate::account_usage::{QueryQuotaEvidence, QuotaWindowRestriction};
use crate::{AccountQuotaRestriction, AccountQuotaRestrictionReason, AccountUsageObservation};

pub(super) const BALANCE_SCOPE_KEY: &str = "balance";
const CALL_ACCOUNT_SCOPE_PREFIX: &str = "call:account:";
const CALL_MODEL_SCOPE_PREFIX: &str = "call:model:";
const RECOVERY_BACKOFF_SECS: &[i64] = &[60, 120, 300, 900, 1_800, 3_600];

pub(super) fn backoff_secs(attempts: u32) -> i64 {
    let last = RECOVERY_BACKOFF_SECS.len() - 1;
    let index = usize::try_from(attempts).unwrap_or(last).min(last);
    RECOVERY_BACKOFF_SECS[index]
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct RestrictionRecord {
    pub scope_key: String,
    pub source: AccountQuotaRestrictionSource,
    pub reason: AccountQuotaRestrictionReason,
    pub model_id: Option<String>,
    /// Provider-reported reset deadline in UTC Unix seconds, never a synthesized backoff.
    pub reset_at: Option<i64>,
    /// Scheduled next recovery check or pending-verification deadline (UTC Unix seconds).
    pub next_check_at: Option<i64>,
    pub pending_verification: bool,
    pub observed_at: i64,
    pub backoff_attempts: u32,
    /// Runtime-monotonic sequence set when the restriction is created or semantically updated.
    pub updated_seq: u64,
}

impl RestrictionRecord {
    pub(super) fn to_wire(&self) -> AccountQuotaRestriction {
        AccountQuotaRestriction {
            reason: self.reason,
            model_id: self.model_id.clone(),
            next_check_at: self.next_check_at,
            pending_verification: self.pending_verification,
        }
    }

    pub(super) fn to_recovery_state(&self) -> AccountQuotaRecoveryState {
        AccountQuotaRecoveryState {
            scope_key: self.scope_key.clone(),
            source: self.source,
            observed_at: self.observed_at,
            reset_at: self.reset_at,
            backoff_attempts: self.backoff_attempts,
        }
    }

    fn matches_model(&self, model_id: &str) -> bool {
        self.model_id.is_none() || self.model_id.as_deref() == Some(model_id)
    }
}

pub(super) fn is_quota_blocked(records: &[RestrictionRecord], model_id: &str) -> bool {
    records
        .iter()
        .any(|record| !record.pending_verification && record.matches_model(model_id))
}

pub(super) fn sync_observation(
    entry: &mut AccountUsageObservation,
    records: &mut [RestrictionRecord],
) {
    records.sort_by(|left, right| left.scope_key.cmp(&right.scope_key));
    entry.quota_restrictions = records.iter().map(RestrictionRecord::to_wire).collect();
}

pub(super) fn rehydrate_records(
    observation: &AccountUsageObservation,
    recovery: &[AccountQuotaRecoveryState],
    fallback_observed_at: i64,
) -> Vec<RestrictionRecord> {
    if observation.quota_restrictions.is_empty() {
        return Vec::new();
    }
    let mut records: Vec<RestrictionRecord> =
        if recovery.len() == observation.quota_restrictions.len() {
            observation
                .quota_restrictions
                .iter()
                .zip(recovery)
                .map(|(wire, meta)| RestrictionRecord {
                    scope_key: meta.scope_key.clone(),
                    source: meta.source,
                    reason: wire.reason,
                    model_id: wire.model_id.clone(),
                    reset_at: meta.reset_at,
                    next_check_at: wire.next_check_at,
                    pending_verification: wire.pending_verification,
                    observed_at: meta.observed_at,
                    backoff_attempts: meta.backoff_attempts,
                    updated_seq: 0,
                })
                .collect()
        } else {
            let observed_at = observation.checked_at.unwrap_or(fallback_observed_at);
            observation
                .quota_restrictions
                .iter()
                .enumerate()
                .map(|(index, wire)| RestrictionRecord {
                    scope_key: format!("persisted:{index:04}"),
                    source: AccountQuotaRestrictionSource::ModelCall,
                    reason: wire.reason,
                    model_id: wire.model_id.clone(),
                    reset_at: None,
                    next_check_at: wire.next_check_at,
                    pending_verification: wire.pending_verification,
                    observed_at,
                    backoff_attempts: 0,
                    updated_seq: 0,
                })
                .collect()
        };
    records.sort_by(|left, right| left.scope_key.cmp(&right.scope_key));
    records
}

/// Applies structured query findings without allowing a query started earlier to
/// erase or downgrade restrictions created or updated after `query_start_seq`.
pub(super) fn apply_query_evidence(
    records: &mut Vec<RestrictionRecord>,
    evidence: &QueryQuotaEvidence,
    query_start_seq: u64,
    now: i64,
    promote_uncovered_call: bool,
    mut next_seq: impl FnMut() -> u64,
) -> bool {
    let mut changed = false;
    let mut retired_attempts: BTreeMap<(Option<String>, AccountQuotaRestrictionReason), u32> =
        BTreeMap::new();

    records.retain(|record| {
        let covered = record.source == AccountQuotaRestrictionSource::ModelCall
            && record.updated_seq <= query_start_seq
            && match &record.model_id {
                None => evidence.covered_account_reasons.contains(&record.reason),
                Some(model_id) => {
                    evidence
                        .covered_model_reasons
                        .iter()
                        .any(|(covered_model, reason)| {
                            covered_model == model_id && *reason == record.reason
                        })
                }
            };
        if covered {
            let key = (record.model_id.clone(), record.reason);
            retired_attempts
                .entry(key)
                .and_modify(|attempts| *attempts = (*attempts).max(record.backoff_attempts))
                .or_insert(record.backoff_attempts);
            changed = true;
            false
        } else {
            true
        }
    });

    let mut touched_scopes = BTreeSet::new();
    for obs in &evidence.windows {
        let position = records
            .iter()
            .position(|record| record.scope_key == obs.scope_key);
        if position.is_some_and(|idx| records[idx].updated_seq > query_start_seq) {
            continue;
        }
        match obs.restriction {
            None => {
                if let Some(idx) = position {
                    records.remove(idx);
                    changed = true;
                }
            }
            Some(QuotaWindowRestriction { reason, reset_at }) => {
                touched_scopes.insert(obs.scope_key.clone());
                let prev_attempts = position
                    .map(|idx| records[idx].backoff_attempts)
                    .or_else(|| {
                        retired_attempts
                            .get(&(obs.model_id.clone(), reason))
                            .copied()
                    })
                    .unwrap_or(0);
                let (next_check_at, backoff_attempts) =
                    schedule_after_exhaustion(reset_at, now, prev_attempts);
                let updated_seq = next_seq();
                if let Some(idx) = position {
                    let current = &mut records[idx];
                    current.source = AccountQuotaRestrictionSource::Query;
                    current.reason = reason;
                    current.model_id = obs.model_id.clone();
                    current.reset_at = reset_at;
                    current.next_check_at = next_check_at;
                    current.pending_verification = false;
                    current.observed_at = now;
                    current.backoff_attempts = backoff_attempts;
                    current.updated_seq = updated_seq;
                } else {
                    records.push(RestrictionRecord {
                        scope_key: obs.scope_key.clone(),
                        source: AccountQuotaRestrictionSource::Query,
                        reason,
                        model_id: obs.model_id.clone(),
                        reset_at,
                        next_check_at,
                        pending_verification: false,
                        observed_at: now,
                        backoff_attempts,
                        updated_seq,
                    });
                }
                changed = true;
            }
        }
    }

    // For already-due restrictions untouched by this query:
    // - on a Ready snapshot, call-origin restrictions without clearing evidence transition
    //   to pending verification instead of backing off forever;
    // - on FailedWithEvidence or Query-origin windows, advance bounded backoff instead.
    for record in records.iter_mut() {
        if !record.pending_verification
            && record.updated_seq <= query_start_seq
            && !touched_scopes.contains(&record.scope_key)
            && record.next_check_at.is_none_or(|ts| ts <= now)
        {
            if promote_uncovered_call && record.source == AccountQuotaRestrictionSource::ModelCall {
                record.pending_verification = true;
                record.next_check_at = None;
                record.updated_seq = next_seq();
            } else {
                advance_record_backoff(record, now);
            }
            changed = true;
        }
    }

    if changed {
        records.sort_by(|left, right| left.scope_key.cmp(&right.scope_key));
    }
    changed
}

fn advance_record_backoff(record: &mut RestrictionRecord, now: i64) {
    record.next_check_at = Some(now.saturating_add(backoff_secs(record.backoff_attempts)));
    record.backoff_attempts = record.backoff_attempts.saturating_add(1);
}

/// Advances backoff for active restrictions whose check deadline has arrived or is absent.
/// Future reset deadlines are preserved untouched.
pub(super) fn advance_due_backoff(records: &mut [RestrictionRecord], now: i64) -> bool {
    let mut changed = false;
    for record in records {
        if !record.pending_verification && record.next_check_at.is_none_or(|ts| ts <= now) {
            advance_record_backoff(record, now);
            changed = true;
        }
    }
    changed
}

/// Releases due restrictions that cannot be verified by the account's usage query as
/// pending verification, and assigns a bounded backoff deadline when none is scheduled.
pub(super) fn ensure_unverifiable_deadlines(
    records: &mut [RestrictionRecord],
    now: i64,
    should_promote: impl Fn(&RestrictionRecord) -> bool,
    mut next_seq: impl FnMut() -> u64,
) -> bool {
    let mut changed = false;
    for record in records {
        if record.pending_verification || !should_promote(record) {
            continue;
        }
        match record.next_check_at {
            Some(deadline) if deadline <= now => {
                record.pending_verification = true;
                record.next_check_at = None;
                record.updated_seq = next_seq();
                changed = true;
            }
            None => {
                advance_record_backoff(record, now);
                changed = true;
            }
            Some(_) => {}
        }
    }
    changed
}

pub(super) fn has_clearable_pending(
    records: &[RestrictionRecord],
    observed_revision: u64,
    model_id: &str,
) -> bool {
    records.iter().any(|record| {
        record.pending_verification
            && record.updated_seq <= observed_revision
            && record.matches_model(model_id)
    })
}

pub(super) fn clear_matching_pending(
    records: &mut Vec<RestrictionRecord>,
    observed_revision: u64,
    model_id: &str,
) -> bool {
    let before = records.len();
    records.retain(|record| {
        !(record.pending_verification
            && record.updated_seq <= observed_revision
            && record.matches_model(model_id))
    });
    records.len() != before
}

pub(super) fn apply_model_outcome_restriction(
    records: &mut Vec<RestrictionRecord>,
    restriction: AccountQuotaRestriction,
    now: i64,
    seq: u64,
) {
    let scope_key = if restriction.model_id.is_none()
        && restriction.reason == AccountQuotaRestrictionReason::InsufficientBalance
        && records
            .iter()
            .any(|record| record.scope_key == BALANCE_SCOPE_KEY)
    {
        BALANCE_SCOPE_KEY.to_owned()
    } else {
        call_scope_key(restriction.model_id.as_deref(), restriction.reason)
    };

    let incoming_reset = restriction.next_check_at.filter(|ts| *ts > 0);
    let position = records
        .iter()
        .position(|record| record.scope_key == scope_key);
    if let Some(idx) = position {
        let current = &mut records[idx];
        let existing_future = current.next_check_at.filter(|ts| *ts > now);
        let (next_check_at, backoff_attempts) =
            if let Some(ts) = incoming_reset.filter(|ts| *ts > now) {
                (Some(ts), 0)
            } else if let Some(future) = existing_future
                && restriction.next_check_at.is_none()
            {
                (Some(future), current.backoff_attempts)
            } else {
                let candidate = now.saturating_add(backoff_secs(current.backoff_attempts));
                let next = existing_future.map_or(candidate, |future| future.max(candidate));
                (Some(next), current.backoff_attempts.saturating_add(1))
            };
        current.reason = restriction.reason;
        current.model_id = restriction.model_id;
        current.reset_at = incoming_reset.or_else(|| current.reset_at.filter(|ts| *ts > now));
        current.next_check_at = next_check_at;
        current.pending_verification = false;
        current.observed_at = now;
        current.backoff_attempts = backoff_attempts;
        current.updated_seq = seq;
    } else {
        let (next_check_at, backoff_attempts) = schedule_after_exhaustion(incoming_reset, now, 0);
        records.push(RestrictionRecord {
            scope_key,
            source: AccountQuotaRestrictionSource::ModelCall,
            reason: restriction.reason,
            model_id: restriction.model_id,
            reset_at: incoming_reset,
            next_check_at,
            pending_verification: false,
            observed_at: now,
            backoff_attempts,
            updated_seq: seq,
        });
    }
    records.sort_by(|left, right| left.scope_key.cmp(&right.scope_key));
}

fn schedule_after_exhaustion(
    reset_at: Option<i64>,
    now: i64,
    prev_attempts: u32,
) -> (Option<i64>, u32) {
    if let Some(ts) = reset_at.filter(|ts| *ts > now) {
        (Some(ts), 0)
    } else {
        (
            Some(now.saturating_add(backoff_secs(prev_attempts))),
            prev_attempts.saturating_add(1),
        )
    }
}

fn call_scope_key(model_id: Option<&str>, reason: AccountQuotaRestrictionReason) -> String {
    let slug = match reason {
        AccountQuotaRestrictionReason::Exhausted => "exhausted",
        AccountQuotaRestrictionReason::Expired => "expired",
        AccountQuotaRestrictionReason::InsufficientBalance => "insufficientBalance",
    };
    match model_id {
        None => format!("{CALL_ACCOUNT_SCOPE_PREFIX}{slug}"),
        Some(model) => format!("{CALL_MODEL_SCOPE_PREFIX}{model}:{slug}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::account_usage::QuotaWindowObservation;

    fn seq_counter(start: u64) -> impl FnMut() -> u64 {
        let mut next = start;
        move || {
            next += 1;
            next
        }
    }

    #[test]
    fn zhipu_windows_stay_independent_and_past_reset_backs_off_boundedly() {
        let mut records = Vec::new();
        let mut next_seq = seq_counter(0);
        let evidence = QueryQuotaEvidence {
            windows: vec![
                QuotaWindowObservation {
                    scope_key: "zhipu:fiveHour".into(),
                    model_id: None,
                    restriction: Some(QuotaWindowRestriction {
                        reason: AccountQuotaRestrictionReason::Exhausted,
                        reset_at: Some(1_100),
                    }),
                },
                QuotaWindowObservation {
                    scope_key: "zhipu:weekly".into(),
                    model_id: None,
                    restriction: Some(QuotaWindowRestriction {
                        reason: AccountQuotaRestrictionReason::Exhausted,
                        reset_at: Some(10_000),
                    }),
                },
            ],
            covered_account_reasons: vec![AccountQuotaRestrictionReason::Exhausted],
            covered_model_reasons: Vec::new(),
        };
        assert!(apply_query_evidence(
            &mut records,
            &evidence,
            0,
            1_000,
            true,
            &mut next_seq
        ));
        assert_eq!(records.len(), 2);
        assert!(is_quota_blocked(&records, "glm-5.3"));

        // At reset time, 5h still exhausted with expired reset backs off while weekly keeps 10_000.
        assert!(apply_query_evidence(
            &mut records,
            &evidence,
            2,
            1_100,
            true,
            &mut next_seq
        ));
        assert_eq!(records[0].next_check_at, Some(1_160));
        assert_eq!(records[0].backoff_attempts, 1);
        assert_eq!(records[1].next_check_at, Some(10_000));
        assert_eq!(records[1].backoff_attempts, 0);

        // Recovering 5h alone leaves weekly blocking the account.
        let partial_recovery = QueryQuotaEvidence {
            windows: vec![QuotaWindowObservation {
                scope_key: "zhipu:fiveHour".into(),
                model_id: None,
                restriction: None,
            }],
            covered_account_reasons: Vec::new(),
            covered_model_reasons: Vec::new(),
        };
        assert!(apply_query_evidence(
            &mut records,
            &partial_recovery,
            4,
            1_160,
            true,
            &mut next_seq
        ));
        assert_eq!(records.len(), 1);
        assert_eq!(records[0].scope_key, "zhipu:weekly");
        assert!(is_quota_blocked(&records, "glm-5.3"));

        // Cap stays bounded after repeated failures.
        let mut max_backoff_record = vec![records[0].clone()];
        max_backoff_record[0].next_check_at = Some(10_000);
        max_backoff_record[0].backoff_attempts = 99;
        assert!(advance_due_backoff(&mut max_backoff_record, 10_000));
        assert_eq!(max_backoff_record[0].next_check_at, Some(13_600));
        assert_eq!(backoff_secs(99), 3_600);
    }

    #[test]
    fn late_query_cannot_clear_newer_call_restriction_and_model_scopes_stay_isolated() {
        let mut records = Vec::new();
        apply_model_outcome_restriction(
            &mut records,
            AccountQuotaRestriction {
                reason: AccountQuotaRestrictionReason::Exhausted,
                model_id: Some("MiniMax-M4".into()),
                next_check_at: Some(2_000),
                pending_verification: false,
            },
            1_000,
            5,
        );
        assert!(is_quota_blocked(&records, "MiniMax-M4"));
        assert!(!is_quota_blocked(&records, "MiniMax-M3.1-Flash"));

        let stale_healthy = QueryQuotaEvidence {
            windows: vec![QuotaWindowObservation {
                scope_key: "minimax:current:MiniMax-M4".into(),
                model_id: Some("MiniMax-M4".into()),
                restriction: None,
            }],
            covered_account_reasons: Vec::new(),
            covered_model_reasons: vec![(
                "MiniMax-M4".into(),
                AccountQuotaRestrictionReason::Exhausted,
            )],
        };
        let mut next_seq = seq_counter(5);
        // Query started at seq 4 cannot retire restriction created at seq 5.
        assert!(!apply_query_evidence(
            &mut records,
            &stale_healthy,
            4,
            1_010,
            true,
            &mut next_seq
        ));
        assert!(is_quota_blocked(&records, "MiniMax-M4"));

        // Fresh query started at seq 5 clears it.
        assert!(apply_query_evidence(
            &mut records,
            &stale_healthy,
            5,
            1_020,
            true,
            &mut next_seq
        ));
        assert!(!is_quota_blocked(&records, "MiniMax-M4"));
    }

    #[test]
    fn pending_verification_only_clears_matching_unupdated_entries() {
        let mut records = Vec::new();
        apply_model_outcome_restriction(
            &mut records,
            AccountQuotaRestriction {
                reason: AccountQuotaRestrictionReason::Expired,
                model_id: Some("model-a".into()),
                next_check_at: Some(1_050),
                pending_verification: false,
            },
            1_000,
            2,
        );
        let mut next_seq = seq_counter(2);
        assert!(ensure_unverifiable_deadlines(
            &mut records,
            1_050,
            |_| true,
            &mut next_seq
        ));
        assert!(records[0].pending_verification);
        assert_eq!(records[0].updated_seq, 3);
        assert!(!is_quota_blocked(&records, "model-a"));

        // Call started before promotion (seq 2) or on another model cannot clear it.
        assert!(!clear_matching_pending(&mut records, 2, "model-a"));
        assert!(!clear_matching_pending(&mut records, 3, "model-b"));
        assert_eq!(records.len(), 1);

        // Matching call started after promotion clears it cleanly.
        assert!(clear_matching_pending(&mut records, 3, "model-a"));
        assert!(records.is_empty());
    }

    #[test]
    fn zhipu_expired_evidence_clears_on_ready_while_keeping_exhausted_window() {
        let mut records = Vec::new();
        let mut next_seq = seq_counter(0);
        let expired = QueryQuotaEvidence {
            windows: vec![QuotaWindowObservation {
                scope_key: "zhipu:plan:expired".into(),
                model_id: None,
                restriction: Some(QuotaWindowRestriction {
                    reason: AccountQuotaRestrictionReason::Expired,
                    reset_at: None,
                }),
            }],
            covered_account_reasons: vec![AccountQuotaRestrictionReason::Expired],
            covered_model_reasons: Vec::new(),
        };
        assert!(apply_query_evidence(
            &mut records,
            &expired,
            0,
            1_000,
            false,
            &mut next_seq
        ));
        assert_eq!(records.len(), 1);
        assert_eq!(records[0].reason, AccountQuotaRestrictionReason::Expired);
        assert_eq!(records[0].next_check_at, Some(1_060));

        let renewed_but_5h_exhausted = QueryQuotaEvidence {
            windows: vec![
                QuotaWindowObservation {
                    scope_key: "zhipu:plan:expired".into(),
                    model_id: None,
                    restriction: None,
                },
                QuotaWindowObservation {
                    scope_key: "zhipu:fiveHour".into(),
                    model_id: None,
                    restriction: Some(QuotaWindowRestriction {
                        reason: AccountQuotaRestrictionReason::Exhausted,
                        reset_at: Some(1_500),
                    }),
                },
                QuotaWindowObservation {
                    scope_key: "zhipu:plan:exhausted".into(),
                    model_id: None,
                    restriction: None,
                },
            ],
            covered_account_reasons: vec![
                AccountQuotaRestrictionReason::Expired,
                AccountQuotaRestrictionReason::Exhausted,
            ],
            covered_model_reasons: Vec::new(),
        };
        assert!(apply_query_evidence(
            &mut records,
            &renewed_but_5h_exhausted,
            1,
            1_060,
            true,
            &mut next_seq
        ));
        assert_eq!(records.len(), 1);
        assert_eq!(records[0].scope_key, "zhipu:fiveHour");
        assert_eq!(records[0].reason, AccountQuotaRestrictionReason::Exhausted);
        assert_eq!(records[0].next_check_at, Some(1_500));

        // Plan-level 1308/1310 exhaustion clears once a healthy snapshot arrives.
        let plan_exhausted = QueryQuotaEvidence {
            windows: vec![QuotaWindowObservation {
                scope_key: "zhipu:plan:exhausted".into(),
                model_id: None,
                restriction: Some(QuotaWindowRestriction {
                    reason: AccountQuotaRestrictionReason::Exhausted,
                    reset_at: None,
                }),
            }],
            covered_account_reasons: vec![AccountQuotaRestrictionReason::Exhausted],
            covered_model_reasons: Vec::new(),
        };
        assert!(apply_query_evidence(
            &mut records,
            &plan_exhausted,
            2,
            1_500,
            false,
            &mut next_seq
        ));
        let healthy = QueryQuotaEvidence {
            windows: vec![
                QuotaWindowObservation {
                    scope_key: "zhipu:plan:expired".into(),
                    model_id: None,
                    restriction: None,
                },
                QuotaWindowObservation {
                    scope_key: "zhipu:fiveHour".into(),
                    model_id: None,
                    restriction: None,
                },
                QuotaWindowObservation {
                    scope_key: "zhipu:plan:exhausted".into(),
                    model_id: None,
                    restriction: None,
                },
            ],
            covered_account_reasons: vec![
                AccountQuotaRestrictionReason::Expired,
                AccountQuotaRestrictionReason::Exhausted,
            ],
            covered_model_reasons: Vec::new(),
        };
        assert!(apply_query_evidence(
            &mut records,
            &healthy,
            3,
            1_560,
            true,
            &mut next_seq
        ));
        assert!(records.is_empty());
    }

    #[test]
    fn ready_promotes_only_due_uncovered_call_restrictions_not_failed_or_query_windows() {
        let mut records = vec![RestrictionRecord {
            scope_key: "zhipu:weekly".into(),
            source: AccountQuotaRestrictionSource::Query,
            reason: AccountQuotaRestrictionReason::Exhausted,
            model_id: None,
            reset_at: None,
            next_check_at: Some(1_000),
            pending_verification: false,
            observed_at: 900,
            backoff_attempts: 0,
            updated_seq: 1,
        }];
        apply_model_outcome_restriction(
            &mut records,
            AccountQuotaRestriction {
                reason: AccountQuotaRestrictionReason::Exhausted,
                model_id: Some("MiniMax-M3.1-Flash".into()),
                next_check_at: Some(1_000),
                pending_verification: false,
            },
            900,
            2,
        );
        apply_model_outcome_restriction(
            &mut records,
            AccountQuotaRestriction {
                reason: AccountQuotaRestrictionReason::Exhausted,
                model_id: Some("MiniMax-Future".into()),
                next_check_at: Some(2_000),
                pending_verification: false,
            },
            900,
            3,
        );
        let mut next_seq = seq_counter(3);
        let unrelated = QueryQuotaEvidence::default();
        assert!(apply_query_evidence(
            &mut records,
            &unrelated,
            3,
            1_000,
            false,
            &mut next_seq
        ));
        let due_call = records
            .iter()
            .find(|r| r.model_id.as_deref() == Some("MiniMax-M3.1-Flash"))
            .unwrap();
        assert!(!due_call.pending_verification);
        assert_eq!(due_call.next_check_at, Some(1_060));

        assert!(apply_query_evidence(
            &mut records,
            &unrelated,
            3,
            1_060,
            true,
            &mut next_seq
        ));
        let due_call = records
            .iter()
            .find(|r| r.model_id.as_deref() == Some("MiniMax-M3.1-Flash"))
            .unwrap();
        assert!(due_call.pending_verification);
        assert_eq!(due_call.next_check_at, None);
        assert_eq!(due_call.updated_seq, 4);

        let future_call = records
            .iter()
            .find(|r| r.model_id.as_deref() == Some("MiniMax-Future"))
            .unwrap();
        assert!(!future_call.pending_verification);
        assert_eq!(future_call.next_check_at, Some(2_000));

        let query_window = records
            .iter()
            .find(|r| r.scope_key == "zhipu:weekly")
            .unwrap();
        assert!(!query_window.pending_verification);
        assert_eq!(query_window.next_check_at, Some(1_180));
    }
}
