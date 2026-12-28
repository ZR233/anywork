//! Canonical per-account query stages, last-good facts and retained operation ownership.

mod cache;
mod recovery;
mod restrictions;
pub(crate) use cache::AccountUsageCacheMigrationError;

use std::collections::{BTreeMap, BTreeSet};
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Weak};

use crate::{
    AccountQuotaRestriction, AccountUsageFailure, AccountUsageFailureCode, AccountUsageObservation,
    AccountUsagePhase, AccountUsageSuccess,
};
use anyhow::{Context, Result, anyhow};
use futures::FutureExt;
use pl_lifecycle::TaskCompletion;
use pl_model::config::{AccountConfig, AccountId};
use tokio::sync::{Notify, watch};
use tokio_util::sync::CancellationToken;

use crate::account_usage::{
    AccountUsageQueryOutcome, query_account_usage, query_can_verify_restriction,
    supports_account_usage,
};
use crate::config::{ConfigRuntime, ConfigRuntimeSnapshot};
use crate::studio::ids::unix_seconds;
use crate::studio::runtime::state_cell::{AsyncStateCell, StateCell};
use crate::studio::store::settings::payload::KEY as CACHE_KEY;
use pl_studio_storage::studio_store::StudioStorage;

use self::recovery::SchedulerSlot;
use self::restrictions::RestrictionRecord;
use super::task_registry::{RetainedTaskRegistry, business_task_result};

type UsageClock = Arc<dyn Fn() -> i64 + Send + Sync>;
type UsageQueryFuture = Pin<Box<dyn Future<Output = AccountUsageQueryOutcome> + Send>>;
type UsageFetcher = Arc<dyn Fn(AccountConfig) -> UsageQueryFuture + Send + Sync>;

#[derive(Clone)]
pub(crate) struct AccountUsageRuntime {
    storage: StudioStorage,
    config: ConfigRuntime,
    state: Arc<StateCell<UsageState>>,
    tasks: Arc<StateCell<UsageTasks>>,
    scheduler: Arc<StateCell<SchedulerSlot>>,
    recovery_notify: Arc<Notify>,
    commit: Arc<AsyncStateCell<()>>,
    updates: watch::Sender<u64>,
    clock: UsageClock,
    fetcher: UsageFetcher,
}

#[derive(Default)]
struct UsageState {
    revision: u64,
    updated_at: i64,
    accounts: BTreeMap<AccountId, AccountUsageObservation>,
    // Private persistence identities never enter FRB frames or diagnostics.
    query_identities: BTreeMap<AccountId, String>,
    // Canonical restriction state; `accounts[id].quota_restrictions` is synced from this map.
    restrictions: BTreeMap<AccountId, Vec<RestrictionRecord>>,
    last_committed_query_order: BTreeMap<AccountId, u64>,
    quota_seq: u64,
    query_order: u64,
    legacy_unbound: Option<String>,
}

type UsageTasks = RetainedTaskRegistry<AccountId, u64, Result<()>>;

async fn wait_usage(task: &TaskCompletion<Result<()>>) -> Result<()> {
    business_task_result(task.join().await).context("account usage task failed")
}

struct UsageConfigObserver {
    state: Weak<StateCell<UsageState>>,
    tasks: Weak<StateCell<UsageTasks>>,
    recovery_notify: Arc<Notify>,
    updates: watch::Sender<u64>,
    clock: UsageClock,
}

