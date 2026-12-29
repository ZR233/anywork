//! Product authorization and durable recovery for the shared transfer author.
mod directories;
mod paths;
mod quota;
mod records;
#[cfg(windows)]
mod windows;

use std::{
    collections::HashMap,
    sync::{Arc, Mutex, OnceLock, Weak},
};

use any_agent::thread::ThreadError;
use anyhow::{Context, Result, ensure};
use pl_remote_helper::{Executor, fs::transfer::TransferState};
use pl_tool::{invocation::WorkspaceInvocation, remote::SshManager, workspace::ToolWorkspace};
use pl_tool_transfer::{
    BoundTransfer, Error as TransferError, ResolvedTransfer, Source, SourceCheckpoint, Start,
    TransferPort, TransferProgress,
};
use tokio::sync::{Semaphore, watch};
use tokio_util::{sync::CancellationToken, task::TaskTracker};

use super::{
    StudioStore,
    worktree::worktree_lease::{WorkspaceEndpoint, WorkspaceIdentity},
};
use records::{Binding, Ledger, Record};

/// Selected by the original Native or ACP workspace owner, never by caller arguments.
#[derive(Clone)]
pub(in crate::studio) struct TransferBinding {
    pub store: StudioStore,
    pub thread_id: String,
    pub workspace: ToolWorkspace,
    pub identity: WorkspaceIdentity,
    pub host: Executor,
    pub shutdown: CancellationToken,
    pub remote: Remote,
}

#[derive(Clone)]
pub(in crate::studio) enum Remote {
    Ssh {
        manager: Arc<SshManager>,
        alias: String,
    },
    #[cfg(all(test, target_os = "linux"))]
    Test {
        executor: Arc<tokio::sync::RwLock<Executor>>,
        host_root: std::path::PathBuf,
        drop_checkpoint_ack: Option<Arc<std::sync::atomic::AtomicBool>>,
        cancel_after_bind: Option<Arc<std::sync::atomic::AtomicBool>>,
    },
}

/// Per-(runtime root, remote endpoint) concurrency limiter so saturating transfers on one
/// server or runtime instance never starves unrelated servers or runtime instances.
fn transfer_semaphore(root: &std::path::Path, endpoint: &WorkspaceEndpoint) -> Arc<Semaphore> {
    const PERMITS_PER_ENDPOINT: usize = 4;
    type Pool = Mutex<HashMap<(std::path::PathBuf, String), Weak<Semaphore>>>;
    static POOLS: OnceLock<Pool> = OnceLock::new();
    let pool = POOLS.get_or_init(|| Mutex::new(HashMap::new()));
    let mut map = pool
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let key = (root.to_path_buf(), format!("{endpoint:?}"));
    if let Some(existing) = map.get(&key).and_then(Weak::upgrade) {
        return existing;
    }
    map.retain(|_, weak| weak.strong_count() > 0);
    let created = Arc::new(Semaphore::new(PERMITS_PER_ENDPOINT));
    map.insert(key, Arc::downgrade(&created));
    created
}

impl TransferBinding {
    async fn executor(&self) -> Result<Executor> {
        let executor = match &self.remote {
            Remote::Ssh { manager, alias } => {
                let current = manager
                    .list_servers()
                    .await
                    .into_iter()
                    .find(|server| server.profile.alias == *alias)
                    .context("transfer SSH profile is unavailable")?;
                ensure!(
                    WorkspaceEndpoint::from_profile(Some(&current.profile))
                        == self.identity.endpoint,
                    "transfer SSH endpoint has changed"
                );
                let binding = manager
                    .open_workspace_binding(alias, self.identity.root.clone())
                    .await?;
                ensure!(
                    self.identity.matches_root(binding.files().canonical_path())
                        && WorkspaceEndpoint::from_profile(Some(&binding.profile))
                            == self.identity.endpoint,
                    "transfer workspace binding has changed"
                );
                binding.execution.executor().clone()
            }
            #[cfg(all(test, target_os = "linux"))]
            Remote::Test { executor, .. } => executor.read().await.clone(),
        };
        ensure!(
            !executor.is_local() && !executor.is_closed() && !self.host.is_closed(),
            "transfer requires independent active Host and Workspace executors"
        );
        Ok(executor)
    }

