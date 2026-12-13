//! Event-driven catalog replacement preserves the active owner and physical process leases.
use super::{
    StudioRuntime,
    background_task::{self, BackgroundTask},
    catalog_sources::{CatalogSources, ServiceRevision, changed_if_subscribed},
};
use crate::studio::model_binding::{
    ModelKey, NativeBundleOwner, NativeModelConfiguration, model_dependency_keys,
};
use any_agent::{
    context::{ContextContent, ContextRecords, ContextSource},
    thread::{AgentHost, ThreadError, ThreadLifecycle, ThreadSnapshot, task::TaskStatus},
};
use std::collections::BTreeMap;

use pl_remote_helper::ExecutorId;
use tokio::sync::watch;

#[derive(Clone)]
struct SourceSubscriptions {
    native: watch::Receiver<u64>,
    models: [Option<watch::Receiver<u64>>; 2],
    profiles: Option<watch::Receiver<u64>>,
    executor: Option<watch::Receiver<Option<ExecutorId>>>,
    retry: watch::Receiver<u64>,
    mcp_authority: Option<watch::Receiver<u64>>,
    catalog: CatalogSources,
    skills: Option<watch::Receiver<u64>>,
    bot_config: Option<watch::Receiver<u64>>,
    members: Option<watch::Receiver<()>>,
}

#[derive(Clone)]
struct SourceRevision {
    native: u64,
    models: [Option<(ModelKey, u64)>; 2],
    profiles: Option<u64>,
    executor: Option<ExecutorId>,
    retry: u64,
    mcp_authority: Option<u64>,
    catalog: ServiceRevision,
    skills: Option<u64>,
    bot_tools: Option<(u64, bool)>,
    child_tools: Option<(bool, bool)>,
}

impl SourceRevision {
    fn same_inputs(&self, previous: &Self) -> bool {
        self.native == previous.native
            && self.models == previous.models
            && self.profiles == previous.profiles
            && self.executor == previous.executor
            && self.retry == previous.retry
            && self.mcp_authority == previous.mcp_authority
            && self.catalog == previous.catalog
            && self.skills == previous.skills
            && self.child_tools == previous.child_tools
            && self.bot_tools.map(|(_, enabled)| enabled)
                == previous.bot_tools.map(|(_, enabled)| enabled)
    }
}

impl SourceSubscriptions {
    fn read_and_mark(
        &mut self,
        bot_tools: Option<(u64, bool)>,
        model_keys: &[Option<ModelKey>; 2],
    ) -> SourceRevision {
        fn mark<T: Copy>(receiver: &mut Option<watch::Receiver<T>>) -> Option<T> {
            receiver
                .as_mut()
                .map(|updates| *updates.borrow_and_update())
        }
        mark(&mut self.members);
        SourceRevision {
            native: *self.native.borrow_and_update(),
            models: std::array::from_fn(|index| {
                model_keys[index].clone().zip(mark(&mut self.models[index]))
            }),
            profiles: mark(&mut self.profiles),
            executor: mark(&mut self.executor).flatten(),
            retry: *self.retry.borrow_and_update(),
            mcp_authority: mark(&mut self.mcp_authority),
            catalog: self.catalog.read_and_mark(),
            skills: mark(&mut self.skills),
            bot_tools,
            child_tools: None,
        }
    }

    fn is_current(&self, revision: &SourceRevision) -> bool {
        fn read<T: Copy>(receiver: &Option<watch::Receiver<T>>) -> Option<T> {
            receiver.as_ref().map(|updates| *updates.borrow())
        }
        *self.native.borrow() == revision.native
            && self
                .models
                .iter()
                .zip(&revision.models)
                .all(|(updates, expected)| {
                    read(updates) == expected.as_ref().map(|(_, revision)| *revision)
                })
            && read(&self.profiles) == revision.profiles
            && read(&self.executor).flatten() == revision.executor
            && *self.retry.borrow() == revision.retry
            && read(&self.mcp_authority) == revision.mcp_authority
            && self.catalog.current() == revision.catalog
            && read(&self.skills) == revision.skills
            && read(&self.bot_config) == revision.bot_tools.map(|(revision, _)| revision)
            && self
                .members
                .as_ref()
                .is_none_or(|updates| updates.has_changed().is_ok_and(|changed| !changed))
    }

