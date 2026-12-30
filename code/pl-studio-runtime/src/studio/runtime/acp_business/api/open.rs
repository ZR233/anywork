//! Reserve, prepare, and publish the original ACP session member.

use std::sync::Arc;

use anyhow::{Context, Result, ensure};
use futures::FutureExt;
use pl_acp::session as sdk;
use tokio_util::sync::CancellationToken;

use super::{
    AcpBusinessOwner, AcpResources, AcpSessionCompletion, AcpSessionObservation, AcpSessionOpen,
    AgentDirectoryRecord, SessionDirectoryRecord, projection,
};
use crate::studio::runtime::acp_accounts::{AccountConnection, PreparedConnection};
use crate::studio::{StudioThreadFactory, WorkspaceRecord, WorkspaceUsageLease};
use crate::{
    AcpBusinessFailure, AcpBusinessFailureKind, AcpOpenIntent, AcpSessionReference,
    AcpSessionTarget, AgentBackend,
};

mod initial_config;

pub(super) struct InitialRoot {
    pub(super) draft: Arc<crate::studio::runtime::session_draft::DraftStart>,
    pub(super) mode: crate::mode::ThreadModeId,
    pub(super) selections: Vec<crate::studio::DraftAcpSelection>,
    pub(super) textual_config: Vec<(String, String)>,
    pub(super) legacy_mode: Option<crate::SessionModeId>,
    pub(super) lease: Option<crate::studio::worktree::worktree_lease::WorktreeLease>,
    pub(super) configuration: tokio::sync::oneshot::Sender<Result<(), AcpBusinessFailure>>,
    pub(super) cached_configuration: Option<(uuid::Uuid, crate::AcpConfigSnapshot)>,
}

pub(super) struct ChildDefaults {
    config: super::super::saved_config::SavedAcpSessionConfig,
    persist: bool,
}

pub(super) struct MemberOpen {
    pub(super) owner: crate::session::SessionRuntime,
    pub(super) identity: crate::AgentThreadIdentity,
    pub(super) project: crate::studio::WorkspaceRecord,
    pub(super) definition: crate::config::AcpServiceDefinition,
    pub(super) expected_connection_revision: Option<u64>,
    pub(super) session_record: SessionDirectoryRecord,
    pub(super) previous: Option<AgentDirectoryRecord>,
    pub(super) intent: AcpOpenIntent,
    pub(super) cwd: Option<String>,
    pub(super) business_root: String,
    pub(super) role: String,
    pub(super) title: Option<String>,
    pub(super) usage: Option<crate::studio::WorkspaceUsageLease>,
    pub(super) cancellation: Option<tokio_util::sync::CancellationToken>,
    pub(super) headless: bool,
    pub(super) direct_report: Option<Arc<crate::session::host_agent_tools::once::DirectReport>>,
    pub(super) inherited_config: Option<ChildDefaults>,
    pub(super) remote_claim: Option<pl_studio_session::directory_state::AcpRemoteSessionClaim>,
}

pub(crate) struct OpenedChild {
    pub(crate) identity: crate::AgentThreadIdentity,
    pub(crate) resources: Arc<AcpResources>,
    pub(crate) workspace: crate::AgentWorkspaceAssignmentSnapshot,
    // A durable association can outlive a lost race to publish the resident instance.
    pub(crate) publication_error: Option<AcpBusinessFailure>,
}

pub(super) struct PendingOpen {
    target: AcpSessionTarget,
    resources: std::sync::Arc<AcpResources>,
    opening: tokio::sync::oneshot::Receiver<Result<Option<sdk::Observer>, AcpBusinessFailure>>,
}

struct MemberProtocol<'a> {
    role: &'a str,
    owner: &'a crate::session::SessionRuntime,
    identity: &'a crate::AgentThreadIdentity,
    resources: &'a Arc<AcpResources>,
    delegation: crate::DelegationSettings,
    cwd: &'a str,
    intent: AcpOpenIntent,
    requested_mode: Option<crate::mode::ThreadModeId>,
    expected_server_version: Option<String>,
    statistics: Option<Arc<dyn sdk::AcpStatisticsPort>>,
    frozen_root: Option<(
        Arc<crate::studio::runtime::session_draft::DraftStart>,
        SessionDirectoryRecord,
    )>,
}