    pub(in crate::studio) async fn execute(
        &self,
        args: pl_tool_transfer::TransferArgs,
        invocation: WorkspaceInvocation,
    ) -> Result<pl_tool_transfer::TransferOutcome, any_agent::tool::opaque::ToolError> {
        use any_agent::{
            model::ToolProgressUpdate,
            tool::{ToolOutput, opaque::ToolError},
        };
        use pl_agent_tool::typed::TypedTool;
        if invocation.owner_id != self.thread_id {
            return Err(ToolError::new(ThreadError::TaskAccessDenied));
        }
        let semaphore = transfer_semaphore(
            self.store.product().paths().data_dir(),
            &self.identity.endpoint,
        );
        let _permit = tokio::select! {
            biased;
            _ = self.shutdown.cancelled() => return Err(ToolError::new(ThreadError::Cancelled)),
            _ = invocation.cancellation.cancelled() => return Err(ToolError::new(ThreadError::Cancelled)),
            permit = semaphore.acquire_owned() => permit.expect("transfer semaphore remains open"),
        };
        let (progress, mut observer) = watch::channel(None);
        let port = Arc::new(Port {
            binding: self.clone(),
            invocation,
            progress,
            state: Mutex::new(State::default()),
            storage: TaskTracker::new(),
        });
        let author = pl_tool_transfer::TransferFileTool::new(port.clone());
        let report = async |progress: TransferProgress| {
            if let Some(tasks) = &port.invocation.tasks {
                let progress = serde_json::to_string(&ProgressView::from(progress))
                    .expect("fixed transfer progress fields");
                let update = ToolProgressUpdate::replace(PROGRESS_PART, progress);
                if let Err(error) = tasks.report_output(update).await {
                    tracing::debug!(%error, "transfer progress observer stopped");
                }
            }
        };
        let cancellation = CancellationToken::new();
        let result = {
            let mut execute = std::pin::pin!(author.execute(args, cancellation.clone()));
            let mut observed_cancellation = false;
            loop {
                tokio::select! {
                    biased;
                    _ = port.invocation.cancellation.cancelled(), if !observed_cancellation => {
                        observed_cancellation = true;
                        if !self.shutdown.is_cancelled() {
                            // User cancellation goes through the author's abort/publication
                            // arbitration. Owner close instead drains to its next port check.
                            cancellation.cancel();
                        }
                    }
                    result = &mut execute => break result,
                    Ok(()) = observer.changed() => {
                        let update = observer.borrow_and_update().clone();
                        if let Some(update) = update {
                            report(update).await;
                        }
                    }
                }
            }
        };
        if let Some(token) = port.staging_token()
            && let Err(error) = port
                .update_staging(
                    token,
                    None,
                    result.is_ok(),
                    matches!(result, Err(TransferError::Cancelled)),
                )
                .await
        {
            // The staged bytes remain conservatively reserved. Preserve the original
            // result, especially an authoritative publication won against cancellation.
            tracing::warn!(%error, "transfer staging settlement will be retried at expiry");
        }
        port.storage.close();
        port.storage.wait().await;
        if observer.has_changed().unwrap_or_default() {
            let update = observer.borrow_and_update().clone();
            if let Some(update) = update {
                report(update).await;
            }
        }
        let cancelled = |resume_id: Option<String>| {
            let error = ToolError::new(ThreadError::Cancelled);
            match resume_id {
                Some(id) => error.with_output(ToolOutput::json(
                    serde_json::json!({"transfer_id": id, "status": "resumable"}),
                )),
                None => error,
            }
        };
        match result {
            Ok(result) => Ok(result),
            Err(TransferError::Cancelled) => Err(cancelled(None)),
            Err(TransferError::ResumeCancelled { transfer_id }) => {
                Err(cancelled(Some(transfer_id)))
            }
            Err(TransferError::Host(error)) if error.is::<OwnerClosing>() => {
                let id = port
                    .state
                    .lock()
                    .expect("transfer state")
                    .transfer_id
                    .clone();
                Err(cancelled(id))
            }
            Err(error) => {
                let task = port
                    .state
                    .lock()
                    .expect("transfer state")
                    .transfer_id
                    .clone();
                match task {
                    Some(id) => Err(ToolError::new(InterruptedTransfer { id, error })),
                    None => Err(ToolError::new(error)),
                }
            }
        }
    }
}

pub(in crate::studio) const PROGRESS_PART: &str = "transfer";

#[derive(Clone, serde::Serialize, serde::Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
pub(in crate::studio) struct ProgressView {
    transfer_id: String,
    bytes_received: String,
    durable_bytes: String,
    total_bytes: String,
}

