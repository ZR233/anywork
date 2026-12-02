//! Event-driven catalog replacement preserves the active owner and physical process leases.
use super::{
    StudioRuntime,
    background_task::{self, BackgroundTask},
};
use crate::protocol::StudioProductEventKind;
use crate::studio::model_binding::{NativeBundleOwner, NativeModelConfiguration};
use any_agent::thread::{AgentHost, ThreadError, ThreadLifecycle, task::TaskStatus};
use std::collections::BTreeMap;

#[derive(Clone, Default)]
struct CatalogSources(BTreeMap<String, String>);
impl CatalogSources {
    fn observe_bots(&mut self, snapshot: &crate::BotsStateSnapshot) {
        self.0.retain(|key, _| !key.starts_with("bot-tools:"));
        for bot in snapshot.bots.iter().filter(|bot| bot.tools_enabled) {
            self.0
                .insert(format!("bot-tools:{}", bot.workspace_id), String::new());
        }
    }

    fn for_project(
        &self,
        project: Option<&crate::studio::WorkspaceRecord>,
        thread_id: &str,
        child: bool,
    ) -> Self {
        let key = project
            .and_then(|project| project.ssh_alias.as_ref())
            .map(|server| format!("ssh-ready:{server}"));
        let mcp_ssh_key = project
            .and_then(|project| project.ssh_alias.as_ref())
            .map(|server| format!("mcp-catalog:ssh:{server}"));
        let thread_lsp_key = format!("thread-lsp:{thread_id}");
        let thread_mcp_key = format!("thread-mcp:{thread_id}");
        let skill_key = project.map(|project| format!("skills:{}", project.id));
        let project_key = project.map(|project| format!("project:{}", project.id));
        Self(
            self.0
                .iter()
                .filter(|(name, _)| {
                    if name.starts_with("ssh-ready:") {
                        key.as_ref() == Some(name)
                    } else if name.starts_with("mcp-catalog:ssh:") {
                        mcp_ssh_key.as_ref() == Some(name)
                    } else if name.starts_with("thread-mcp:") {
                        *name == &thread_mcp_key
                    } else if name.starts_with("thread-lsp:") {
                        *name == &thread_lsp_key
                    } else if name.as_str() == "agent-profiles" {
                        !child
                    } else if name.starts_with("skills:") {
                        skill_key.as_ref() == Some(name)
                    } else if name.starts_with("project:") {
                        project_key.as_ref() == Some(name)
                    } else if let Some(workspace_id) = name.strip_prefix("bot-tools:") {
                        !child && project.is_some_and(|project| project.id == workspace_id)
                    } else {
                        true
                    }
                })
                .map(|(name, value)| (name.clone(), value.clone()))
                .collect(),
        )
    }