    async fn changed(&mut self) -> bool {
        let [model, handoff] = &mut self.models;
        tokio::select! {
            active = changed_if_subscribed(model) => active,
            active = changed_if_subscribed(handoff) => active,
            changed = self.native.changed() => changed.is_ok(),
            changed = self.retry.changed() => changed.is_ok(),
            active = changed_if_subscribed(&mut self.profiles) => active,
            active = changed_if_subscribed(&mut self.executor) => active,
            active = changed_if_subscribed(&mut self.mcp_authority) => active,
            active = self.catalog.changed() => active,
            active = changed_if_subscribed(&mut self.skills) => active,
            active = changed_if_subscribed(&mut self.bot_config) => active,
            active = changed_if_subscribed(&mut self.members) => active,

        }
    }
}

#[derive(Clone, Default)]
pub(super) struct ToolRefresh {
    task: background_task::BackgroundTaskSlot,
    stopping: tokio_util::sync::CancellationToken,
    #[cfg(test)]
    probe: std::sync::Arc<RefreshProbe>,
}

#[cfg(test)]
#[derive(Default)]
struct RefreshProbe {
    scans: std::sync::atomic::AtomicUsize,
    prepared: std::sync::atomic::AtomicUsize,
    prepared_pause: crate::studio::io_pause::IoPause,
    scanned: tokio::sync::Notify,
}

/// The refresh worker must not keep its own JoinHandle, the application lifecycle,
/// or the strong session table alive. Resolve resident members through a read lease.
struct RefreshWorker {
    reads: std::sync::Arc<super::SessionReadOwner>,
    factory: crate::studio::thread_factory::StudioThreadFactory,
    directory: crate::studio::StudioDirectoryState,
    ssh: std::sync::Arc<pl_tool::remote::SshManager>,
    skills: super::SkillCatalogRuntime,
    modes: crate::mode::ThreadModeManager,
    recovery: crate::studio::StudioRecoveryRegistry,
    #[cfg(feature = "bot")]
    bots: pl_studio_connectors::manager::ConnectorManager,
    #[cfg(test)]
    probe: std::sync::Arc<RefreshProbe>,
}

impl StudioRuntime {
    fn refresh_worker(&self) -> RefreshWorker {
        RefreshWorker {
            reads: self.session_commands.reads.clone(),
            factory: self.session_commands.thread_factory.clone(),
            directory: self.session_commands.directory.clone(),
            ssh: self.workspaces.ssh_manager.clone(),
            skills: self.catalog.skills.clone(),
            modes: self.catalog.thread_modes.clone(),
            recovery: self.lifecycle.recovery.clone(),
            #[cfg(feature = "bot")]
            bots: self.bots.clone(),
            #[cfg(test)]
            probe: self.tools.tool_refresh.probe.clone(),
        }
    }
    pub(super) async fn start_tool_refresh(&self) {
        let mut slot = self.tools.tool_refresh.task.lock().await;
        if self.tools.tool_refresh.stopping.is_cancelled()
            || slot.as_ref().is_some_and(|task| !task.is_finished())
        {
            return;
        }
        let stopping = self.tools.tool_refresh.stopping.clone();
        let Ok(native) = self.config_runtime.subscribe_native_tools() else {
            return;
        };
        let worker = std::sync::Arc::new(self.refresh_worker());
        *slot = Some(BackgroundTask::new(tokio::spawn(async move {
            let mut workers: BTreeMap<String, AgentHost> = BTreeMap::new();
            let mut tasks = tokio::task::JoinSet::new();
            #[cfg(test)]
            worker.probe.scanned.notify_one();
            loop {
                tokio::select! {
                    () = stopping.cancelled() => break,
                    admissions = worker.factory.next_native_tool_admissions() => {
                        for id in admissions {
                            let Some(session) = worker.reads.session_of(&id) else {
                                continue;
                            };
                            let Some(thread) = session.thread(&id) else {
                                continue;
                            };
                            if workers.get(&id).is_some_and(|owner| owner.same_instance(&thread)) {
                                continue;
                            }
                            #[cfg(test)]
                            worker.probe.scans.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                            workers.insert(id.clone(), thread.clone());
                            let worker = worker.clone();
                            let stopping = stopping.clone();
                            let native = native.clone();
                            tasks.spawn(async move {
                                worker.run_tool_refresh_worker(&id, &thread, &session, &stopping, native).await;
                                (id, thread)
                            });
                        }
                    },
                    finished = tasks.join_next(), if !tasks.is_empty() => {
                        match finished {
                            Some(Ok((id, owner))) => {
                                if workers.get(&id).is_some_and(|current| current.same_instance(&owner)) {
                                    workers.remove(&id);
                                }
                            },
                            Some(Err(error)) => tracing::error!(%error, "tool refresh worker failed"),
                            None => {},
                        }
                    },

                }
            }
            while let Some(result) = tasks.join_next().await {
                if let Err(error) = result {
                    tracing::error!(%error, "tool refresh worker failed during shutdown");
                }
            }
        })));
    }
}

