//! Physical child resources assembled from one resolved product configuration snapshot.
use super::StudioThreadFactory;
use super::errors::resource_error;
use crate::session::{
    ChildThreadRequest, StudioChildFactory, StudioThreadSpec, ThreadAssemblyError,
};
use any_agent::context::{ContextContent, ContextRecord, ContextSource};
use pl_tool::workspace::{AgentWorkspace, ToolWorkspace};
use std::{collections::BTreeMap, path::PathBuf, sync::Arc};

pub(in crate::studio) struct PreparedChildWorkspace {
    pub caller_identity: crate::AgentThreadIdentity,
    pub child_identity: crate::AgentThreadIdentity,
    pub parent: crate::studio::records::DirectoryMember,
    pub project: crate::studio::records::WorkspaceRecord,
    pub workspace_usage: crate::studio::WorkspaceUsageLease,
    pub assignment: crate::AgentWorkspaceAssignmentSnapshot,
    pub workspace: ToolWorkspace,
    pub worktree: Option<crate::studio::worktree::workspace_preparation::PreparedWorktree>,
    pub _creation: crate::studio::worktree::worktree_lease::WorktreeCreationGuard,
}

impl StudioThreadFactory {
    pub(in crate::studio) async fn prepare_child_workspace(
        &self,
        request: &ChildThreadRequest,
        mode: crate::AgentWorkspaceMode,
    ) -> Result<PreparedChildWorkspace, ThreadAssemblyError> {
        check_cancelled(request)?;
        let (caller_identity, caller_binding, _) = self
            .services
            .directory_state
            .agent_execution_identity(&request.caller)
            .ok_or_else(|| ThreadAssemblyError::Identity(request.caller.clone()))?;
        if matches!(caller_binding, crate::AgentBinding::Acp(_))
            && (mode == crate::AgentWorkspaceMode::Review
                || request.review_target_agent_id.is_some()
                || request.review_feedback.is_some())
        {
            return Err(ThreadAssemblyError::UnsupportedBackend {
                backend: crate::AgentBackendKind::Acp,
            });
        }
        let child_identity = crate::AgentThreadIdentity {
            session_id: caller_identity.session_id.clone(),
            agent_id: crate::AgentId::new(request.id.clone()).map_err(|error| {
                ThreadAssemblyError::Identity(format!("invalid child Agent identity: {error}"))
            })?,
            parent_agent_id: Some(caller_identity.agent_id.clone()),
            thread_id: crate::ThreadId::new(request.id.clone()).map_err(|error| {
                ThreadAssemblyError::Identity(format!("invalid child Thread identity: {error}"))
            })?,
        };
        let parent = self.directory_member(caller_identity.thread_id.as_str())?;
        self.services
            .store
            .begin_thread_preparation(
                crate::studio::store::thread_preparation::PreparationIdentity {
                    thread_id: request.id.clone(),
                    workspace_id: parent.session.workspace_id.clone(),
                    parent_id: Some(parent.agent.thread_id.clone()),
                    root_id: parent.root_thread_id.clone(),
                },
            )
            .await
            .map_err(|error| resource_error("record private assembly owner", error))?;
        let mut project = self
            .services
            .directory_state
            .project_snapshot()
            .await
            .into_iter()
            .find(|project| project.id == parent.session.workspace_id)
            .ok_or_else(|| ThreadAssemblyError::Identity(parent.session.workspace_id.clone()))?;
        let root_thread = self.directory_member(&parent.root_thread_id)?;
        let reviewed = if mode == crate::AgentWorkspaceMode::Review {
            let target = request
                .review_target
                .as_ref()
                .filter(|target| target.baseline.is_some())
                .ok_or_else(|| {
                    ThreadAssemblyError::Identity("review has no verified target".into())
                })?;
            let mut assignment = request
                .review_workspace
                .clone()
                .ok_or_else(|| ThreadAssemblyError::ReviewTargetInvalid(target.agent_id.clone()))?;
            if let Some(actual) = self.tool_project(&target.agent_id) {
                project = actual;
            }
            assignment.mode = crate::AgentWorkspaceMode::Review;
            assignment.writable_paths = None;
            assignment.review_target = Some(target.clone());
            Some(assignment)
        } else {
            None
        };
        let workspace_usage = self
            .reserve_native_workspace(&request.id, &project, &request.workspace_owner)
            .await?;
        let local_root = PathBuf::from(&root_thread.session.workspace_path);
        let project_root = if let Some(assignment) = &reviewed {
            PathBuf::from(&assignment.project_root)
        } else {
            Self::resolve_canonical_project_root(project.clone(), "resolve child project root")
                .await?
        };
        let (session_root, _) =
            crate::studio::worktree::workspace_preparation::root_session_workspace_root(
                &self.services.store,
                &self.services.worktrees,
                &self.services.directory_state,
                &self.services.ssh_manager,
                &root_thread,
                &project,
                local_root,
            )
            .await
            .map_err(|error| resource_error("resolve session workspace root", error))?;
        // child 的创建窗口与 root 会话一样由进程内 creating 标记保护：标记在记录 `prepared`
        // 之前设置，离开本函数（成功、失败、取消或展开）时由守卫清除。标记键是 child_id，
        // 不会影响会话路径的判定。
        let _creation = self.services.worktrees.creation_guard(&request.id);
        let caller_workspace = if mode == crate::AgentWorkspaceMode::Worktree {
            let (actual, execution_project) = match caller_binding {
                crate::AgentBinding::Native(_) => self.actual_tool_workspace(&request.caller)?,
                crate::AgentBinding::Acp(_) => (
                    ToolWorkspace::new(pl_tool::workspace::AgentWorkspace::local(PathBuf::from(
                        self.acp_business_root(&request.caller, &parent.session),
                    ))),
                    project.clone(),
                ),
            };
            let identity = self
                .resolve_workspace_identity(&execution_project, actual.root())
                .await
                .map_err(Self::workspace_usage_error)?;
            let frozen = self
                .services
                .store
                .workspace_identity(&request.caller)
                .await
                .map_err(|error| resource_error("read caller physical execution binding", error))?
                .ok_or_else(|| {
                    ThreadAssemblyError::Identity(
                        "caller has no frozen physical execution binding".into(),
                    )
                })?;
            if identity != frozen {
                return Err(ThreadAssemblyError::Identity(
                    "caller actual execution workspace changed".into(),
                ));
            }
            Some(identity)
        } else {
            None
        };
        let caller_repository_root = caller_workspace.as_ref().and_then(|identity| {
            self.services
                .worktrees
                .get(&request.caller)
                .filter(|lease| {
                    identity.matches_root(&lease.path)
                        && lease.workspace_id == project.id
                        && lease.root_thread_id == parent.root_thread_id
                })
                .map(|lease| PathBuf::from(lease.repository_root))
        });
        let (assignment, worktree) = if let Some(assignment) = reviewed {
            (assignment, None)
        } else {
            crate::studio::worktree::workspace_preparation::prepare_workspace(
                &self.services.worktrees,
                &self.services.ssh_manager,
                crate::studio::worktree::workspace_preparation::WorkspacePreparation {
                    store: &self.services.store,
                    usage: &workspace_usage,
                    project: &project,
                    project_root,
                    root_thread_id: &parent.root_thread_id,
                    child_id: &request.id,
                    mode,
                    writable_paths: request.writable_paths.clone(),
                    session_root,
                    caller_workspace,
                    caller_repository_root,
                },
            )
            .await
            .map_err(|source| ThreadAssemblyError::ChildWorkspacePreparation {
                source: source.reallocate_into_boxed_dyn_error_without_backtrace(),
            })?
        };
        check_cancelled(request)?;
        let workspace = ToolWorkspace::new(assigned_workspace(
            &assignment,
            root_thread.session.workspace_mode,
        ));
        self.assign_native_workspace(&workspace_usage, &project, workspace.root())
            .await?;
        Ok(PreparedChildWorkspace {
            caller_identity,
            child_identity,
            parent,
            project,
            workspace_usage,
            assignment,
            workspace,
            worktree,
            _creation,
        })
    }
}

