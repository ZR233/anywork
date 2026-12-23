//! Account-scoped discovery admission and durable ownership of active/retired probe tasks.

use crate::config::AccountId;
use crate::{SyncAccountModelsReply, SyncAccountModelsRequest};
use anyhow::{Context, Result, anyhow};
use pl_lifecycle::TaskCompletion;
use std::sync::Arc;
use tokio_util::sync::CancellationToken;

use super::task_registry::{RetainedTaskRegistry, business_task_result};
use crate::studio::runtime::state_cell::StateCell;

#[derive(Clone)]
pub(super) struct ModelCatalog {
    config: crate::config::ConfigRuntime,
    tasks: Arc<StateCell<Tasks>>,
}

#[derive(Default)]
struct Tasks {
    started: bool,
    probes: RetainedTaskRegistry<AccountId, CatalogPayload, Result<()>>,
    close: Option<Arc<TaskCompletion<Result<()>>>>,
}

#[derive(Clone)]
struct CatalogPayload {
    account: Option<AccountId>,
    operation_id: String,
    generation: u64,
    intent: ProbeIntent,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ProbeIntent {
    Startup,
    UserRefresh,
}

type ProbeAdmission = std::result::Result<SyncAccountModelsReply, Arc<TaskCompletion<Result<()>>>>;

fn retry_published_usage(
    subscription: &pl_model::protocol::chatgpt::ChatGptSubscription,
    status: &crate::StudioModelCatalogStatus,
    generation: u64,
    operation_id: &str,
) -> crate::Result<()> {
    if status.supported
        && status.query_generation == generation
        && status.operation_id.as_deref() == Some(operation_id)
        && status.source == crate::StudioModelCatalogSource::Online
        && status.last_success_at.is_some()
        && status.error.is_none()
        && !status.probing
        && subscription.has_published_catalog()
    {
        subscription.retry_usage()?;
    }
    Ok(())
}

async fn wait_probe(task: &TaskCompletion<Result<()>>) -> Result<()> {
    business_task_result(task.join().await).context("model catalog task failed")
}

impl super::StudioAccountsHandle<'_> {
    pub async fn sync_models(
        self,
        request: SyncAccountModelsRequest,
    ) -> Result<SyncAccountModelsReply> {
        self.runtime
            .catalog
            .models
            .sync_account_models(request, ProbeIntent::UserRefresh)
            .await
    }
}

impl ModelCatalog {
    pub(super) fn new(config: crate::config::ConfigRuntime) -> Self {
        Self {
            config,
            tasks: Arc::new(StateCell::new(Tasks::default())),
        }
    }

    pub(in crate::studio::runtime) async fn start(&self) -> Result<()> {
        {
            let mut tasks = self.tasks.lock();
            if tasks.started || tasks.probes.is_closing() {
                return Ok(());
            }
            tasks.started = true;
        }
        let snapshot = self.config.read()?;
        for (id, account) in &snapshot.config.models.accounts {
            if account.discovery_profile()?.is_some() {
                self.sync_account_models(
                    SyncAccountModelsRequest {
                        operation_id: format!("startup-model-catalog-{id}"),
                        account_id: id.to_string(),
                    },
                    ProbeIntent::Startup,
                )
                .await?;
            }
        }
        Ok(())
    }

    /// Joins the probes already admitted by startup without taking their ownership.
    /// The caller waits before publishing a Native CLI runtime; shutdown still owns cancellation.
    pub(in crate::studio::runtime) async fn wait_for_startup(&self) -> Result<()> {
        let probes: Vec<_> = self
            .tasks
            .lock()
            .probes
            .values()
            .map(|probe| Arc::clone(&probe.task))
            .collect();
        for probe in probes {
            wait_probe(&probe).await?;
        }
        Ok(())
    }