    fn observe(&mut self, event: StudioProductEventKind) {
        let entry = match event {
            StudioProductEventKind::ProjectDirectoryChanged(value) => {
                self.0.retain(|key, _| !key.starts_with("project:"));
                if let Some(data) = value.state.value() {
                    for project in &data.projects {
                        self.0.insert(
                            format!("project:{}", project.id),
                            crate::hash::canonical_json_hash(&serde_json::json!((
                                &project.path,
                                &project.ssh_alias
                            ))),
                        );
                    }
                }
                None
            }
            StudioProductEventKind::SkillsStateChanged(value) => Some((
                format!("skills:{}", value.workspace_id),
                serde_json::json!(
                    (value
                        .state
                        .value()
                        .map(|data| (&data.config_fingerprint, data.catalog_revision)))
                ),
            )),
            StudioProductEventKind::LspStateChanged(value) => Some((
                "lsp".into(),
                serde_json::json!(value.state.value().map(|data| {
                    data.lsp_servers
                        .iter()
                        .map(|server| {
                            (
                                &server.id,
                                &server.extensions,
                                &server.language_ids,
                                &server.phase,
                            )
                        })
                        .collect::<Vec<_>>()
                })),
            )),
            // Tool registration consumes the Mode frozen in this Thread; the next turn adopts catalog edits.
            StudioProductEventKind::ThreadModeCatalogChanged(_) => None,
            StudioProductEventKind::ModelCatalogStateChanged(value) => Some((
                "model-catalogs".into(),
                model_catalog_witness(value.as_ref()),
            )),
            StudioProductEventKind::McpCatalogChanged(value) => {
                let key = match &value.scope {
                    crate::McpScope::Host => "mcp-catalog:host".to_owned(),
                    crate::McpScope::Ssh { ssh_alias } => {
                        format!("mcp-catalog:ssh:{ssh_alias}")
                    }
                };
                Some((key, serde_json::json!(value.revision)))
            }
            StudioProductEventKind::ThreadMcpStateChanged(value) => Some((
                format!("thread-mcp:{}", value.thread_id),
                serde_json::json!(value.generation),
            )),
            StudioProductEventKind::ThreadLspStateChanged(value) => Some((
                format!("thread-lsp:{}", value.thread_id),
                serde_json::json!(value.revision),
            )),
            StudioProductEventKind::ThreadDirectoryChanged(_)
            | StudioProductEventKind::AgentDirectoryChanged(_)
            | StudioProductEventKind::SettingsConfigStateChanged(_)
            | StudioProductEventKind::RecoveryStateChanged(_)
            | StudioProductEventKind::ModelPerformanceStateChanged(_)
            | StudioProductEventKind::SessionCostsChanged(_)
            | StudioProductEventKind::UpdaterStateChanged(_)
            | StudioProductEventKind::PersistenceStateChanged(_)
            | StudioProductEventKind::PersistenceQueueStateChanged(_)
            | StudioProductEventKind::AgentProfilesStateChanged(_)
            | StudioProductEventKind::AcpAuthStateChanged(_)
            | StudioProductEventKind::AcpInstallStateChanged(_)
            | StudioProductEventKind::AcpLocalDetectionStateChanged(_)
            | StudioProductEventKind::BotsStateChanged(_)
            | StudioProductEventKind::ChildInteractionsChanged(_) => None,
        };
        if let Some((key, value)) = entry {
            self.0.insert(key, crate::hash::canonical_json_hash(&value));
        }
    }
}

/// Secret-free identity of one published model directory observation.
///
/// The witness carries only directory facts that can change tool availability: account ids, the
/// effective chat catalog slugs and whether the inventory behind them was replaced. Service-only
/// slugs stay out of the effective chat catalog, so the inventory success watermark is what moves
/// when a new observation replaces the cached one. Probe progress, status timestamps and failure
/// text are excluded: they change without changing any installed tool, and a published directory
/// that is unchanged must not replan the catalog again. No endpoint, header or credential enters
/// the witness.
fn model_catalog_witness(
    value: &crate::protocol::StudioModelCatalogStateSnapshot,
) -> serde_json::Value {
    let accounts = value.state.value().map(|snapshot| {
        snapshot
            .accounts
            .iter()
            .map(|account| {
                let mut models = account
                    .effective_models
                    .iter()
                    .map(|model| model.model_id.as_str())
                    .collect::<Vec<_>>();
                models.sort_unstable();
                let facts = serde_json::json!({
                    "models": models,
                    "supported": account.model_catalog.supported,
                    "source": account.model_catalog.source,
                    "inventorySuccessAt": account.model_catalog.last_success_at,
                });
                (account.account_id.clone(), facts)
            })
            .collect::<BTreeMap<_, _>>()
    });
    serde_json::json!({ "accounts": accounts })
}

#[derive(Clone, Default)]
pub(super) struct ToolRefresh {
    task: background_task::BackgroundTaskSlot,
    stopping: tokio_util::sync::CancellationToken,
}