impl StudioThreadFactory {
    /// New-child pipeline. Workspace preparation still owns reservation, blocking root
    /// resolution, and assignment because ACP admission uses that same boundary.
    /// Shared steps after it are session resources, tool binding, project freeze,
    /// worktree confirmation, persistence, export enrollment, model binding, and spec
    /// composition. Directory registration stays before persistence so a later failure
    /// still reaches the unpublished-child cleanup owner.
    pub(super) async fn assemble_native_new_child(
        &self,
        request: &ChildThreadRequest,
        profile: &crate::config::ResolvedAgentProfile,
    ) -> Result<StudioThreadSpec, ThreadAssemblyError> {
        check_cancelled(request)?;
        if matches!(&profile.binding, crate::AgentBinding::Acp(_)) {
            return Err(ThreadAssemblyError::UnsupportedBackend {
                backend: crate::AgentBackendKind::Acp,
            });
        }
        self.bind_resource_scope(&request.id, &request.workspace_owner.native_resources())?;
        let PreparedChildWorkspace {
            caller_identity,
            child_identity,
            parent,
            project,
            workspace_usage,
            assignment,
            workspace,
            worktree,
            _creation,
        } = self
            .prepare_child_workspace(request, profile.profile.workspace_mode)
            .await?;
        let store = self.open_session_resources(
            &parent.session.workspace_id,
            &request.id,
            "resolve child session resources",
        )?;
        let mut prepared_tools = self
            .bind_native_tools(super::native_assembly::NativeToolBinding {
                workspace_usage: workspace_usage.clone(),
                thread_id: &request.id,
                cancellation: &request.cancellation,
                config: &profile.config,
                route: &profile.route,
                project: &project,
                root_thread_id: &parent.root_thread_id,
                workspace,
                store: store.clone(),
                assignment: Some(&assignment),
            })
            .await?;
        check_cancelled(request)?;
        let workspace_payload = crate::studio::workspace_receipt::to_payload(&assignment)
            .map_err(|error| resource_error("encode child workspace receipt", error))?;
        Self::configure_review_finish(
            &mut prepared_tools.tools,
            &request.id,
            &profile.profile,
            &assignment,
        )?;
        let receipt = workspace_payload.content().to_owned();
        let agent = crate::agent::definition::ResolvedAgentDefinition::from_current(
            &crate::AgentProfile {
                definition: profile.definition.clone(),
                binding: profile.binding.clone(),
                system: profile.profile.system,
                enabled: profile.profile.enabled,
                workspace_mode: profile.profile.workspace_mode,
            },
        )?;
        let (mut initial_context, instruction_sources) =
            super::thread_seed::capture(super::thread_seed::ThreadInstructionSeed {
                thread_id: &request.id,
                config: &profile.config,
                model: &profile.route.model,
                root: std::path::Path::new(&assignment.root),
                agent: &agent,
                mode: None,
                delegation: None,
                resources: &prepared_tools,
                non_interactive: self.services.non_interactive,
                delegation_available: false,
                instructions: self.services.instructions.clone(),
            })
            .await?;
        initial_context.push(ContextRecord {
            tool_data: Default::default(),
            id: format!("workspace:{}", request.id),
            turn_id: None,
            source: ContextSource::RuntimeFact {
                source_id: "studio.workspace".into(),
            },
            content: vec![ContextContent::Text {
                text: Arc::from(format!("Assigned workspace:\n{receipt}")),
            }],
            tool_calls: Vec::new(),
        });
        let mut initial_extensions = BTreeMap::from([
            (
                crate::studio::delegation::EXTENSION.into(),
                crate::studio::delegation::encode(request.delegation)
                    .map_err(|error| resource_error("freeze child delegation provenance", error))?,
            ),
            ("studio.instructions".into(), instruction_sources),
            (
                "studio.project".into(),
                Self::encode_frozen_project(
                    &project,
                    "encode child project binding",
                    "freeze child project binding",
                )?,
            ),
            (
                crate::studio::workspace_receipt::EXTENSION.into(),
                workspace_payload,
            ),
            (
                crate::studio::model_route::AGENT_PROFILE_EXTENSION.into(),
                crate::studio::model_route::encode_profile(&profile.profile)
                    .map_err(|error| resource_error("freeze child Agent Profile", error))?,
            ),
            ("studio.creation-metadata".into(), request.metadata.clone()),
            (
                crate::plan_tool::PLAN_EXTENSION.into(),
                crate::plan_tool::encode_plan_state(&Default::default())
                    .map_err(|error| resource_error("freeze initial child plan state", error))?,
            ),
        ]);
        if let Some(group) = crate::studio::evaluation_identity::EvaluationGroup::for_route(
            &profile.config,
            &profile.route,
        )
        .map_err(|error| resource_error("freeze child evaluation identity", error))?
        {
            initial_extensions.insert(
                crate::studio::evaluation_identity::EXTENSION.into(),
                group
                    .encode()
                    .map_err(|error| resource_error("encode child evaluation identity", error))?,
            );
        }
        if let Some(worktree) = worktree {
            self.confirm_native_worktree(
                &worktree.lease,
                &workspace_usage,
                &request.workspace_owner,
                "activate workspace lease",
            )
            .await?;
        }
        self.services
            .directory_state
            .register_child_agent(
                pl_studio_storage::studio_store::directory::RegisteredChildAgent {
                    agent_id: child_identity.agent_id.to_string(),
                    parent_agent_id: caller_identity.agent_id.to_string(),
                    session_id: child_identity.session_id.to_string(),
                    role: profile.profile.profile_id.clone(),
                    title: request.task_summary.as_str().to_owned(),
                    frozen_model: Some(crate::studio::delegation::profile_model(&profile.profile)),
                },
            )
            .await
            .map_err(|error| resource_error("register child product association", error))?;
        let persisted_thread = self
            .services
            .directory_state
            .thread_snapshot(&request.id)
            .map_err(|error| resource_error("read Native child directory", error))?
            .ok_or_else(|| ThreadAssemblyError::Identity(request.id.clone()))?;
        let persistence = self
            .open_native_persistence(persisted_thread.clone(), "open child chat session")
            .await?;
        if let Some(exporter) = self.enrolled_exporter(&persisted_thread.root_thread_id) {
            let export_history = self
                .open_native_export_history(&persisted_thread.id)
                .await?;
            Self::publish_enrolled_member(
                exporter,
                &persisted_thread.root_thread_id,
                &request.id,
                pl_studio_protocol::run_capture::NewMemberRegistration {
                    root_thread_id: persisted_thread.root_thread_id.clone(),
                    thread_id: request.id.clone(),
                    agent_id: child_identity.agent_id.to_string(),
                    parent_agent_id: Some(caller_identity.agent_id.to_string()),
                    parent_thread_id: Some(request.caller.clone()),
                    role: Some(profile.profile.profile_id.clone()),
                    workspace_id: persisted_thread.workspace_id.clone(),
                    spawn_tool_call_id: Some(request.call_id.clone()),
                    initial_effect_seq: 0,
                    history: export_history.issue_window().await,
                },
                prepared_tools.catalog.as_deref(),
            )
            .await;
        }
        let model = self.bind_native_model(
            &request.id,
            &profile.route,
            profile.usage_query_revision,
            super::native_assembly::NativeModelAvailability::Bind,
        )?;
        let spec = Self::compose_native_spec(super::native_assembly::NativeSpecParts {
            preparation_guard: prepared_tools.binding_guard.take(),
            agent_controls: Vec::new(),
            max_model_steps: pl_studio_session::child_factory::CHILD_MODEL_STEP_LIMIT,
            id: request.id.clone(),
            parent_id: Some(request.caller.clone()),
            route: profile.route.clone(),
            model,
            current: None,
            initial_context,
            initial_extensions,
            store,
            workspace_usage: Some(workspace_usage),
            persistence,
        });
        Ok(prepared_tools.tools.install(spec))
    }
}