    /// Starts or joins the same account/query operation. The runtime, not this caller, owns it.
    async fn sync_account_models(
        &self,
        request: SyncAccountModelsRequest,
        intent: ProbeIntent,
    ) -> Result<SyncAccountModelsReply> {
        super::command_receipts::validate_operation_id(&request.operation_id)?;
        let id = AccountId::new(&request.account_id)?;
        // Reap terminal retired generations without ever taking responsibility out of the owner.
        let retired = {
            let tasks = self.tasks.lock();
            tasks
                .probes
                .finished_ids()
                .into_iter()
                .filter_map(|key| {
                    let payload = tasks.probes.payload(key)?.clone();
                    let task = tasks.probes.task(key)?;
                    Some((key, payload, task))
                })
                .collect::<Vec<_>>()
        };
        for (key, payload, task) in retired {
            let outcome = wait_probe(&task).await;
            let mut tasks = self.tasks.lock();
            if tasks.probes.payload(key).is_none() {
                continue;
            }
            if outcome.is_err()
                && let Some(account) = &payload.account
            {
                self.config
                    .fail_model_catalog_task(account.clone(), payload.generation)?;
            }
            tasks.probes.remove(key);
        }
        loop {
            match self.admit_probe(&id, &request, intent)? {
                Ok(reply) => return Ok(reply),
                Err(startup) => wait_probe(&startup).await?,
            }
        }
    }

    fn admit_probe(
        &self,
        id: &AccountId,
        request: &SyncAccountModelsRequest,
        intent: ProbeIntent,
    ) -> Result<ProbeAdmission> {
        let mut tasks = self.tasks.lock();
        if tasks.probes.is_closing() {
            return Err(crate::StudioError::new(
                crate::StudioErrorCode::RuntimeStopped,
                "Model catalog owner is closing",
                false,
            )
            .into());
        }
        // Re-read only after taking the same admission gate used by shutdown and replacement.
        let generation = self.config.model_catalog_generation(id)?;
        if let Some(existing) = tasks.probes.get(id) {
            if existing.generation == generation && !existing.task.is_finished() {
                if intent == ProbeIntent::UserRefresh
                    && existing.intent == ProbeIntent::Startup
                    && self
                        .config
                        .read()?
                        .config
                        .models
                        .accounts
                        .get(id)
                        .is_some_and(pl_model::config::AccountConfig::uses_chatgpt_subscription)
                {
                    // A startup result cannot authorize clearing a pause. Once it has
                    // settled, admit an actual user-owned eligibility check.
                    return Ok(Err(Arc::clone(&existing.task)));
                }
                return Ok(Ok(SyncAccountModelsReply {
                    operation_id: existing.operation_id.clone(),
                    account_id: id.to_string(),
                    query_generation: generation,
                    joined_existing: true,
                }));
            }
            existing.cancel.cancel();
        }
        let key = tasks
            .probes
            .allocate_id()
            .ok_or_else(|| anyhow!("catalog task identity exhausted"))?;
        let config = self.config.clone();
        let account = id.clone();
        let cancel = CancellationToken::new();
        let worker_cancel = cancel.clone();
        let operation_id = request.operation_id.clone();
        let failure_owner = self.config.clone();
        let failure_account = id.clone();
        let handle = tokio::spawn(async move {
            let outcome = Self::run_catalog_probe(
                config,
                account,
                generation,
                operation_id,
                intent,
                worker_cancel,
            )
            .await;
            if outcome.is_err() {
                let publication = tokio::task::spawn_blocking(move || {
                    failure_owner.fail_model_catalog_task(failure_account, generation)
                })
                .await;
                if !matches!(publication, Ok(Ok(()))) {
                    tracing::error!("could not publish model catalog task failure");
                }
            }
            outcome
        });
        tasks.probes.retain(
            key,
            id.clone(),
            CatalogPayload {
                account: Some(id.clone()),
                operation_id: request.operation_id.clone(),
                generation,
                intent,
            },
            cancel,
            handle,
        );
        Ok(Ok(SyncAccountModelsReply {
            operation_id: request.operation_id.clone(),
            account_id: id.to_string(),
            query_generation: generation,
            joined_existing: false,
        }))
    }

