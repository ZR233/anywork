//! Thread 生命周期命令：创建、改名、归档与失败补偿。

use anyhow::{Context, Result, bail};

use crate::studio::records::ThreadRecord;
use crate::studio::store::directory::DirectoryDelta;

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

    pub(super) async fn retire_archived_thread_tree(&self, thread_ids: &[String]) -> Result<()> {
        self.session_commands
            .domain
            .retire_archived_thread_tree(thread_ids, &self.archive_host())
            .await
    }

    pub(in crate::studio::runtime) async fn thread_is_busy(&self, thread_id: &str) -> Result<bool> {
        self.session_commands.thread_is_busy(thread_id).await
    }
}

impl super::super::SessionCommandOwner {
    /// 未驻留即不 busy：钉住集合恢复保证有 pending 工作的 Thread 会被恢复，
    /// LRU 只淘汰空闲且已耐久化的 actor（design/17 §17.5）。
    pub(in crate::studio::runtime) async fn thread_is_busy(&self, thread_id: &str) -> Result<bool> {
        if let Some(owner) = self.session_of(thread_id)
            && self
                .directory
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
