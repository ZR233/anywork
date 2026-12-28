//! Single owner-scoped recovery scheduler for restricted Native accounts.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::time::Duration;

use pl_lifecycle::TaskCompletion;
use pl_model::config::AccountId;
use tokio::task::{JoinError, JoinSet};
use tokio_util::sync::CancellationToken;

use super::AccountUsageRuntime;
use super::restrictions::backoff_secs;
use crate::account_usage::query_can_verify_restriction;

pub(super) const MAX_CONCURRENT_RECOVERY_CHECKS: usize = 4;
const MAX_SLEEP_SECS: u64 = 365 * 24 * 3600;

#[derive(Default)]
pub(super) struct SchedulerSlot {
    closing: bool,
    cancel: CancellationToken,
    task: Option<Arc<TaskCompletion<()>>>,
}

impl SchedulerSlot {
    pub(super) fn start(&mut self, runtime: AccountUsageRuntime) {
        if self.closing || self.task.is_some() {
            return;
        }
        let cancel = self.cancel.clone();
        let handle = tokio::spawn(scheduler_loop(runtime, cancel));
        self.task = Some(Arc::new(TaskCompletion::from_join_handle(handle)));
    }

    pub(super) fn begin_close(&mut self) -> Option<Arc<TaskCompletion<()>>> {
        self.closing = true;
        self.cancel.cancel();
        self.task.clone()
    }

    pub(super) fn clear(&mut self) {
        self.task = None;
    }
}

type RecoveryOutcome = (AccountId, u64, i64, bool);
type RetryEntry = (u64, i64, u32);

async fn scheduler_loop(runtime: AccountUsageRuntime, cancel: CancellationToken) {
    let mut join_set: JoinSet<RecoveryOutcome> = JoinSet::new();
    let mut in_flight: BTreeSet<AccountId> = BTreeSet::new();
    let mut retry_not_before: BTreeMap<AccountId, RetryEntry> = BTreeMap::new();

    loop {
        if cancel.is_cancelled() {
            break;
        }
        while let Some(joined) = join_set.try_join_next() {
            handle_joined(joined, &runtime, &mut in_flight, &mut retry_not_before);
        }

        let notified = runtime.recovery_notify.notified();
        tokio::pin!(notified);

        let now = runtime.now();
        let Ok(config) = runtime.config.read() else {
            break;
        };
        let plan = plan_recovery(&runtime, &config, now, &in_flight, &mut retry_not_before);
        drop(config);

        if !plan.non_queryable.is_empty() {
            if cancel.is_cancelled() {
                break;
            }
            if let Err(error) = runtime
                .apply_non_queryable_deadlines(&plan.non_queryable, &cancel)
                .await
            {
                tracing::warn!(%error, "failed to persist non-queryable quota recovery update");
                let retry_at = now.saturating_add(backoff_secs(0));
                for (id, rev) in plan.non_queryable {
                    record_retry(&mut retry_not_before, id, rev, retry_at);
                }
            }
            continue;
        }

        let available_slots = MAX_CONCURRENT_RECOVERY_CHECKS.saturating_sub(in_flight.len());
        let mut dispatched = 0usize;
        for (_, id, rev) in plan.due_queryable.iter().take(available_slots) {
            in_flight.insert(id.clone());
            let worker_runtime = runtime.clone();
            let worker_cancel = cancel.clone();
            let target = id.clone();
            let expected_revision = *rev;
            let dispatched_at = now;
            join_set.spawn(async move {
                if worker_cancel.is_cancelled() {
                    return (target, expected_revision, dispatched_at, true);
                }
                let succeeded = worker_runtime
                    .check_account(&target, Some(expected_revision), true)
                    .await
                    .is_ok();
                (target, expected_revision, dispatched_at, succeeded)
            });
            dispatched += 1;
        }

        let has_overflow = plan.due_queryable.len() > dispatched;
        let sleep_delay = if has_overflow {
            None
        } else {
            plan.next_wake.map(|target| {
                let secs = target.saturating_sub(now).max(0) as u64;
                Duration::from_secs(secs.min(MAX_SLEEP_SECS))
            })
        };

        tokio::select! {
            biased;
            () = cancel.cancelled() => break,
            Some(joined) = join_set.join_next(), if !join_set.is_empty() => {
                handle_joined(joined, &runtime, &mut in_flight, &mut retry_not_before);
            }
            () = &mut notified => {}
            () = async {
                if let Some(delay) = sleep_delay {
                    tokio::time::sleep(delay).await;
                }
            }, if sleep_delay.is_some() => {}
        }
    }

    while join_set.join_next().await.is_some() {}
}

struct RecoveryPlan {
    non_queryable: Vec<(AccountId, u64)>,
    due_queryable: Vec<(i64, AccountId, u64)>,
    next_wake: Option<i64>,
}