impl PendingOpen {
    pub(super) async fn observe(self) -> Result<AcpSessionOpen> {
        let observer = self
            .opening
            .await
            .context("ACP preparation stopped before observation")??;
        let workflow_updates = self.resources.subscribe_workflow();
        let workflow_state = self.resources.workflow_snapshot();
        let activity_updates = self.resources.subscribe_activity();
        let activity = self.resources.read_activity();
        let active_skills = self.resources.observe_active_skills();
        Ok(AcpSessionOpen {
            target: self.target,
            activity: activity.clone(),
            observation: observer.map(|observer| {
                AcpSessionObservation::new(
                    observer,
                    &self.resources,
                    Some(activity),
                    activity_updates,
                    workflow_updates,
                    active_skills.clone(),
                )
            }),
            completion: self.resources.completion.clone(),
            history_incomplete: false,
            active_run: None,
            stopping_run: None,
            info_snapshot: None,
            workflow_state,
            active_skills,
        })
    }
}

impl AcpBusinessOwner {
    pub(crate) fn account_runtime(&self) -> &crate::studio::runtime::AcpAccountRuntime {
        &self.connections
    }

    /// Only register or join the original incarnation under the member permits.
    /// The caller awaits `completion` outside those permits, then revalidates it.
    pub(crate) async fn begin_child_activation(
        &self,
        owner: &crate::session::SessionRuntime,
        caller: &str,
        target: &str,
    ) -> Result<Arc<AcpResources>> {
        if let Some(resources) = owner.resident_acp(target)? {
            return Ok(resources);
        }
        let member = self.factory.directory_member(target)?;
        let parent = self.factory.directory_member(caller)?;
        ensure!(
            member.agent.parent_agent_id.as_deref() == Some(parent.agent.agent_id.as_str())
                && member.session.session_id == parent.session.session_id,
            "ACP activation requires a direct child"
        );
        self.factory.ensure_member_execution_allowed(target).await?;
        let AgentBackend::Acp { reference } = &member.agent.backend else {
            anyhow::bail!("ACP activation requires an ACP member");
        };
        let definitions = self.config.read_acp_definitions();
        let entry = definitions
            .definitions
            .get(&reference.account_id)
            .context("ACP account is missing")?;
        let definition = self
            .config
            .resolve_acp_definition(&reference.account_id, entry.connection_revision)?;
        let project = self
            .store
            .product()
            .read_project(&member.session.workspace_id)
            .await?
            .context("ACP workspace is missing")?;
        let cwd = reference.cwd.clone();
        let business_root = self.factory.acp_business_root(target, &member.session);
        let usage = self.factory.reserve_workspace_use(target, &project).await?;
        self.factory
            .verify_acp_workspace(target, &project, &business_root)
            .await?;
        let identity = self
            .events
            .agent_execution_identity(target)
            .context("ACP member identity is missing")?
            .0;
        let pending = self.begin_open(MemberOpen {
            owner: owner.clone(),
            identity,
            project,
            definition,
            expected_connection_revision: None,
            session_record: member.session,
            previous: Some(member.agent.clone()),
            intent: AcpOpenIntent::Load {
                session_id: reference.acp_session_id.clone(),
            },
            cwd: Some(cwd),
            business_root,
            role: member.agent.role,
            title: member.agent.title,
            usage: Some(usage),
            cancellation: None,
            headless: true,
            direct_report: None,
            inherited_config: None,
            remote_claim: None,
        })?;
        // Headless activation needs no display observer. Completion includes failures
        // from before launch and is only published once the preparer has settled.
        Ok(pending.resources)
    }

