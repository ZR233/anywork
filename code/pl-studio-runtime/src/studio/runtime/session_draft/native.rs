//! Publish a Native root and settle the first input against its durable receipt.
use super::super::thread_title::provisional_title;
use super::super::{
    StudioStartNewThreadRequest, StudioStartNewThreadResponse, StudioSubmitPromptRequest,
};
use super::{DraftStart, DraftStartState, FirstInputDriver};
use crate::studio::records::ThreadRecord;
use anyhow::{Context, Result};
use pl_studio_storage::studio_store::directory::DirectoryDelta;

impl FirstInputDriver {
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
        let _lifecycle_guard = self.commands.domain.thread_lifecycle_admission().await?;
        tracing::debug!(target: "thread_preparation", stage = "admission_lock", elapsed_ms = started.elapsed().as_millis() as u64, "completed");
        report(ThreadPreparationStage::CheckingProject, None, None);
        let ready_started = std::time::Instant::now();
        tracing::debug!(target: "thread_preparation", stage = "runtime_ready", "starting");
        self.commands.domain.require_prompt_runtime_ready()?;
        tracing::debug!(target: "thread_preparation", stage = "runtime_ready", elapsed_ms = ready_started.elapsed().as_millis() as u64, "completed");
        let config = self.commands.reads.config.read()?;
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
        self.commands
            .thread_factory
            .thread_modes()
            .snapshot()
            .mode(&request.mode)
            .ok_or_else(|| {
                crate::StudioError::invalid_argument("requested Thread Mode is unavailable")
            })?;

        // 校验走内存目录 owner：open_project 的落库是异步跟随的。
        let projects = self.commands.directory.project_snapshot().await;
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
        self.commands
            .ensure_project_thread_admission_open(&request.workspace_id)?;
        let project_started = std::time::Instant::now();
        tracing::debug!(target: "thread_preparation", stage = "project", "starting");
        self.commands
            .thread_factory
            .verify_project_workspace(&project)
            .await?;
        tracing::debug!(target: "thread_preparation", stage = "project", elapsed_ms = project_started.elapsed().as_millis() as u64, "completed");
        anyhow::ensure!(
            self.commands
                .thread_factory
                .thread_modes()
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
                request.worktree_base_ref.as_deref(),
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
        let upsert = pl_studio_storage::studio_store::directory::SessionDirectoryUpsert {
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
        if let Err(error) = root
            .prepare_manifest(self.commands.store.product(), &session)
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
        self.commands
            .thread_factory
            .stage_initial_route(&thread.id, selector);
        if let Some(exporter) = &self.run_export {
            exporter.enroll_root(&thread.id);
        }
        // Directory commit persists the session summary before publishing it in memory.
        if let Err(error) = self.commands.directory.commit_directory(delta).await {
            if let Some(exporter) = &self.run_export {
                exporter.unenroll_or_abort_root(&thread.id, "start_thread_directory_failed");
            }
            self.commands.thread_factory.clear_initial_route(&thread.id);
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
            .commands
            .domain
            .submit_native_draft_input(prompt, &draft_start)
            .await;
        self.commands.thread_factory.clear_initial_route(&thread.id);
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
                    self.commands.clone(),
                    response.thread.id.clone(),
                    provisional,
                    title_prompt,
                )
                .await;
        }
        Ok(response)
    }
}