// Admission freezes the Profile/config/route once, before the session reserves a child.
// Preparation consumes that snapshot without rereading current settings.
impl StudioChildFactory<crate::session::NativeResources> for StudioThreadFactory {
    type Admission = crate::config::ResolvedAgentProfile;

    async fn admit(
        &self,
        profile_id: &str,
        delegation: crate::DelegationSettings,
        selection: Option<crate::NewThreadModelRoute>,
    ) -> Result<Self::Admission, ThreadAssemblyError> {
        let config = self.services.config_runtime.clone();
        let profile_id = profile_id.to_owned();
        let profile = tokio::task::spawn_blocking(move || {
            config.resolve_delegated_profile(&profile_id, delegation.mode, selection)
        })
        .await??;
        if matches!(&profile.binding, crate::AgentBinding::Acp(_)) {
            return Err(ThreadAssemblyError::UnsupportedBackend {
                backend: crate::AgentBackendKind::Acp,
            });
        }
        if self.services.account_usage.quota_blocked(
            profile.route.account_id.as_str(),
            &profile.route.model.spec.metadata.model_id,
        ) {
            return Err(ThreadAssemblyError::Configuration(
                crate::config::ConfigRuntimeError::NativeModelRejected(crate::StudioError::new(
                    crate::StudioErrorCode::Unavailable,
                    "Native model is temporarily unavailable due to quota restrictions",
                    false,
                )),
            ));
        }
        Ok(profile)
    }