    pub(crate) async fn open_child(
        &self,
        owner: &crate::session::SessionRuntime,
        request: &crate::session::ChildThreadRequest,
        profile: &crate::AgentProfile,
        open: super::super::AcpChildOpen,
    ) -> Result<OpenedChild> {
        let super::super::AcpChildOpen {
            definition,
            expected_connection_revision,
            has_explicit_config,
            direct_report,
        } = open;
        ensure!(
            profile.workspace_mode != crate::AgentWorkspaceMode::Review
                && request.model_selection.is_none()
                && request.writable_paths.is_none()
                && request.review_target_agent_id.is_none()
                && request.review_feedback.is_none(),
            "ACP target supports ordinary tasks only"
        );
        let prepared = self
            .factory
            .prepare_acp_child_workspace(request, profile.workspace_mode)
            .await?;
        let inherited_config = self
            .resolve_inherited_child_config(&prepared.parent.agent.thread_id, &definition.id)
            .await
            .map(|config| ChildDefaults {
                config,
                persist: !has_explicit_config,
            });
        let identity = prepared.child_identity;
        let pending = self.begin_open(MemberOpen {
            owner: owner.clone(),
            identity: identity.clone(),
            project: prepared.project,
            definition,
            expected_connection_revision,
            session_record: prepared.parent.session,
            previous: None,
            intent: AcpOpenIntent::New,
            cwd: None,
            business_root: prepared.assignment.root.clone(),
            role: profile.definition.definition_id.clone(),
            title: Some(request.task_summary.as_str().to_owned()),
            usage: Some(prepared.workspace_usage),
            cancellation: Some(request.cancellation.clone()),
            headless: true,
            direct_report,
            inherited_config,
            remote_claim: None,
        })?;
        let resources = pending.resources;
        pending
            .opening
            .await
            .context("ACP child preparation stopped")??;
        // The background preparer observes the reservation's cancellation and joins its own
        // protocol operation. A caller cancellation after publication must not kill the member.
        let publication_error = resources.completion.wait().await.err();
        if let Some(error) = &publication_error {
            let associated = self
                .events
                .agent_execution_identity(&request.id)
                .is_some_and(|(agent, binding, _)| {
                    agent == identity && matches!(binding, crate::AgentBinding::Acp(_))
                });
            if !associated {
                return Err(error.clone().into());
            }
            // The peer reference was committed before close won. Leave a cold directory
            // member, not a private workspace eligible for destructive rollback.
            let unpublished = owner
                .0
                .state()
                .session
                .retire_unpublished_child(&request.id);
            drop(unpublished);
        }
        Ok(OpenedChild {
            identity,
            resources,
            workspace: prepared.assignment,
            publication_error,
        })
    }

    pub(crate) async fn record_child_config(
        &self,
        id: &str,
        resources: &AcpResources,
        selections: Vec<crate::studio::DraftAcpSelection>,
    ) -> Result<()> {
        self.config_store
            .record_initial(
                self.store.product().paths().clone(),
                id.to_owned(),
                resources.account_summary.id.clone(),
                selections,
                None,
            )
            .await
    }

    pub(in crate::studio::runtime) fn new(
        factory: crate::studio::StudioThreadFactory,
        config: crate::config::ConfigRuntime,
        store: crate::studio::StudioStore,
        events: crate::studio::StudioDirectoryState,
        connections: crate::studio::runtime::acp_accounts::AcpAccountRuntime,
        statistics: crate::studio::runtime::statistics::StatisticsService,
    ) -> Self {
        Self {
            factory,
            config,
            store,
            events,
            connections,
            statistics,
            config_store: super::super::saved_config::AcpConfigStore::new(),
            permission_policy: Arc::new(crate::studio::runtime::state_cell::StateCell::new(
                sdk::AutomaticPermissionPolicy::AllowAll,
            )),
        }
    }

    async fn resolve_inherited_child_config(
        &self,
        parent_thread_id: &str,
        child_account_id: &str,
    ) -> Option<super::super::saved_config::SavedAcpSessionConfig> {
        let paths = self.store.product().paths().clone();
        match self
            .config_store
            .load(paths, parent_thread_id.to_owned())
            .await
        {
            Ok(Some(saved)) if saved.account_id == child_account_id => Some(saved),
            Ok(_) => None,
            Err(error) => {
                tracing::warn!(
                    parent_thread_id,
                    %error,
                    "failed to load saved ACP desired config for child inheritance"
                );
                None
            }
        }
    }

    pub(super) fn begin_open(&self, request: MemberOpen) -> Result<PendingOpen> {
        self.begin_member_open(request, None)
    }