impl StudioRuntime {
    pub(super) async fn start_tool_refresh(&self) {
        let mut slot = self.tool_refresh.task.lock().await;
        if self.tool_refresh.stopping.is_cancelled()
            || slot.as_ref().is_some_and(|task| !task.is_finished())
        {
            return;
        }
        let stopping = self.tool_refresh.stopping.clone();
        let mut settings = self.settings_updates.subscribe();
        let mut profiles = self.config_runtime.subscribe_agent_profiles();
        let mut events = self.agent_facility.product_events.subscribe_internal();
        let mut ssh_ready = self.ssh_manager.subscribe_ready();
        let runtime = self.clone();
        *slot = Some(BackgroundTask::new(tokio::spawn(async move {
            let mut sources = CatalogSources::default();
            sources.observe_bots(&runtime.bots.snapshot().await);
            let mut workers: BTreeMap<
                String,
                (AgentHost, tokio::sync::watch::Sender<CatalogSources>),
            > = BTreeMap::new();
            let mut tasks = tokio::task::JoinSet::new();
            loop {
                if stopping.is_cancelled() {
                    break;
                }
                settings.borrow_and_update();
                if let Ok(revision) = runtime.config_runtime.native_runtime_revision() {
                    sources.0.insert("settings".into(), revision.to_string());
                }
                profiles.borrow_and_update();
                let profile_generation = match runtime.config_runtime.agent_profiles_snapshot() {
                    Ok(snapshot) => snapshot.revision.to_string(),
                    Err(error) => format!("unavailable:{error}"),
                };
                sources
                    .0
                    .insert("agent-profiles".into(), profile_generation);
                for (server, revision) in ssh_ready.borrow_and_update().iter() {
                    sources
                        .0
                        .insert(format!("ssh-ready:{server}"), revision.to_string());
                }
                let active = runtime
                    .sessions
                    .observed_threads()
                    .into_iter()
                    .filter(|(id, thread)| {
                        runtime
                            .session_of(id)
                            .and_then(|session| session.thread(id))
                            .is_some_and(|current| current.same_instance(thread))
                    })
                    .collect::<Vec<_>>();
                workers.retain(|id, (owner, _)| {
                    active.iter().any(|(current_id, current)| {
                        current_id == id && current.same_instance(owner)
                    })
                });
                for (id, thread) in active {
                    let project = runtime.thread_factory.tool_project(&id);
                    let child = thread
                        .snapshot()
                        .extensions
                        .contains_key(crate::studio::model_route::AGENT_PROFILE_EXTENSION);
                    let mut selected = sources.for_project(project.as_ref(), &id, child);
                    if !child && let Some(session) = runtime.session_of(&id) {
                        let (any, native) = session.child_tool_targets(&id);
                        selected
                            .0
                            .insert("child-targets".into(), format!("{any}:{native}"));
                    }
                    if let Some((_, updates)) = workers.get(&id) {
                        updates.send_if_modified(|previous| {
                            if previous.0 == selected.0 {
                                return false;
                            }
                            *previous = selected;
                            true
                        });
                        continue;
                    }
                    let (updates, mut receiver) = tokio::sync::watch::channel(selected);
                    workers.insert(id.clone(), (thread.clone(), updates));
                    let runtime = runtime.clone();
                    let stopping = stopping.clone();
                    tasks.spawn(async move {
                        let Ok((_, lifetime)) = runtime.thread_factory.tool_operation(&id) else {
                            return;
                        };
                        let mut snapshots = thread.subscribe();
                        let mut attempted = None;
                        let mut observed_ssh_loss = None;
                        loop {
                            if stopping.is_cancelled() || lifetime.is_cancelled() {
                                break;
                            }
                            let sources = receiver.borrow_and_update().clone();
                            let cleanup_was_pending = thread.snapshot().tool_cleanup.pending > 0;
                            runtime
                                .refresh_thread_catalog(
                                    &sources,
                                    &mut attempted,
                                    &id,
                                    &thread,
                                    &stopping,
                                    &receiver,
                                )
                                .await;
                            if cleanup_was_pending && thread.snapshot().tool_cleanup.pending == 0 {
                                continue;
                            }
                            let active_ssh = runtime
                                .thread_factory
                                .binding_snapshot(&id)
                                .filter(|binding| {
                                    !binding.workspace_unavailable
                                        && !binding.lifetime.target_invalidated()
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
                                    // Let normal candidate preparation publish an offline domain
                                    // through the same bundle boundary as a new connection.
                                    attempted = None;
                                },
                                () = stopping.cancelled() => break,
                                () = lifetime.cancelled() => break,
                                changed = receiver.changed() => if changed.is_err() { break; },
                                // Command writes do not pass through the file backend's LSP
                                // notification. Observe their deliveries even without pending
                                // cleanup; the fingerprint below filters unrelated snapshots.
                                snapshot = snapshots.next() => if snapshot.is_none() { break; },
                            }
                        }
                    });
                }
                tokio::select! {
                    () = stopping.cancelled() => break,
                    finished = tasks.join_next(), if !tasks.is_empty() => {
                        if let Some(Err(error)) = finished { tracing::error!(%error, "tool refresh worker failed"); }
                        workers.retain(|_, (_, updates)| !updates.is_closed());
                    },
                    () = runtime.tool_catalog_updates.notified() => {
                        let revision = sources.0.get("refresh").and_then(|value| value.parse::<u64>().ok()).unwrap_or_default().saturating_add(1);
                        sources.0.insert("refresh".into(), revision.to_string());
                    },
                    changed = settings.changed() => if changed.is_err() { break; },
                    changed = profiles.changed() => if changed.is_err() { break; },
                    changed = ssh_ready.changed() => if changed.is_err() { break; },
                    event = events.recv_catalog_change() => match event {
                        Ok(Some(StudioProductEventKind::BotsStateChanged(_))) => {
                            sources.observe_bots(&runtime.bots.snapshot().await);
                        },
                        Ok(Some(kind)) => sources.observe(kind),
                        Ok(None) => {},
                        Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {
                            sources.observe_bots(&runtime.bots.snapshot().await);
                            sources.0.insert("lag".into(), runtime.agent_facility.product_events.current_sequence().to_string());
                        },
                        Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                    },
                }
            }
            drop(workers);
            while let Some(result) = tasks.join_next().await {
                if let Err(error) = result {
                    tracing::error!(%error, "tool refresh worker failed during shutdown");
                }
            }
        })));
    }