    async fn prepare(
        &self,
        request: ChildThreadRequest,
        profile: Self::Admission,
    ) -> Result<StudioThreadSpec, ThreadAssemblyError> {
        if request.cancellation.is_cancelled() {
            return Err(any_agent::thread::ThreadError::Cancelled.into());
        }
        if request.writable_paths.is_some()
            && profile.profile.workspace_mode != crate::AgentWorkspaceMode::Directory
        {
            return Err(ThreadAssemblyError::WorkspaceScope(
                request.profile_id.clone(),
            ));
        }
        if request.review_feedback.is_some()
            && profile.profile.workspace_mode != crate::AgentWorkspaceMode::Review
        {
            return Err(ThreadAssemblyError::ReviewTargetScope(
                request.profile_id.clone(),
            ));
        }
        match (
            request.review_target_agent_id.as_ref(),
            profile.profile.workspace_mode,
        ) {
            (Some(_), crate::AgentWorkspaceMode::Review) => {}
            (Some(_), _) => {
                return Err(ThreadAssemblyError::ReviewTargetScope(
                    request.profile_id.clone(),
                ));
            }
            (None, crate::AgentWorkspaceMode::Review) => {
                return Err(ThreadAssemblyError::ReviewTargetMissing(
                    request.profile_id.clone(),
                ));
            }
            (None, _) => {}
        }
        let mut spec = self.assemble_native_new_child(&request, &profile).await?;
        if spec.id != request.id
            || spec.current.is_some()
            || spec.parent_id.as_deref() != Some(request.caller.as_str())
        {
            return Err(ThreadAssemblyError::Identity(spec.id));
        }
        spec.route = profile.route;
        Ok(spec)
    }