impl RefreshWorker {
    async fn run_tool_refresh_worker(
        &self,
        id: &str,
        thread: &AgentHost,
        session: &crate::session::SessionRuntime,
        stopping: &tokio_util::sync::CancellationToken,
        native: watch::Receiver<u64>,
    ) {
        let Some(binding) = self.factory.binding_snapshot(id) else {
            return;
        };
        let lifetime = binding.lifetime.clone();
        let project = binding.project;
        let child = thread
            .snapshot_shared()
            .extensions
            .contains_key(crate::studio::model_route::AGENT_PROFILE_EXTENSION);
        let mut membership = (!child).then(|| {
            self.directory
                .subscribe_child_membership(session.id().as_str())
        });
        let mut membership_reads = membership.as_mut().map(|signal| signal.receiver().clone());
        let mcp_scope = match &project.ssh_alias {
            Some(ssh_alias) => crate::McpScope::Ssh {
                ssh_alias: ssh_alias.clone(),
            },
            None => crate::McpScope::Host,
        };
        let executor = match &project.ssh_alias {
            Some(alias) => Some(self.ssh.subscribe_executor(alias).await),
            None => None,
        };
        #[cfg(feature = "bot")]
        let bot_config = if child {
            None
        } else {
            Some(self.bots.subscribe_tool_scope(&project.id).await)
        };
        #[cfg(not(feature = "bot"))]
        let bot_config = None;
        let mut subscriptions = SourceSubscriptions {
            native,
            models: [None, None],
            profiles: (!child).then(|| self.reads.config.subscribe_agent_profiles()),
            executor,
            retry: lifetime.refresh_updates.subscribe(),
            mcp_authority: None,
            catalog: CatalogSources::default(),
            skills: Some(self.skills.subscribe_tool_catalog(&project.id).await),
            bot_config,
            members: membership.as_mut().map(|signal| signal.receiver().clone()),
        };
        let mut snapshots = thread.subscribe();
        let mut attempted: Option<(u64, CatalogRevision)> = None;
        let mut observed_ssh_loss = None;
        let mut lsp_bundle_revision = None;
        #[cfg(feature = "bot")]
        let mut bot_tools = None;
        #[cfg(not(feature = "bot"))]
        let bot_tools = None;
        let mut child_tools = None;
        let mut model_keys = [None, None];
        let mut model_context: Option<ModelInputs> = None;

        while !stopping.is_cancelled() && !lifetime.cancellation.is_cancelled() {
            if subscriptions.mcp_authority.is_none() {
                subscriptions.mcp_authority = self.reads.config.subscribe_mcp_authority(&mcp_scope);
            }
            if subscriptions.catalog.mcp.is_none() {
                subscriptions.catalog.mcp = self.factory.subscribe_thread_mcp_catalog(id);
            }
            let snapshot = thread.snapshot_shared();
            if lsp_bundle_revision != Some(snapshot.runtime_bundle.revision) {
                subscriptions.catalog.lsp = self
                    .factory
                    .binding_snapshot(id)
                    .and_then(|binding| binding.lsp_lease)
                    .filter(|lease| !lease.is_closed())
                    .map(|lease| lease.subscribe_tool_readiness());
                lsp_bundle_revision = Some(snapshot.runtime_bundle.revision);
            }
            #[cfg(feature = "bot")]
            if let Some(updates) = subscriptions.bot_config.as_mut() {
                let revision = *updates.borrow_and_update();
                if !bot_tools.is_some_and(|(previous, _)| previous == revision) {
                    bot_tools = Some((revision, self.bots.has_authorized_bot(&project.id).await));
                }
            }
            let context = ModelInputs::read(&snapshot);
            if model_context
                .as_ref()
                .is_none_or(|previous| !context.same_dependencies(previous))
            {
                let keys = match model_dependency_keys(&snapshot) {
                    Ok(keys) => keys,
                    Err(error) => {
                        self.publish_tool_refresh_result(id, thread, Some(&error));
                        [None, None]
                    }
                };
                for (index, key) in keys.iter().enumerate() {
                    if key != &model_keys[index] {
                        subscriptions.models[index] = key.clone().and_then(|key| {
                            self.reads
                                .config
                                .subscribe_native_model(key, index == 0)
                                .ok()
                        });
                    }
                }
                model_keys = keys;
            }
            // Advance the prefix even on a cache hit, so the next append has a direct parent.
            model_context = Some(context);
            let mut sources = subscriptions.read_and_mark(bot_tools, &model_keys);
            if let Some(updates) = membership_reads.as_mut()
                && (child_tools.is_none() || updates.has_changed().unwrap_or_default())
            {
                updates.borrow_and_update();
                child_tools = Some(session.child_tool_targets(id));
            }
            sources.child_tools = child_tools;
            if !subscriptions.is_current(&sources) {
                continue;
            }
            let cleanup_was_pending = snapshot.tool_cleanup.pending > 0;
            // Most publications only advance streaming or tool results. Avoid the session
            // lookup, candidate cleanup and installation gate for a known installed catalog.
            // Failed candidates and pending cleanup still go through the retry path.
            let installed = attempted.as_ref().is_some_and(|(base, previous)| {
                previous.installed
                    && *base == snapshot.runtime_bundle.revision
                    && previous.sources.same_inputs(&sources)
                    && previous.thread == ThreadToolRevision::read(&snapshot)
            });
            if !installed || cleanup_was_pending || snapshot.lifecycle != ThreadLifecycle::Open {
                self.refresh_thread_catalog(
                    &sources,
                    &mut attempted,
                    id,
                    thread,
                    stopping,
                    &subscriptions,
                )
                .await;
            }
            if cleanup_was_pending && thread.snapshot_shared().tool_cleanup.pending == 0 {
                continue;
            }
            let active_ssh = project
                .ssh_alias
                .as_ref()
                .and_then(|_| self.factory.binding_snapshot(id))
                .filter(|binding| {
                    !binding.workspace_unavailable && !binding.lifetime.target_invalidated()
                })
                .and_then(|binding| {
                    binding
                        .remote
                        .map(|remote| remote.execution.executor().clone())
                })
                .filter(|executor| Some(executor.id()) != observed_ssh_loss);
            tokio::select! {
                generation = async {
                    match active_ssh {
                        Some(executor) => {
                            executor.closed().await;
                            Some(executor.id())
                        }
                        None => std::future::pending().await,
                    }
                } => {
                    observed_ssh_loss = generation;
                    attempted = None;
                },
                () = stopping.cancelled() => break,
                () = lifetime.cancellation.cancelled() => break,
                active = subscriptions.changed() => if !active { break; },
                snapshot = snapshots.next_shared() => if snapshot.is_none() { break; },
            }
        }
    }