    pub(super) fn begin_member_open(
        &self,
        request: MemberOpen,
        mut initial: Option<InitialRoot>,
    ) -> Result<PendingOpen> {
        let MemberOpen {
            owner,
            identity,
            project,
            definition,
            expected_connection_revision,
            mut session_record,
            previous,
            intent,
            cwd,
            business_root,
            role,
            title,
            usage,
            cancellation,
            headless,
            direct_report,
            inherited_config,
            remote_claim,
        } = request;
        let agent_id = identity.agent_id.to_string();
        let thread_id = identity.thread_id.to_string();
        let new_child = identity.parent_agent_id.is_some() && matches!(intent, AcpOpenIntent::New);
        let now = if initial.is_some() {
            session_record.created_at
        } else {
            crate::studio::ids::unix_seconds()
        };
        let (publication, published) = tokio::sync::watch::channel(None);
        let completion = AcpSessionCompletion {
            publication: published,
        };
        // 远端会话是否为本次新建：只有加载/接管的会话，首个费用报告才可能成为 baseline。
        let session_origin = match &intent {
            AcpOpenIntent::New => pl_studio_statistics::ledger::calls::AcpCostSessionOrigin::Fresh,
            AcpOpenIntent::Load { .. }
            | AcpOpenIntent::Resume { .. }
            | AcpOpenIntent::Recover { .. } => {
                pl_studio_statistics::ledger::calls::AcpCostSessionOrigin::Adopted
            }
        };
        let requested_mode = initial.as_ref().map(|root| root.mode.clone());
        let permission_policy = self.permission_policy.lock().clone();
        let resources = AcpResources::new(
            project.id.clone(),
            (&definition).into(),
            completion.clone(),
            headless,
            permission_policy,
            direct_report,
        );
        if initial.is_some() || new_child {
            resources.begin_initial_configuration();
        }
        let preparation =
            owner.prepare_acp(identity.clone(), definition.id.clone(), resources.clone())?;
        let accepted = AcpSessionTarget {
            session_id: session_record.session_id.clone(),
            agent_id: agent_id.clone(),
            thread_id: thread_id.clone(),
            instance: resources.instance,
        };
        let business = self.clone();
        let resources_for_result = resources.clone();
        let baseline = previous
            .as_ref()
            .map(|agent| (session_record.clone(), agent.clone()));
        let (started, opening) = tokio::sync::oneshot::channel();
        tokio::spawn(async move {
            let events = &business.events;
            let mut started = Some(started);
            let operation = {
                let operation = std::panic::AssertUnwindSafe(async {
                    let account = business
                        .connections
                        .acquire_for_business(&definition, expected_connection_revision)
                        .map_err(|_| {
                            projection::preparation("ACP account connection is closing or stale")
                        })?;
                    let workspace_cancel = resources.cancellation.child_token();
                    let ready_cancel = resources.cancellation.child_token();
                    let workspace_task = MemberWorkspace {
                        project: &project,
                        thread_id: &thread_id,
                        session: &session_record,
                        business_root: &business_root,
                        cwd: cwd.as_deref(),
                        verify_recovery: matches!(intent, AcpOpenIntent::Recover { .. }),
                        usage,
                        config: &business.config,
                    }
                    .prepare(&business.factory, &resources, &workspace_cancel);
                    let (usage, cwd, prepared) = prepare_business_connection(
                        &account,
                        workspace_task,
                        &workspace_cancel,
                        &ready_cancel,
                    )
                    .await?;
                    if let Some(lease) = initial.as_ref().and_then(|root| root.lease.as_ref()) {
                        business
                            .factory
                            .confirm_acp_worktree(lease, &usage, &preparation)
                            .await
                            .map_err(|error| projection::preparation(&error.to_string()))?;
                    }
                    let observer = business
                        .observe_member(MemberProtocol {
                            role: &role,
                            owner: &owner,
                            identity: &identity,
                            resources: &resources,
                            delegation: crate::DelegationSettings {
                                mode: session_record.delegation_mode,
                                preference: session_record.delegation_preference,
                            },
                            cwd: &cwd,
                            intent,
                            requested_mode,
                            expected_server_version: prepared.expected_version,
                            statistics: resources.bind_statistics(
                                &business.statistics,
                                &identity,
                                &definition,
                                session_origin,
                            ),
                            frozen_root: initial
                                .as_ref()
                                .map(|root| (root.draft.clone(), session_record.clone())),
                        })
                        .await?;
                    // The original window is owned before protocol IO starts.
                    let _ = started
                        .take()
                        .expect("single observation")
                        .send(Ok(observer));
                    let publication = resources.open_publication.lock().await;
                    resources
                        .start(account, prepared.protocol, usage)
                        .await
                        .map_err(|_| projection::preparation("ACP business launch failed"))?;
                    let session = resources
                        .session()
                        .map_err(|_| projection::preparation("ACP is not initialized"))?;
                    let mut outcome = tokio::select! {
                        biased;
                        result = session.open_outcome() => result,
                        () = resources.cancellation.cancelled() => {
                            resources.begin_close(crate::session::ClosePurpose::Preserve);
                            session.open_outcome().await
                        },
                    };
                    if matches!(outcome, sdk::OpenOutcome::Unknown(_)) {
                        resources.begin_close(crate::session::ClosePurpose::Preserve);
                        outcome = session.open_outcome().await;
                    }
                    let opened = match outcome {
                        sdk::OpenOutcome::Opened(response) => response,
                        sdk::OpenOutcome::NotDispatched(error)
                        | sdk::OpenOutcome::ExplicitlyRejected(error)
                        | sdk::OpenOutcome::Unknown(error) => {
                            return Err(projection::failure(error));
                        }
                    };
                    let remote_id = &opened.session_id;
                    if let Some(remote_claim) = remote_claim {
                        resources.retain_remote_claim(remote_claim).await;
                    }
                    resources.retain_remote_session(&remote_id.0);
                    let reference = AcpSessionReference {
                        account_id: definition.id.clone(),
                        acp_session_id: remote_id.to_string(),
                        cwd: cwd.clone(),
                    };
                    let backend = AgentBackend::Acp {
                        reference: reference.clone(),
                    };
                    let mut agent = previous.unwrap_or_else(|| AgentDirectoryRecord {
                        agent_id,
                        thread_id,
                        session_id: session_record.session_id.clone(),
                        parent_agent_id: identity.parent_agent_id.as_ref().map(ToString::to_string),
                        role,
                        title,
                        backend: backend.clone(),
                        explicitly_closed: false,
                        created_at: now,
                        updated_at: now,
                    });
                    agent.backend = backend;
                    agent.updated_at = crate::studio::ids::unix_seconds();
                    if identity.parent_agent_id.is_none() {
                        session_record.updated_at = agent.updated_at;
                    }
                    // Preserve a successful peer identity even if final publication loses to close.
                    resources
                        .retain_association(events.clone(), session_record, agent, baseline)
                        .await;
                    let configuration_result = if let Some(root) = initial.as_ref() {
                        let draft = root.draft.clone();
                        let journal_reference = reference.clone();
                        let saved = tokio::task::spawn_blocking(move || {
                            draft.advance(crate::studio::DraftStartState::BackendReady {
                                reference: journal_reference,
                            })
                        })
                        .await
                        .map_err(anyhow::Error::from)
                        .and_then(|result| result);
                        let configured = if let Err(error) = saved {
                            // The association owner above still owes settlement.
                            tracing::warn!(%error, "ACP open journal write failed");
                            Err(projection::preparation(
                                "ACP session opened but its journal could not be saved",
                            ))
                        } else {
                            let applied = initial_config::apply(
                                session,
                                &root.selections,
                                &root.textual_config,
                                root.legacy_mode.clone(),
                                initial_config::ApplyMode::Strict,
                            )
                            .await
                            .map_err(projection::failure);
                            match applied {
                                Ok(report) => {
                                    let paths = business.store.product().paths().clone();
                                    let saved_thread_id = identity.thread_id.to_string();
                                    let saved_account_id = definition.id.clone();
                                    if let Err(error) = business
                                        .config_store
                                        .record_initial(
                                            paths,
                                            saved_thread_id.clone(),
                                            saved_account_id,
                                            report.applied_selections,
                                            report.applied_legacy_mode,
                                        )
                                        .await
                                    {
                                        tracing::warn!(
                                            thread_id = %saved_thread_id,
                                            %error,
                                            "ACP initial config applied on peer, but persisting desired config failed"
                                        );
                                        Err(projection::preparation(&format!(
                                            "ACP initial config succeeded on peer, but saving session config failed: {error}"
                                        )))
                                    } else {
                                        Ok(())
                                    }
                                }
                                Err(error) => Err(error),
                            }
                        };
                        if let Some((observation_id, cached)) = &root.cached_configuration
                            && (opened.config_options != cached.config_options
                                || opened.modes != cached.modes
                                || configured.is_err())
                        {
                            business
                                .connections
                                .expire_initial_configuration(
                                    &definition.id,
                                    cached.connection_revision,
                                    *observation_id,
                                )
                                .await;
                        }
                        configured
                    } else {
                        let persist_inheritance =
                            inherited_config.as_ref().is_some_and(|defaults| defaults.persist);
                        let paths = business.store.product().paths().clone();
                        let load_thread_id = identity.thread_id.to_string();
                        let saved = match inherited_config {
                            Some(defaults) => Some(defaults.config),
                            None if new_child => None,
                            None => match business
                                .config_store
                                .load(paths, load_thread_id.clone())
                                .await
                            {
                                Ok(saved) => saved,
                                Err(error) => {
                                    tracing::warn!(
                                        thread_id = %load_thread_id,
                                        %error,
                                        "failed to load saved ACP desired config on reopen; continuing with peer defaults"
                                    );
                                    None
                                }
                            },
                        };
                        if let Some(saved) = saved.filter(|cfg| {
                            cfg.account_id == definition.id && !cfg.is_empty()
                        }) {
                            let replay = initial_config::apply(
                                session,
                                &saved.selections,
                                &[],
                                saved.legacy_mode.clone(),
                                initial_config::ApplyMode::BestEffort,
                            );
                            // Retain the opened peer identity even if replay hangs. The
                            // original SDK driver closes its admitted RPC independently.
                            let applied = tokio::select! { biased;
                                () = resources.cancellation.cancelled() => Default::default(),
                                result = replay => result.unwrap_or_default(),
                            };
                            // Load/Resume/Recover replay is strictly read-only so transient peer
                            // option differences never overwrite saved user intent on disk.
                            // Only persist inherited selections for a newly created child thread.
                            if persist_inheritance
                                && (!applied.applied_selections.is_empty()
                                    || applied.applied_legacy_mode.is_some())
                            {
                                let paths = business.store.product().paths().clone();
                                let save_thread_id = identity.thread_id.to_string();
                                let save_account_id = definition.id.clone();
                                if let Err(error) = business
                                    .config_store
                                    .record_initial(
                                        paths,
                                        save_thread_id.clone(),
                                        save_account_id,
                                        applied.applied_selections,
                                        applied.applied_legacy_mode,
                                    )
                                    .await
                                {
                                    tracing::warn!(
                                        thread_id = %save_thread_id,
                                        %error,
                                        "failed to persist inherited ACP desired config for child thread"
                                    );
                                }
                            }
                        }
                        Ok(())
                    };
                    if let Some(source) = prepared.throughput_source {
                        resources
                            .start_measurement_worker(source, session, &remote_id.0)
                            .await;
                    }
                    drop(publication);
                    resources.settle_association().await.map_err(|error| {
                        let mut failure = projection::preparation(&error.to_string());
                        failure.kind = AcpBusinessFailureKind::Publication;
                        failure
                    })?;
                    // Install the child report gate before any business caller
                    // can submit through the published Session member.
                    owner
                        .bind_acp_result_delivery(&identity, &resources)
                        .await
                        .map_err(|error| projection::preparation(&error.to_string()))?;
                    preparation
                        .publish(new_child)
                        .map_err(|_| projection::preparation("ACP publication was closed"))?;
                    if identity.parent_agent_id.is_none() {
                        if let Some(record) = business
                            .store
                            .thread_preparation(identity.thread_id.as_str())
                            .await
                            .map_err(|error| projection::preparation(&error.to_string()))?
                            && !record.published
                        {
                            business
                                .store
                                .publish_preparation(identity.thread_id.as_str())
                                .await
                                .map_err(|error| projection::preparation(&error.to_string()))?;
                        }
                        resources
                            .start_title_projection(
                                events.clone(),
                                identity.thread_id.to_string(),
                                reference,
                                session.title_changes(),
                            )
                            .await;
                        resources.start_interaction_wakeups().await;
                    }
                    if let Some(root) = initial.take() {
                        let _ = root.configuration.send(configuration_result);
                    }
                    Ok::<_, AcpBusinessFailure>(())
                })
                .catch_unwind();
                tokio::pin!(operation);
                tokio::select! {
                    result = &mut operation => result,
                    () = async {
                        match cancellation {
                            Some(cancellation) => cancellation.cancelled_owned().await,
                            None => std::future::pending::<()>().await,
                        }
                    } => {
                        if !new_child
                            || owner.0.state().session.is_unpublished_child(identity.thread_id.as_str())
                        {
                            resources.cancel();
                        }
                        operation.await
                    }
                }
            };
            let mut result = operation
                .unwrap_or_else(|_| Err(projection::preparation("ACP preparation panicked")));
            if result.is_err() {
                let outcome = resources.close().await;
                if let (Err(error), Some(exit)) = (&mut result, &outcome.exit) {
                    error.auth_methods = projection::methods(exit.auth_methods.clone());
                }
                if outcome.local_complete()
                    && let (Some(root), Err(error)) = (&initial, &result)
                {
                    let known = match resources.session() {
                        Ok(session) => matches!(
                            session.open_outcome().await,
                            sdk::OpenOutcome::NotDispatched(_)
                                | sdk::OpenOutcome::ExplicitlyRejected(_)
                        ),
                        Err(_) => true,
                    };
                    if known {
                        let draft = root.draft.clone();
                        let failure = error.clone();
                        if let Err(error) =
                            tokio::task::spawn_blocking(move || draft.reject_acp_open(failure))
                                .await
                                .map_err(anyhow::Error::from)
                                .and_then(|result| result)
                        {
                            tracing::warn!(%error, "unable to record the rejected ACP session open");
                        }
                    }
                }
            }
            // A settled attempt can be retried after its original reservation has drained.
            drop(preparation);
            let early_failure = started.map(|started| {
                let error =
                    result.as_ref().err().cloned().unwrap_or_else(|| {
                        projection::preparation("ACP observation was not prepared")
                    });
                (started, error)
            });
            publication.send_replace(Some(result));
            if let Some((started, error)) = early_failure {
                let _ = started.send(Err(error));
            }
        });
        Ok(PendingOpen {
            target: accepted,
            resources: resources_for_result,
            opening,
        })
    }