fn plan_recovery(
    runtime: &AccountUsageRuntime,
    config: &crate::config::ConfigRuntimeSnapshot,
    now: i64,
    in_flight: &BTreeSet<AccountId>,
    retry_not_before: &mut BTreeMap<AccountId, RetryEntry>,
) -> RecoveryPlan {
    let state = runtime.state.lock();
    let mut non_queryable = Vec::new();
    let mut due_queryable = Vec::new();
    let mut next_wake: Option<i64> = None;

    retry_not_before.retain(|id, (rev, not_before, _)| {
        let Some(account) = config.config.models.accounts.get(id) else {
            return false;
        };
        if !account.enabled || config.usage_query_revision(id) != Some(*rev) {
            return false;
        }
        let Some(records) = state.restrictions.get(id) else {
            return false;
        };
        let Some(min_due) = active_min_deadline(records, now) else {
            return false;
        };
        min_due <= now || *not_before > now
    });

    for (id, records) in &state.restrictions {
        let Some(account) = config.config.models.accounts.get(id) else {
            continue;
        };
        if !account.enabled {
            continue;
        }
        let Some(revision) = config.usage_query_revision(id) else {
            continue;
        };
        if state
            .accounts
            .get(id)
            .is_none_or(|entry| entry.query_revision != revision)
        {
            continue;
        }
        let retry_floor = retry_not_before
            .get(id)
            .filter(|(rev, _, _)| *rev == revision)
            .map(|(_, not_before, _)| *not_before);
        let can_verify = |record: &super::restrictions::RestrictionRecord| {
            query_can_verify_restriction(account, record.model_id.as_deref(), record.reason)
        };
        if let Some(unverifiable_min) =
            min_deadline_where(records, now, |record| !can_verify(record))
        {
            let effective_due =
                retry_floor.map_or(unverifiable_min, |floor| unverifiable_min.max(floor));
            if effective_due <= now {
                non_queryable.push((id.clone(), revision));
            } else {
                update_next_wake(&mut next_wake, effective_due);
            }
        }
        if let Some(verifiable_min) = min_deadline_where(records, now, can_verify)
            && !in_flight.contains(id)
        {
            let effective_due =
                retry_floor.map_or(verifiable_min, |floor| verifiable_min.max(floor));
            if effective_due <= now {
                due_queryable.push((effective_due, id.clone(), revision));
            } else {
                update_next_wake(&mut next_wake, effective_due);
            }
        }
    }

    due_queryable.sort_by(|left, right| left.0.cmp(&right.0).then_with(|| left.1.cmp(&right.1)));
    RecoveryPlan {
        non_queryable,
        due_queryable,
        next_wake,
    }
}

fn active_min_deadline(
    records: &[super::restrictions::RestrictionRecord],
    now: i64,
) -> Option<i64> {
    min_deadline_where(records, now, |_| true)
}

fn min_deadline_where(
    records: &[super::restrictions::RestrictionRecord],
    now: i64,
    predicate: impl Fn(&super::restrictions::RestrictionRecord) -> bool,
) -> Option<i64> {
    records
        .iter()
        .filter(|record| !record.pending_verification && predicate(record))
        .map(|record| record.next_check_at.unwrap_or(now))
        .min()
}

fn update_next_wake(next_wake: &mut Option<i64>, candidate: i64) {
    *next_wake = Some(next_wake.map_or(candidate, |current| current.min(candidate)));
}

fn handle_joined(
    joined: Result<RecoveryOutcome, JoinError>,
    runtime: &AccountUsageRuntime,
    in_flight: &mut BTreeSet<AccountId>,
    retry_not_before: &mut BTreeMap<AccountId, RetryEntry>,
) {
    let Ok((id, revision, dispatched_at, succeeded)) = joined else {
        return;
    };
    in_flight.remove(&id);
    let now = runtime.now();
    let config = runtime.config.read().ok();
    let still_due = {
        let state = runtime.state.lock();
        state.accounts.get(&id).is_some_and(|entry| {
            if entry.query_revision != revision {
                return false;
            }
            // Judge whether the finished check left a verifiable deadline unresolved
            // relative to its own commit timestamp, so a clock jump while the worker
            // finishes persisting never incurs a spurious 60s retry penalty.
            let check_ref = entry
                .checked_at
                .filter(|&ts| ts >= dispatched_at)
                .unwrap_or(now);
            let account = config
                .as_ref()
                .and_then(|snapshot| snapshot.config.models.accounts.get(&id));
            state
                .restrictions
                .get(&id)
                .and_then(|records| {
                    min_deadline_where(records, check_ref, |record| {
                        account.is_some_and(|account| {
                            query_can_verify_restriction(
                                account,
                                record.model_id.as_deref(),
                                record.reason,
                            )
                        })
                    })
                })
                .is_some_and(|due| due <= check_ref)
        })
    };
    if !succeeded || still_due {
        let prev_attempts = retry_not_before
            .get(&id)
            .filter(|(rev, _, _)| *rev == revision)
            .map_or(0, |(_, _, attempts)| *attempts);
        let retry_at = now.saturating_add(backoff_secs(prev_attempts));
        retry_not_before.insert(id, (revision, retry_at, prev_attempts.saturating_add(1)));
    } else {
        retry_not_before.remove(&id);
    }
}

fn record_retry(
    retry_not_before: &mut BTreeMap<AccountId, RetryEntry>,
    id: AccountId,
    revision: u64,
    retry_at: i64,
) {
    let prev_attempts = retry_not_before
        .get(&id)
        .filter(|(rev, _, _)| *rev == revision)
        .map_or(0, |(_, _, attempts)| *attempts);
    retry_not_before.insert(id, (revision, retry_at, prev_attempts.saturating_add(1)));
}
