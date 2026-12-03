use std::sync::Arc;

use crate::acp_schema::ContentBlock;
use crate::protocol::*;
use crate::{AcpSessionReference, AgentBackend};
use anyhow::{Context, Result, ensure};
use pl_acp::session as sdk;

mod composer;
pub use composer::PreparedAcpComposer;
mod open;

use open::{MemberOpen, PendingOpen};

use super::{AcpResources, AcpSessionCompletion, AcpSessionObservation, projection};
use crate::studio::records::{
    AcpDirectoryTitle, AcpTitleLabel, AgentDirectoryRecord, SessionDirectoryRecord,
};
use crate::studio::runtime::StudioRuntime;
use crate::studio::runtime::thread_title::provisional_title;

/// An accepted product member and its SDK observation, when available.
pub struct AcpSessionOpen {
    pub target: AcpSessionTarget,
    pub observation: Option<AcpSessionObservation>,
    pub completion: AcpSessionCompletion,
    pub history_incomplete: bool,
    pub active_run: Option<AcpRunId>,
    pub info_snapshot: Option<AcpSessionInfoSnapshot>,
    pub workflow_state: Option<AcpWorkflowStateSnapshot>,
    pub active_skills: Vec<String>,
}

/// Immutable leases of existing service owners; never holds a StudioRuntime or SessionTable.
#[derive(Clone)]
pub(crate) struct AcpBusinessOwner {
    factory: crate::studio::StudioThreadFactory,
    config: crate::config::ConfigRuntime,
    store: crate::studio::StudioStore,
    events: crate::studio::ProductEventBus,
    connections: crate::studio::runtime::acp_accounts::AcpAccountRuntime,
    thread_modes: crate::mode::ThreadModeManager,
    /// 唯一统计服务的句柄。`None` 只出现在组合根（`lifecycle/builder.rs`）尚未把它交给
    /// 安装到 `SessionTable` 的 owner 时：此时 ACP 照常执行，但 prompt 不会被记录。
    statistics: Option<crate::studio::runtime::statistics::StatisticsService>,
}

enum OpenAttempt {
    Preparing(PendingOpen),
    Resident(Box<AcpSessionOpen>),
    AwaitPreparation(AcpSessionCompletion),
    Retire {
        owner: crate::thread_assembler::SessionRuntime,
        thread_id: String,
        resources: Arc<AcpResources>,
    },
}

impl StudioRuntime {
    pub async fn open_acp_session(&self, request: OpenAcpSessionRequest) -> Result<AcpSessionOpen> {
        loop {
            match self.begin_acp_open(&request).await? {
                OpenAttempt::Preparing(pending) => return pending.observe().await,
                OpenAttempt::Resident(open) => return Ok(*open),
                OpenAttempt::AwaitPreparation(completion) => completion.wait().await?,
                OpenAttempt::Retire {
                    owner,
                    thread_id,
                    resources,
                } => {
                    // A dead connection can still be settling an admitted prompt.
                    // Wait for its driver to finish without sending a cancel or holding admission.
                    if let Ok(session) = resources.session() {
                        session.wait_for_termination().await;
                    }
                    owner.retire_acp_instance(&thread_id, &resources).await?;
                }
            }
        }
    }

