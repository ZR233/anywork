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

use super::resources::ParkRegistration;
use super::{AcpResources, AcpSessionCompletion, AcpSessionObservation, projection};
use crate::studio::records::{
    AcpDirectoryTitle, AcpTitleLabel, AgentDirectoryRecord, SessionDirectoryRecord,
};
use crate::studio::runtime::thread_title::provisional_title;
use crate::studio::runtime::{SessionCommandOwner, SessionReadOwner, StudioRuntime};

/// An accepted product member and its SDK observation, when available.
pub struct AcpSessionOpen {
    pub target: AcpSessionTarget,
    pub observation: Option<AcpSessionObservation>,
    pub completion: AcpSessionCompletion,
    pub history_incomplete: bool,
    pub active_run: Option<AcpRunId>,
    pub stopping_run: Option<AcpRunId>,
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
    events: crate::studio::StudioDirectoryState,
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
        owner: crate::session::SessionRuntime,
        thread_id: String,
        resources: Arc<AcpResources>,
    },
}

impl StudioRuntime {
    pub(in crate::studio::runtime) async fn start_acp_draft(
        &self,
        draft: Arc<crate::studio::runtime::session_draft::DraftStart>,
        content: crate::studio::SessionDraftContent,
        input: crate::StudioPromptInput,
        observer: Option<crate::studio::ThreadPreparationObserver>,
        textual_config: Vec<(String, String)>,
    ) -> Result<crate::DraftStartState> {
        use crate::{DraftBackend, DraftStartState};
        let DraftBackend::Acp {
            account_id,
            expected_connection_revision,
            selections,
            legacy_mode,
        } = content.backend
        else {
            anyhow::bail!("ACP first input requires an ACP draft");
        };
        ensure!(
            !input.text.trim().is_empty() || !input.attachments.is_empty(),
            crate::StudioError::invalid_argument("prompt is empty")
        );
        ensure!(
            input.text.len() <= 1024 * 1024,
            crate::StudioError::invalid_argument("ACP composer text exceeds the submission budget")
        );
        let workspace_id = content
            .workspace_id
            .context("draft has no selected project")?;
        let admission = self.sessions().thread_lifecycle_admission().await?;
        self.sessions().require_prompt_runtime_ready()?;
        self.ensure_project_thread_admission_open(&workspace_id)?;
        let project = self
            .workspaces
            .directory_state
            .project_snapshot()
            .await
            .into_iter()
            .find(|project| project.id == workspace_id)
            .context("selected Project not found")?;
        ensure!(
            project.kind != crate::WorkspaceKind::Standalone
                || content.workspace_mode == crate::ThreadWorkspaceMode::Local,
            "standalone sessions only support local workspaces"
        );
        let definition = self
            .config_runtime
            .resolve_acp_definition(&account_id, expected_connection_revision)?;
        let cached_configuration = self
            .accounts
            .acp_accounts
            .configuration_observation(&account_id, expected_connection_revision)
            .await?;
        self.catalog
            .thread_modes
            .snapshot()
            .mode(&content.mode)
            .context("requested Thread Mode is unavailable")?;
        self.session_commands
            .thread_factory
            .verify_project_workspace(&project)
            .await?;
        let defaults = self.config_runtime.read()?.config.delegation;
        let input_id = input.input_id.clone();
        let report = |stage, path: Option<&str>, branch: Option<&str>| {
            if let Some(observer) = &observer {
                observer(crate::ThreadPreparationProgress {
                    workspace_id: workspace_id.clone(),
                    input_id: input_id.clone(),
                    stage,
                    workspace_path: path.map(str::to_owned),
                    branch: branch.map(str::to_owned),
                });
            }
        };
        let (root, business_root, lease) = self
            .prepare_first_input_workspace(
                &draft,
                defaults,
                &project,
                content.workspace_mode,
                &report,
            )
            .await?;
        let thread_id = root.identity.thread_id.clone();
        let preparation = async {
            draft.promote(&business_root).await?;
            // ACP reports initialization after promotion, before private preparation.
            report(
                crate::ThreadPreparationStage::InitializingSession,
                Some(&business_root),
                None,
            );
            let session_record = SessionDirectoryRecord {
                session_id: root.identity.session_id.to_string(),
                root_agent_id: root.identity.agent_id.to_string(),
                workspace_id: workspace_id.clone(),
                title: provisional_title(&input.text),
                acp_title: Some(AcpDirectoryTitle {
                    label: AcpTitleLabel::AwaitingInput,
                    peer: None,
                }),
                native_mode: None,
                workspace_mode: content.workspace_mode,
                delegation_mode: root.delegation.mode,
                delegation_preference: root.delegation.preference,
                workspace_path: business_root.clone(),
                created_at: root.created_at,
                updated_at: root.created_at,
                last_user_message_at: None,
                archived: false,
            };
            root.prepare_manifest(self.store.product(), &session_record)
                .await?;
            let owner = self
                .session_commands
                .domain
                .table()
                .materialize(&root.identity.session_id)?;
            let business = AcpBusinessOwner::new(
                self.session_commands.thread_factory.clone(),
                self.config_runtime.clone(),
                self.store.clone(),
                self.workspaces.directory_state.clone(),
                self.accounts.acp_accounts.clone(),
                self.catalog.thread_modes.clone(),
            )
            .with_statistics(self.statistics.clone());
            let (configuration, configured) = tokio::sync::oneshot::channel();
            draft.check_cancelled()?;
            let pending = business.begin_member_open(
                MemberOpen {
                    owner,
                    identity: root.identity,
                    project,
                    definition,
                    session_record,
                    previous: None,
                    intent: AcpOpenIntent::New,
                    cwd: None,
                    business_root,
                    role: crate::config::ROOT_AGENT_ROUTE_KEY.into(),
                    title: None,
                    usage: None,
                    cancellation: Some(draft.cancellation().clone()),
                    headless: true,
                },
                Some(open::InitialRoot {
                    draft: draft.clone(),
                    mode: content.mode,
                    selections,
                    textual_config,
                    legacy_mode,
                    lease: lease.clone(),
                    configuration,
                    cached_configuration,
                }),
            )?;
            Ok::<_, anyhow::Error>((pending, configured))
        }
        .await;
        drop(admission);
        // Before begin_member_open succeeds there is no SDK task that could
        // have dispatched session/new. Later errors are classified by its owner.
        let (pending, configured) = match preparation {
            Ok(preparation) => preparation,
            Err(error) => {
                self.settle_session_worktree_failure(
                    thread_id.as_str(),
                    Some("ACP preparation ended before protocol dispatch"),
                )
                .await;
                let mut failure = projection::preparation(&error.to_string());
                if error
                    .downcast_ref::<crate::StudioError>()
                    .is_some_and(|error| error.code == crate::StudioErrorCode::Cancelled)
                {
                    failure.kind = crate::AcpBusinessFailureKind::Cancelled;
                }
                draft
                    .update_preparation(move |draft| draft.reject_acp_open(failure))
                    .await?;
                return Err(error);
            }
        };
        let opened = async {
            let open = pending.observe().await?;
            open.completion.wait().await?;
            Ok::<_, anyhow::Error>((open, configured.await?))
        }
        .await;
        let (open, configured) = match opened {
            Ok(result) => result,
            Err(error) => {
                if self
                    .workspaces
                    .directory_state
                    .directory_facts(thread_id.as_str())
                    .is_some()
                {
                    self.clear_creating_session_worktree(&lease);
                } else {
                    self.settle_session_worktree_failure(
                        thread_id.as_str(),
                        Some("ACP first input preparation did not publish"),
                    )
                    .await;
                }
                return Err(error);
            }
        };
        self.clear_creating_session_worktree(&lease);
        let target = open.target;
        let resources = self.business_resources(&target)?;
        let result = async {
            let (_, agent) = self
                .workspaces
                .directory_state
                .directory_facts(&target.thread_id)
                .context("published ACP draft is missing its association")?;
            let AgentBackend::Acp { reference } = agent.backend else {
                anyhow::bail!("published ACP draft has a different backend");
            };
            let journal = draft.clone();
            tokio::task::spawn_blocking(move || journal.publish_acp(reference)).await??;
            if let Err(error) = configured {
                return Ok(DraftStartState::AcpNeedsInput {
                    thread_id: target.thread_id,
                    error,
                });
            }
            if draft.cancellation().is_cancelled() {
                return Ok(DraftStartState::AcpNeedsInput {
                    thread_id: target.thread_id,
                    error: projection::failure(sdk::Error::Cancelled),
                });
            }
            let journal = draft.clone();
            tokio::task::spawn_blocking(move || journal.advance(DraftStartState::InputDispatching))
                .await??;
            report(crate::ThreadPreparationStage::SubmittingPrompt, None, None);
            let operation_id = input.input_id;
            let submission =
                self.session_commands
                    .submit_acp_first_composer(AcpSubmitComposerRequest {
                        target: target.clone(),
                        operation_id: operation_id.clone(),
                        text: input.text,
                        attachments: input.attachments,
                        expected_active_run: None,
                    });
            tokio::pin!(submission);
            let result = tokio::select! {
                biased;
                result = &mut submission => result,
                () = draft.cancellation().cancelled() => {
                    self.cancel_composer_operation(&operation_id);
                    submission.await
                }
            };
            match result {
                Ok(receipt) => Ok(DraftStartState::AcpSettled { target, receipt }),
                Err(error)
                    if matches!(
                        error.kind,
                        AcpBusinessFailureKind::InvalidOption
                            | AcpBusinessFailureKind::Unsupported
                            | AcpBusinessFailureKind::Busy
                            | AcpBusinessFailureKind::NotReady
                            | AcpBusinessFailureKind::Cancelled
                            | AcpBusinessFailureKind::Rpc
                    ) =>
                {
                    Ok(DraftStartState::AcpNeedsInput {
                        thread_id: target.thread_id,
                        error,
                    })
                }
                Err(error) => Err(error.into()),
            }
        }
        .await;
        resources.finish_initial_configuration();
        result
    }