impl crate::config::SettingsCommitObserver for UsageConfigObserver {
    fn settings_committed(&self, snapshot: &ConfigRuntimeSnapshot) {
        let Some(state) = self.state.upgrade() else {
            return;
        };
        let mut state = state.lock();
        let mut changed = false;
        let mut invalidated_ids = BTreeSet::new();
        state.accounts.retain(|id, _| {
            let keep = snapshot.usage_query_revision(id).is_some();
            changed |= !keep;
            if !keep {
                invalidated_ids.insert(id.clone());
            }
            keep
        });
        state
            .query_identities
            .retain(|id, _| snapshot.usage_query_revision(id).is_some());
        state
            .restrictions
            .retain(|id, _| snapshot.usage_query_revision(id).is_some());
        state
            .last_committed_query_order
            .retain(|id, _| snapshot.usage_query_revision(id).is_some());
        for (id, account) in &snapshot.config.models.accounts {
            let Some(revision) = snapshot.usage_query_revision(id) else {
                continue;
            };
            let identity = cache::query_identity(id, account);
            let matches = state
                .accounts
                .get(id)
                .is_some_and(|entry| entry.query_revision == revision)
                && state.query_identities.get(id) == Some(&identity);
            if !matches {
                let mut observation = unchecked(id, revision);
                if account.uses_chatgpt_subscription() {
                    observation.phase = AccountUsagePhase::Unsupported;
                }
                state.accounts.insert(id.clone(), observation);
                state.restrictions.remove(id);
                state.last_committed_query_order.remove(id);
                state.query_identities.insert(id.clone(), identity);
                invalidated_ids.insert(id.clone());
                changed = true;
            }
        }
        if changed {
            state.revision = state.revision.saturating_add(1);
            state.updated_at = (self.clock)();
            // No IO/await/reentry while ConfigRuntime holds its command boundary.
            self.updates
                .send_modify(|revision| *revision = revision.saturating_add(1));
        }
        drop(state);
        if let Some(tasks) = self.tasks.upgrade() {
            let tasks = tasks.lock();
            for (id, task) in tasks.active_pairs() {
                if snapshot.usage_query_revision(id) != Some(task.payload)
                    || invalidated_ids.contains(id)
                {
                    task.cancel.cancel();
                }
            }
        }
        // Non-blocking wakeup so enable/disable and identity changes are observed immediately.
        self.recovery_notify.notify_one();
    }
}

impl AccountUsageRuntime {
    pub(crate) fn new(storage: StudioStorage, config: ConfigRuntime) -> Self {
        Self::with_hooks(
            storage,
            config,
            Arc::new(unix_seconds),
            Arc::new(|account| Box::pin(query_account_usage(account))),
        )
    }

    #[cfg(test)]
    pub(crate) fn with_test_hooks(
        storage: StudioStorage,
        config: ConfigRuntime,
        clock: UsageClock,
        fetcher: UsageFetcher,
    ) -> Self {
        Self::with_hooks(storage, config, clock, fetcher)
    }

    fn with_hooks(
        storage: StudioStorage,
        config: ConfigRuntime,
        clock: UsageClock,
        fetcher: UsageFetcher,
    ) -> Self {
        Self {
            storage,
            config,
            updates: watch::channel(0u64).0,
            state: Arc::new(StateCell::new(UsageState::default())),
            tasks: Arc::new(StateCell::new(UsageTasks::default())),
            scheduler: Arc::new(StateCell::new(SchedulerSlot::default())),
            recovery_notify: Arc::new(Notify::new()),
            commit: Arc::new(AsyncStateCell::new(())),
            clock,
            fetcher,
        }
    }

    pub(super) fn now(&self) -> i64 {
        (self.clock)()
    }

    pub(crate) fn subscribe(&self) -> watch::Receiver<u64> {
        self.updates.subscribe()
    }

    pub(crate) async fn load_cache(&self) -> Result<()> {
        let config = self.config.read()?;
        let now = self.now();
        if let Some(value) = self.storage.settings_store().get(CACHE_KEY) {
            // The value is already the current payload: the Settings schema migration
            // boundary converted any historical bytes exactly once. Loading only binds
            // the retained observations to the current configuration; it never writes.
            let state = cache::load(
                &value,
                &config.config.models.accounts,
                |id| config.usage_query_revision(id),
                now,
            )?;
            *self.state.lock() = state;
        }
        self.config
            .install_settings_observer(Arc::new(UsageConfigObserver {
                state: Arc::downgrade(&self.state),
                tasks: Arc::downgrade(&self.tasks),
                recovery_notify: Arc::clone(&self.recovery_notify),
                updates: self.updates.clone(),
                clock: Arc::clone(&self.clock),
            }))?;
        self.scheduler.lock().start(self.clone());
        self.recovery_notify.notify_one();
        Ok(())
    }