    async fn begin_acp_open(&self, request: &OpenAcpSessionRequest) -> Result<OpenAttempt> {
        let recovering = matches!(request.intent, AcpOpenIntent::Recover { .. });
        if recovering && request.thread_id.is_none() {
            return Err(projection::preparation("ACP recovery requires a product member").into());
        }
        ensure!(!self.shutdown_committed(), "Studio is shutting down");
        let project = self
            .store
            .read_project(&request.workspace_id)
            .await?
            .context("ACP workspace is missing")?;
        // A new private root must register before project archive freezes its scope.
        // Reopening an existing member is ordered by that member's own admission gate.
        let _new_root_admission = if request.thread_id.is_none() {
            Some(self.thread_lifecycle_admission().await?)
        } else {
            None
        };
        self.ensure_project_thread_admission_open(&project.id)?;
        let mut _member_admission = None;
        let existing = request
            .thread_id
            .as_deref()
            .map(|id| {
                self.agent_facility
                    .product_events
                    .directory_facts(id)
                    .context("ACP product member is missing")
            })
            .transpose()?;
        let (mut session_record, previous, agent_id, thread_id) = if let Some((session, agent)) =
            existing
        {
            validate_existing_member(request, &session, &agent)?;
            let owner = self
                .sessions
                .materialize(&crate::SessionId::new(session.session_id.clone())?)?;
            // The existing per-member admission permit serializes cold preparation
            // registration, not protocol open or product publication.
            _member_admission = Some(tokio::select! {
                biased;
                () = self.shutdown_latch.committed() => return Err(projection::failure(sdk::Error::Closed).into()),
                permit = owner.agent_operation(&agent.thread_id) => permit,
            });
            let (session, agent) = self
                .agent_facility
                .product_events
                .directory_facts(&agent.thread_id)
                .context("ACP product member is missing")?;
            let reference = validate_existing_member(request, &session, &agent)?;
            owner.ensure_acp_recovery_admitted(&agent.thread_id)?;
            self.ensure_project_thread_admission_open(&project.id)?;
            let resident = owner.resident_acp(&agent.thread_id)?;
            if !recovering && let Some(acp) = &resident {
                let observation = acp.take_observation().await;
                return Ok(OpenAttempt::Resident(Box::new(
                    observe_resident(&session, &agent, acp, observation, None).await,
                )));
            }
            let id = match &request.intent {
                AcpOpenIntent::Load { session_id: id }
                | AcpOpenIntent::Resume { session_id: id }
                | AcpOpenIntent::Recover { session_id: id } => id,
                AcpOpenIntent::New | AcpOpenIntent::Draft { .. } => {
                    anyhow::bail!("existing ACP association requires Load, Resume, or Recover")
                }
            };
            let business_root = self
                .thread_factory
                .acp_business_root(&agent.thread_id, &session);
            if recovering {
                let expected_cwd = self.thread_factory.acp_protocol_cwd(
                    &agent.thread_id,
                    &project,
                    &business_root,
                )?;
                if id != &reference.acp_session_id || expected_cwd.to_str() != Some(&reference.cwd)
                {
                    return Err(projection::preparation(
                        "ACP remote session reference or protocol working directory differs",
                    )
                    .into());
                }
                if let Some(acp) = resident {
                    return recover_resident(&session, &agent, owner, acp).await;
                }
            } else {
                ensure!(
                    id == &reference.acp_session_id
                        && (project.ssh_alias.is_some()
                            || agent.parent_agent_id.is_some()
                            || reference.cwd == session.workspace_path),
                    "ACP remote session reference differs"
                );
                self.thread_factory
                    .verify_acp_workspace(&agent.thread_id, &project, &business_root)
                    .await?;
            }
            let agent_id = agent.agent_id.clone();
            let thread_id = agent.thread_id.clone();
            (session, Some(agent), agent_id, thread_id)
        } else {
            let (session, agent_id, thread_id) = self.new_acp_root(request, &project)?;
            (session, None, agent_id, thread_id)
        };
        // Freeze exactly once. No asynchronous stage rereads or changes the definition.
        let definition = self
            .config_runtime
            .resolve_acp_definition(&request.account_id, request.expected_connection_revision)?;
        if previous.is_none() {
            session_record.title = match &request.intent {
                AcpOpenIntent::New | AcpOpenIntent::Draft { .. } => provisional_title(""),
                AcpOpenIntent::Load { .. } | AcpOpenIntent::Resume { .. } => {
                    definition.display_name.clone()
                }
                AcpOpenIntent::Recover { .. } => unreachable!("recovery requires membership"),
            };
        }
        let identity = crate::AgentThreadIdentity {
            session_id: crate::SessionId::new(session_record.session_id.clone())?,
            agent_id: crate::AgentId::new(agent_id.clone())?,
            parent_agent_id: previous
                .as_ref()
                .and_then(|agent| agent.parent_agent_id.as_ref())
                .map(|id| crate::AgentId::new(id.clone()))
                .transpose()?,
            thread_id: crate::ThreadId::new(thread_id.clone())?,
        };
        let owner = self.sessions.materialize(&identity.session_id)?;
        let business = AcpBusinessOwner::new(
            self.thread_factory.clone(),
            self.config_runtime.clone(),
            self.store.clone(),
            self.agent_facility.product_events.clone(),
            self.acp_accounts.clone(),
            self.thread_modes.clone(),
        )
        .with_statistics(self.statistics.clone());
        let cwd = match &previous {
            Some(agent) => match &agent.backend {
                AgentBackend::Acp { reference } => Some(reference.cwd.clone()),
                _ => unreachable!("ACP association checked"),
            },
            None => None,
        };
        let business_root = self
            .thread_factory
            .acp_business_root(&thread_id, &session_record);
        let role = previous.as_ref().map_or_else(
            || crate::config::ROOT_AGENT_ROUTE_KEY.into(),
            |agent| agent.role.clone(),
        );
        let title = previous.as_ref().and_then(|agent| agent.title.clone());
        ensure!(!self.shutdown_committed(), "Studio is shutting down");
        self.ensure_project_thread_admission_open(&project.id)?;
        let pending = business.begin_open(MemberOpen {
            owner,
            identity,
            project,
            definition,
            session_record,
            previous,
            intent: request.intent.clone(),
            cwd,
            business_root,
            role,
            title,
            usage: None,
            cancellation: None,
        })?;
        Ok(OpenAttempt::Preparing(pending))
    }

