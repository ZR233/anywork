//! Thread 生命周期命令：创建、改名、自动标题、模式切换、归档与失败补偿。

use anyhow::{Context, Result, bail};

use crate::studio::records::DirectoryMember;
use crate::studio::records::ThreadRecord;
use crate::studio::store::directory::DirectoryDelta;
use crate::studio::store::thread_archive::ArchiveScope;

use super::super::session_draft::{DraftStart, DraftStartState};
use super::super::thread_title::{ThreadTitleCancellationCause, manual_title, provisional_title};
use super::super::{ARCHIVE_TREE_SETTLE_TIMEOUT, StudioRuntime};
use super::super::{
    ArchiveThreadCommandReply, RenameThreadCommandReply, StudioArchiveThreadResult,
    StudioStartNewThreadRequest, StudioStartNewThreadResponse, StudioSubmitPromptRequest,
};

/// 归档收束轮询间隔：既避免忙等，又让正常收束延迟保持在可忽略范围。
const ARCHIVE_TREE_SETTLE_POLL_INTERVAL: std::time::Duration = std::time::Duration::from_millis(25);

pub(super) fn sort_project_roots(roots: &mut [crate::SessionDirectoryRow]) {
    roots.sort_by(|left, right| {
        right
            .last_user_message_at
            .unwrap_or(right.created_at)
            .cmp(&left.last_user_message_at.unwrap_or(left.created_at))
            .then_with(|| right.session_id.cmp(&left.session_id))
    });
}

