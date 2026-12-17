//! Thread 生命周期命令：创建、改名、归档与失败补偿。

use anyhow::{Context, Result};

use crate::studio::records::ThreadRecord;
use pl_studio_storage::studio_store::directory::DirectoryDelta;

use super::super::session_draft::local_thread_workspace;
use super::super::thread_title::{ThreadTitleCancellationCause, manual_title};
use super::super::{ARCHIVE_TREE_SETTLE_TIMEOUT, StudioRuntime};
use super::super::{ArchiveThreadCommandReply, RenameThreadCommandReply};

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
        self.session_commands
            .create_root(
                thread_id.into(),
                workspace_id,
                title,
                self.lifecycle.run_export.as_deref(),
            )
            .await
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
        self.sessions()
            .rename_thread(
                operation_id,
                &thread_id,
                title,
                self.title_tasks
                    .cancel(&thread_id, ThreadTitleCancellationCause::ManualRename),
            )
            .await
    }

    pub async fn archive_thread(
        &self,
        operation_id: String,
        thread_id: String,
    ) -> Result<Option<ArchiveThreadCommandReply>> {
        Self::validate_operation_id(&operation_id)?;
        let sessions = self.session_commands.domain.clone();
        let host = self.archive_host();
        self.session_commands
            .run_thread_lifecycle_operation(async move {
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
        // The workspace exists again before the Thread becomes visible; a session whose
        // repository is unreachable still restores so its history stays readable.
        self.rebuild_archived_session_worktree(&thread_id).await?;
        self.sessions().restore_thread(&thread_id).await
    }
}

impl super::super::SessionCommandOwner {
    async fn create_root(
        &self,
        thread_id: String,
        workspace_id: &str,
        title: &str,
        run_export: Option<&dyn pl_studio_protocol::run_capture::RunCapture>,
    ) -> Result<ThreadRecord> {
        let lifecycle = self.domain.thread_lifecycle_admission().await?;

        let reads = self.reads.canonical();
        reads.require_member_execution(&thread_id, workspace_id)?;
        if let Some(existing) = reads.find_directory_thread(&thread_id)? {
            anyhow::ensure!(
                existing.workspace_id == workspace_id,
                "bot Thread identity is bound to another project"
            );
            anyhow::ensure!(
                existing.visibility == crate::studio::ThreadVisibility::Active,
                "archived Thread cannot accept bot traffic"
            );
            let protocol = crate::Thread::from(existing.clone());
            reads.require_member_read(&protocol.id, &protocol.workspace_id)?;
            drop(lifecycle);
            Box::pin(
                self.thread_factory
                    .verify_and_report_execution_workspace(&protocol, None),
            )
            .await?;
            anyhow::ensure!(!self.domain.shutdown_committed(), "Studio is shutting down");
            reads.require_member_execution(&protocol.id, &protocol.workspace_id)?;
            return Ok(existing);
        }
        self.ensure_project_thread_admission_open(workspace_id)?;
        let project = self
            .directory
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
            pl_studio_storage::studio_store::directory::SessionDirectoryUpsert {
                session_id: thread_id,
                workspace_id,
                title,
                mode: crate::mode::ThreadModeId::auto(),
                workspace_mode: crate::ThreadWorkspaceMode::Local,
                workspace_path,
                role: crate::config::ROOT_AGENT_ROUTE_KEY,
            },
        );
        let delegation = self.reads.config.read()?.config.delegation;
        let mut session = session;
        session.delegation_mode = delegation.mode;
        session.delegation_preference = delegation.preference;
        delta.session_upserts = vec![session.clone()];
        let enrolled_root_id = agent.thread_id.clone();
        if let Some(exporter) = run_export {
            exporter.enroll_root(&enrolled_root_id);
        }
        if let Err(error) = self.directory.commit_directory(delta).await {
            if let Some(exporter) = run_export {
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
        if let Err(error) = self.domain.ensure_thread_owner(&thread.id).await {
            if let Some(exporter) = run_export {
                exporter
                    .unenroll_or_abort_root(&enrolled_root_id, "create_thread_activation_failed");
            }
            return Err(error);
        }
        Ok(thread)
    }
}