impl From<TransferProgress> for ProgressView {
    fn from(value: TransferProgress) -> Self {
        Self {
            transfer_id: value.transfer_id,
            bytes_received: value.bytes_received.to_string(),
            durable_bytes: value.durable_bytes.to_string(),
            total_bytes: value.total_bytes.to_string(),
        }
    }
}

#[derive(Debug, thiserror::Error)]
#[error("transfer {id}: {error}")]
struct InterruptedTransfer {
    id: String,
    #[source]
    error: pl_tool_transfer::Error,
}

#[derive(Debug, thiserror::Error)]
#[error("transfer owner is closing")]
struct OwnerClosing;

#[derive(Default)]
struct State {
    transfer_id: Option<String>,
    source: Option<Source>,
    record: Option<Arc<Record>>,
    durable_offset: u64,
    staging: Option<quota::Lease>,
}

pub(in crate::studio) struct Port {
    binding: TransferBinding,
    invocation: WorkspaceInvocation,
    progress: watch::Sender<Option<TransferProgress>>,
    state: Mutex<State>,
    storage: TaskTracker,
}

fn host_error(error: anyhow::Error) -> pl_tool_transfer::Error {
    match error.downcast::<OwnerClosing>() {
        Ok(closing) => pl_tool_transfer::Error::Host(Box::new(closing)),
        Err(error) => pl_tool_transfer::Error::Host(error.into_boxed_dyn_error()),
    }
}

impl Port {
    fn ensure_owner_open(&self) -> Result<()> {
        if self.binding.shutdown.is_cancelled() {
            return Err(OwnerClosing.into());
        }
        Ok(())
    }
    fn staging_token(&self) -> Option<uuid::Uuid> {
        self.state
            .lock()
            .expect("transfer state")
            .staging
            .as_ref()
            .map(quota::Lease::token)
    }
    fn session_id(&self) -> Result<String> {
        let catalog = self.binding.store.product().catalog();
        let agent = catalog
            .agent_by_thread(&self.binding.thread_id)
            .context("unknown transfer Thread")?;
        let session = catalog
            .get_session(&agent.session_id)
            .context("unknown transfer session")?;
        ensure!(
            !agent.explicitly_closed && !session.archived,
            "transfer owner is closed"
        );
        let workspace = self
            .binding
            .store
            .product()
            .workspaces()
            .get(&session.workspace_id)
            .context("transfer workspace is unavailable")?;
        match &self.binding.remote {
            Remote::Ssh { alias, .. } => {
                ensure!(
                    workspace.ssh_alias.as_ref() == Some(alias)
                        && self.binding.workspace.workspace().project_root()
                            == std::path::Path::new(&workspace.path),
                    "transfer workspace route changed"
                );
            }
            #[cfg(all(test, target_os = "linux"))]
            Remote::Test { .. } => (),
        }
        Ok(agent.session_id)
    }

    async fn authority(
        &self,
        source: &Source,
    ) -> Result<Option<crate::HostAttachmentAuthorization>> {
        let session_id = self.session_id()?;
        if let Source::AttachedSource { authorization_id } = source {
            return Ok(Some(
                self.binding
                    .store
                    .validate_host_attachment_authorization(
                        &session_id,
                        &self.binding.thread_id,
                        authorization_id,
                    )
                    .await?,
            ));
        }
        Ok(None)
    }

    async fn ledger(&self) -> Result<Ledger> {
        let session_id = self.session_id()?;
        let root = self
            .binding
            .store
            .session_transfer_staging_dir(&self.binding.thread_id)?;
        let anchor = self.binding.store.product().paths().home().to_owned();
        let root = self
            .storage
            .spawn_blocking(move || {
                directories::prepare_host(&anchor, &root, directories::Mode::Private)
            })
            .await??;
        Ok(Ledger {
            root,
            session_id,
            thread_id: self.binding.thread_id.clone(),
        })
    }

    fn source(&self) -> Source {
        self.state
            .lock()
            .expect("transfer state")
            .source
            .clone()
            .expect("resolved source")
    }

    fn record(&self, id: &str) -> Result<Arc<Record>> {
        let state = self.state.lock().expect("transfer state");
        ensure!(
            state.transfer_id.as_deref() == Some(id),
            "transfer ID does not belong to this call"
        );
        state.record.clone().context("transfer record is not bound")
    }