    fn new_acp_root(
        &self,
        request: &OpenAcpSessionRequest,
        project: &crate::studio::WorkspaceRecord,
    ) -> Result<(SessionDirectoryRecord, String, String)> {
        let now = crate::studio::ids::unix_seconds();
        let session_id = crate::studio::ids::new_id("session");
        let agent_id = crate::studio::ids::new_id("agent");
        let thread_id = crate::studio::ids::new_id("acp");
        let delegation = self.config_runtime.read()?.config.delegation;
        let (workspace_mode, delegation_mode, delegation_preference) = match &request.intent {
            AcpOpenIntent::Draft {
                workspace_mode,
                delegation_mode,
                delegation_preference,
                mode: _,
            } => (
                *workspace_mode,
                delegation_mode.unwrap_or(delegation.mode),
                delegation_preference.unwrap_or(delegation.preference),
            ),
            _ => (
                crate::ThreadWorkspaceMode::Local,
                delegation.mode,
                delegation.preference,
            ),
        };
        Ok((
            SessionDirectoryRecord {
                session_id: session_id.clone(),
                root_agent_id: agent_id.clone(),
                workspace_id: request.workspace_id.clone(),
                title: request.account_id.clone(),
                acp_title: Some(AcpDirectoryTitle {
                    label: match &request.intent {
                        AcpOpenIntent::New | AcpOpenIntent::Draft { .. } => {
                            AcpTitleLabel::AwaitingInput
                        }
                        AcpOpenIntent::Load { .. } | AcpOpenIntent::Resume { .. } => {
                            AcpTitleLabel::Fallback
                        }
                        AcpOpenIntent::Recover { .. } => {
                            unreachable!("recovery requires membership")
                        }
                    },
                    peer: None,
                }),
                native_mode: None,
                workspace_mode,
                delegation_mode,
                delegation_preference,
                workspace_path: project.path.clone(),
                created_at: now,
                updated_at: now,
                last_user_message_at: None,
                archived: false,
            },
            agent_id,
            thread_id,
        ))
    }

    fn business_resources(
        &self,
        target: &AcpSessionTarget,
    ) -> Result<Arc<AcpResources>, AcpBusinessFailure> {
        let id = crate::SessionId::new(target.session_id.clone())
            .map_err(|_| projection::failure(sdk::Error::Stale))?;
        let owner = self
            .sessions
            .get(&id)
            .ok_or_else(|| projection::failure(sdk::Error::Closed))?;
        owner
            .acp_resources(&target.thread_id, &target.agent_id, target.instance)
            .map_err(|error| {
                projection::failure(match error {
                    crate::thread_assembler::ThreadAssemblyError::Preparing(_) => {
                        sdk::Error::NotReady
                    }
                    crate::thread_assembler::ThreadAssemblyError::Closed => sdk::Error::Closed,
                    crate::thread_assembler::ThreadAssemblyError::UnsupportedBackend { .. } => {
                        sdk::Error::Unsupported
                    }
                    _ => sdk::Error::Stale,
                })
            })
    }

