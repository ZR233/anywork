//! Thread 生命周期命令：创建、改名、自动标题、模式切换、归档与失败补偿。

use anyhow::{Context, Result, bail};

use crate::studio::records::ThreadRecord;
use crate::studio::store::directory::DirectoryDelta;

use super::super::session_draft::{DraftStart, DraftStartState};
use super::super::thread_title::{ThreadTitleCancellationCause, manual_title, provisional_title};
use super::super::{ARCHIVE_TREE_SETTLE_TIMEOUT, StudioRuntime};
use super::super::{
    ArchiveThreadCommandReply, RenameThreadCommandReply, StudioStartNewThreadRequest,
    StudioStartNewThreadResponse, StudioSubmitPromptRequest,
};

impl StudioRuntime {
    pub async fn create_thread(&self, workspace_id: &str, title: &str) -> Result<ThreadRecord> {
        self.create_thread_with_id(crate::studio::ids::new_id("thread"), workspace_id, title)
            .await
    }

    pub(crate) async fn create_thread_with_id(
        &self,
        thread_id: impl Into<String>,
        workspace_id: &str,
        title: &str,
    ) -> Result<ThreadRecord> {
        let lifecycle = self.sessions().thread_lifecycle_admission().await?;
        let thread_id = thread_id.into();
        let mut admission = crate::Thread::placeholder(&thread_id);
        admission.workspace_id = workspace_id.into();
        self.check_thread_execution_access(&admission)?;
        if let Some(existing) = self.find_owned_thread(&thread_id)? {
            anyhow::ensure!(
                existing.workspace_id == workspace_id,
                "bot Thread identity is bound to another project"
            );
            anyhow::ensure!(
                existing.visibility == crate::studio::ThreadVisibility::Active,
                "archived Thread cannot accept bot traffic"
            );
            let protocol = crate::Thread::from(existing.clone());
            self.check_thread_read_access(&protocol)?;
            drop(lifecycle);
            self.verify_thread_execution_preparation(&protocol, None)
                .await?;
            anyhow::ensure!(!self.shutdown_committed(), "Studio is shutting down");
            self.check_thread_execution_access(&protocol)?;
            return Ok(existing);
        }
        self.ensure_project_thread_admission_open(workspace_id)?;
        let project = self
            .workspaces
            .directory_state
            .project_snapshot()
            .await
            .into_iter()
            .find(|project| project.id == workspace_id)
            .context("selected Project not found")?;
        self.session_commands
            .thread_factory
            .verify_project_workspace(&project)
            .await?;
        let workspace_path = local_thread_workspace(&project, &thread_id, None, None).await?;
        let (mut delta, session, agent) = DirectoryDelta::register_session(
            crate::studio::store::directory::SessionDirectoryUpsert {
                session_id: thread_id,
                workspace_id,
                title,
                mode: crate::mode::ThreadModeId::auto(),
                workspace_mode: crate::ThreadWorkspaceMode::Local,
                workspace_path,
                role: crate::config::ROOT_AGENT_ROUTE_KEY,
            },
        );
        let delegation = self.config_runtime.read()?.config.delegation;
        let mut session = session;
        session.delegation_mode = delegation.mode;
        session.delegation_preference = delegation.preference;
        delta.session_upserts = vec![session.clone()];
        let enrolled_root_id = agent.thread_id.clone();
        if let Some(exporter) = &self.lifecycle.run_export {
            exporter.enroll_root(&enrolled_root_id);
        }
        if let Err(error) = self
            .workspaces
            .directory_state
            .commit_directory(delta)
            .await
        {
            if let Some(exporter) = &self.lifecycle.run_export {
                exporter
                    .unenroll_or_abort_root(&enrolled_root_id, "create_thread_directory_failed");
            }
            return Err(error);
        }
        let thread = ThreadRecord::from_directory_thread(
            crate::studio::records::thread_projection(&session, &agent, |id| {
                (id == agent.agent_id).then(|| agent.thread_id.clone())
            })?,
        );
        drop(lifecycle);
        if let Err(error) = self.ensure_thread_owner(&thread.id).await {
            if let Some(exporter) = &self.lifecycle.run_export {
                exporter
                    .unenroll_or_abort_root(&enrolled_root_id, "create_thread_activation_failed");
            }
            return Err(error);
        }
        Ok(thread)
    }