    async fn refresh_thread_catalog(
        &self,
        sources: &CatalogSources,
        attempted: &mut Option<(u64, String)>,
        id: &str,
        thread: &AgentHost,
        stopping: &tokio_util::sync::CancellationToken,
        latest: &tokio::sync::watch::Receiver<CatalogSources>,
    ) {
        let Some(resources_scope) = self
            .session_of(id)
            .and_then(|session| session.native_resources(thread).ok())
        else {
            return;
        };
        let Ok((gate, cancellation)) = self.thread_factory.tool_operation(id) else {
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
            self.rejected_tools.retry(Some(thread)),
        )
        .await;
        if !matches!(cleanup, Ok(Ok(()))) {
            tracing::warn!(thread_id = %id, error = ?cleanup, "candidate cleanup remains pending");
            return;
        }
        let snapshot = thread.snapshot();
        let authority_invalidated = self
            .thread_factory
            .binding_snapshot(id)
            .is_some_and(|binding| !binding.authorization.is_active());
        if snapshot.tool_cleanup.pending > 0 && !authority_invalidated {
            return;
        }
        if snapshot.lifecycle != ThreadLifecycle::Open {
            return;
        }
        let base_revision = snapshot.runtime_bundle.revision;
        let fingerprint = catalog_fingerprint(sources, &snapshot);
        if attempted.as_ref().is_some_and(|(revision, previous)| {
            *revision == base_revision && previous == &fingerprint
        }) {
            return;
        }
        // The candidate and its fingerprint describe the same observed authorization.
        // Reading live bot configuration again could assemble a newer grant under this key.
        let bot_tools_enabled = sources.0.keys().any(|key| key.starts_with("bot-tools:"));
        tracing::debug!(target: "thread_preparation", thread_id = %id, stage = "catalog_refresh", "starting");
        let attempt = cancellation.child_token();
        let result = {
            let desired = sources.clone();
            let latest_revision = latest.clone();
            let preparation = async {
                let session = self.require_session(id)?;
                let configuration = NativeModelConfiguration::resolve(
                    &self.config_runtime,
                    &snapshot,
                    self.store.location_resolver(id),
                )?;
                let identity = format!("{}:{fingerprint}", configuration.desired()).into();
                configuration
                    .prepare_bundle(
                        NativeBundleOwner {
                            id,
                            session: &session,
                            factory: &self.thread_factory,
                            config: &self.config_runtime,
                            thread,
                            snapshot: &snapshot,
                            bot_tools_enabled: Some(bot_tools_enabled),
                        },
                        attempt.clone(),
                        identity,
                        move || latest_revision.borrow().0 == desired.0,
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
        // Release the producer permit after handing off the candidate. The old package
        // remains available for input, including write_stdin, while Core defers its swap.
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
            self.thread_factory.notify_lsp_binding_changed();
            tracing::debug!(target: "thread_preparation", thread_id = id, stage = "catalog_install", "completed");
        }
        // Cache an attempt against its resulting bundle, or its base on failure.
        // A superseding source update can win the wait after Core has installed a
        // different bundle. Returning to a previous fingerprint must then refresh it.
        if stopping.is_cancelled()
            || cancellation.is_cancelled()
            || sources.0 != latest.borrow().0
            || thread.snapshot().lifecycle != ThreadLifecycle::Open
        {
            return;
        }
        *attempted = Some((
            result.as_ref().copied().unwrap_or(base_revision),
            fingerprint,
        ));
        self.publish_tool_refresh_result(id, thread, result.as_ref().err());
    }

    pub(in crate::studio::runtime) fn publish_tool_refresh_result(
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
        self.recovery.update_if_current(
            &issue_id,
            issue,
            || {
                self.session_of(id)
                    .and_then(|session| session.thread(id))
                    .is_some_and(|current| {
                        current.same_instance(thread)
                            && current.snapshot().lifecycle == ThreadLifecycle::Open
                    })
            },
            |issues| {
                self.agent_facility
                    .product_events
                    .emit_recovery_state(issues);
            },
        );
    }

    pub(super) async fn stop_tool_refresh(&self) -> anyhow::Result<()> {
        self.tool_refresh.stopping.cancel();
        self.thread_factory.stop_all_tool_operations();
        background_task::finish(&self.tool_refresh.task)
            .await
            .map_err(anyhow::Error::new)?;
        self.rejected_tools.retry(None).await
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

fn catalog_fingerprint(
    sources: &CatalogSources,
    snapshot: &any_agent::thread::ThreadSnapshot,
) -> String {
    // Completed deliveries are handed to history before snapshots are published.
    // Their bounded terminal task identities remain observable without retaining
    // tool output bodies or depending on an intermediate snapshot.
    let mutation = snapshot
        .terminal_tasks
        .iter()
        .rev()
        .find(|task| task.tool_id == "skill_manage" && task.status == TaskStatus::Succeeded)
        .map(|task| &task.call_id);
    // Commands can write configuration without going through the filesystem backend.
    // Their completed delivery is a safe opportunity to re-scan the bound workspace;
    // unchanged content does not restart a language server.
    let workspace_mutation = snapshot
        .terminal_tasks
        .iter()
        .rev()
        .find(|task| {
            matches!(
                task.tool_id.as_str(),
                "exec_command"
                    | "write_stdin"
                    | "write_file"
                    | "apply_patch"
                    | "copy_path"
                    | "move_path"
                    | "delete_path"
            )
        })
        .map(|task| &task.call_id);
    crate::hash::canonical_json_hash(&serde_json::json!({
        "sources": sources.0,
        "skillMutation": mutation,
        "workspaceMutation": workspace_mutation,
        "mode": snapshot.extensions.get(crate::mode::MODE_EXTENSION),
        "modelRoute": snapshot.extensions.get(crate::studio::model_route::MODEL_ROUTE_EXTENSION),
        "agentProfile": snapshot.extensions.get(crate::studio::model_route::AGENT_PROFILE_EXTENSION),
    }))
}

#[cfg(test)]
mod tests;