pub(super) fn next_project_root(
    roots: &[crate::SessionDirectoryRow],
    root_id: &str,
) -> Option<crate::SessionDirectoryRow> {
    match roots.iter().position(|row| row.thread_id == root_id) {
        Some(index) => roots.get(index + 1).or_else(|| {
            index
                .checked_sub(1)
                .and_then(|previous| roots.get(previous))
        }),
        None => roots.first(),
    }
    .cloned()
}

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
        let lifecycle = self.thread_lifecycle_admission().await?;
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
            .agent_facility
            .product_events
            .project_snapshot()
            .await
            .into_iter()
            .find(|project| project.id == workspace_id)
            .context("selected Project not found")?;
        self.thread_factory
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
        if let Some(exporter) = &self.agent_facility.run_export {
            exporter.enroll_root(&enrolled_root_id);
        }
        if let Err(error) = self
            .agent_facility
            .product_events
            .commit_directory(delta)
            .await
        {
            if let Some(exporter) = &self.agent_facility.run_export {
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
            if let Some(exporter) = &self.agent_facility.run_export {
                exporter
                    .unenroll_or_abort_root(&enrolled_root_id, "create_thread_activation_failed");
            }
            return Err(error);
        }
        Ok(thread)
    }

    pub async fn start_new_thread(
        &self,
        request: StudioStartNewThreadRequest,
    ) -> Result<StudioStartNewThreadResponse> {
        self.start_native_thread(request, None).await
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
        draft_start: Option<std::sync::Arc<DraftStart>>,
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
        super::super::prompt_runner::validate_prompt_content(&request.input)?;
        let auto_title = request.title.is_none() && !request.input.text.trim().is_empty();
        let provisional = request
            .title
            .clone()
            .unwrap_or_else(|| provisional_title(&request.input.text));
        let title_prompt = request.input.text.clone();
        let started = std::time::Instant::now();
        tracing::debug!(target: "thread_preparation", stage = "admission_lock", "starting");
        let _lifecycle_guard = self.thread_lifecycle_admission().await?;
        tracing::debug!(target: "thread_preparation", stage = "admission_lock", elapsed_ms = started.elapsed().as_millis() as u64, "completed");
        report(ThreadPreparationStage::CheckingProject, None, None);
        let ready_started = std::time::Instant::now();
        tracing::debug!(target: "thread_preparation", stage = "runtime_ready", "starting");
        self.ensure_prompt_runtime_ready()?;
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
        self.thread_modes
            .snapshot()
            .mode(&request.mode)
            .ok_or_else(|| {
                crate::StudioError::invalid_argument("requested Thread Mode is unavailable")
            })?;

        // 校验走内存目录 owner：open_project 的落库是异步跟随的。
        let projects = self.agent_facility.product_events.project_snapshot().await;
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
        self.thread_factory
            .verify_project_workspace(&project)
            .await?;
        tracing::debug!(target: "thread_preparation", stage = "project", elapsed_ms = project_started.elapsed().as_millis() as u64, "completed");
        anyhow::ensure!(
            self.thread_modes.snapshot().mode(&request.mode).is_some(),
            "selected Thread Mode `{}` is unavailable",
            request.mode
        );

        // D4：会话工作区在发布 Thread 之前就已确定。`worktree` 先做前置校验与物理创建，
        // 再记录 `active` lease；任一阶段失败都让命令失败且不留下已发布 Thread。
        let identity = if let Some(start) = &draft_start {
            let start = start.clone();
            Some(
                tokio::task::spawn_blocking(move || start.begin())
                    .await??
                    .identity,
            )
        } else {
            None
        };
        let thread_id = identity.as_ref().map_or_else(
            || crate::studio::ids::new_id("thread"),
            |identity| identity.thread_id.to_string(),
        );
        let workspace_started = std::time::Instant::now();
        let (workspace_path, mut session_lease) = self
            .prepare_first_workspace(
                &project,
                &thread_id,
                request.workspace_mode,
                &report,
                draft_start.as_ref(),
            )
            .await?;
        tracing::debug!(target: "thread_preparation", stage = "workspace", elapsed_ms = workspace_started.elapsed().as_millis() as u64, "completed");
        report(
            ThreadPreparationStage::InitializingSession,
            Some(&workspace_path),
            None,
        );
        if let Some(start) = &draft_start {
            let start = start.clone();
            let path = workspace_path.clone();
            if let Err(error) = tokio::task::spawn_blocking(move || start.promote(path)).await? {
                self.settle_session_worktree_failure(
                    &thread_id,
                    Some("the session draft could not be promoted"),
                )
                .await;
                return Err(error);
            }
        }
        let upsert = crate::studio::store::directory::SessionDirectoryUpsert {
            session_id: identity.as_ref().map_or_else(
                || thread_id.clone(),
                |identity| identity.session_id.to_string(),
            ),
            workspace_id: &request.workspace_id,
            title: &provisional,
            mode: request.mode,
            workspace_mode: request.workspace_mode,
            workspace_path,
            role: crate::config::ROOT_AGENT_ROUTE_KEY,
        };
        let (mut delta, mut session, agent) = if let Some(identity) = identity {
            DirectoryDelta::register_session_with_identity(upsert, identity)?
        } else {
            DirectoryDelta::register_session(upsert)
        };
        session.delegation_mode = request
            .delegation_mode
            .unwrap_or(config.config.delegation.mode);
        session.delegation_preference = request
            .delegation_preference
            .unwrap_or(config.config.delegation.preference);
        if draft_start.is_some()
            && let Err(error) = self
                .store
                .prepare_root_session_manifest(&crate::ThreadId::new(&agent.thread_id)?, &session)
                .await
        {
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
        self.thread_factory
            .stage_initial_route(&thread.id, selector);
        if let Some(exporter) = &self.agent_facility.run_export {
            exporter.enroll_root(&thread.id);
        }
        // 目录事实内存先行；SQLite 失败进入持久化降级而不是命令失败
        // （design/18 §18.2）。
        if let Err(error) = self
            .agent_facility
            .product_events
            .commit_directory(delta)
            .await
        {
            if let Some(exporter) = &self.agent_facility.run_export {
                exporter.unenroll_or_abort_root(&thread.id, "start_thread_directory_failed");
            }
            self.thread_factory.clear_initial_route(&thread.id);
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
        if let Some(start) = &draft_start {
            let start = start.clone();
            tokio::task::spawn_blocking(move || start.advance(DraftStartState::Published))
                .await??;
        }
        let prompt = StudioSubmitPromptRequest {
            thread_id: thread.id.clone(),
            input: request.input,
            options: request.options,
        };
        let submission = match &draft_start {
            Some(start) => self.submit_native_draft_input(prompt, start).await,
            None => self.submit_prompt(prompt).await,
        };
        self.thread_factory.clear_initial_route(&thread.id);
        tracing::debug!(target: "thread_preparation", thread_id = %thread.id, stage = "first_input", elapsed_ms = submission_started.elapsed().as_millis() as u64, success = submission.is_ok(), total_elapsed_ms = started.elapsed().as_millis() as u64, "completed");
        let submission = match submission {
            Ok(submission) => submission,
            Err(error) if draft_start.is_some() => {
                let failure = crate::studio_error_from_anyhow_ref(&error);
                let start = draft_start.context("first input journal is missing")?;
                let journal = start.clone();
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
                    tokio::task::spawn_blocking(move || {
                        start.advance(DraftStartState::NativeNeedsInput {
                            thread: Box::new(thread),
                            error: failure,
                        })
                    })
                    .await??;
                }
                return Err(error);
            }
            Err(error) => {
                let _lifecycle_guard = self.lifecycle_lock.lock().await;
                if self.shutdown_committed() {
                    return Err(error);
                }
                // 已发布 Thread 的补偿归档后，会话自身 worktree 仍按 D6 保留现场等待显式清理。
                let error = match self
                    .preserve_session_worktree(
                        session_lease.take(),
                        Some("the first prompt of the new session was rejected"),
                    )
                    .await
                {
                    Ok(()) => error,
                    Err(retention) => error.context(format!(
                        "failed to preserve new session worktree: {retention:#}"
                    )),
                };
                if let Err(cleanup_error) = self.compensate_unstarted_thread(&thread.id).await {
                    return Err(error.context(format!(
                        "failed to compensate new Thread {}: {cleanup_error:#}",
                        thread.id
                    )));
                }
                return Err(error);
            }
        };
        if auto_title {
            self.title_tasks
                .spawn(self.clone(), thread.id.clone(), provisional, title_prompt)
                .await;
        }
        Ok(StudioStartNewThreadResponse { thread, submission })
    }

    pub(in crate::studio::runtime) async fn prepare_first_workspace(
        &self,
        project: &crate::studio::WorkspaceRecord,
        thread_id: &str,
        mode: crate::ThreadWorkspaceMode,
        report: &(
             impl Fn(super::super::ThreadPreparationStage, Option<&str>, Option<&str>) + Send + Sync
         ),
        draft: Option<&std::sync::Arc<DraftStart>>,
    ) -> Result<(
        String,
        Option<crate::studio::worktree::worktree_lease::WorktreeLease>,
    )> {
        use super::super::ThreadPreparationStage;
        if let Some(draft) = draft
            && let Err(error) = draft.check_cancelled()
        {
            let draft = draft.clone();
            if self.agent_facility.worktrees.get(thread_id).is_none() {
                tokio::task::spawn_blocking(move || draft.release_unprepared()).await??;
            }
            return Err(error);
        }
        report(
            ThreadPreparationStage::PreparingWorkspace,
            (mode == crate::ThreadWorkspaceMode::Local).then_some(project.path.as_str()),
            None,
        );
        let saved_path = if let Some(draft) = draft {
            let draft = draft.clone();
            tokio::task::spawn_blocking(move || draft.prepared_workspace()).await??
        } else {
            None
        };
        if mode == crate::ThreadWorkspaceMode::Local {
            return Ok((
                local_thread_workspace(project, thread_id, saved_path.as_deref(), draft).await?,
                None,
            ));
        }
        anyhow::ensure!(
            project.kind != crate::WorkspaceKind::Standalone,
            "standalone sessions only support local workspaces"
        );
        if draft.is_some() {
            if let Some(lease) = self.agent_facility.worktrees.get(thread_id) {
                crate::studio::worktree::workspace_preparation::validate_root_session_lease(
                    &lease, project, thread_id,
                )?;
                anyhow::ensure!(
                    self.agent_facility.worktrees.is_durable(&lease)
                        && saved_path.as_ref().is_none_or(|saved| saved == &lease.path),
                    "the frozen worktree binding is no longer available"
                );
                self.agent_facility.worktrees.mark_creating(thread_id);
                return Ok((lease.path.clone(), Some(lease)));
            }
            anyhow::ensure!(saved_path.is_none(), "the frozen worktree lease is missing");
        }
        self.agent_facility.worktrees.mark_creating(thread_id);
        match crate::studio::worktree::workspace_preparation::create_root_session_worktree(
            &self.store,
            &self.agent_facility.worktrees,
            &self.ssh_manager,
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
                if let Some(draft) = draft
                    && self.agent_facility.worktrees.get(thread_id).is_none()
                {
                    let draft = draft.clone();
                    if let Err(release) =
                        tokio::task::spawn_blocking(move || draft.release_unprepared()).await?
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
        let _lifecycle_guard = self.lifecycle_lock.lock().await;
        self.ensure_prompt_runtime_ready()?;
        let (mut session, agent) = self
            .agent_facility
            .product_events
            .directory_facts(&thread_id)
            .context("session is not registered in the directory")?;
        anyhow::ensure!(
            agent.parent_agent_id.is_none(),
            "only root Threads can be renamed"
        );
        if session.archived {
            bail!("archived Threads cannot be renamed");
        }
        let events = &self.agent_facility.product_events;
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
        let crate::StudioProductEventKind::ThreadDirectoryChanged(delta) = &committed.kind else {
            bail!("thread rename did not publish its directory result");
        };
        let row = delta
            .upserted
            .iter()
            .find(|row| row.thread_id == thread_id)
            .ok_or_else(|| anyhow::anyhow!("thread rename result is missing its identity"))?;
        Ok(RenameThreadCommandReply {
            thread: row.clone(),
            receipt: self.command_receipt(
                operation_id,
                changed,
                vec![self.thread_directory_stamp(&committed)?],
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
            guard = self.lifecycle_lock.lock() => guard,
        };
        if cancellation.is_cancelled() {
            return Ok(());
        }
        let Some((mut session, agent)) = self
            .agent_facility
            .product_events
            .directory_facts(thread_id)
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
        self.agent_facility
            .product_events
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
        let runtime = self.clone();
        self.run_thread_lifecycle_operation(async move {
            runtime.archive_thread_owned(operation_id, thread_id).await
        })
        .await
    }

    async fn archive_thread_owned(
        &self,
        operation_id: String,
        thread_id: String,
    ) -> Result<Option<ArchiveThreadCommandReply>> {
        let Some((thread, roots, thread_tree)) = self.load_thread_archive_scope(&thread_id).await?
        else {
            return Ok(None);
        };
        let session = self.session_for_roots(std::slice::from_ref(&thread_id))?;
        let scope = session.seal_archive_scope(std::slice::from_ref(&thread_id))?;
        let admitted = scope.preparation_identities(&thread.session.workspace_id);
        let mut pipeline = super::settlement::TreeSettlementPipeline::pin(
            self,
            scope.thread_ids().into_iter().chain(
                thread_tree
                    .iter()
                    .map(|thread| thread.agent.thread_id.clone()),
            ),
        );
        let next_root = next_project_root(&roots, &thread_id);
        let frozen = self
            .freeze_thread_archive(
                ArchiveScope::Thread(thread_id.clone()),
                &thread_tree,
                &admitted,
            )
            .await?;
        pipeline.extend_ids(frozen.thread_ids());
        scope.cancel_preparations();
        pipeline
            .cancel_titles(self, ThreadTitleCancellationCause::ThreadArchive)
            .await;
        // 归档先结束整棵树的活动工作（design/01 §1.4）：中断当前 Turn、丢弃未消费输入，
        // 再有界等待收束；无法结束时返回类型化失败并保留会话现场。
        self.end_thread_tree_work(pipeline.ids()).await?;
        pipeline
            .join_scope(&session, &scope, "archive preparations did not join")
            .await?;
        let (_, _, settled_tree) = self
            .load_thread_archive_scope(&thread_id)
            .await?
            .context("sealed archive root disappeared")?;
        pipeline.ensure_frozen(
            settled_tree
                .iter()
                .map(|thread| thread.agent.thread_id.as_str()),
            "archive member has no frozen preparation responsibility",
        )?;
        // A preparation may have durably published just before the registry seal. Preserve its
        // original physical binding before any deletion; unpublished failures were joined above.
        let mut archive = self
            .freeze_thread_archive(
                ArchiveScope::Thread(thread_id.clone()),
                &settled_tree,
                &admitted,
            )
            .await?;
        let removed_thread_ids = settled_tree
            .iter()
            .map(|thread| thread.agent.thread_id.clone())
            .collect::<Vec<_>>();
        // 关闭与保存不得探测或清理物理工作树；目录归档只在整棵树关闭成功后发布。
        // Saved/Cleaned already own the durable stop/save/retirement ACKs. Reopening a cold
        // writer on retry would recreate temp through directory projection after its cleanup ACK.
        self.finish_sealed_archive(&mut archive, &removed_thread_ids)
            .await?;
        let committed = self
            .agent_facility
            .product_events
            .commit_directory(DirectoryDelta::archive_sessions(vec![
                thread.session.session_id.clone(),
            ]))
            .await?;
        self.archive_published(&mut archive).await?;
        self.model_performance
            .remove_session(&thread.session.session_id)
            .await?;
        Ok(Some(ArchiveThreadCommandReply {
            result: StudioArchiveThreadResult {
                archived_root_id: thread.agent.thread_id,
                removed_thread_ids,
                next_root,
            },
            receipt: self.command_receipt(
                operation_id,
                true,
                vec![self.thread_directory_stamp(&committed)?],
                crate::CommandEffectPoint::Immediate,
                false,
            ),
        }))
    }

    /// Restores an archived root and its descendants without executing historical work.
    pub async fn restore_thread(&self, thread_id: String) -> Result<crate::SessionDirectoryRow> {
        let _guard = self.lifecycle_lock.lock().await;
        let root = self
            .agent_facility
            .product_events
            .directory_member(&thread_id)?
            .or(self.store.directory_member(&thread_id)?)
            .context("restore root is missing")?;
        anyhow::ensure!(
            root.parent_thread_id.is_none(),
            "only root Threads can be restored"
        );
        let projects = self.agent_facility.product_events.project_snapshot().await;
        anyhow::ensure!(
            projects
                .iter()
                .any(|project| project.id == root.session.workspace_id),
            "open the original Project before restoring its Threads"
        );
        if !root.session.archived {
            return Ok(root.row());
        }
        // 取消归档只改变目录可见性，不检查、重建或授权重建原工作区。
        // 归档是会话级事实：恢复只更新会话记录，成员可见性随会话派生。
        let mut restored_session = root.session.clone();
        let baseline = restored_session.clone();
        restored_session.archived = false;
        restored_session.updated_at = crate::studio::unix_seconds();
        self.agent_facility
            .product_events
            .commit_session_update(baseline, restored_session)
            .await?;
        self.model_performance.refresh_directory_visibility().await;
        let restored = self
            .agent_facility
            .product_events
            .directory_member(&thread_id)?
            .context("committed restored root is missing")?;
        Ok(restored.row())
    }

    async fn compensate_unstarted_thread(&self, thread_id: &str) -> Result<()> {
        let (record, _) = self
            .agent_facility
            .product_events
            .directory_facts(thread_id)
            .context("the new Thread is missing from the directory")?;
        if let Some(session) = self.session_of(thread_id) {
            session.close(thread_id).await?;
        }
        self.residency.remove(thread_id);
        self.agent_facility
            .product_events
            .commit_directory(DirectoryDelta::archive_sessions(vec![record.session_id]))
            .await?;
        self.title_tasks
            .cancel(
                thread_id,
                ThreadTitleCancellationCause::NewThreadCompensation,
            )
            .await;
        self.model_performance.remove_session(thread_id).await?;
        Ok(())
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
            .agent_facility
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
        use crate::studio::worktree::worktree_lease::WorktreeLeaseState;
        self.agent_facility.worktrees.clear_creating(thread_id);
        let Some(lease) = self.agent_facility.worktrees.get(thread_id) else {
            return;
        };
        if lease.state != WorktreeLeaseState::Preserved {
            return;
        }
        self.publish_worktree_recovery(reason, &lease).await;
    }

    /// 会话 worktree 的创建窗口结束：owner Thread 目录事实已提交（或失败路径已自行清除）。
    pub(in crate::studio::runtime) fn clear_creating_session_worktree(
        &self,
        lease: &Option<crate::studio::worktree::worktree_lease::WorktreeLease>,
    ) {
        if let Some(lease) = lease {
            self.agent_facility
                .worktrees
                .clear_creating(&lease.owner_thread_id);
        }
    }

    pub(super) async fn retire_archived_thread_tree(&self, thread_ids: &[String]) -> Result<()> {
        for id in thread_ids {
            let member = self
                .store
                .directory_member(id)?
                .context("archive directory member is missing")?;
            if !member.is_native() {
                continue;
            }
            if self
                .session_of(id)
                .and_then(|session| session.observed_thread(id))
                .is_none()
            {
                if self
                    .store
                    .thread_preparation(id)
                    .await?
                    .is_some_and(|record| !record.published)
                {
                    continue;
                }
                let record = self.read_protocol_thread(id).await?;
                self.session_for_roots(std::slice::from_ref(id))?
                    .ensure_archive_storage_owner(&record)
                    .await?;
            }
        }
        self.close_project_agent_trees(thread_ids).await?;
        for thread_id in thread_ids {
            self.residency.remove(thread_id);
            let issues = self.recovery.retire_thread(thread_id);
            self.agent_facility
                .product_events
                .emit_recovery_state(issues);
        }
        Ok(())
    }

    pub(super) async fn load_thread_archive_scope(
        &self,
        root_thread_id: &str,
    ) -> Result<
        Option<(
            DirectoryMember,
            Vec<crate::SessionDirectoryRow>,
            Vec<DirectoryMember>,
        )>,
    > {
        let mut tree = self.store.read_directory_tree(root_thread_id).await?;
        for hot in self
            .agent_facility
            .product_events
            .members_for_root(root_thread_id)?
        {
            tree.retain(|candidate| candidate.agent.thread_id != hot.agent.thread_id);
            tree.push(hot);
        }
        let Some(root) = tree
            .iter()
            .find(|thread| thread.agent.thread_id == root_thread_id && thread.agent.is_root_agent())
            .cloned()
        else {
            return Ok(None);
        };
        let mut roots = self
            .active_project_roots(&root.session.workspace_id)
            .await?;
        sort_project_roots(&mut roots);
        Ok(Some((root, roots, tree)))
    }

    pub(super) async fn active_project_roots(
        &self,
        workspace_id: &str,
    ) -> Result<Vec<crate::SessionDirectoryRow>> {
        let mut roots = self
            .store
            .directory_members_for_project(workspace_id)?
            .into_iter()
            .filter(|member| member.agent.is_root_agent() && !member.session.archived)
            .map(|member| member.row())
            .collect::<Vec<_>>();
        // A newly created root may not yet be in SQLite. Archive selection must
        // use the same canonical hot facts as the tree itself.
        let hot = self
            .agent_facility
            .product_events
            .read_thread_directory()
            .await?;
        if let Some(directory) = hot.state.value() {
            for row in &directory.rows {
                if row.workspace_id == workspace_id && row.is_root_row() {
                    roots.retain(|entry| entry.thread_id != row.thread_id);
                    if !row.archived {
                        roots.push(row.clone());
                    }
                }
            }
        }
        Ok(roots)
    }

    /// 未驻留即不 busy：钉住集合恢复保证有 pending 工作的 Thread 会被恢复，
    /// LRU 只淘汰空闲且已耐久化的 actor（design/17 §17.5）。
    pub(in crate::studio::runtime) async fn thread_is_busy(&self, thread_id: &str) -> Result<bool> {
        if let Some(owner) = self.session_of(thread_id)
            && self
                .agent_facility
                .product_events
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
        let snapshot = thread.snapshot();
        Ok(snapshot
            .turns
            .iter()
            .any(|turn| turn.state == any_agent::thread::TurnState::Running)
            || snapshot
                .inputs
                .iter()
                .any(|input| input.state == any_agent::thread::input::InputState::Pending)
            || snapshot
                .tasks
                .values()
                .any(|task| task.status == any_agent::thread::task::TaskStatus::Running))
    }

    /// 结束会话树的活动工作并有界等待收束，供 `archive_thread` 在 `lifecycle_lock` 下调用。
    ///
    /// 只复用既有能力：`AgentHost::interrupt_turn(None)` 停止当前正在执行的那个 Turn
    /// （不指定预期身份），`AgentHost::discard_input(id)` 逐条丢弃尚未消费的输入。
    /// 此处只收束可见工作，不是准备资源、工具生产者或 writer 的最终 ACK；后续仍必须
    /// drain_archive_preparations 与 close_tree 成功，才能清理 temp。
    ///
    /// 归档先封闭本树准入，再通过各成员的操作许可结算已经越过准入点的输入，
    /// 确保停止命令排在这些输入之后。
    pub(super) async fn end_thread_tree_work(&self, thread_ids: &[String]) -> Result<()> {
        let deadline = tokio::time::Instant::now() + ARCHIVE_TREE_SETTLE_TIMEOUT;
        for thread_id in thread_ids {
            let Some(session) = self.session_of(thread_id) else {
                continue;
            };
            let _operation = tokio::time::timeout_at(deadline, session.agent_operation(thread_id))
                .await
                .context("Thread inputs did not settle before archive")?;
            let Some(thread) = session.observed_thread(thread_id) else {
                // Cold history has no active work and must not be activated for archiving.
                continue;
            };
            match thread.interrupt_turn(None).await {
                // owner 已关闭表示它不再运行新工作，按非 busy 处理而非失败。
                Ok(_) | Err(any_agent::thread::ThreadError::Closed) => {}
                Err(error) => return Err(anyhow::Error::new(error)),
            }
        }
        loop {
            let mut still_busy = None;
            for thread_id in thread_ids {
                if self
                    .session_of(thread_id)
                    .and_then(|session| session.observed_thread(thread_id))
                    .is_none()
                {
                    continue;
                }
                self.discard_pending_inputs(thread_id).await?;
                if still_busy.is_none() && self.thread_is_busy(thread_id).await? {
                    still_busy = Some(thread_id.clone());
                }
            }
            let Some(thread_id) = still_busy else {
                return Ok(());
            };
            if tokio::time::Instant::now() >= deadline {
                return Err(anyhow::Error::new(
                    crate::StudioError::new(
                        crate::StudioErrorCode::Busy,
                        "The session could not be ended before archiving",
                        true,
                    )
                    .with_details(serde_json::json!({ "threadId": thread_id })),
                ));
            }
            tokio::time::sleep(ARCHIVE_TREE_SETTLE_POLL_INTERVAL).await;
        }
    }

    /// 丢弃该 Thread 当前 canonical 快照里仍未消费的输入，不改写已消费/已丢弃的记录。
    async fn discard_pending_inputs(&self, thread_id: &str) -> Result<()> {
        let Some(thread) = self
            .session_of(thread_id)
            .and_then(|session| session.observed_thread(thread_id))
        else {
            return Ok(());
        };
        let snapshot = thread.snapshot();
        let pending = snapshot
            .inputs
            .iter()
            .filter(|record| record.state == any_agent::thread::input::InputState::Pending)
            .map(|record| record.input.id.clone())
            .collect::<Vec<_>>();
        for input_id in pending {
            match thread.discard_input(input_id).await {
                // 已消费：保持原样；正在被驱动：交由中断收束后的下一轮重试。
                Ok(_)
                | Err(any_agent::thread::ThreadError::InputConsumed)
                | Err(any_agent::thread::ThreadError::InputInUse)
                | Err(any_agent::thread::ThreadError::Closed) => {}
                Err(error) => return Err(anyhow::Error::new(error)),
            }
        }
        Ok(())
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