    async fn refresh_thread_catalog(
        &self,
        sources: &SourceRevision,
        attempted: &mut Option<(u64, CatalogRevision)>,
        id: &str,
        thread: &AgentHost,
        stopping: &tokio_util::sync::CancellationToken,
        latest: &SourceSubscriptions,
    ) {
        let Some(resources_scope) = self
            .reads
            .session_of(id)
            .and_then(|session| session.native_resources(thread).ok())
        else {
            return;
        };
        let Ok((gate, cancellation)) = self.factory.tool_operation(id) else {
            return;
        };
        let _installation = tokio::select! {
            biased;
            () = stopping.cancelled() => return,
            () = cancellation.cancelled() => return,
            guard = gate.lock_owned() => guard,
        };
        let cleanup = tokio::time::timeout(
            std::time::Duration::from_secs(5),
            resources_scope.candidates.retry(Some(thread)),
        )
        .await;
        if !matches!(cleanup, Ok(Ok(()))) {
            tracing::warn!(thread_id = %id, error = ?cleanup, "candidate cleanup remains pending");
            return;
        }
        let snapshot = thread.snapshot_shared();
        if snapshot.tool_cleanup.pending > 0
            && self
                .factory
                .binding_snapshot(id)
                .is_none_or(|binding| binding.authorization.is_active())
        {
            return;
        }
        if snapshot.lifecycle != ThreadLifecycle::Open {
            return;
        }
        if !latest.is_current(sources) {
            return;
        }
        let base_revision = snapshot.runtime_bundle.revision;
        let thread_revision = ThreadToolRevision::read(&snapshot);
        if attempted.as_ref().is_some_and(|(base, previous)| {
            *base == base_revision
                && previous.sources.same_inputs(sources)
                && previous.thread == thread_revision
        }) {
            return;
        }
        // The candidate and its source revision describe the same observed authorization.
        // Reading live bot configuration again could assemble a newer grant under this revision.
        let bot_tools_enabled = sources.bot_tools.is_some_and(|(_, enabled)| enabled);
        #[cfg(test)]
        self.probe
            .prepared
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        tracing::debug!(target: "thread_preparation", thread_id = %id, stage = "catalog_refresh", "starting");
        let attempt = cancellation.child_token();
        let result = {
            let desired = sources.clone();
            let latest_revision = latest.clone();
            let preparation = async {
                let session = self.reads.require_session(id)?;
                let configuration = NativeModelConfiguration::resolve(
                    &self.reads.config,
                    &snapshot,
                    self.reads.store.location_resolver(id),
                    &self.modes,
                    self.factory.instructions().clone(),
                )?;
                let attempt_id = uuid::Uuid::new_v4();
                let identity = format!("{}:{attempt_id}", configuration.desired()).into();
                configuration
                    .prepare_bundle(
                        NativeBundleOwner {
                            id,
                            session: &session,
                            factory: &self.factory,
                            config: &self.reads.config,
                            thread,
                            snapshot: &snapshot,
                            bot_tools_enabled: Some(bot_tools_enabled),
                        },
                        attempt.clone(),
                        identity,
                        move || latest_revision.is_current(&desired),
                    )
                    .await
            };
            tokio::pin!(preparation);
            let mut changes = latest.clone();
            tokio::select! {
                result = &mut preparation => result,
                _ = changes.changed() => {
                    attempt.cancel();
                    preparation.await
                },
                () = stopping.cancelled() => {
                    attempt.cancel();
                    preparation.await
                },
            }
        };
        #[cfg(test)]
        if result.is_ok() {
            self.probe.prepared_pause.reach(id).await;
        }
        // The installed leases remain available while Core defers the swap.
        let transfer = match result {
            Ok(candidate) => {
                resources_scope
                    .candidates
                    .stage_runtime_bundle(thread.clone(), candidate)
                    .await
            }
            Err(error) => Err(error),
        };
        drop(_installation);
        let result = match transfer {
            Ok(receipt) => {
                let mut changed = latest.clone();
                tokio::select! {
                    biased;
                    () = stopping.cancelled() => return,
                    () = cancellation.cancelled() => return,
                    _ = changed.changed() => return,
                    result = receipt.installed() => result
                        .map(|installed| installed.runtime_bundle.revision)
                        .map_err(anyhow::Error::new),
                }
            }
            Err(error) => Err(error),
        };
        if result.as_ref().is_err_and(refresh_was_interrupted) {
            // Leave interrupted attempts eligible for retry. The original owner retains
            // responsibility for candidate cleanup.
            return;
        }
        if result.is_ok() {
            self.factory.notify_lsp_binding_changed();
            tracing::debug!(target: "thread_preparation", thread_id = id, stage = "catalog_install", "completed");
        }
        // Cache an attempt against its resulting bundle, or its base on failure.
        // A superseding source update can win the wait after Core has installed a
        // different bundle. Returning to a previous input value must then refresh it.
        if stopping.is_cancelled()
            || cancellation.is_cancelled()
            || !latest.is_current(sources)
            || thread.snapshot_shared().lifecycle != ThreadLifecycle::Open
        {
            return;
        }
        *attempted = Some((
            result.as_ref().copied().unwrap_or(base_revision),
            CatalogRevision {
                installed: result.is_ok(),
                sources: sources.clone(),
                thread: thread_revision,
            },
        ));
        self.publish_tool_refresh_result(id, thread, result.as_ref().err());
    }