    async fn bind_record(&self, transfer: BoundTransfer) -> Result<()> {
        let id = transfer.target.locator.transfer_id.clone();
        let token = self
            .staging_token()
            .context("transfer has no staging allocation")?;
        if let Err(error) = self
            .update_staging(
                token,
                Some(&id),
                transfer.target.state == TransferState::Published,
                false,
            )
            .await
        {
            if transfer.target.state != TransferState::Published {
                return Err(error);
            }
            tracing::warn!(%error, "published transfer staging reservation will be reconciled at expiry");
        }
        if let Ok(record) = self.record(&id) {
            let target = transfer.target.clone();
            self.storage
                .spawn_blocking(move || {
                    let mut binding = record.load()?;
                    binding.update_target(target)?;
                    record.save(&binding)
                })
                .await??;
            // Only now does a resume have the helper's authoritative offset.
            return quota::check_target_space(&transfer).await;
        }
        let ledger = self.ledger().await?;
        let binding = Binding {
            source: self.source(),
            source_path: transfer.endpoints.source.path.as_str().into(),
            workspace: self.binding.identity.clone(),
            host_root: paths::utf8(&self.host_root()?)?.into(),
            destination_domain: transfer.endpoints.destination.domain,
            target: transfer.target,
            checkpoints: Vec::new(),
        };
        let (id, record) = self
            .storage
            .spawn_blocking(move || {
                let record = ledger.open(&id, true)?;
                record.save(&binding)?;
                Ok::<_, anyhow::Error>((id, record))
            })
            .await??;
        let mut state = self.state.lock().expect("transfer state");
        state.transfer_id = Some(id);
        state.record = Some(Arc::new(record));
        Ok(())
    }

    async fn check_transfer(&self, transfer: &BoundTransfer) -> Result<()> {
        // The author performs this check after the preceding helper operation
        // settles and before starting another write or commit.
        self.ensure_owner_open()?;
        let endpoints = &transfer.endpoints;
        let target = &transfer.target;
        let source = self.source();
        if let Some(tasks) = &self.invocation.tasks {
            tasks.validate_execution().await.map_err(|error| {
                match error.source.downcast::<ThreadError>() {
                    Ok(error) => (*error).into(),
                    Err(source) => anyhow::Error::from_boxed(source),
                }
            })?;
        }
        let authority = self.authority(&source).await?;
        if let Some(authority) = authority {
            let path = endpoints
                .source
                .executor
                .path(paths::utf8(&authority.path)?)?;
            ensure!(
                endpoints.source.path == path
                    && authority.matches_transfer_version(&target.source_version),
                "Host attachment handle no longer matches its authorization"
            );
        } else {
            self.check_session_path(
                endpoints.source.domain,
                &endpoints.source.executor,
                &endpoints.source.path,
                false,
            )
            .await?;
        }
        let destination = endpoints
            .destination
            .path
            .as_ref()
            .context("destination was not resolved")?;
        self.check_session_path(
            endpoints.destination.domain,
            &endpoints.destination.executor,
            destination,
            true,
        )
        .await?;
        ensure!(
            destination.as_str() == target.destination
                && endpoints.destination.staging_root.as_str() == target.locator.staging_root,
            "helper returned paths outside the transfer binding"
        );
        if target.state != TransferState::Published {
            paths::reject_file_alias(
                &endpoints.destination.executor,
                destination,
                &target.source_version,
            )
            .await?;
        }
        if target.locator.transfer_id.is_empty() {
            self.prepare_target(transfer).await?;
            quota::check_target_space(transfer).await?;
        }
        if self.staging_token().is_none() {
            let lease = self.admit_staging(transfer).await?;
            self.state.lock().expect("transfer state").staging = Some(lease);
        }
        self.state.lock().expect("transfer state").durable_offset = target.durable_offset;
        self.ensure_owner_open()?;
        Ok(())
    }
}

impl TransferPort for Port {
    async fn resolve_start(&self, request: Start) -> pl_tool_transfer::Result<ResolvedTransfer> {
        let endpoints = self
            .resolve(&request.source, request.destination, None)
            .await
            .map_err(host_error)?;
        self.state.lock().expect("transfer state").source = Some(request.source);
        Ok(endpoints)
    }