    async fn close_published(
        &self,
        id: &str,
        disposition: pl_tool::collaboration::thread::WorkspaceRelease,
    ) -> Result<(), ThreadAssemblyError> {
        if self
            .services
            .store
            .agent_close(id)
            .await
            .map_err(|error| resource_error("read explicit retirement ownership", error))?
            .is_some()
        {
            // The explicit close job owns the precise lease revisions now. Ordinary host shutdown
            // only releases its Thread; it cannot mutate or consume this destructive grant.
            return Ok(());
        }
        let Some(lease) = self.services.worktrees.get(id) else {
            return Ok(());
        };
        // 会话自身 worktree 只由显式 Recovery 清理，不随 Thread 关闭删除。
        if lease.owner_kind
            != crate::studio::worktree::worktree_lease::WorktreeLeaseOwnerKind::Child
        {
            return Ok(());
        }
        // Logical Preserve must finish before opening any Git/SSH manager. It releases the
        // actual Entry/Tool usage when the existing close owner drops them, not the checkout.
        if disposition != pl_tool::collaboration::thread::WorkspaceRelease::Preserve {
            return Err(ThreadAssemblyError::Identity(
                "generic release cannot authorize worktree deletion".into(),
            ));
        }
        // Preserve returns only the runtime use. A healthy confirmed binding remains Active;
        // failed preparations and explicit close retain their independent settlement owners.
        Ok(())
    }

    async fn discard_unpublished(
        &self,
        id: &str,
        usage: Option<&crate::studio::WorkspaceUsageLease>,
        disposition: pl_tool::collaboration::thread::WorkspaceRelease,
    ) -> Result<(), ThreadAssemblyError> {
        // A private child may have no directory row at all. Only a Native row can
        // owe a Native fault transition; a committed ACP reference is never private.
        let member = self.services.directory_state.agent_execution_identity(id);
        if matches!(&member, Some((_, crate::AgentBinding::Acp(_), _))) {
            return Err(ThreadAssemblyError::Identity(
                "cannot discard an associated ACP workspace".into(),
            ));
        }
        if disposition == pl_tool::collaboration::thread::WorkspaceRelease::Preserve {
            StudioChildFactory::close_published(self, id, disposition).await?;
        } else {
            self.discard_prepared_workspace(id, usage)
                .await
                .map_err(|error| resource_error("discard unpublished assigned resources", error))?;
        }
        if member.is_some_and(|(identity, _, _)| identity.parent_agent_id.is_some()) {
            self.services
                .directory_state
                .fault_unregistered_child(id, "child preparation was not published")
                .await
                .map_err(|error| resource_error("record abandoned child", error))?;
        }
        Ok(())
    }
}