    #[tracing::instrument(
        target = "thread_preparation",
        level = "debug",
        skip_all,
        fields(workspace_id = %request.workspace_id, input_id = %request.input.input_id)
    )]
    pub(in crate::studio::runtime) async fn start_native_thread(
        &self,
        request: StudioStartNewThreadRequest,
        draft_start: std::sync::Arc<DraftStart>,
    ) -> Result<StudioStartNewThreadResponse> {
        let workspace_id = request.workspace_id.clone();
        let input_id = request.input.input_id.clone();
        let report = |stage, workspace_path: Option<&str>, branch: Option<&str>| {
            if let Some(observer) = &request.preparation_observer {
                observer(super::super::ThreadPreparationProgress {
                    workspace_id: workspace_id.clone(),
                    input_id: input_id.clone(),
                    stage,
                    workspace_path: workspace_path.map(str::to_owned),
                    branch: branch.map(str::to_owned),
                });
            }
        };
        use super::super::ThreadPreparationStage;
        pl_studio_session::prompt_input::validate_prompt_content(&request.input)?;
        let auto_title = request.title.is_none() && !request.input.text.trim().is_empty();
        let provisional = request
            .title
            .clone()
            .unwrap_or_else(|| provisional_title(&request.input.text));
        let title_prompt = request.input.text.clone();
        let started = std::time::Instant::now();
        tracing::debug!(target: "thread_preparation", stage = "admission_lock", "starting");
        let _lifecycle_guard = self.sessions().thread_lifecycle_admission().await?;
        tracing::debug!(target: "thread_preparation", stage = "admission_lock", elapsed_ms = started.elapsed().as_millis() as u64, "completed");
        report(ThreadPreparationStage::CheckingProject, None, None);
        let ready_started = std::time::Instant::now();
        tracing::debug!(target: "thread_preparation", stage = "runtime_ready", "starting");
        self.sessions().require_prompt_runtime_ready()?;
        tracing::debug!(target: "thread_preparation", stage = "runtime_ready", elapsed_ms = ready_started.elapsed().as_millis() as u64, "completed");
        let config = self.config_runtime.read()?;
        let model = super::super::settings_api::validated_route(
            &config.config,
            "new Thread",
            &request.route.account_id,
            &request.route.model_id,
            request.route.effort.as_deref(),
        )?;
        let selector = crate::studio::model_route::ThreadModelSelection {
            model,
            service_tier: request.service_tier,
        };
        let route = selector.resolve(&config.config)?;
        crate::studio::delegation::validate_credential(&route)?;
        self.catalog
            .thread_modes
            .snapshot()
            .mode(&request.mode)
            .ok_or_else(|| {
                crate::StudioError::invalid_argument("requested Thread Mode is unavailable")
            })?;

        // 校验走内存目录 owner：open_project 的落库是异步跟随的。
        let projects = self.workspaces.directory_state.project_snapshot().await;
        let project = projects
            .iter()
            .find(|project| project.id == request.workspace_id)
            .cloned()
            .context("selected Project not found")?;
        anyhow::ensure!(
            project.kind != crate::WorkspaceKind::Standalone
                || request.workspace_mode == crate::ThreadWorkspaceMode::Local,
            "standalone sessions only support local workspaces"
        );
        self.ensure_project_thread_admission_open(&request.workspace_id)?;
        let project_started = std::time::Instant::now();
        tracing::debug!(target: "thread_preparation", stage = "project", "starting");
        self.session_commands
            .thread_factory
            .verify_project_workspace(&project)
            .await?;
        tracing::debug!(target: "thread_preparation", stage = "project", elapsed_ms = project_started.elapsed().as_millis() as u64, "completed");
        anyhow::ensure!(
            self.catalog
                .thread_modes
                .snapshot()
                .mode(&request.mode)
                .is_some(),
            "selected Thread Mode `{}` is unavailable",
            request.mode
        );

        let defaults = config.config.delegation;
        let (root, workspace_path, mut session_lease) = self
            .prepare_first_input_workspace(
                &draft_start,
                defaults,
                &project,
                request.workspace_mode,
                &report,
            )
            .await?;
        // Native reports initialization before moving the draft to its formal root.
        report(
            ThreadPreparationStage::InitializingSession,
            Some(&workspace_path),
            None,
        );
        if let Err(error) = draft_start.promote(&workspace_path).await {
            self.settle_session_worktree_failure(
                root.identity.thread_id.as_str(),
                Some("the session draft could not be promoted"),
            )
            .await;
            return Err(error);
        }
        let upsert = crate::studio::store::directory::SessionDirectoryUpsert {
            session_id: root.identity.session_id.to_string(),
            workspace_id: &request.workspace_id,
            title: &provisional,
            mode: request.mode,
            workspace_mode: request.workspace_mode,
            workspace_path,
            role: crate::config::ROOT_AGENT_ROUTE_KEY,
        };
        let (mut delta, mut session, agent) = DirectoryDelta::register_session_with_identity(
            upsert,
            root.identity.clone(),
            root.created_at,
        )?;
        session.delegation_mode = root.delegation.mode;
        session.delegation_preference = root.delegation.preference;
        if let Err(error) = root.prepare_manifest(self.store.product(), &session).await {
            self.settle_session_worktree_failure(
                &agent.thread_id,
                Some("the session manifest could not be saved"),
            )
            .await;
            return Err(error);
        }
        let thread = crate::studio::records::thread_projection(&session, &agent, |id| {
            (id == agent.agent_id).then(|| agent.thread_id.clone())
        })?;
        delta.session_upserts = vec![session];
        // Stage before publication: a directory observer may concurrently
        // activate this identity, and must use this exact request route.
        self.session_commands
            .thread_factory
            .stage_initial_route(&thread.id, selector);
        if let Some(exporter) = &self.lifecycle.run_export {
            exporter.enroll_root(&thread.id);
        }
        // Directory commit persists the session summary before publishing it in memory.
        if let Err(error) = self
            .workspaces
            .directory_state
            .commit_directory(delta)
            .await
        {
            if let Some(exporter) = &self.lifecycle.run_export {
                exporter.unenroll_or_abort_root(&thread.id, "start_thread_directory_failed");
            }
            self.session_commands
                .thread_factory
                .clear_initial_route(&thread.id);
            self.clear_creating_session_worktree(&session_lease);
            let error = match self
                .preserve_session_worktree(
                    session_lease.take(),
                    Some("the new session Thread was not published"),
                )
                .await
            {
                Ok(()) => error,
                Err(retention) => error.context(format!(
                    "failed to preserve new session worktree: {retention:#}"
                )),
            };
            return Err(error);
        }
        // 目录事实已提交：owner Thread 行已存在，创建窗口收束。
        self.clear_creating_session_worktree(&session_lease);
        let thread = ThreadRecord::from_directory_thread(thread);
        // Composer restores and prepares the owner outside the directory lifecycle lock.
        report(
            ThreadPreparationStage::SubmittingPrompt,
            Some(&thread.workspace_path),
            None,
        );
        let submission_started = std::time::Instant::now();
        tracing::debug!(target: "thread_preparation", thread_id = %thread.id, stage = "first_input", "starting");
        drop(_lifecycle_guard);
        let journal = draft_start.clone();
        tokio::task::spawn_blocking(move || journal.advance(DraftStartState::Published)).await??;
        let prompt = StudioSubmitPromptRequest {
            thread_id: thread.id.clone(),
            input: request.input,
            options: request.options,
        };
        let submission = self
            .sessions()
            .submit_native_draft_input(prompt, &draft_start)
            .await;
        self.session_commands
            .thread_factory
            .clear_initial_route(&thread.id);
        tracing::debug!(target: "thread_preparation", thread_id = %thread.id, stage = "first_input", elapsed_ms = submission_started.elapsed().as_millis() as u64, success = submission.is_ok(), total_elapsed_ms = started.elapsed().as_millis() as u64, "completed");
        let submission = match submission {
            Ok(submission) => submission,
            Err(error) => {
                let failure = crate::studio_error_from_anyhow_ref(&error);
                let journal = draft_start.clone();
                let before_input =
                    tokio::task::spawn_blocking(move || journal.is_before_input()).await??;
                if before_input
                    || matches!(
                        failure.code,
                        crate::StudioErrorCode::InvalidArgument
                            | crate::StudioErrorCode::PermissionDenied
                            | crate::StudioErrorCode::Busy
                            | crate::StudioErrorCode::StaleRevision
                            | crate::StudioErrorCode::Cancelled
                    )
                {
                    let thread = thread.clone();
                    draft_start
                        .commit_state(DraftStartState::NativeNeedsInput {
                            thread: Box::new(thread),
                            error: failure,
                        })
                        .await?;
                }
                return Err(error);
            }
        };
        let response = StudioStartNewThreadResponse { thread, submission };
        let receipt = Box::new(response.clone());
        draft_start
            .commit_state(DraftStartState::Settled { receipt })
            .await?;
        if auto_title {
            self.title_tasks
                .spawn(
                    self.clone(),
                    response.thread.id.clone(),
                    provisional,
                    title_prompt,
                )
                .await;
        }
        Ok(response)
    }

    pub(in crate::studio::runtime) async fn prepare_first_workspace(
        &self,
        project: &crate::studio::WorkspaceRecord,
        thread_id: &str,
        mode: crate::ThreadWorkspaceMode,
        report: &(
             impl Fn(super::super::ThreadPreparationStage, Option<&str>, Option<&str>) + Send + Sync
         ),
        draft: &std::sync::Arc<DraftStart>,
    ) -> Result<(
        String,
        Option<crate::studio::worktree::worktree_lease::WorktreeLease>,
    )> {
        use super::super::ThreadPreparationStage;
        report(
            ThreadPreparationStage::PreparingWorkspace,
            (mode == crate::ThreadWorkspaceMode::Local).then_some(project.path.as_str()),
            None,
        );
        if let Err(error) = draft.check_cancelled() {
            if self.workspaces.worktrees.get(thread_id).is_none() {
                draft
                    .update_preparation(DraftStart::release_unprepared_if_frozen)
                    .await?;
            }
            return Err(error);
        }
        let saved_path = {
            let draft = draft.clone();
            tokio::task::spawn_blocking(move || draft.prepared_workspace()).await??
        };
        if mode == crate::ThreadWorkspaceMode::Local {
            let workspace =
                local_thread_workspace(project, thread_id, saved_path.as_deref(), Some(draft))
                    .await;
            if workspace.is_err() {
                draft
                    .update_preparation(DraftStart::release_unprepared_if_frozen)
                    .await?;
            }
            return Ok((workspace?, None));
        }
        anyhow::ensure!(
            project.kind != crate::WorkspaceKind::Standalone,
            "standalone sessions only support local workspaces"
        );
        if let Some(lease) = self.workspaces.worktrees.get(thread_id) {
            crate::studio::worktree::workspace_preparation::validate_root_session_lease(
                &lease, project, thread_id,
            )?;
            anyhow::ensure!(
                self.workspaces.worktrees.is_durable(&lease)
                    && saved_path.as_ref().is_none_or(|saved| saved == &lease.path),
                "the frozen worktree binding is no longer available"
            );
            self.workspaces.worktrees.mark_creating(thread_id);
            return Ok((lease.path.clone(), Some(lease)));
        }
        anyhow::ensure!(saved_path.is_none(), "the frozen worktree lease is missing");
        self.workspaces.worktrees.mark_creating(thread_id);
        match crate::studio::worktree::workspace_preparation::create_root_session_worktree(
            &self.store,
            &self.workspaces.worktrees,
            &self.workspaces.ssh_manager,
            project,
            thread_id,
            report,
        )
        .await
        {
            Ok(lease) => Ok((lease.path.clone(), Some(lease))),
            Err(error) => {
                self.settle_session_worktree_failure(
                    thread_id,
                    Some("the session worktree could not be created"),
                )
                .await;
                if self.workspaces.worktrees.get(thread_id).is_none() {
                    let draft = draft.clone();
                    if let Err(release) =
                        tokio::task::spawn_blocking(move || draft.release_unprepared_if_frozen())
                            .await?
                    {
                        return Err(
                            error.context(format!("could not unlock failed draft: {release:#}"))
                        );
                    }
                }
                Err(error)
            }
        }
    }

    /// Renames a root Thread and publishes the canonical directory update.
    pub async fn rename_thread(
        &self,
        operation_id: String,
        thread_id: String,
        title: String,
    ) -> Result<RenameThreadCommandReply> {
        Self::validate_operation_id(&operation_id)?;
        let title = manual_title(&title)?;
        let _lifecycle_guard = self.sessions().lifecycle_lock().lock().await;
        self.sessions().require_prompt_runtime_ready()?;
        let (mut session, agent) = self
            .workspaces
            .directory_state
            .directory_facts(&thread_id)
            .context("session is not registered in the directory")?;
        anyhow::ensure!(
            agent.parent_agent_id.is_none(),
            "only root Threads can be renamed"
        );
        if session.archived {
            bail!("archived Threads cannot be renamed");
        }
        let events = &self.workspaces.directory_state;
        let (committed, changed) = if matches!(agent.backend, crate::AgentBackend::Acp { .. }) {
            events.rename_acp_root_title(&thread_id, title).await?
        } else {
            let baseline = session.clone();
            // A user edit is authoritative: stop the best-effort Explorer task
            // before publishing the canonical manual title.
            self.title_tasks
                .cancel(&thread_id, ThreadTitleCancellationCause::ManualRename)
                .await;
            let changed = session.title != title;
            session.title = title;
            session.updated_at = crate::studio::unix_seconds();
            (
                events.commit_session_update(baseline, session).await?,
                changed,
            )
        };
        let row = committed
            .upserted
            .iter()
            .find(|row| row.thread_id == thread_id)
            .ok_or_else(|| anyhow::anyhow!("thread rename result is missing its identity"))?;
        Ok(RenameThreadCommandReply {
            thread: row.clone(),
            receipt: self.command_receipt(
                operation_id,
                changed,
                vec![self.thread_directory_stamp(committed.revision)],
                crate::CommandEffectPoint::Immediate,
                false,
            ),
        })
    }

    pub(in crate::studio::runtime) async fn apply_automatic_thread_title(
        &self,
        thread_id: &str,
        expected_title: &str,
        title: &str,
        cancellation: &tokio_util::sync::CancellationToken,
    ) -> Result<()> {
        let _lifecycle_guard = tokio::select! {
            _ = cancellation.cancelled() => return Ok(()),
            guard = self.sessions().lifecycle_lock().lock() => guard,
        };
        if cancellation.is_cancelled() {
            return Ok(());
        }
        let Some((mut session, agent)) = self.workspaces.directory_state.directory_facts(thread_id)
        else {
            return Ok(());
        };
        if session.archived
            || agent.parent_agent_id.is_some()
            || session.title != expected_title
            || session.title == title
        {
            return Ok(());
        }
        let baseline = session.clone();
        session.title = title.to_string();
        session.updated_at = crate::studio::unix_seconds();
        self.workspaces
            .directory_state
            .commit_session_update(baseline, session)
            .await?;
        Ok(())
    }

    pub async fn archive_thread(
        &self,
        operation_id: String,
        thread_id: String,
    ) -> Result<Option<ArchiveThreadCommandReply>> {
        Self::validate_operation_id(&operation_id)?;
        let sessions = self.session_commands.domain.clone();
        let host = self.archive_host();
        self.run_thread_lifecycle_operation(async move {
            sessions
                .archive_thread(
                    operation_id,
                    thread_id,
                    &host.domain(),
                    &host,
                    ARCHIVE_TREE_SETTLE_TIMEOUT,
                )
                .await
        })
        .await
    }

    /// Restores an archived root and its descendants without executing historical work.
    pub async fn restore_thread(&self, thread_id: String) -> Result<crate::SessionDirectoryRow> {
        let _guard = self.sessions().lifecycle_lock().lock().await;
        let root = self
            .workspaces
            .directory_state
            .directory_member(&thread_id)?
            .or(self.store.directory_member(&thread_id)?)
            .context("restore root is missing")?;
        anyhow::ensure!(
            root.parent_thread_id.is_none(),
            "only root Threads can be restored"
        );
        let projects = self.workspaces.directory_state.project_snapshot().await;
        anyhow::ensure!(
            projects
                .iter()
                .any(|project| project.id == root.session.workspace_id),
            "open the original Project before restoring its Threads"
        );
        if !root.session.archived {
            return Ok(crate::studio::records::row_projection(
                &root.session,
                &root.agent,
            ));
        }
        // 取消归档只改变目录可见性，不检查、重建或授权重建原工作区。
        // 归档是会话级事实：恢复只更新会话记录，成员可见性随会话派生。
        let mut restored_session = root.session.clone();
        let baseline = restored_session.clone();
        restored_session.archived = false;
        restored_session.updated_at = crate::studio::unix_seconds();
        self.workspaces
            .directory_state
            .commit_session_update(baseline, restored_session)
            .await?;
        let restored = self
            .workspaces
            .directory_state
            .directory_member(&thread_id)?
            .context("committed restored root is missing")?;
        Ok(crate::studio::records::row_projection(
            &restored.session,
            &restored.agent,
        ))
    }

    /// 会话自身 worktree 从不随 Thread 生命周期删除：失败路径只把它收束为 `preserved`，
    /// 由 Recovery 显式清理（design/12 §12.5）。
    ///
    /// 收束成功后**立即**基于当前 durable lease 发布/刷新 Recovery 条目（含 preview），
    /// 不依赖下一次启动审计；保留写入失败返回调用方，与原创建错误一起保留。
    async fn preserve_session_worktree(
        &self,
        lease: Option<crate::studio::worktree::worktree_lease::WorktreeLease>,
        reason: Option<&str>,
    ) -> Result<()> {
        let Some(lease) = lease else {
            return Ok(());
        };
        let retained = self
            .workspaces
            .worktrees
            .preserve_failed_session_binding(&lease)
            .await?;
        self.publish_worktree_recovery(reason, &retained).await;
        Ok(())
    }

    /// 创建阶段失败的统一收束出口：清除创建中标记，并在现场被保留为 `preserved` 时立即
    /// 发布带 preview 的 Recovery（同一 issue id upsert）。
    ///
    /// 顺序固定为「调用方已完成 settle → 清除标记 → 发布」：清除标记使并发的周期审计也能
    /// 把该资源算作需要人工处置，避免审计的 `replace` 与本次显式发布互相覆盖导致条目丢失。
    pub(in crate::studio::runtime) async fn settle_session_worktree_failure(
        &self,
        thread_id: &str,
        reason: Option<&str>,
    ) {
        self.workspaces
            .workspace_recovery
            .settle_session_worktree_failure(thread_id, reason)
            .await;
    }

    /// 会话 worktree 的创建窗口结束：owner Thread 目录事实已提交（或失败路径已自行清除）。
    pub(in crate::studio::runtime) fn clear_creating_session_worktree(
        &self,
        lease: &Option<crate::studio::worktree::worktree_lease::WorktreeLease>,
    ) {
        if let Some(lease) = lease {
            self.workspaces
                .worktrees
                .clear_creating(&lease.owner_thread_id);
        }
    }

    pub(super) async fn retire_archived_thread_tree(&self, thread_ids: &[String]) -> Result<()> {
        self.session_commands
            .domain
            .retire_archived_thread_tree(thread_ids, &self.archive_host())
            .await
    }

    /// 未驻留即不 busy：钉住集合恢复保证有 pending 工作的 Thread 会被恢复，
    /// LRU 只淘汰空闲且已耐久化的 actor（design/17 §17.5）。
    pub(in crate::studio::runtime) async fn thread_is_busy(&self, thread_id: &str) -> Result<bool> {
        if let Some(owner) = self.session_of(thread_id)
            && self
                .workspaces
                .directory_state
                .directory_member(thread_id)?
                .is_some_and(|member| !member.is_native())
            && let Some(acp) = owner.resident_acp(thread_id)?
        {
            return match acp.session() {
                Ok(session) => {
                    let snapshot = session.snapshot().await?;
                    Ok(snapshot.active_run.is_some() || snapshot.config_pending)
                }
                Err(_) => Ok(false),
            };
        }
        let Some(thread) = self
            .session_of(thread_id)
            .and_then(|session| session.observed_thread(thread_id))
        else {
            return Ok(false);
        };
        Ok(pl_studio_session::session_service::archive_native_work_busy(&thread))
    }
}