    /// Publishes the prepared association with a provisional title from the frozen user text.
    pub async fn commit_acp_draft(
        &self,
        target: AcpSessionTarget,
        first_prompt_text: &str,
    ) -> Result<(), AcpBusinessFailure> {
        let resources = self.business_resources(&target)?;
        resources.completion.wait().await?;
        resources
            .commit_draft(&self.agent_facility.product_events, first_prompt_text)
            .await
            .map_err(|error| projection::preparation(&error.to_string()))?;
        resources.start_interaction_wakeups().await;
        Ok(())
    }

    pub async fn prompt_acp_session(
        &self,
        target: AcpSessionTarget,
        content: Vec<ContentBlock>,
    ) -> Result<AcpRunId, AcpBusinessFailure> {
        let resources = self.business_resources(&target)?;
        resources
            .ensure_input_ready()
            .map_err(projection::failure)?;
        if !resources.association_published().await {
            return Err(projection::failure(sdk::Error::NotReady));
        }
        let first = self.acp_first_prompt_reference(&target);
        let Some(reference) = first else {
            return submit_acp_prompt(&resources, AcpPrompt::User(content))
                .await
                .map(projection::run);
        };
        let events = self.agent_facility.product_events.clone();
        // The lifecycle worker owns first-input admission and its fallback label
        // even if the caller stops waiting.
        self.run_thread_lifecycle_operation(async move {
            let title_prompt = content
                .iter()
                .filter_map(|block| match block {
                    ContentBlock::Text(text) => Some(text.text.as_str()),
                    _ => None,
                })
                .collect::<Vec<_>>()
                .join("\n");
            let result = submit_acp_prompt(&resources, AcpPrompt::User(content)).await;
            if result.is_ok() {
                record_acp_prompt_title(
                    &resources,
                    &events,
                    &target,
                    Some(reference),
                    &title_prompt,
                )
                .await;
            }
            Ok(result.map(projection::run))
        })
        .await
        .map_err(|error| {
            if self.shutdown_committed() {
                projection::failure(sdk::Error::Closed)
            } else {
                projection::preparation(&error.to_string())
            }
        })?
    }

    fn acp_first_prompt_reference(&self, target: &AcpSessionTarget) -> Option<AcpSessionReference> {
        self.agent_facility
            .product_events
            .directory_facts(&target.thread_id)
            .and_then(|(session, agent)| {
                if !agent.is_root_agent()
                    || session.acp_title?.label != AcpTitleLabel::AwaitingInput
                {
                    return None;
                }
                match agent.backend {
                    AgentBackend::Acp { reference } => Some(reference),
                    _ => None,
                }
            })
    }