    async fn resolve_resume(&self, id: &str) -> pl_tool_transfer::Result<BoundTransfer> {
        async {
            let ledger = self.ledger().await?;
            let id = id.to_owned();
            let (id, record, saved) = self
                .storage
                .spawn_blocking(move || {
                    let record = ledger.open(&id, false)?;
                    let saved = record.load()?;
                    Ok::<_, anyhow::Error>((id, record, saved))
                })
                .await??;
            ensure!(
                saved.workspace == self.binding.identity
                    && saved.host_root == paths::utf8(&self.host_root()?)?,
                "transfer endpoints have changed"
            );
            let destination = pl_tool_transfer::Destination {
                domain: saved.destination_domain,
                path: Some(saved.target.destination.clone()),
            };
            let endpoints = self
                .resolve(&saved.source, destination, Some(&saved.source_path))
                .await?;
            let mut state = self.state.lock().expect("transfer state");
            state.transfer_id = Some(id);
            state.record = Some(Arc::new(record));
            state.source = Some(saved.source);
            Ok(BoundTransfer {
                endpoints,
                target: saved.target,
            })
        }
        .await
        .map_err(host_error)
    }

    async fn bind(&self, transfer: BoundTransfer) -> pl_tool_transfer::Result<()> {
        let published = transfer.target.state == TransferState::Published;
        let result = self.bind_record(transfer).await;
        #[cfg(all(test, target_os = "linux"))]
        if result.is_ok()
            && let Remote::Test {
                cancel_after_bind: Some(armed),
                ..
            } = &self.binding.remote
            && armed.swap(false, std::sync::atomic::Ordering::Relaxed)
        {
            // The author continues this poll before its outer observer can forward cancellation.
            self.invocation.cancellation.cancel();
        }
        match result {
            Err(error) if published => {
                // The helper has already returned an authoritative published receipt.
                // The original binding and helper proof still permit reconciliation.
                tracing::warn!(%error, "could not update the local published transfer binding");
                Ok(())
            }
            result => result.map_err(host_error),
        }
    }

    async fn check(&self, transfer: &BoundTransfer) -> pl_tool_transfer::Result<()> {
        self.check_transfer(transfer).await.map_err(|error| {
            if matches!(error.downcast_ref(), Some(ThreadError::Cancelled)) {
                if self.binding.shutdown.is_cancelled() {
                    return TransferError::Host(Box::new(OwnerClosing));
                }
                return TransferError::Cancelled;
            }
            host_error(error)
        })
    }

    fn resume_preparation_cancelled(&self) -> pl_tool_transfer::Result<bool> {
        let cancelled = self.invocation.cancellation.is_cancelled();
        // Owner shutdown is signalled before it cancels the owner's task tokens.
        self.ensure_owner_open().map_err(host_error)?;
        Ok(cancelled)
    }

    async fn load_source_checkpoint(
        &self,
        id: &str,
        offset: u64,
    ) -> pl_tool_transfer::Result<Option<SourceCheckpoint>> {
        let record = self.record(id).map_err(host_error)?;
        self.storage
            .spawn_blocking(move || {
                Ok(record
                    .load()?
                    .checkpoints
                    .into_iter()
                    .find(|slot| slot.offset == offset))
            })
            .await
            .map_err(|error| host_error(error.into()))?
            .map_err(host_error)
    }

    async fn save_source_checkpoint(
        &self,
        id: &str,
        checkpoint: SourceCheckpoint,
    ) -> pl_tool_transfer::Result<()> {
        let record = self.record(id).map_err(host_error)?;
        let acknowledged = self.state.lock().expect("transfer state").durable_offset;
        #[cfg(all(test, target_os = "linux"))]
        let first_checkpoint =
            checkpoint.offset == pl_remote_helper::fs::transfer::CHECKPOINT_BYTES;
        self.storage
            .spawn_blocking(move || {
                let mut binding = record.load()?;
                binding.save_checkpoint(acknowledged, checkpoint)?;
                record.save(&binding)
            })
            .await
            .map_err(|error| host_error(error.into()))?
            .map_err(host_error)?;
        #[cfg(all(test, target_os = "linux"))]
        if first_checkpoint
            && let Remote::Test {
                drop_checkpoint_ack: Some(arm),
                ..
            } = &self.binding.remote
        {
            arm.store(true, std::sync::atomic::Ordering::Release);
        }
        Ok(())
    }

    fn progress(&self, progress: TransferProgress) {
        self.progress.send_replace(Some(progress));
    }
}