    async fn run_catalog_probe(
        config: crate::config::ConfigRuntime,
        account: AccountId,
        generation: u64,
        operation_id: String,
        intent: ProbeIntent,
        cancel: CancellationToken,
    ) -> Result<()> {
        let owner = config.clone();
        let probe_account = account.clone();
        let probe_operation = operation_id.clone();
        let probe = tokio::task::spawn_blocking(move || {
            owner.begin_model_catalog_probe(probe_account, generation, probe_operation)
        })
        .await??;
        let Some(probe) = probe else {
            return Ok(());
        };
        let result = tokio::select! {
            biased;
            _ = probe.cancellation.cancelled() => return Ok(()),
            _ = cancel.cancelled() => return Ok(()),
            result = probe.query.execute(probe.previous.as_ref()) => result,
        };
        let probe_cancellation = probe.cancellation.clone();
        let retry_usage = intent == ProbeIntent::UserRefresh
            && probe.query.uses_chatgpt_subscription()
            && result.is_ok();
        // This task is never aborted; the commit and eligibility decision both stay
        // in its registered join. A network response alone cannot clear a pause.
        tokio::task::spawn_blocking(move || -> Result<()> {
            config.finish_model_catalog_probe(probe, result)?;
            if retry_usage {
                config.with_consistent_snapshot(|settings, catalog| {
                    if cancel.is_cancelled() || probe_cancellation.is_cancelled() {
                        return Ok(());
                    }
                    let Some(status) = catalog.catalogs.get(&account) else {
                        return Ok(());
                    };
                    if let Some(account) = settings.config.models.accounts.get(&account)
                        && account.uses_chatgpt_subscription()
                        && !account.effective_catalog(None)?.is_empty()
                        && let Some(subscription) = account.to_endpoint()?.chatgpt_subscription()
                    {
                        retry_published_usage(subscription, status, generation, &operation_id)?;
                    }
                    Ok::<_, crate::PureError>(())
                })??;
            }
            Ok(())
        })
        .await??;
        Ok(())
    }

    /// Cancel and join probes owned by the account before revoking its credential.
    pub(super) async fn cancel_account(&self, id: &AccountId) -> Result<()> {
        let task = {
            let tasks = self.tasks.lock();
            tasks.probes.get(id).map(|probe| {
                probe.cancel.cancel();
                Arc::clone(&probe.task)
            })
        };
        if let Some(task) = task {
            wait_probe(&task).await?;
        }
        Ok(())
    }

    pub(in crate::studio::runtime) async fn stop(&self) -> Result<()> {
        let (close, probes) = {
            let mut tasks = self.tasks.lock();
            let probes = tasks.probes.begin_close();
            if tasks.close.is_none() {
                let owner = self.config.clone();
                // Register the closing commit before releasing admission; no local detached handle.
                let handle = tokio::task::spawn_blocking(move || {
                    owner.close_model_catalogs().map_err(Into::into)
                });
                tasks.close = Some(Arc::new(TaskCompletion::from_join_handle(handle)));
            }
            (tasks.close.as_ref().cloned(), probes)
        };
        let mut failure = None;
        if let Some(close) = close
            && let Err(error) = wait_probe(&close).await
        {
            failure = Some(error);
        }
        for task in probes {
            if let Err(error) = wait_probe(&task).await {
                failure.get_or_insert(error);
            }
        }
        if let Some(error) = failure {
            return Err(error);
        }
        let mut tasks = self.tasks.lock();
        tasks.probes.clear();
        Ok(())
    }
}

#[cfg(test)]
mod retry_tests {
    use super::retry_published_usage;
    use crate::{StudioModelCatalogError, StudioModelCatalogSource, StudioModelCatalogStatus};
    use pl_model::protocol::chatgpt::{ChatGptAvailability, ChatGptSubscription};

    #[test]
    fn usage_retry_requires_a_successful_publication_of_the_requested_probe() -> crate::Result<()> {
        let availability = ChatGptAvailability::default();
        availability.publish_catalog(
            "issued".into(),
            "credential".into(),
            [("gpt".into(), false)].into(),
        )?;
        let subscription =
            ChatGptSubscription::new("issued".into(), "credential".into(), availability, false);
        subscription.pause_usage(pl_model::protocol::chatgpt::SubscriptionPause::UsageLimit);
        let mut status = StudioModelCatalogStatus {
            query_generation: 3,
            operation_id: Some("user-check".into()),
            supported: true,
            source: StudioModelCatalogSource::Online,
            probing: false,
            last_success_at: Some(1),
            checked_at: Some(2),
            error: Some(StudioModelCatalogError::Timeout),
            cache_warning: None,
        };
        retry_published_usage(&subscription, &status, 3, "user-check")?;
        assert!(
            subscription.validate_model("gpt", false).is_err(),
            "old online cache does not prove the explicit recheck succeeded"
        );

        status.error = None;
        for (generation, operation) in [(4, "user-check"), (3, "different-check")] {
            retry_published_usage(&subscription, &status, generation, operation)?;
            assert!(
                subscription.validate_model("gpt", false).is_err(),
                "a different probe cannot release this pause"
            );
        }
        retry_published_usage(&subscription, &status, 3, "user-check")?;
        subscription.validate_model("gpt", false)?;
        Ok(())
    }
}