    /// Attach the display window of an already started ACP Thread.
    pub async fn take_started_acp_observation(
        &self,
        target: AcpSessionTarget,
    ) -> Result<AcpSessionObservation> {
        let resources = self.business_resources(&target)?;
        let (observer, _) = resources
            .session()?
            .attach_parked()
            .map_err(projection::failure)?
            .context("ACP observation is already claimed")?;
        let active_skills = resources.observe_active_skills();
        Ok(AcpSessionObservation::new(
            observer,
            resources.completion.clone(),
            resources.subscribe_workflow(),
            resources.program_owner.clone(),
            active_skills,
        ))
    }

    pub async fn open_acp_session(&self, request: OpenAcpSessionRequest) -> Result<AcpSessionOpen> {
        self.session_commands
            .open_acp_session_with_observer(request, None)
            .await
    }

    fn business_resources(
        &self,
        target: &AcpSessionTarget,
    ) -> Result<Arc<AcpResources>, AcpBusinessFailure> {
        self.session_commands.reads.business_resources(target)
    }

    async fn acp_child_publication(
        &self,
        target: &AcpSessionTarget,
        resources: &AcpResources,
    ) -> Result<Option<tokio::sync::OwnedMutexGuard<()>>, AcpBusinessFailure> {
        let (_, member) = self
            .workspaces
            .directory_state
            .directory_facts(&target.thread_id)
            .ok_or_else(|| projection::failure(sdk::Error::NotReady))?;
        if member.is_root_agent() {
            return Ok(None);
        }
        let guard = resources
            .try_hold_prompt_publication()
            .map_err(projection::failure)?;
        // Resolve again under the publication permit: the first lookup may predate the
        // temporary close seal, and a committed close survives a failed publication.
        self.business_resources(target)?;
        self.session_commands
            .ensure_acp_input_not_explicitly_closed(&target.thread_id)
            .await?;
        Ok(Some(guard))
    }