    pub(crate) fn observations(&self) -> (u64, Vec<AccountUsageObservation>) {
        let state = self.state.lock();
        (state.revision, state.accounts.values().cloned().collect())
    }

    /// Read-only admission check against active (non-pending) restrictions.
    /// `account_id` is the internal Native ID without any `native:` prefix.
    pub(crate) fn quota_blocked(&self, account_id: &str, model_id: &str) -> bool {
        let Ok(id) = AccountId::new(account_id) else {
            return false;
        };
        let state = self.state.lock();
        state
            .restrictions
            .get(&id)
            .is_some_and(|records| restrictions::is_quota_blocked(records, model_id))
    }

    /// Freezes the current quota-restriction revision for `(account_id, query_revision)`
    /// at call start so a later success only clears matching pending verifications that
    /// already existed and were not updated while the call was in flight.
    pub(crate) fn quota_observation_revision(
        &self,
        account_id: &str,
        query_revision: u64,
    ) -> Option<u64> {
        let id = AccountId::new(account_id).ok()?;
        let state = self.state.lock();
        state
            .accounts
            .get(&id)
            .filter(|entry| entry.query_revision == query_revision)
            .map(|_| state.quota_seq)
    }

    /// Records a conclusive model-call quota restriction (`Some`) or a successful call
    /// that can clear matching un-updated `pending_verification` restrictions (`None`).
    /// Non-quota failures must never call this method.
    pub(crate) async fn record_model_outcome(
        &self,
        account_id: &str,
        query_revision: u64,
        observed_revision: u64,
        model_id: &str,
        restriction: Option<AccountQuotaRestriction>,
    ) -> Result<()> {
        let id = AccountId::new(account_id)?;
        if let Some(ref restriction) = restriction
            && restriction
                .model_id
                .as_deref()
                .is_some_and(|model| model.trim().is_empty())
        {
            return Err(crate::StudioError::invalid_argument(
                "quota restriction model_id must not be blank",
            )
            .into());
        }
        if restriction.is_none() {
            let has_pending = {
                let state = self.state.lock();
                state
                    .accounts
                    .get(&id)
                    .is_some_and(|entry| entry.query_revision == query_revision)
                    && state.restrictions.get(&id).is_some_and(|records| {
                        restrictions::has_clearable_pending(records, observed_revision, model_id)
                    })
            };
            if !has_pending {
                return Ok(());
            }
        }

        let _commit = self.commit.lock().await;
        let now = self.now();
        let mut changed = false;
        let accepted = self
            .config
            .if_usage_query_current(&id, query_revision, || {
                let mut state = self.state.lock();
                changed = self.mutate_account_restrictions(
                    &mut state,
                    &id,
                    |entry, records, quota_seq| {
                        if entry.query_revision != query_revision {
                            return false;
                        }
                        let updated = match restriction {
                            Some(next) => {
                                let seq = next_quota_seq(quota_seq);
                                restrictions::apply_model_outcome_restriction(
                                    records, next, now, seq,
                                );
                                true
                            }
                            None => restrictions::clear_matching_pending(
                                records,
                                observed_revision,
                                model_id,
                            ),
                        };
                        if updated {
                            entry.revision = entry.revision.saturating_add(1);
                        }
                        updated
                    },
                );
            })?;
        if !accepted || !changed {
            return Ok(());
        }
        self.persist_state().await?;
        self.recovery_notify.notify_one();
        Ok(())
    }

    /// Caller cancellation stops waiting, never the registered network/commit owner.
    pub(crate) async fn check(&self, account_id: &str) -> Result<()> {
        let id = AccountId::new(account_id)?;
        self.check_account(&id, None, false).await
    }

