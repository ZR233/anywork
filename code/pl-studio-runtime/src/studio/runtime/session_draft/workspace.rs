//! Workspace reservation and failure settlement shared by both backends.
use super::{DraftStart, DraftStartState, FirstInputDriver, ThreadWorkspaceMode};
use crate::studio::worktree::worktree_lease::WorktreeLease;
use crate::studio::{ThreadPreparationStage, WorkspaceRecord};
use anyhow::{Context, Result};
use pl_studio_session::session_draft::FrozenRoot;
use std::sync::Arc;

impl FirstInputDriver {
    /// Freeze the exact draft revision before preparing its business workspace.
    /// Any returned worktree lease is durable; the backend's execution owner
    /// confirms activation separately. Promotion has its own progress boundary.
    pub(in crate::studio::runtime) async fn prepare_first_input_workspace(
        &self,
        draft: &Arc<DraftStart>,
        defaults: crate::DelegationSettings,
        project: &WorkspaceRecord,
        mode: ThreadWorkspaceMode,
        worktree_base_ref: Option<&str>,
        report: &(impl Fn(ThreadPreparationStage, Option<&str>, Option<&str>) + Send + Sync),
    ) -> Result<(FrozenRoot, String, Option<WorktreeLease>)> {
        let root = draft
            .update_preparation(move |start| start.begin(defaults))
            .await?;
        let started = std::time::Instant::now();
        let (path, lease) = self
            .prepare_first_workspace(
                project,
                root.identity.thread_id.as_str(),
                mode,
                worktree_base_ref,
                report,
                draft,
            )
            .await?;
        tracing::debug!(target: "thread_preparation", stage = "workspace", elapsed_ms = started.elapsed().as_millis() as u64, "completed");
        Ok((root, path, lease))
    }
    async fn prepare_first_workspace(
        &self,
        project: &crate::studio::WorkspaceRecord,
        thread_id: &str,
        mode: crate::ThreadWorkspaceMode,
        worktree_base_ref: Option<&str>,
        report: &(impl Fn(ThreadPreparationStage, Option<&str>, Option<&str>) + Send + Sync),
        draft: &std::sync::Arc<DraftStart>,
    ) -> Result<(
        String,
        Option<crate::studio::worktree::worktree_lease::WorktreeLease>,
    )> {
        report(
            ThreadPreparationStage::PreparingWorkspace,
            (mode == crate::ThreadWorkspaceMode::Local).then_some(project.path.as_str()),
            None,
        );
        if let Err(error) = draft.check_cancelled() {
            if self.workspace.worktrees.get(thread_id).is_none() {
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
        if let Some(lease) = self.workspace.worktrees.get(thread_id) {
            crate::studio::worktree::workspace_preparation::validate_root_session_lease(
                &lease, project, thread_id,
            )?;
            anyhow::ensure!(
                self.workspace.worktrees.is_durable(&lease)
                    && saved_path.as_ref().is_none_or(|saved| saved == &lease.path),
                "the frozen worktree binding is no longer available"
            );
            self.workspace.worktrees.mark_creating(thread_id);
            return Ok((lease.path.clone(), Some(lease)));
        }
        anyhow::ensure!(saved_path.is_none(), "the frozen worktree lease is missing");
        self.workspace.worktrees.mark_creating(thread_id);
        match crate::studio::worktree::workspace_preparation::create_root_session_worktree(
            &self.commands.store,
            &self.workspace.worktrees,
            &self.ssh_manager,
            project,
            thread_id,
            worktree_base_ref,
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
                if self.workspace.worktrees.get(thread_id).is_none() {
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

    /// 会话自身 worktree 从不随 Thread 生命周期删除：失败路径只把它收束为 `preserved`，
    /// 由 Recovery 显式清理（design/12 §12.5）。
    ///
    /// 收束成功后**立即**基于当前 durable lease 发布/刷新 Recovery 条目（含 preview），
    /// 不依赖下一次启动审计；保留写入失败返回调用方，与原创建错误一起保留。
    pub(super) async fn preserve_session_worktree(
        &self,
        lease: Option<crate::studio::worktree::worktree_lease::WorktreeLease>,
        reason: Option<&str>,
    ) -> Result<()> {
        let Some(lease) = lease else {
            return Ok(());
        };
        let retained = self
            .workspace
            .worktrees
            .preserve_failed_session_binding(&lease)
            .await?;
        self.workspace
            .recovery
            .publish_worktree_recovery(reason, &retained)
            .await;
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
        self.workspace
            .recovery
            .settle_session_worktree_failure(thread_id, reason)
            .await;
    }

    /// 会话 worktree 的创建窗口结束：owner Thread 目录事实已提交（或失败路径已自行清除）。
    pub(in crate::studio::runtime) fn clear_creating_session_worktree(
        &self,
        lease: &Option<crate::studio::worktree::worktree_lease::WorktreeLease>,
    ) {
        if let Some(lease) = lease {
            self.workspace
                .worktrees
                .clear_creating(&lease.owner_thread_id);
        }
    }
}

pub(in crate::studio::runtime) async fn local_thread_workspace(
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