    pub async fn prompt_acp_session(
        &self,
        target: AcpSessionTarget,
        content: Vec<ContentBlock>,
    ) -> Result<AcpRunId, AcpBusinessFailure> {
        let resources = self.business_resources(&target)?;
        let _publication = self.acp_child_publication(&target, &resources).await?;
        resources
            .ensure_input_ready()
            .map_err(projection::failure)?;
        if !resources.association_published().await {
            return Err(projection::failure(sdk::Error::NotReady));
        }
        let first = self.session_commands.acp_first_prompt_reference(&target);
        let Some(reference) = first else {
            return submit_acp_prompt(&resources, AcpPrompt::User(content))
                .await
                .map(projection::run);
        };
        let events = self.workspaces.directory_state.clone();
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

    pub async fn replace_acp_session(
        &self,
        target: AcpSessionTarget,
        run: AcpRunId,
        content: Vec<ContentBlock>,
    ) -> Result<AcpRunId, AcpBusinessFailure> {
        let resources = self.business_resources(&target)?;
        let _publication = self.acp_child_publication(&target, &resources).await?;
        resources
            .ensure_input_ready()
            .map_err(projection::failure)?;
        submit_acp_prompt(&resources, AcpPrompt::Replace { content, run })
            .await
            .map(projection::run)
    }
    pub async fn interrupt_acp_session(
        &self,
        target: AcpSessionTarget,
        run: AcpRunId,
    ) -> Result<(), AcpBusinessFailure> {
        let resources = self.business_resources(&target)?;
        resources
            .interrupt_run(sdk::RunId {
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
        let _publication = self.acp_child_publication(&target, &resources).await?;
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
        let _publication = self.acp_child_publication(&target, &resources).await?;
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
        let catalog = self.catalog.thread_modes.snapshot();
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
        self.session_commands
            .answer_acp_permission(target, id, option)
            .await
    }

    pub async fn answer_acp_host_interaction(
        &self,
        target: AcpSessionTarget,
        interaction_id: String,
        answer: AcpHostInteractionAnswer,
    ) -> Result<(), AcpBusinessFailure> {
        self.session_commands
            .answer_acp_host_interaction(target, interaction_id, answer)
            .await
    }
    pub async fn list_acp_sessions(
        &self,
        target: AcpSessionTarget,
        request: ListSessionsRequest,
    ) -> Result<ListSessionsResponse, AcpBusinessFailure> {
        let resources = self.business_resources(&target)?;
        let events = &self.workspaces.directory_state;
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
        let mut response = resources
            .session()
            .map_err(|_| projection::failure(sdk::Error::NotReady))?
            .list(request)
            .await
            .map_err(projection::failure)?;
        let probe_root = self.store.product().paths().acp_probe_root();
        let probe_root = dunce::simplified(&probe_root);
        let paths = self.store.product().paths().clone();
        let account_id = resources.account_summary.id.clone();
        let probes = tokio::task::spawn_blocking(move || {
            super::super::acp_accounts::config_cache::known_probe_ids(&paths, &account_id)
        })
        .await
        .map_err(|error| projection::preparation(&error.to_string()))?;
        response.sessions.retain(|session| {
            !dunce::simplified(&session.cwd).starts_with(probe_root)
                && !probes.contains(session.session_id.0.as_ref())
        });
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
        self.session_commands
            .reads
            .acp_session_snapshot(target)
            .await
    }
    pub async fn close_acp_session(&self, target: AcpSessionTarget) -> Result<AcpBusinessClose> {
        let id = crate::SessionId::new(target.session_id)?;
        let owner = self
            .session_commands
            .domain
            .table()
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
        let (session_report, member_error) = if is_root {
            let report =
                tokio::time::timeout(AcpResources::CLOSE_OBSERVATION, owner.close_session())
                    .await
                    .map_err(|_| {
                        crate::StudioError::new(
                            crate::StudioErrorCode::Busy,
                            "ACP Session is still closing",
                            true,
                        )
                    })?;
            (Some(report), None)
        } else {
            (None, owner.close(&target.thread_id).await.err())
        };
        if let Some(lease) = self.workspaces.worktrees.get(&target.thread_id)
            && lease.state == crate::studio::worktree::worktree_lease::WorktreeLeaseState::Preserved
        {
            self.publish_worktree_recovery(Some("ACP worktree retained after close"), &lease)
                .await;
        }
        let outcome = resources.outcome().await;
        let errors = session_report
            .iter()
            .flat_map(|report| report.members.iter())
            .flat_map(|member| member.errors.iter().map(|error| (&member.thread_id, error)))
            .chain(
                session_report
                    .iter()
                    .flat_map(|report| report.errors.iter())
                    .chain(member_error.iter())
                    .map(|error| (&target.thread_id, error)),
            );
        let mut owner_failures = Vec::new();
        for (thread_id, failure) in errors {
            if let Some(error) = failure.acp_close_error() {
                return Err(error.clone().into());
            }
            owner_failures.push(AcpMemberCloseFailure {
                thread_id: thread_id.clone(),
                message: failure.to_string(),
            });
        }
        // If a dependency prevented close admission, keep that original report.
        // A member already admitted to close returns its typed local outcome.
        if resources.cancellation.is_cancelled()
            && owner_failures.is_empty()
            && session_report
                .as_ref()
                .is_none_or(|report| report.succeeded())
        {
            outcome.require_complete()?;
        }
        let mut result = projection::close(outcome);
        result.owner_failures = owner_failures;
        Ok(result)
    }
}

/// Resolves the current incarnation of an accepted member from the session table that owns it.
/// Every lookup resolves again by target, so a replaced, sealed or closing owner is reported.
fn resolve_business_resources(
    sessions: &crate::session::SessionTable,
    target: &AcpSessionTarget,
) -> Result<Arc<AcpResources>, AcpBusinessFailure> {
    let id = crate::SessionId::new(target.session_id.clone())
        .map_err(|_| projection::failure(sdk::Error::Stale))?;
    let owner = sessions
        .get(&id)
        .ok_or_else(|| projection::failure(sdk::Error::Closed))?;
    owner
        .acp_resources(&target.thread_id, &target.agent_id, target.instance)
        .map_err(|error| {
            projection::failure(match error {
                crate::session::ThreadAssemblyError::Preparing(_) => sdk::Error::NotReady,
                crate::session::ThreadAssemblyError::Closed => sdk::Error::Closed,
                crate::session::ThreadAssemblyError::UnsupportedBackend { .. } => {
                    sdk::Error::Unsupported
                }
                _ => sdk::Error::Stale,
            })
        })
}

impl SessionCommandOwner {
    pub(in crate::studio::runtime) async fn recover_acp_session_for_session_tools(
        &self,
        row: &crate::SessionDirectoryRow,
    ) -> Result<AcpSessionTarget> {
        let AgentBackend::Acp { reference } = &row.backend else {
            return Err(projection::failure(sdk::Error::Unsupported).into());
        };
        let definitions = self.reads.config.read_acp_definitions();
        let account = definitions
            .definitions
            .get(&reference.account_id)
            .context("bound ACP account is missing")?;
        let open = self
            .open_acp_session_with_observer(
                OpenAcpSessionRequest {
                    account_id: reference.account_id.clone(),
                    expected_connection_revision: account.connection_revision,
                    workspace_id: row.workspace_id.clone(),
                    thread_id: Some(row.thread_id.clone()),
                    intent: AcpOpenIntent::Recover {
                        session_id: reference.acp_session_id.clone(),
                    },
                },
                Some(row),
            )
            .await?;
        open.completion.wait().await?;
        Ok(open.target)
    }

    async fn open_acp_session_with_observer(
        &self,
        request: OpenAcpSessionRequest,
        recovery_member: Option<&crate::SessionDirectoryRow>,
    ) -> Result<AcpSessionOpen> {
        loop {
            match self.begin_acp_open(&request, recovery_member).await? {
                OpenAttempt::Preparing(pending) => return pending.observe().await,
                OpenAttempt::Resident(open) => return Ok(*open),
                OpenAttempt::AwaitPreparation(completion) => completion.wait().await?,
                OpenAttempt::Retire {
                    owner,
                    thread_id,
                    resources,
                } => {
                    #[cfg(all(test, target_os = "linux"))]
                    resources.recover_retire_pause.reach(&thread_id).await;
                    owner.retire_acp_instance(&thread_id, &resources).await?;
                }
            }
        }
    }

    async fn begin_acp_open(
        &self,
        request: &OpenAcpSessionRequest,
        recovery_member: Option<&crate::SessionDirectoryRow>,
    ) -> Result<OpenAttempt> {
        let headless = recovery_member.is_some();
        let recovering = matches!(request.intent, AcpOpenIntent::Recover { .. });
        if recovering && request.thread_id.is_none() {
            return Err(projection::preparation("ACP recovery requires a product member").into());
        }
        ensure!(!self.domain.shutdown_committed(), "Studio is shutting down");
        let project = self
            .store
            .product()
            .read_project(&request.workspace_id)
            .await?
            .context("ACP workspace is missing")?;
        // A new private root must register before project archive freezes its scope.
        // Reopening an existing member is ordered by that member's own admission gate.
        let _new_root_admission = if request.thread_id.is_none() {
            Some(self.domain.thread_lifecycle_admission().await?)
        } else {
            None
        };
        self.ensure_project_thread_admission_open(&project.id)?;
        let mut _member_admission = None;
        let existing = request
            .thread_id
            .as_deref()
            .map(|id| {
                self.directory
                    .directory_facts(id)
                    .context("ACP product member is missing")
            })
            .transpose()?;
        let (mut session_record, previous, agent_id, thread_id) = if let Some((session, agent)) =
            existing
        {
            validate_existing_member(request, &session, &agent)?;
            let owner = self
                .domain
                .table()
                .materialize(&crate::SessionId::new(session.session_id.clone())?)
                .map_err(|error| match error {
                    // SessionTable rejects a Closing generation before acquiring
                    // any member permit. Retain this as a typed admission result.
                    crate::session::ThreadAssemblyError::Closed if recovering => {
                        crate::session::ThreadAssemblyError::AcpClose(crate::StudioError::new(
                            crate::StudioErrorCode::Busy,
                            "ACP Session admission is closing",
                            true,
                        ))
                    }
                    error => error,
                })?;
            // The existing per-member admission permit serializes cold preparation
            // registration, not protocol open or product publication.
            if recovering {
                owner.ensure_acp_recovery_admitted(&agent.thread_id)?;
            }
            _member_admission = Some(tokio::select! {
                biased;
                () = self.domain.closing() => return Err(projection::failure(sdk::Error::Closed).into()),
                permit = async {
                    if recovering {
                        owner.acp_recovery_operation(&agent.thread_id).await
                    } else {
                        Ok(owner.agent_operation(&agent.thread_id).await)
                    }
                } => permit?,
            });
            let (session, agent) = self
                .directory
                .directory_facts(&agent.thread_id)
                .context("ACP product member is missing")?;
            let reference = validate_existing_member(request, &session, &agent)?;
            if let Some(expected) = recovery_member {
                ensure!(
                    expected.thread_id == agent.thread_id
                        && expected.agent_id == agent.agent_id
                        && expected.session_id == session.session_id
                        && matches!(&expected.backend, AgentBackend::Acp { reference: bound } if bound == reference),
                    "ACP member association changed before recovery"
                );
            }
            owner.ensure_acp_recovery_admitted(&agent.thread_id)?;
            self.ensure_project_thread_admission_open(&project.id)?;
            let resident = owner.resident_acp(&agent.thread_id)?;
            if !recovering && let Some(acp) = &resident {
                let attached = match acp.session().map(sdk::Session::attach_parked) {
                    Ok(Ok(attached)) => attached,
                    Ok(Err(sdk::Error::NotReady)) | Err(_)
                        if acp.opens_headless && acp.completion.result().is_none() =>
                    {
                        // A headless recovery in preparation has not yet made
                        // its snapshot attachable. Retry against the same owner.
                        return Ok(OpenAttempt::AwaitPreparation(acp.completion.clone()));
                    }
                    Ok(Err(sdk::Error::Closed | sdk::Error::NotReady)) | Err(_) => None,
                    Ok(Err(error)) => return Err(projection::failure(error).into()),
                };
                let (observation, snapshot) = attached
                    .map_or((None, None), |(observer, snapshot)| {
                        (Some(observer), Some(snapshot))
                    });
                return Ok(OpenAttempt::Resident(Box::new(
                    observe_resident(&session, &agent, acp, observation, snapshot).await,
                )));
            }
            let id = match &request.intent {
                AcpOpenIntent::Load { session_id: id }
                | AcpOpenIntent::Resume { session_id: id }
                | AcpOpenIntent::Recover { session_id: id } => id,
                AcpOpenIntent::New => {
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
                    return recover_resident(&session, &agent, owner, acp, headless).await;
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
            .reads
            .config
            .resolve_acp_definition(&request.account_id, request.expected_connection_revision)?;
        if previous.is_none()
            && let AcpOpenIntent::Load { session_id } | AcpOpenIntent::Resume { session_id } =
                &request.intent
        {
            let paths = self.store.product().paths().clone();
            let account_id = definition.id.clone();
            let probes = tokio::task::spawn_blocking(move || {
                super::super::acp_accounts::config_cache::known_probe_ids(&paths, &account_id)
            })
            .await?;
            ensure!(
                !probes.contains(session_id),
                crate::StudioError::not_found("external session")
            );
        }
        if previous.is_none() {
            session_record.title = match &request.intent {
                AcpOpenIntent::New => provisional_title(""),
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
        let owner = self.domain.table().materialize(&identity.session_id)?;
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
        ensure!(!self.domain.shutdown_committed(), "Studio is shutting down");
        self.ensure_project_thread_admission_open(&project.id)?;
        let pending = self.acp_business.begin_open(MemberOpen {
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
            headless,
        })?;
        Ok(OpenAttempt::Preparing(pending))
    }

    fn new_acp_root(
        &self,
        request: &OpenAcpSessionRequest,
        project: &crate::studio::WorkspaceRecord,
    ) -> Result<(SessionDirectoryRecord, String, String)> {
        let now = crate::studio::ids::unix_seconds();
        let identity = crate::studio::ids::new_root_identity()?;
        let session_id = identity.session_id.into_string();
        let agent_id = identity.agent_id.into_string();
        let thread_id = identity.thread_id.into_string();
        let delegation = self.reads.config.read()?.config.delegation;
        Ok((
            SessionDirectoryRecord {
                session_id: session_id.clone(),
                root_agent_id: agent_id.clone(),
                workspace_id: request.workspace_id.clone(),
                title: request.account_id.clone(),
                acp_title: Some(AcpDirectoryTitle {
                    label: match &request.intent {
                        AcpOpenIntent::New => AcpTitleLabel::AwaitingInput,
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
                workspace_mode: crate::ThreadWorkspaceMode::Local,
                delegation_mode: delegation.mode,
                delegation_preference: delegation.preference,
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

    async fn ensure_acp_input_not_explicitly_closed(
        &self,
        thread_id: &str,
    ) -> Result<(), AcpBusinessFailure> {
        if self
            .store
            .agent_close(thread_id)
            .await
            .map_err(|error| projection::preparation(&format!("{error:#}")))?
            .is_some()
        {
            return Err(projection::failure(sdk::Error::Closed));
        }
        Ok(())
    }

    fn acp_first_prompt_reference(&self, target: &AcpSessionTarget) -> Option<AcpSessionReference> {
        self.directory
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

    /// Resolves the member's own ACP resources for a decision. The interaction owner holds the
    /// session table that can act on them and never writes through the read owner.
    pub(in crate::studio::runtime) fn business_resources(
        &self,
        target: &AcpSessionTarget,
    ) -> Result<Arc<AcpResources>, AcpBusinessFailure> {
        resolve_business_resources(self.domain.table(), target)
    }

    pub(in crate::studio::runtime) async fn answer_acp_permission(
        &self,
        target: AcpSessionTarget,
        id: AcpPermissionId,
        option: Option<PermissionOptionId>,
    ) -> Result<(), AcpBusinessFailure> {
        self.answer_acp_permission_inner(
            target,
            sdk::PermissionId {
                instance: id.instance,
                sequence: id.sequence,
            },
            option,
            None,
        )
        .await
    }

    pub(in crate::studio::runtime) async fn decide_acp_permission(
        &self,
        target: AcpSessionTarget,
        id: sdk::PermissionId,
        option: Option<PermissionOptionId>,
        decision: super::PermissionDecision,
    ) -> Result<(), AcpBusinessFailure> {
        self.answer_acp_permission_inner(target, id, option, Some(decision))
            .await
    }

    async fn answer_acp_permission_inner(
        &self,
        target: AcpSessionTarget,
        id: sdk::PermissionId,
        option: Option<PermissionOptionId>,
        tool_decision: Option<super::PermissionDecision>,
    ) -> Result<(), AcpBusinessFailure> {
        self.business_resources(&target)?
            .answer_permission(id, option, tool_decision)
            .await
            .map_err(projection::failure)
    }

    pub(in crate::studio::runtime) async fn answer_acp_host_interaction(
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
}

impl pl_studio_session::session_service::FirstInputEvidence for crate::session::SessionRuntime {
    /// Reads the receipt of an already accepted first input from the resident member; a member
    /// that is not resident answers `None` without materializing it.
    fn acp_receipt(
        &self,
        identity: &crate::AgentThreadIdentity,
        operation_id: &str,
    ) -> Result<Option<(AcpSessionTarget, AcpComposerReceipt)>> {
        let Some(resources) = self.resident_acp(identity.thread_id.as_str())? else {
            return Ok(None);
        };
        let Some((_, receipt)) = composer::composer_receipt(&resources, operation_id) else {
            return Ok(None);
        };
        Ok(Some((
            AcpSessionTarget {
                session_id: identity.session_id.to_string(),
                agent_id: identity.agent_id.to_string(),
                thread_id: identity.thread_id.to_string(),
                instance: resources.instance,
            },
            receipt,
        )))
    }

    fn native_cursor(&self, id: &str, operation: &str) -> Option<u64> {
        self.observed_thread(id)?
            .snapshot()
            .inputs
            .iter()
            .find(|input| input.input.id == operation)
            .map(|input| input.accepted_sequence)
    }
}

impl SessionReadOwner {
    /// Resolves the current incarnation of an accepted member. Every read resolves again by
    /// target, so a replaced, sealed or closing owner is reported instead of read.
    pub(in crate::studio::runtime) fn business_resources(
        &self,
        target: &AcpSessionTarget,
    ) -> Result<Arc<AcpResources>, AcpBusinessFailure> {
        let sessions = self
            .domain
            .weak_table()
            .upgrade()
            .ok_or_else(|| projection::failure(sdk::Error::Closed))?;
        resolve_business_resources(&sessions, target)
    }

    pub(in crate::studio::runtime) fn acp_history_page(
        &self,
        target: &AcpSessionTarget,
        cut: Option<sdk::HistoryCut>,
        before: Option<usize>,
        limit: usize,
    ) -> Result<sdk::HistoryPage, AcpBusinessFailure> {
        self.business_resources(target)?
            .session()
            .map_err(|_| projection::failure(sdk::Error::NotReady))?
            .history_page(cut, before, limit)
            .map_err(projection::failure)
    }

    pub(in crate::studio::runtime) fn acp_history_entry(
        &self,
        target: &AcpSessionTarget,
        cut: sdk::HistoryCut,
        index: usize,
    ) -> Result<sdk::HistoryEntry, AcpBusinessFailure> {
        self.business_resources(target)?
            .session()
            .map_err(|_| projection::failure(sdk::Error::NotReady))?
            .history_entry(cut, index)
            .map_err(projection::failure)
    }

    pub(in crate::studio::runtime) fn acp_history_text(
        &self,
        target: &AcpSessionTarget,
        cut: sdk::HistoryCut,
        index: usize,
        offset: usize,
        max_bytes: usize,
    ) -> Result<sdk::HistoryText, AcpBusinessFailure> {
        self.business_resources(target)?
            .session()
            .map_err(|_| projection::failure(sdk::Error::NotReady))?
            .history_text(cut, index, offset, max_bytes)
            .map_err(projection::failure)
    }

    pub(in crate::studio::runtime) async fn acp_history_replay_incomplete(
        &self,
        target: &AcpSessionTarget,
    ) -> Result<bool, AcpBusinessFailure> {
        Ok(self
            .business_resources(target)?
            .session()
            .map_err(|_| projection::failure(sdk::Error::NotReady))?
            .snapshot()
            .await
            .map_err(projection::failure)?
            .resumed_without_history)
    }

    pub(in crate::studio::runtime) fn acp_pending_permissions(
        &self,
        target: &AcpSessionTarget,
    ) -> Result<Vec<sdk::PendingPermission>, AcpBusinessFailure> {
        Ok(self
            .business_resources(target)?
            .session()
            .map_err(|_| projection::failure(sdk::Error::NotReady))?
            .pending_permissions())
    }

    pub(in crate::studio::runtime) async fn acp_session_snapshot(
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
                let active_skills = resources.observe_active_skills();
                projection::snapshot(target, snapshot, workflow_state, active_skills)
            })
            .map_err(projection::failure)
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
    let snapshot = match reattached {
        Some(snapshot) => Some(snapshot),
        None => match acp.session() {
            Ok(session) => session.snapshot().await.ok(),
            Err(_) => None,
        },
    };
    let active_run = observation
        .as_ref()
        .and(snapshot.as_ref())
        .and_then(|snapshot| snapshot.active_run)
        .map(projection::run);
    let stopping_run = observation
        .as_ref()
        .and(snapshot.as_ref())
        .and_then(|snapshot| snapshot.stopping_run)
        .map(projection::run);
    let history_incomplete = snapshot
        .as_ref()
        .is_some_and(|snapshot| snapshot.resumed_without_history);
    let info_snapshot = snapshot.as_ref().and_then(projection::info_snapshot);
    let workflow_updates = acp.subscribe_workflow();
    let workflow_state = acp.workflow_snapshot();
    let active_skills = acp.observe_active_skills();
    AcpSessionOpen {
        target: target(session, agent, acp),
        observation: observation.map(|observer| {
            AcpSessionObservation::new(
                observer,
                acp.completion.clone(),
                workflow_updates,
                acp.program_owner.clone(),
                active_skills.clone(),
            )
        }),
        completion: acp.completion.clone(),
        history_incomplete,
        active_run,
        stopping_run,
        info_snapshot,
        workflow_state,
        active_skills,
    }
}

async fn recover_resident(
    session: &SessionDirectoryRecord,
    agent: &AgentDirectoryRecord,
    owner: crate::session::SessionRuntime,
    acp: Arc<AcpResources>,
    headless: bool,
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
    if publication.is_none() && (headless || !sdk.has_observation()) {
        return Ok(OpenAttempt::AwaitPreparation(acp.completion.clone()));
    }
    let (observer, reattached) = if publication.is_none() {
        (None, None)
    } else if headless {
        match sdk.allow_headless_input() {
            Ok(()) => (None, None),
            Err(sdk::Error::Closed) => return Ok(retire()),
            Err(error) => return Err(projection::failure(error).into()),
        }
    } else {
        match sdk.reobserve() {
            Ok(Some((observer, snapshot))) => (Some(observer), Some(snapshot)),
            Ok(None) => (None, None),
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
    events: &crate::studio::StudioDirectoryState,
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
    Replace {
        content: Vec<ContentBlock>,
        run: AcpRunId,
    },
    PreparedUser {
        content: Vec<ContentBlock>,
        host_context: Vec<ContentBlock>,
        host_state: Option<AcpLatestTurnHostState>,
        operation_id: String,
        admission: sdk::UserPromptAdmission,
        expected_active_run: Option<AcpRunId>,
    },
    InteractionWakeup(Box<ContentBlock>),
    ParkWakeup {
        content: Box<ContentBlock>,
        registration: Arc<ParkRegistration>,
    },
}

pub(super) async fn submit_acp_prompt(
    resources: &AcpResources,
    prompt: AcpPrompt,
) -> Result<sdk::RunId, AcpBusinessFailure> {
    let supersedes_park = matches!(
        &prompt,
        AcpPrompt::User(_) | AcpPrompt::Replace { .. } | AcpPrompt::PreparedUser { .. }
    );
    let session = resources
        .session()
        .map_err(|_| projection::failure(sdk::Error::NotReady))?;
    let (content, (host_context, host_state), client_input_id, admission, expected_run) =
        match prompt {
            AcpPrompt::User(content) => (
                content,
                workflow_host_context(resources).await?,
                None,
                None,
                None,
            ),
            AcpPrompt::Replace { content, run } => (
                content,
                workflow_host_context(resources).await?,
                None,
                None,
                Some(run),
            ),
            AcpPrompt::PreparedUser {
                content,
                host_context,
                host_state,
                operation_id,
                admission,
                expected_active_run,
            } => (
                content,
                (host_context, host_state),
                Some(operation_id),
                Some(admission),
                expected_active_run,
            ),
            AcpPrompt::InteractionWakeup(content) => {
                let _publication = resources
                    .try_hold_prompt_publication()
                    .map_err(projection::failure)?;
                let _admission = resources
                    .hold_business_prompt_admission()
                    .await
                    .map_err(projection::failure)?;
                resources
                    .ensure_input_ready()
                    .map_err(projection::failure)?;
                resources
                    .ensure_report_slot(session)
                    .map_err(projection::failure)?;
                let request = resources
                    .has_parent_report_delivery()
                    .then(|| resources.cancellation.child_token());
                let _cancel_unsent = request.clone().map(|token| token.drop_guard());
                return session
                    .submit_host_prompt(
                        vec![*content],
                        request.as_ref().unwrap_or(&resources.cancellation),
                    )
                    .await
                    .map_err(projection::failure);
            }
            AcpPrompt::ParkWakeup {
                content,
                registration,
            } => {
                let _publication = resources
                    .try_hold_prompt_publication()
                    .map_err(projection::failure)?;
                let _admission = resources
                    .hold_business_prompt_admission()
                    .await
                    .map_err(projection::failure)?;
                resources
                    .ensure_input_ready()
                    .map_err(projection::failure)?;
                if !resources.continuation.is_claimed(&registration) {
                    return Err(projection::failure(sdk::Error::Stale));
                }
                resources
                    .ensure_report_slot(session)
                    .map_err(projection::failure)?;
                let request = resources
                    .has_parent_report_delivery()
                    .then(|| resources.cancellation.child_token());
                let _cancel_unsent = request.clone().map(|token| token.drop_guard());
                return session
                    .submit_host_prompt(
                        vec![*content],
                        request.as_ref().unwrap_or(&resources.cancellation),
                    )
                    .await
                    .map_err(projection::failure);
            }
        };
    let _admission = resources
        .hold_business_prompt_admission()
        .await
        .map_err(projection::failure)?;
    resources
        .ensure_report_slot(session)
        .map_err(projection::failure)?;
    let bound = resources.has_parent_report_delivery();
    // This guard must drop before the gate on cancellation: a still-queued SDK
    // command is cancelled, or its admitted run is recorded by SDK snapshots.
    let unsent = (admission.is_none() || bound).then(|| {
        admission
            .clone()
            .map_or_else(super::AcpUnsentPrompt::new, super::AcpUnsentPrompt::retain)
    });
    let admission = unsent
        .as_ref()
        .map(super::AcpUnsentPrompt::token)
        .or(admission);
    if supersedes_park {
        resources.revoke_park(
            crate::studio::runtime::acp_business::resources::ParkRevokeReason::UserInput,
        );
    }
    let admitted = resources.retain_host_state_on_admission(host_state);
    let expected_run = expected_run.map(|run| sdk::RunId {
        instance: run.instance,
        sequence: run.sequence,
    });
    if let Some(run) = expected_run.filter(|_| !bound) {
        session
            .replace_with_admission(
                run,
                content,
                host_context,
                resources.replacement_options(run, client_input_id, admission),
                admitted,
            )
            .await
    } else {
        // A parent-bound Replace cannot be queued behind an active run. At an
        // acknowledged idle cut it is an ordinary submit, qualified by the
        // same latest-run identity. Submit still rejects SDK cleanup in flight.
        if let Some(run) = expected_run
            && session
                .snapshot_with(|_| ())
                .0
                .last_completed
                .as_ref()
                .map(|done| done.run)
                != Some(run)
        {
            return Err(projection::failure(sdk::Error::Stale));
        }
        session
            .submit_with_admission(content, host_context, client_input_id, admission, admitted)
            .await
    }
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