    pub(super) async fn check_account(
        &self,
        id: &AccountId,
        expected_revision: Option<u64>,
        from_recovery: bool,
    ) -> Result<()> {
        let finished = {
            let tasks = self.tasks.lock();
            tasks
                .finished_ids()
                .into_iter()
                .filter_map(|key| tasks.task(key).map(|task| (key, task)))
                .collect::<Vec<_>>()
        };
        for (key, task) in finished {
            let outcome = wait_usage(&task).await;
            let mut tasks = self.tasks.lock();
            if tasks.remove(key) && outcome.is_err() {
                tracing::warn!(
                    "a completed usage operation failed; its typed failure remains observable"
                );
            }
        }
        // Config -> task registry is the lock order also used by the commit observer.
        let config = self.config.read()?;
        let revision = config
            .usage_query_revision(id)
            .ok_or_else(|| crate::StudioError::invalid_argument("Account does not exist"))?;
        if expected_revision.is_some_and(|expected| expected != revision) {
            return Ok(());
        }
        let account = config
            .config
            .models
            .accounts
            .get(id)
            .cloned()
            .ok_or_else(|| anyhow!("account configuration is missing"))?;
        if from_recovery && (!account.enabled || !supports_account_usage(&account)) {
            return Ok(());
        }
        let task = {
            // The commit observer and admission share this short state boundary. An older caller
            // arriving after a newer generation must not cancel/overwrite that generation's slot.
            let state = self.state.lock();
            if state.accounts.get(id).map(|entry| entry.query_revision) != Some(revision) {
                return Ok(());
            }
            let mut tasks = self.tasks.lock();
            if tasks.is_closing() {
                return Err(stopped());
            }
            if let Some(task) = tasks
                .get(id)
                .filter(|task| task.payload == revision && !task.task.is_finished())
            {
                Arc::clone(&task.task)
            } else {
                if let Some(old) = tasks.get(id) {
                    old.cancel.cancel();
                }
                let key = tasks
                    .allocate_id()
                    .ok_or_else(|| anyhow!("usage operation identity exhausted"))?;
                let cancel = CancellationToken::new();
                let worker_cancel = cancel.clone();
                let runtime = self.clone();
                let target = id.clone();
                let operation_id = format!("account-usage-{id}-{revision}-{key}");
                let worker_operation_id = operation_id.clone();
                let join = tokio::spawn(async move {
                    let result = std::panic::AssertUnwindSafe(runtime.run_check(
                        target.clone(),
                        revision,
                        account,
                        operation_id,
                        worker_cancel,
                    ))
                    .catch_unwind()
                    .await;
                    let result = match result {
                        Ok(result) => result,
                        Err(_) => Err(anyhow!("account usage worker panicked")),
                    };
                    if result.is_err() {
                        runtime.fail_query(&target, revision, &worker_operation_id);
                    }
                    result
                });
                tasks.retain(key, id.clone(), revision, cancel, join)
            }
        };
        wait_usage(&task).await
    }

    async fn run_check(
        &self,
        id: AccountId,
        revision: u64,
        account: AccountConfig,
        operation_id: String,
        cancel: CancellationToken,
    ) -> Result<()> {
        let mut query_start_seq = 0u64;
        let mut query_order = 0u64;
        let accepted = self.config.if_usage_query_current(&id, revision, || {
            let mut state = self.state.lock();
            let UsageState {
                accounts,
                query_order: next_order,
                quota_seq,
                ..
            } = &mut *state;
            if let Some(entry) = accounts.get_mut(&id) {
                if entry.query_revision != revision {
                    return;
                }
                *next_order = next_order.saturating_add(1);
                query_order = *next_order;
                query_start_seq = *quota_seq;
                entry.phase = AccountUsagePhase::Querying;
                entry.operation_id = Some(operation_id.clone());
                entry.failure = None;
                entry.revision = entry.revision.saturating_add(1);
                self.publish_locked(&mut state);
            }
        })?;
        if !accepted || query_order == 0 {
            return Ok(());
        }
        let observed = tokio::select! {
            biased;
            _ = cancel.cancelled() => None,
            outcome = (self.fetcher)(account) => Some(outcome),
        };
        let _commit = self.commit.lock().await;
        let closing = self.tasks.lock().is_closing();
        let now = self.now();
        let mut committed = false;
        let accepted = self.config.if_usage_query_current(&id, revision, || {
            let mut state = self.state.lock();
            if state
                .accounts
                .get(&id)
                .is_none_or(|entry| entry.query_revision != revision)
            {
                return;
            }
            let last_order = state
                .last_committed_query_order
                .get(&id)
                .copied()
                .unwrap_or(0);
            if query_order < last_order {
                return;
            }
            let same_operation = state
                .accounts
                .get(&id)
                .and_then(|entry| entry.operation_id.as_deref())
                == Some(operation_id.as_str());
            if !same_operation {
                return;
            }
            state
                .last_committed_query_order
                .insert(id.clone(), query_order);
            committed =
                self.mutate_account_restrictions(&mut state, &id, |entry, records, quota_seq| {
                    complete_observation(
                        entry,
                        records,
                        observed,
                        query_start_seq,
                        now,
                        closing,
                        || next_quota_seq(quota_seq),
                    );
                    true
                });
        })?;
        if !accepted || !committed {
            return Ok(());
        }
        // Worker is never aborted while this durable operation is in flight.
        self.persist_state().await?;
        self.recovery_notify.notify_one();
        Ok(())
    }