impl StudioThreadFactory {
    /// A failed activation has no implicit archive grant. Only an actual durable archive
    /// scope may retain its newly allocated host root; otherwise its preparation settles it.
    pub(crate) async fn retire_failed_preparation(
        &self,
        record: &crate::studio::store::thread_preparation::ThreadPreparationRecord,
        usage: Option<&crate::studio::WorkspaceUsageLease>,
    ) -> Result<(), ThreadAssemblyError> {
        use crate::studio::store::{
            thread_archive::{ArchivePhase, ArchiveScope},
            thread_preparation::PreparationDisposition,
        };
        let id = &record.identity.thread_id;
        if record.published || !record.stopped || record.deletion_stopped {
            return Err(ThreadAssemblyError::Identity(
                "failed allocation has no ordinary unpublished stop ACK".into(),
            ));
        }
        let mut archived = false;
        for scope in [
            ArchiveScope::Thread(record.identity.root_id.clone()),
            ArchiveScope::Workspace(record.identity.workspace_id.clone()),
        ] {
            if let Some(operation) = self
                .services
                .store
                .thread_archive(&scope)
                .await
                .map_err(|error| resource_error("read failed preparation archive owner", error))?
                && operation.phase != ArchivePhase::Published
                && operation
                    .private_members
                    .iter()
                    .any(|member| member.identity == record.identity)
            {
                archived = true;
            }
        }
        if archived
            || self
                .services
                .store
                .host_execution_allocation(id)
                .await
                .map_err(|error| resource_error("read failed preparation host allocation", error))?
                .is_none()
        {
            return self.retire_archive_preparation(record).await;
        }
        self.services
            .store
            .set_preparation_disposition(id, PreparationDisposition::Remove)
            .await
            .map_err(|error| resource_error("retain failed allocation removal owner", error))?;
        self.discard_prepared_workspace(id, usage)
            .await
            .map_err(|error| resource_error("settle failed preparation allocations", error))?;
        self.services
            .store
            .confirm_preparation_retirement(id)
            .await
            .map_err(|error| resource_error("confirm failed allocation retirement", error))?;
        Ok(())
    }

    pub(crate) async fn retire_archive_preparation(
        &self,
        record: &crate::studio::store::thread_preparation::ThreadPreparationRecord,
    ) -> Result<(), ThreadAssemblyError> {
        self.retire_preparation(record, crate::session::ClosePurpose::Preserve)
            .await
    }

    pub(crate) async fn retire_deleted_preparation(
        &self,
        record: &crate::studio::store::thread_preparation::ThreadPreparationRecord,
    ) -> Result<(), ThreadAssemblyError> {
        self.services
            .store
            .require_preparation_deletion(record)
            .await
            .map_err(|error| resource_error("verify private deletion scope", error))?;
        self.retire_preparation(record, crate::session::ClosePurpose::Delete)
            .await
    }

    async fn retire_preparation(
        &self,
        record: &crate::studio::store::thread_preparation::ThreadPreparationRecord,
        purpose: crate::session::ClosePurpose,
    ) -> Result<(), ThreadAssemblyError> {
        use crate::studio::store::thread_preparation::{PreparationBinding, PreparationSave};
        if !record.stopped
            || (purpose == crate::session::ClosePurpose::Preserve
                && record.save == PreparationSave::Required)
            || record.published
        {
            return Err(ThreadAssemblyError::Identity(
                "private archive has no original stop/save ACK".into(),
            ));
        }
        if let Some(lease) = self.services.worktrees.get(&record.identity.thread_id) {
            match &record.binding {
                PreparationBinding::Bound { identity } if identity.matches_root(&lease.path) => {}
                _ => {
                    return Err(ThreadAssemblyError::Identity(
                        "private worktree binding is unconfirmed".into(),
                    ));
                }
            }
        }
        if purpose == crate::session::ClosePurpose::Preserve {
            self.services
            .store
            .set_preparation_disposition(
                &record.identity.thread_id,
                crate::studio::store::thread_preparation::PreparationDisposition::ArchivePreserve,
            )
            .await
            .map_err(|error| resource_error("retain private archive temp responsibility", error))?;
        }
        if purpose == crate::session::ClosePurpose::Delete {
            // Deletion already owns the frozen identity. Release the original resources without
            // publishing spawn-failure compensation for a member that is about to be removed.
            StudioChildFactory::close_published(
                self,
                &record.identity.thread_id,
                pl_tool::collaboration::thread::WorkspaceRelease::Preserve,
            )
            .await?;
        } else {
            StudioChildFactory::discard_unpublished(
                self,
                &record.identity.thread_id,
                None,
                pl_tool::collaboration::thread::WorkspaceRelease::Preserve,
            )
            .await?;
        }
        self.services
            .store
            .confirm_preparation_retirement(&record.identity.thread_id)
            .await
            .map_err(|error| resource_error("confirm private archive resources", error))?;
        self.services
            .worktrees
            .release_stopped_runtime_resources(&record.identity.thread_id);
        Ok(())
    }
}