    fn publish_tool_refresh_result(
        &self,
        id: &str,
        thread: &AgentHost,
        error: Option<&anyhow::Error>,
    ) {
        let issue_id = format!("tool-refresh:{id}");
        let issue = error.map(|error| crate::studio::StudioRecoveryIssue {
            id: issue_id.clone(),
            scope: crate::studio::StudioRecoveryIssueScope::Thread,
            category: crate::studio::StudioRecoveryIssueCategory::ToolCatalog,
            impact: crate::studio::StudioRecoveryImpact::Advisory,
            action: crate::studio::StudioRecoveryIssueAction::Retry,
            workspace_id: None,
            thread_id: Some(id.to_string()),
            worktree: None,
            message: format!("Tool catalog refresh failed: {error:#}"),
        });
        self.recovery.update_if_current(&issue_id, issue, || {
            self.reads
                .session_of(id)
                .and_then(|session| session.thread(id))
                .is_some_and(|current| {
                    current.same_instance(thread)
                        && current.snapshot().lifecycle == ThreadLifecycle::Open
                })
        });
    }
}

impl StudioRuntime {
    pub(super) async fn stop_tool_refresh(&self) -> anyhow::Result<()> {
        self.tools.tool_refresh.stopping.cancel();
        self.session_commands
            .thread_factory
            .stop_all_tool_operations();
        background_task::finish(&self.tools.tool_refresh.task)
            .await
            .map_err(anyhow::Error::new)?;
        self.tools.rejected_tools.retry(None).await
    }
}