    pub(super) async fn apply_non_queryable_deadlines(
        &self,
        candidates: &[(AccountId, u64)],
        cancel: &CancellationToken,
    ) -> Result<bool> {
        let _commit = self.commit.lock().await;
        if cancel.is_cancelled() {
            return Ok(false);
        }
        let config = self.config.read()?;
        let now = self.now();
        let mut any_changed = false;
        for (id, revision) in candidates {
            if cancel.is_cancelled() {
                break;
            }
            let Some(account) = config.config.models.accounts.get(id) else {
                continue;
            };
            if !account.enabled || config.usage_query_revision(id) != Some(*revision) {
                continue;
            }
            self.config.if_usage_query_current(id, *revision, || {
                let mut state = self.state.lock();
                any_changed |= self.mutate_account_restrictions(
                    &mut state,
                    id,
                    |entry, records, quota_seq| {
                        if entry.query_revision != *revision {
                            return false;
                        }
                        let changed = restrictions::ensure_unverifiable_deadlines(
                            records,
                            now,
                            |record| {
                                !query_can_verify_restriction(
                                    account,
                                    record.model_id.as_deref(),
                                    record.reason,
                                )
                            },
                            || next_quota_seq(quota_seq),
                        );
                        if changed {
                            entry.revision = entry.revision.saturating_add(1);
                        }
                        changed
                    },
                );
            })?;
        }
        drop(config);
        if !any_changed || cancel.is_cancelled() {
            return Ok(any_changed);
        }
        self.persist_state().await?;
        Ok(true)
    }

    fn mutate_account_restrictions(
        &self,
        state: &mut UsageState,
        id: &AccountId,
        edit: impl FnOnce(&mut AccountUsageObservation, &mut Vec<RestrictionRecord>, &mut u64) -> bool,
    ) -> bool {
        let mut quota_seq = state.quota_seq;
        let mut records = state.restrictions.remove(id).unwrap_or_default();
        let changed = if let Some(entry) = state.accounts.get_mut(id) {
            let changed = edit(entry, &mut records, &mut quota_seq);
            if changed {
                restrictions::sync_observation(entry, &mut records);
            }
            changed
        } else {
            false
        };
        state.quota_seq = quota_seq;
        if !records.is_empty() {
            state.restrictions.insert(id.clone(), records);
        }
        if changed {
            self.publish_locked(state);
        }
        changed
    }

    async fn persist_state(&self) -> Result<()> {
        let encoded = cache::encode(&self.state.lock())?;
        self.storage.settings_store().put(CACHE_KEY, &encoded).await
    }

    fn publish_locked(&self, state: &mut UsageState) {
        state.revision = state.revision.saturating_add(1);
        state.updated_at = self.now();
        self.updates
            .send_modify(|revision| *revision = revision.saturating_add(1));
    }

    fn fail_query(&self, id: &AccountId, revision: u64, operation_id: &str) {
        let result = self.config.if_usage_query_current(id, revision, || {
            let mut state = self.state.lock();
            if let Some(entry) = state.accounts.get_mut(id) {
                if entry.query_revision != revision
                    || entry.operation_id.as_deref() != Some(operation_id)
                {
                    return;
                }
                entry.phase = AccountUsagePhase::Failed;
                entry.failure = Some(AccountUsageFailure {
                    code: AccountUsageFailureCode::TaskFailed,
                    retryable: true,
                });
                entry.revision = entry.revision.saturating_add(1);
                self.publish_locked(&mut state);
            }
        });
        if result.is_err() {
            tracing::error!("could not publish usage worker failure after owner shutdown");
        }
        self.recovery_notify.notify_one();
    }