/// Creation and cold restoration share the session boundary and directory policy.
pub(super) fn assigned_workspace(
    assignment: &crate::AgentWorkspaceAssignmentSnapshot,
    session_mode: crate::ThreadWorkspaceMode,
) -> AgentWorkspace {
    let writable_paths = if assignment.mode == crate::AgentWorkspaceMode::Directory {
        assignment
            .writable_paths
            .as_ref()
            .map(|paths| paths.iter().map(PathBuf::from).collect())
    } else {
        None
    };
    if assignment.mode == crate::AgentWorkspaceMode::Review {
        // 边界与被审代理一致：worktree 被审者 Confined 于其 worktree；共享会话 checkout 的
        // 被审者在 worktree 会话下同样 Confined，在 local 会话下 host-permitted。
        if assignment.worktree.is_some() || session_mode == crate::ThreadWorkspaceMode::Worktree {
            AgentWorkspace::worktree(&assignment.project_root, &assignment.root)
        } else {
            AgentWorkspace::host_permitted(&assignment.project_root, &assignment.root, None)
        }
    } else if session_mode == crate::ThreadWorkspaceMode::Worktree
        || assignment.mode == crate::AgentWorkspaceMode::Worktree
    {
        AgentWorkspace::worktree(&assignment.project_root, &assignment.root)
            .with_writable_paths(writable_paths)
    } else {
        AgentWorkspace::host_permitted(&assignment.project_root, &assignment.root, writable_paths)
    }
}

fn check_cancelled(request: &ChildThreadRequest) -> Result<(), ThreadAssemblyError> {
    if request.cancellation.is_cancelled() {
        Err(any_agent::thread::ThreadError::Cancelled.into())
    } else {
        Ok(())
    }
}

#[cfg(test)]
mod quota_tests {
    use super::*;
    use crate::config::{ConfigPaths, ConfigRuntime, ConfigStore, StudioConfig};
    use crate::studio::thread_factory::StudioThreadServices;
    use crate::studio::{StudioDirectoryState, StudioStore};
    use crate::{
        AccountQuotaRestriction, AccountQuotaRestrictionReason, DelegationMode, DelegationSettings,
        NewThreadModelRoute, StudioErrorCode,
    };
    use pl_model::{
        config::{AccountConfig, AccountId, ModelRouteConfig},
        model::CatalogModel,
    };
    use pl_studio_storage::write_behind::ThreadWriteBehindWriter;