    async fn observe_member(
        &self,
        member: MemberProtocol<'_>,
    ) -> Result<Option<sdk::Observer>, AcpBusinessFailure> {
        let MemberProtocol {
            role,
            owner,
            identity,
            resources,
            delegation,
            cwd,
            intent,
            requested_mode,
            expected_server_version,
            statistics,
            frozen_root,
        } = member;
        let res_dir = self
            .store
            .product()
            .session_resources_dir_for(&resources.workspace_id, identity.thread_id.as_str())
            .map_err(|error| projection::preparation(&error.to_string()))?;
        let wp_owner = super::super::AcpWorkflowPlanOwner::load_or_init(
            identity.thread_id.to_string(),
            identity.parent_agent_id.is_none(),
            res_dir,
            self.factory.thread_modes().clone(),
            requested_mode,
        )
        .await
        .map_err(|error| projection::preparation(&error.to_string()))?;
        let prepare = crate::studio::runtime::acp_host_mcp::prepare_open(
            owner,
            identity,
            role,
            resources,
            cwd,
            delegation,
            crate::studio::runtime::acp_host_mcp::HostMcpServices {
                config: &self.config,
                store: &self.store,
                references: self.factory.desktop_reference_history(),
                instructions: self.factory.instructions(),
                bus: self.factory.bus().clone(),
            },
        )
        .await
        .map_err(|error| projection::preparation(&error.to_string()))?;
        let prepare: sdk::PrepareOpen = if let Some((draft, session)) = frozen_root {
            Arc::new(move |capabilities| {
                let prepare = prepare(capabilities);
                let draft = draft.clone();
                let session = session.clone();
                Box::pin(async move {
                    let setup = prepare.await?;
                    tokio::task::spawn_blocking(move || draft.begin_acp_open(session))
                        .await
                        .map_err(|error| sdk::Error::Preparation(error.to_string()))?
                        .map_err(|error| sdk::Error::Preparation(error.to_string()))?;
                    Ok(setup)
                })
            })
        } else {
            prepare
        };
        resources
            .retain_workflow_plan(wp_owner)
            .map_err(|error| projection::preparation(&error.to_string()))?;
        let intent = match intent {
            AcpOpenIntent::New => sdk::Open::New,
            AcpOpenIntent::Load { session_id: id } => sdk::Open::Load(id.into()),
            AcpOpenIntent::Resume { session_id: id } => sdk::Open::Resume(id.into()),
            AcpOpenIntent::Recover { session_id: id } => sdk::Open::Recover(id.into()),
        };
        resources
            .observe(sdk::OpenRequest {
                cwd: cwd.to_owned(),
                intent,
                prepare: Some(prepare),
                expected_server_version,
                on_text_performance: None,
                statistics,
                cleanup: pl_acp::auth::CleanupBudget::new(std::time::Duration::from_secs(5)),
            })
            .await
            .map_err(|_| projection::preparation("ACP observation could not be installed"))
    }
}