    pub async fn replace_acp_session(
        &self,
        target: AcpSessionTarget,
        run: AcpRunId,
        content: Vec<ContentBlock>,
    ) -> Result<AcpRunId, AcpBusinessFailure> {
        let resources = self.business_resources(&target)?;
        resources
            .ensure_input_ready()
            .map_err(projection::failure)?;
        let (host_context, host_state) = workflow_host_context(&resources).await?;
        resources
            .session()
            .map_err(|_| projection::failure(sdk::Error::NotReady))?
            .replace_with_admission(
                sdk::RunId {
                    instance: run.instance,
                    sequence: run.sequence,
                },
                content,
                host_context,
                resources.retain_host_state_on_admission(host_state),
            )
            .await
            .map(projection::run)
            .map_err(projection::failure)
    }
    pub async fn interrupt_acp_session(
        &self,
        target: AcpSessionTarget,
        run: AcpRunId,
    ) -> Result<(), AcpBusinessFailure> {
        let resources = self.business_resources(&target)?;
        resources
            .session()
            .map_err(|_| projection::failure(sdk::Error::NotReady))?
            .interrupt(sdk::RunId {
                instance: run.instance,
                sequence: run.sequence,
            })
            .await
            .map_err(projection::failure)
    }
    pub async fn configure_acp_session(
        &self,
        target: AcpSessionTarget,
        id: SessionConfigId,
        value: SessionConfigOptionValue,
    ) -> Result<(), AcpBusinessFailure> {
        let resources = self.business_resources(&target)?;
        resources
            .ensure_input_ready()
            .map_err(projection::failure)?;
        resources
            .session()
            .map_err(|_| projection::failure(sdk::Error::NotReady))?
            .set_config(id, value)
            .await
            .map_err(projection::failure)
    }
    pub async fn set_acp_session_mode(
        &self,
        target: AcpSessionTarget,
        mode: SessionModeId,
    ) -> Result<(), AcpBusinessFailure> {
        let resources = self.business_resources(&target)?;
        resources
            .ensure_input_ready()
            .map_err(projection::failure)?;
        resources
            .session()
            .map_err(|_| projection::failure(sdk::Error::NotReady))?
            .set_mode(mode)
            .await
            .map_err(projection::failure)
    }
    pub async fn set_acp_thread_mode(
        &self,
        target: AcpSessionTarget,
        mode_id: crate::mode::ThreadModeId,
    ) -> Result<AcpWorkflowStateSnapshot, AcpBusinessFailure> {
        let resources = self.business_resources(&target)?;
        resources
            .ensure_input_ready()
            .map_err(projection::failure)?;
        let snapshot = resources
            .session()
            .map_err(|_| projection::failure(sdk::Error::NotReady))?
            .snapshot()
            .await
            .map_err(projection::failure)?;
        if snapshot.closing || !snapshot.ready || snapshot.active_run.is_some() {
            return Err(projection::failure(sdk::Error::Busy));
        }
        let wp = resources
            .workflow_plan
            .get()
            .ok_or_else(|| projection::preparation("ACP workflow owner is unavailable"))?;
        let normalized = mode_id.legacy_builtin_replacement().unwrap_or(mode_id);
        let catalog = self.thread_modes.snapshot();
        let registered = catalog
            .mode(&normalized)
            .ok_or_else(|| projection::failure(sdk::Error::InvalidOption))?;
        wp.set_mode(normalized, &registered)
            .await
            .map_err(|error| projection::preparation(&error.to_string()))
    }
    pub async fn answer_acp_permission(
        &self,
        target: AcpSessionTarget,
        id: AcpPermissionId,
        option: Option<PermissionOptionId>,
    ) -> Result<(), AcpBusinessFailure> {
        let resources = self.business_resources(&target)?;
        resources
            .session()
            .map_err(|_| projection::failure(sdk::Error::NotReady))?
            .answer_permission(
                sdk::PermissionId {
                    instance: id.instance,
                    sequence: id.sequence,
                },
                option,
            )
            .await
            .map_err(projection::failure)
    }

    pub async fn answer_acp_host_interaction(
        &self,
        target: AcpSessionTarget,
        interaction_id: String,
        answer: AcpHostInteractionAnswer,
    ) -> Result<(), AcpBusinessFailure> {
        let resources = self.business_resources(&target)?;
        resources
            .ensure_input_ready()
            .map_err(projection::failure)?;
        let owner = resources
            .workflow_plan
            .get()
            .ok_or_else(|| projection::failure(sdk::Error::NotReady))?;
        owner
            .answer_interaction(&interaction_id, answer)
            .await
            .map_err(|error| projection::preparation(&error.to_string()))
    }
    pub async fn list_acp_sessions(
        &self,
        target: AcpSessionTarget,
        request: ListSessionsRequest,
    ) -> Result<ListSessionsResponse, AcpBusinessFailure> {
        let resources = self.business_resources(&target)?;
        let events = &self.agent_facility.product_events;
        let source = events
            .directory_facts(&target.thread_id)
            .and_then(|(_, agent)| {
                let AgentBackend::Acp { reference } = agent.backend else {
                    return None;
                };
                request
                    .cwd
                    .as_deref()
                    .is_none_or(|cwd| cwd.to_str() == Some(reference.cwd.as_str()))
                    .then_some(reference)
            });
        let response = resources
            .session()
            .map_err(|_| projection::failure(sdk::Error::NotReady))?
            .list(request)
            .await
            .map_err(projection::failure)?;
        if let Some(source) = source
            && let Some(_gate) = resources.title_update_admission().await
        {
            events
                .record_acp_list_titles(&target.thread_id, &source, &response.sessions)
                .await;
        }
        Ok(response)
    }
    pub async fn acp_session_snapshot(
        &self,
        target: AcpSessionTarget,
    ) -> Result<AcpBusinessSnapshot, AcpBusinessFailure> {
        let resources = self.business_resources(&target)?;
        let workflow_state = resources.workflow_snapshot();
        resources
            .session()
            .map_err(|_| projection::failure(sdk::Error::NotReady))?
            .snapshot()
            .await
            .map(|snapshot| {
                let (active_skills, _) = resources.observe_active_skills();
                projection::snapshot(target, snapshot, workflow_state, active_skills)
            })
            .map_err(projection::failure)
    }
    pub async fn close_acp_session(&self, target: AcpSessionTarget) -> Result<AcpBusinessClose> {
        let id = crate::SessionId::new(target.session_id)?;
        let owner = self
            .sessions
            .get(&id)
            .context("ACP Session owner is missing")?;
        let operation = owner.agent_operation(&target.thread_id).await;
        let identity = owner
            .acp_identity(&target.thread_id)
            .context("ACP product identity is missing")?;
        ensure!(
            identity.agent_id.as_str() == target.agent_id && identity.session_id == id,
            "ACP product identity is stale"
        );
        let resources = owner
            .resident_acp(&target.thread_id)?
            .context("ACP member is missing")?;
        ensure!(
            resources.instance == target.instance,
            "ACP runtime generation is stale"
        );
        let is_root = identity.parent_agent_id.is_none();
        let _seal = owner.seal_agent_operation(&target.thread_id);
        drop(operation);
        let report = if is_root {
            owner.close_session().await
        } else {
            Arc::new(
                owner
                    .close(&target.thread_id)
                    .await
                    .err()
                    .map(|error| vec![(target.thread_id.clone(), Arc::new(error))])
                    .unwrap_or_default(),
            )
        };
        if let Some(lease) = self.agent_facility.worktrees.get(&target.thread_id)
            && lease.state == crate::studio::worktree::worktree_lease::WorktreeLeaseState::Preserved
        {
            self.publish_worktree_recovery(Some("unused ACP draft worktree retained"), &lease)
                .await;
        }
        let mut result = projection::close(resources.outcome().await);
        result.owner_failures = report
            .iter()
            .map(|(thread_id, error)| AcpMemberCloseFailure {
                thread_id: thread_id.clone(),
                message: error.to_string(),
            })
            .collect();
        Ok(result)
    }
}