    pub(crate) fn request_close(&self) {
        let _ = self.tasks.lock().begin_close();
        let _ = self.scheduler.lock().begin_close();
        self.recovery_notify.notify_waiters();
    }

    pub(crate) async fn close(&self) -> Result<()> {
        let retained = {
            let mut tasks = self.tasks.lock();
            tasks.begin_close()
        };
        let scheduler_task = self.scheduler.lock().begin_close();
        self.recovery_notify.notify_waiters();
        let mut failure = None;
        if let Some(task) = scheduler_task
            && let Err(error) = task.join().await
        {
            failure.get_or_insert_with(|| anyhow!("account usage scheduler failed: {error}"));
        }
        for task in retained {
            if let Err(error) = wait_usage(&task).await {
                failure.get_or_insert(error);
            }
        }
        if let Some(error) = failure {
            return Err(error);
        }
        let mut tasks = self.tasks.lock();
        tasks.clear();
        self.scheduler.lock().clear();
        Ok(())
    }
}

fn complete_observation(
    entry: &mut AccountUsageObservation,
    records: &mut Vec<RestrictionRecord>,
    result: Option<AccountUsageQueryOutcome>,
    query_start_seq: u64,
    now: i64,
    closing: bool,
    next_seq: impl FnMut() -> u64,
) {
    entry.checked_at = Some(now);
    entry.revision = entry.revision.saturating_add(1);
    entry.failure = None;
    entry.phase = match result {
        Some(AccountUsageQueryOutcome::Ready {
            checked_at,
            value,
            quota_evidence,
        }) => {
            entry.last_good = Some(AccountUsageSuccess { checked_at, value });
            let _ = restrictions::apply_query_evidence(
                records,
                &quota_evidence,
                query_start_seq,
                now,
                true,
                next_seq,
            );
            AccountUsagePhase::Succeeded
        }
        Some(AccountUsageQueryOutcome::Unsupported) => {
            entry.last_good = None;
            AccountUsagePhase::Unsupported
        }
        Some(AccountUsageQueryOutcome::MissingCredential) => {
            if !closing {
                restrictions::advance_due_backoff(records, now);
            }
            AccountUsagePhase::MissingCredential
        }
        Some(AccountUsageQueryOutcome::Failed(failure)) => {
            if !closing {
                restrictions::advance_due_backoff(records, now);
            }
            entry.failure = Some(failure);
            AccountUsagePhase::Failed
        }
        Some(AccountUsageQueryOutcome::FailedWithEvidence {
            failure,
            quota_evidence,
        }) => {
            if !closing {
                let _ = restrictions::apply_query_evidence(
                    records,
                    &quota_evidence,
                    query_start_seq,
                    now,
                    false,
                    next_seq,
                );
            }
            entry.failure = Some(failure);
            AccountUsagePhase::Failed
        }
        None => {
            if !closing {
                restrictions::advance_due_backoff(records, now);
            }
            entry.failure = Some(AccountUsageFailure {
                code: AccountUsageFailureCode::Cancelled,
                retryable: true,
            });
            AccountUsagePhase::Failed
        }
    };
}

fn next_quota_seq(quota_seq: &mut u64) -> u64 {
    *quota_seq = quota_seq.saturating_add(1);
    *quota_seq
}

fn unchecked(id: &AccountId, revision: u64) -> AccountUsageObservation {
    AccountUsageObservation {
        account_id: id.to_string(),
        query_revision: revision,
        revision: 0,
        phase: AccountUsagePhase::Unchecked,
        operation_id: None,
        checked_at: None,
        failure: None,
        last_good: None,
        quota_restrictions: Vec::new(),
    }
}

fn stopped() -> anyhow::Error {
    crate::StudioError::new(
        crate::StudioErrorCode::RuntimeStopped,
        "Account usage owner is closing",
        false,
    )
    .into()
}

#[cfg(test)]
mod tests;