struct MemberWorkspace<'a> {
    project: &'a WorkspaceRecord,
    thread_id: &'a str,
    session: &'a SessionDirectoryRecord,
    business_root: &'a str,
    cwd: Option<&'a str>,
    verify_recovery: bool,
    usage: Option<WorkspaceUsageLease>,
    config: &'a crate::config::ConfigRuntime,
}

impl MemberWorkspace<'_> {
    async fn prepare(
        self,
        factory: &StudioThreadFactory,
        resources: &AcpResources,
        cancellation: &CancellationToken,
    ) -> Result<(WorkspaceUsageLease, String), AcpBusinessFailure> {
        let usage = match self.usage {
            Some(usage) => usage,
            None => factory
                .reserve_workspace_use(self.thread_id, self.project)
                .await
                .map_err(|_| projection::preparation("ACP workspace admission failed"))?,
        };
        if self.verify_recovery {
            factory
                .verify_acp_workspace(self.thread_id, self.project, self.business_root)
                .await
                .map_err(|error| projection::preparation(&error.to_string()))?;
        }
        let cwd = factory
            .prepare_acp_protocol_cwd(self.thread_id, self.project, self.business_root, self.cwd)
            .await
            .map_err(|error| projection::preparation(&error.to_string()))?;
        {
            let workspace_config = self
                .config
                .read()
                .map_err(|error| projection::preparation(&error.to_string()))?
                .config;
            let binding = factory
                .prepare_acp_workspace(crate::studio::thread_factory::AcpWorkspaceRequest {
                    id: self.thread_id,
                    project: self.project,
                    business_root: self.business_root,
                    usage: &usage,
                    session_mode: self.session.workspace_mode,
                    config: &workspace_config,
                    cancellation,
                })
                .await
                .map_err(|error| projection::preparation(&error.to_string()))?;
            let tools = crate::studio::runtime::acp_workspace_tools::WorkspaceTools::new(
                binding,
                &workspace_config,
            );
            resources
                .retain_workspace_tools(tools, usage.clone())
                .await
                .map_err(|error| projection::preparation(&error.to_string()))?;
            // The member's own MCP generation is registered on the original resources before the
            // `required` handshake, so a failed or cancelled open still closes it. Ineligible
            // members (capability off, write-protected role) never start an upstream process.
            let workspace_tools = resources
                .workspace_tools()
                .ok_or_else(|| projection::preparation("ACP workspace tools are missing"))?;
            factory
                .prepare_acp_thread_mcp(
                    resources,
                    &workspace_tools,
                    crate::studio::thread_factory::acp_mcp::AcpMcpRequest {
                        thread_id: self.thread_id,
                        project: self.project,
                        cancellation,
                    },
                )
                .await
                .map_err(|error| projection::preparation(&error.to_string()))?;
        }
        if cancellation.is_cancelled() {
            return Err(projection::preparation("ACP preparation cancelled"));
        }
        Ok::<_, AcpBusinessFailure>((usage, cwd))
    }
}