async fn local_thread_workspace(
    project: &crate::studio::WorkspaceRecord,
    thread_id: &str,
    saved_path: Option<&str>,
    draft: Option<&std::sync::Arc<DraftStart>>,
) -> Result<String> {
    if project.kind == crate::WorkspaceKind::Project {
        return Ok(project.path.clone());
    }
    anyhow::ensure!(
        project.ssh_alias.is_none(),
        "standalone workspace must be local"
    );
    let mut components = std::path::Path::new(thread_id).components();
    anyhow::ensure!(
        matches!(components.next(), Some(std::path::Component::Normal(_)))
            && components.next().is_none(),
        "standalone Thread identity must be a single directory name"
    );
    let root_path = project.path.clone();
    let root = tokio::task::spawn_blocking(move || dunce::canonicalize(root_path))
        .await?
        .context("resolve standalone workspace root")?;
    let path = root.join(thread_id);
    let metadata = match tokio::fs::symlink_metadata(&path).await {
        Ok(metadata) => Some(metadata),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
        Err(error) => {
            return Err(error)
                .with_context(|| format!("create standalone Thread directory {}", path.display()));
        }
    };
    if let Some(saved) = saved_path {
        anyhow::ensure!(
            std::path::Path::new(saved) == path
                && metadata
                    .as_ref()
                    .is_none_or(|entry| entry.is_dir() && !entry.is_symlink()),
            "the prepared standalone workspace could not be confirmed"
        );
    } else {
        anyhow::ensure!(
            metadata.is_none(),
            "the standalone workspace already exists"
        );
        if let Some(draft) = draft {
            let workspace_path = path
                .to_str()
                .context("standalone workspace path is not UTF-8")?
                .to_owned();
            let draft = draft.clone();
            // Save the reserved path before mkdir so recovery covers either side of creation.
            tokio::task::spawn_blocking(move || {
                draft.advance(DraftStartState::WorkspacePrepared { workspace_path })
            })
            .await??;
        }
    }
    if metadata.is_none() {
        tokio::fs::create_dir(&path)
            .await
            .with_context(|| format!("create standalone Thread directory {}", path.display()))?;
    }
    let canonical = tokio::task::spawn_blocking(move || dunce::canonicalize(path)).await??;
    anyhow::ensure!(
        canonical.parent() == Some(root.as_path()),
        "standalone Thread directory escaped its owner root"
    );
    Ok(canonical.to_string_lossy().into_owned())
}