    #[tokio::test]
    async fn admit_rejects_quota_blocked_native_route_even_with_explicit_selection()
    -> anyhow::Result<()> {
        let home = tempfile::tempdir()?;
        let mut config = StudioConfig::default_config()?;
        config.models.accounts.clear();
        let account_id = AccountId::new("acct")?;
        config.models.accounts.insert(
            account_id.clone(),
            AccountConfig::from_explicit_models(
                pl_model::protocol::providers::openai::compatible_endpoint(
                    "Test",
                    "http://127.0.0.1:1",
                ),
                vec![
                    CatalogModel::compatible("model-a"),
                    CatalogModel::compatible("model-b"),
                ],
            ),
        );
        for route in config
            .models
            .routes
            .values_mut()
            .chain(config.mode_model_routes.values_mut())
        {
            *route = ModelRouteConfig {
                account_id: account_id.clone(),
                model_id: "model-a".into(),
                effort: None,
            };
        }
        let thread_modes = crate::mode::ThreadModeManager::default();
        let config_runtime = ConfigRuntime::initialize_current_for_test(
            ConfigStore::transient(
                ConfigPaths::from_config_dir(home.path()),
                config,
                crate::config::test_config_environment(),
            ),
            crate::config::test_thread_mode_registry(thread_modes.clone()),
        )?;
        let store = StudioStore::open_memory().await?;
        let bus = pl_bus::Bus::new();
        let writer = ThreadWriteBehindWriter::new(store.product().clone());
        let events = StudioDirectoryState::new(store.clone(), writer.clone(), bus.clone());
        let worktrees = crate::studio::worktree::worktree_lease::WorktreeLeaseOwner::new(writer);
        let account_usage = crate::studio::runtime::AccountUsageRuntime::new(
            store.product().clone(),
            config_runtime.clone(),
        );
        account_usage.load_cache().await?;
        let source = crate::worker_assets::RemoteHelperSource::External;
        let factory = StudioThreadFactory::new(StudioThreadServices {
            store: store.clone(),
            worktrees,
            recovery: crate::studio::StudioRecoveryRegistry::new(),
            directory_state: events,
            config_runtime: config_runtime.clone(),
            account_usage: account_usage.clone(),
            instructions: crate::config::test_instructions(),
            builtin_agents: crate::config::test_builtin_agents(),
            mcp_connector: pl_tool::mcp::McpConnector::default(),
            lsp_runtime: pl_lsp::runtime::LspRuntimeRegistry::new(),
            local_executor: pl_remote_helper::Executor::local()?,
            skills: crate::studio::runtime::SkillCatalogRuntime::new(
                store.product().paths().home().join("isolated-test-skills"),
                pl_remote_helper::Executor::local()?,
                Default::default(),
                bus.clone(),
            ),
            thread_modes,
            ssh_manager: Arc::new(crate::worker_assets::ssh_manager(&source)),
            bot_tools: None,
            run_export: None,
            non_interactive: false,
            bus,
        });
        let delegation = DelegationSettings {
            mode: DelegationMode::Automatic,
            preference: Default::default(),
        };
        let fixed_delegation = DelegationSettings {
            mode: DelegationMode::Profile,
            preference: Default::default(),
        };
        let route_a = NewThreadModelRoute {
            account_id: "acct".into(),
            model_id: "model-a".into(),
            effort: None,
        };
        let route_b = NewThreadModelRoute {
            account_id: "acct".into(),
            model_id: "model-b".into(),
            effort: None,
        };

        assert!(
            factory
                .admit("explorer", delegation, Some(route_a.clone()))
                .await
                .is_ok()
        );
        assert!(
            factory
                .admit("explorer", fixed_delegation, None)
                .await
                .is_ok()
        );

        let query_revision = config_runtime
            .read()?
            .usage_query_revision(&account_id)
            .expect("query revision");
        let observed = account_usage
            .quota_observation_revision("acct", query_revision)
            .expect("observed revision");
        account_usage
            .record_model_outcome(
                "acct",
                query_revision,
                observed,
                "model-a",
                Some(AccountQuotaRestriction {
                    reason: AccountQuotaRestrictionReason::Exhausted,
                    model_id: Some("model-a".into()),
                    next_check_at: None,
                    pending_verification: false,
                }),
            )
            .await?;

        const NATIVE_QUOTA_ERROR: &str =
            "Native model is temporarily unavailable due to quota restrictions";
        let assert_quota_rejection = |error: ThreadAssemblyError| {
            let display = error.to_string();
            assert!(
                display.contains(NATIVE_QUOTA_ERROR),
                "display missing quota reason: {display}"
            );
            match error {
                ThreadAssemblyError::Configuration(
                    crate::config::ConfigRuntimeError::NativeModelRejected(studio_error),
                ) => {
                    assert_eq!(studio_error.code, StudioErrorCode::Unavailable);
                    assert!(!studio_error.retryable);
                    assert_eq!(studio_error.message, NATIVE_QUOTA_ERROR);
                }
                other => panic!("unexpected error: {other}"),
            }
        };

        let rejected = factory
            .admit("explorer", delegation, Some(route_a))
            .await
            .expect_err("quota-blocked model must fail dispatch admission");
        assert_quota_rejection(rejected);

        let fixed_rejected = factory
            .admit("explorer", fixed_delegation, None)
            .await
            .expect_err("quota-blocked fixed profile route must fail dispatch admission");
        assert_quota_rejection(fixed_rejected);

        assert!(
            factory
                .admit("explorer", delegation, Some(route_b))
                .await
                .is_ok()
        );
        Ok(())
    }
}