fn refresh_was_interrupted(error: &anyhow::Error) -> bool {
    error.chain().any(|cause| {
        let error = cause.downcast_ref::<ThreadError>().or_else(|| {
            cause
                .downcast_ref::<std::sync::Arc<ThreadError>>()
                .map(std::sync::Arc::as_ref)
        });
        matches!(
            error,
            Some(
                ThreadError::Cancelled
                    | ThreadError::StaleRuntimeBundle
                    | ThreadError::ContextConflict { .. }
            )
        )
    })
}

struct CatalogRevision {
    installed: bool,
    sources: SourceRevision,
    thread: ThreadToolRevision,
}

#[derive(PartialEq, Eq)]
struct ThreadToolRevision {
    skill_mutation: Option<String>,
    workspace_mutation: Option<String>,
    mode: Option<u64>,
    model_route: Option<u64>,
    profile: Option<u64>,
}

/// Only the latest context is retained. An immutable append proof avoids comparing or
/// decoding the whole history on every tool result in the same assistant batch.
struct ModelInputs {
    records: ContextRecords,
    route: Option<u64>,
    profile: Option<u64>,
    receipt: Option<u64>,
}

impl ModelInputs {
    fn read(snapshot: &ThreadSnapshot) -> Self {
        let revision = |key| snapshot.extensions.get(key).map(|entry| entry.revision);
        Self {
            records: snapshot.context.records.clone(),
            route: revision(crate::studio::model_route::MODEL_ROUTE_EXTENSION),
            profile: revision(crate::studio::model_route::AGENT_PROFILE_EXTENSION),
            receipt: revision(crate::context_preparation::LATEST_RECEIPT),
        }
    }

    fn same_dependencies(&self, previous: &Self) -> bool {
        if self.route != previous.route
            || self.profile != previous.profile
            || self.receipt != previous.receipt
        {
            return false;
        }
        if self.records.ptr_eq(&previous.records) {
            return true;
        }
        // With a summary, a record ID can also mark a retention boundary. Opaque
        // content must always go through the provider checkpoint validator.
        self.receipt.is_none()
            && self.records.directly_extends(&previous.records)
            && self
                .records
                .iter()
                .rev()
                .take(self.records.len() - previous.records.len())
                .all(|record| {
                    matches!(record.source, ContextSource::ToolResult { .. })
                        && !record
                            .content
                            .iter()
                            .any(|content| matches!(content, ContextContent::Opaque { .. }))
                })
    }
}

impl ThreadToolRevision {
    fn read(snapshot: &any_agent::thread::ThreadSnapshot) -> Self {
        use crate::studio::model_route::{AGENT_PROFILE_EXTENSION, MODEL_ROUTE_EXTENSION};
        let extension = |id| snapshot.extensions.get(id).map(|entry| entry.revision);
        // Completed deliveries remain observable in the bounded task ledger without
        // retaining outputs. Commands may write through channels outside the file backend.
        let skill_mutation = snapshot
            .terminal_tasks
            .iter()
            .rev()
            .find(|task| task.tool_id == "skill_manage" && task.status == TaskStatus::Succeeded)
            .map(|task| task.call_id.clone());
        let workspace_mutation = snapshot
            .terminal_tasks
            .iter()
            .rev()
            .find(|task| {
                task.kind == any_agent::thread::task::TaskKind::Process
                    || task.tool_id == "apply_patch"
            })
            .map(|task| task.call_id.clone());
        Self {
            skill_mutation,
            workspace_mutation,
            mode: extension(crate::mode::MODE_EXTENSION),
            model_route: extension(MODEL_ROUTE_EXTENSION),
            profile: extension(AGENT_PROFILE_EXTENSION),
        }
    }
}

#[cfg(test)]
mod tests;