fn validate_existing_member<'a>(
    request: &OpenAcpSessionRequest,
    session: &SessionDirectoryRecord,
    agent: &'a AgentDirectoryRecord,
) -> Result<&'a AcpSessionReference> {
    ensure!(
        session.workspace_id == request.workspace_id
            && !session.archived
            && !agent.explicitly_closed
            && (agent.parent_agent_id.is_some() || session.root_agent_id == agent.agent_id),
        "ACP product membership is not executable"
    );
    let AgentBackend::Acp { reference } = &agent.backend else {
        return Err(projection::failure(sdk::Error::Unsupported).into());
    };
    ensure!(
        reference.account_id == request.account_id,
        "ACP account binding differs"
    );
    Ok(reference)
}

async fn observe_resident(
    session: &SessionDirectoryRecord,
    agent: &AgentDirectoryRecord,
    acp: &AcpResources,
    observation: Option<sdk::Observer>,
    reattached: Option<sdk::Snapshot>,
) -> AcpSessionOpen {
    let active_run = reattached
        .as_ref()
        .and_then(|snapshot| snapshot.active_run)
        .map(projection::run);
    let snapshot = match reattached {
        Some(snapshot) => Some(snapshot),
        None => match acp.session() {
            Ok(session) => session.snapshot().await.ok(),
            Err(_) => None,
        },
    };
    let history_incomplete = snapshot
        .as_ref()
        .is_some_and(|snapshot| snapshot.resumed_without_history);
    let info_snapshot = snapshot.as_ref().and_then(projection::info_snapshot);
    let workflow_updates = acp.subscribe_workflow();
    let workflow_state = acp.workflow_snapshot();
    let (active_skills, skill_updates) = acp.observe_active_skills();
    AcpSessionOpen {
        target: target(session, agent, acp),
        observation: observation.map(|observer| {
            AcpSessionObservation::new(
                observer,
                acp.completion.clone(),
                workflow_updates,
                skill_updates,
            )
        }),
        completion: acp.completion.clone(),
        history_incomplete,
        active_run,
        info_snapshot,
        workflow_state,
        active_skills,
    }
}