async fn prepare_business_connection(
    account: &AccountConnection,
    workspace: impl Future<Output = Result<(WorkspaceUsageLease, String), AcpBusinessFailure>>,
    workspace_cancel: &CancellationToken,
    ready_cancel: &CancellationToken,
) -> Result<(WorkspaceUsageLease, String, PreparedConnection), AcpBusinessFailure> {
    let ready_task = async {
        tokio::select! {
            biased;
            () = ready_cancel.cancelled() => {
                Err(projection::preparation("ACP preparation cancelled"))
            }
            result = account.ready_business() => result,
        }
    };
    let (workspace_result, prepared_result) = tokio::join!(
        async {
            let result = workspace.await;
            if result.is_err() && !workspace_cancel.is_cancelled() {
                ready_cancel.cancel();
            }
            result
        },
        async {
            let result = ready_task.await;
            if result.is_err() && !ready_cancel.is_cancelled() {
                workspace_cancel.cancel();
            }
            result
        }
    );
    match (workspace_result, prepared_result) {
        (Ok((usage, cwd)), Ok(prepared)) => Ok((usage, cwd, prepared)),
        (Ok(_), Err(error)) | (Err(error), Ok(_)) => Err(error),
        (Err(workspace_error), Err(prepared_error)) => {
            if !ready_cancel.is_cancelled() {
                Err(prepared_error)
            } else {
                Err(workspace_error)
            }
        }
    }
}