async fn recover_resident(
    session: &SessionDirectoryRecord,
    agent: &AgentDirectoryRecord,
    owner: crate::thread_assembler::SessionRuntime,
    acp: Arc<AcpResources>,
) -> Result<OpenAttempt> {
    let retire = || OpenAttempt::Retire {
        owner,
        thread_id: agent.thread_id.clone(),
        resources: acp.clone(),
    };
    let publication = acp.completion.result();
    if publication.is_none() && acp.cancellation.is_cancelled() {
        return Ok(OpenAttempt::AwaitPreparation(acp.completion.clone()));
    }
    if matches!(publication, Some(Err(_))) || acp.cancellation.is_cancelled() {
        return Ok(retire());
    }
    let sdk = match acp.session() {
        Ok(sdk) => sdk,
        Err(_) if publication.is_none() => {
            return Ok(OpenAttempt::AwaitPreparation(acp.completion.clone()));
        }
        Err(error) => return Err(error),
    };
    let original = acp.take_observation().await;
    let (observer, reattached) = if sdk.has_observation() && publication.is_none() {
        (original, None)
    } else if publication.is_none() {
        return Ok(OpenAttempt::AwaitPreparation(acp.completion.clone()));
    } else {
        match sdk.reobserve() {
            Ok(Some((observer, snapshot))) => (Some(observer), Some(snapshot)),
            Ok(None) => (original, None),
            Err(sdk::Error::Closed) => return Ok(retire()),
            Err(error) => return Err(projection::failure(error).into()),
        }
    };
    Ok(OpenAttempt::Resident(Box::new(
        observe_resident(session, agent, &acp, observer, reattached).await,
    )))
}

async fn workflow_host_context(
    resources: &AcpResources,
) -> Result<(Vec<ContentBlock>, Option<AcpLatestTurnHostState>), AcpBusinessFailure> {
    if let Some(wp) = resources.workflow_plan.get()
        && let Some(host_state) = wp
            .reconcile_run_for_turn()
            .await
            .map_err(|error| projection::preparation(&error.to_string()))?
    {
        let context = ContentBlock::Text(
            sdk::schema::TextContent::new(host_state.content.clone()).annotations(
                sdk::schema::Annotations::new().audience(vec![sdk::schema::Role::Assistant]),
            ),
        );
        return Ok((vec![context], Some(host_state)));
    }
    Ok((Vec::new(), None))
}

async fn record_acp_prompt_title(
    resources: &AcpResources,
    events: &crate::studio::ProductEventBus,
    target: &AcpSessionTarget,
    first: Option<AcpSessionReference>,
    title_prompt: &str,
) {
    if let Some(reference) = first
        && let Some(_gate) = resources.title_update_admission().await
    {
        events
            .record_acp_first_input_title(
                &target.thread_id,
                &reference,
                provisional_title(title_prompt),
            )
            .await;
    }
}

pub(super) enum AcpPrompt {
    User(Vec<ContentBlock>),
    PreparedUser {
        content: Vec<ContentBlock>,
        host_context: Vec<ContentBlock>,
        host_state: Option<AcpLatestTurnHostState>,
        operation_id: String,
        admission: sdk::UserPromptAdmission,
    },
    InteractionWakeup(Box<ContentBlock>),
}

pub(super) async fn submit_acp_prompt(
    resources: &AcpResources,
    prompt: AcpPrompt,
) -> Result<sdk::RunId, AcpBusinessFailure> {
    let session = resources
        .session()
        .map_err(|_| projection::failure(sdk::Error::NotReady))?;
    let (content, (host_context, host_state), client_input_id, admission) = match prompt {
        AcpPrompt::User(content) => (content, workflow_host_context(resources).await?, None, None),
        AcpPrompt::PreparedUser {
            content,
            host_context,
            host_state,
            operation_id,
            admission,
        } => (
            content,
            (host_context, host_state),
            Some(operation_id),
            Some(admission),
        ),
        AcpPrompt::InteractionWakeup(content) => {
            return session
                .submit_host_prompt(vec![*content], &resources.cancellation)
                .await
                .map_err(projection::failure);
        }
    };
    session
        .submit_with_admission(
            content,
            host_context,
            client_input_id,
            admission,
            resources.retain_host_state_on_admission(host_state),
        )
        .await
        .map_err(projection::failure)
}

fn target(
    session: &SessionDirectoryRecord,
    agent: &AgentDirectoryRecord,
    resource: &AcpResources,
) -> AcpSessionTarget {
    AcpSessionTarget {
        session_id: session.session_id.clone(),
        agent_id: agent.agent_id.clone(),
        thread_id: agent.thread_id.clone(),
        instance: resource.instance,
    }
}
