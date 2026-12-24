//! Original permanent-delete resource adapters and supervised Runtime entry.
use anyhow::{Context, Result, ensure};
use futures::future::BoxFuture;
use pl_tool::workspace::{SessionTempBackend, path_safety};
use std::{path::Path, sync::Mutex};
use tracing::Instrument;

use super::{
    super::{ARCHIVE_TREE_SETTLE_TIMEOUT, DeleteThreadCommandReply, StudioRuntime},
    archive_host::ArchivePhysical,
};
use crate::{session::SessionRuntime, session::ThreadAssemblyError};
#[cfg(test)]
use pl_studio_session::session_service::{PrivateDeletionError, deletion_step};
use pl_studio_session::{
    DeletionCloseReason,
    archive::journal::ThreadArchiveOperation,
    session_service::{
        ArchiveCommandHost, DeleteGeneration, DeleteHost, DeleteStage, deletion_close_reason,
        deletion_reason,
    },
};
use pl_studio_storage::{
    thread_preparation::{PreparationIdentity, ThreadPreparationRecord},
    workspace_identity::{WorkspaceEndpoint, WorkspaceIdentity},
};

impl StudioRuntime {
    pub async fn delete_thread(
        &self,
        operation_id: String,
        thread_id: String,
    ) -> Result<Option<DeleteThreadCommandReply>> {
        Self::validate_operation_id(&operation_id)?;
        let sessions = self.session_commands.domain.clone();
        let statistics = self.statistics.clone();
        let host = DeletePhysical {
            archive: self.archive_host(),
            observations: self.thread_observations.clone(),
            config: self.config_runtime.clone(),
            remote_hosts: Mutex::new(Vec::new()),
        };
        let span =
            tracing::info_span!("permanent_delete", deletion_id = %operation_id, root = %thread_id);
        self.session_commands.run_thread_lifecycle_operation(async move {
            let started = std::time::Instant::now();
            match sessions.delete_thread(operation_id, thread_id.clone(), &host.archive.domain(),
                &host, &statistics, ARCHIVE_TREE_SETTLE_TIMEOUT).await {
                Ok(reply) => {
                    tracing::info!(%thread_id, outcome = "completed", elapsed_ms = started.elapsed().as_millis() as u64, "会话永久删除完成");
                    Ok(reply)
                }
                Err(error) => {
                    let stage = error.downcast_ref::<DeleteStage>().map_or("准备删除", |stage| stage.0);
                    let public = deletion_error(&error, stage, &thread_id);
                    tracing::error!(%thread_id, %stage, correlation_id = %public.correlation_id,
                        error_code = public.code.label(), elapsed_ms = started.elapsed().as_millis() as u64,
                        reason = deletion_reason(&error), outcome = "incomplete", "会话永久删除失败");
                    Err(error.context(public))
                }
            }
        }.instrument(span))
        .await
    }
}

/// An invocation owns at most its matching cached SSH handles, not the Runtime or session table.
struct DeletePhysical {
    archive: ArchivePhysical,
    observations: crate::session::native_delivery::ThreadObservations,
    config: crate::config::ConfigRuntime,
    remote_hosts: Mutex<Vec<(WorkspaceIdentity, pl_tool::remote::SshWorkspaceBinding)>>,
}

impl DeleteGeneration for SessionRuntime {
    fn prepare_deletion(&self, ids: &[String]) {
        SessionRuntime::prepare_deletion(self, ids);
    }

    fn close_tree_for_deletion<'a>(
        &'a self,
        root: &'a str,
        ids: &'a [PreparationIdentity],
    ) -> BoxFuture<'a, Result<(), ThreadAssemblyError>> {
        Box::pin(SessionRuntime::close_tree_for_deletion(self, root, ids))
    }
}

impl DeleteHost for DeletePhysical {
    fn cancel_title<'a>(&'a self, id: &'a str) -> BoxFuture<'a, ()> {
        self.archive.cancel_archive_title(id)
    }

    fn retire_private_preparation<'a>(
        &'a self,
        record: &'a ThreadPreparationRecord,
    ) -> BoxFuture<'a, Result<()>> {
        Box::pin(async move {
            Ok(self
                .archive
                .bindings
                .factory
                .retire_deleted_preparation(record)
                .await?)
        })
    }

    fn close_projection_readers<'a>(&'a self, id: &'a str) -> BoxFuture<'a, Result<()>> {
        Box::pin(async move {
            self.observations.close_and_prune_readers(id).await?;
            self.archive.bindings.factory.forget_deleted_mcp(id);
            Ok(())
        })
    }

    fn clean_worktree<'a>(
        &'a self,
        archive: &'a mut ThreadArchiveOperation,
        index: usize,
    ) -> BoxFuture<'a, Result<()>> {
        Box::pin(self.archive.clean_archive_worktree(archive, index, true))
    }

    fn delete_thread_settings(&self, ids: &[String]) -> Result<()> {
        let current = self.config.read()?;
        self.config.update(current.revision, |desired| {
            let mut next = desired.clone();
            next.ui.pinned_thread_ids.retain(|id| !ids.contains(id));
            Ok(next)
        })?;
        Ok(())
    }

    fn execution_files<'a>(
        &'a self,
        identity: &'a WorkspaceIdentity,
    ) -> BoxFuture<'a, Result<Option<SessionTempBackend>>> {
        Box::pin(async move {
            match &identity.endpoint {
                WorkspaceEndpoint::Local => Ok(Some(
                    SessionTempBackend::local(Path::new(&identity.root)).await?,
                )),
                WorkspaceEndpoint::Ssh { .. } => {
                    let profile = self
                        .archive
                        .ssh_manager
                        .list_servers()
                        .await
                        .into_iter()
                        .find(|entry| {
                            WorkspaceEndpoint::from_profile(Some(&entry.profile))
                                == identity.endpoint
                        })
                        .context("delete frozen SSH endpoint is no longer configured")?
                        .profile;
                    let cached = self
                        .remote_hosts
                        .lock()
                        .unwrap()
                        .iter()
                        .find(|(original, _)| original == identity)
                        .map(|(_, host)| host.clone());
                    let opened = if let Some(host) = cached {
                        Ok(host)
                    } else {
                        self.archive
                            .ssh_manager
                            .open_workspace_binding(&profile.alias, identity.root.clone())
                            .await
                    };
                    let host = match opened {
                        Ok(host) => host,
                        Err(error) if error.is_not_found() => return Ok(None),
                        Err(error) => return Err(error.into()),
                    };
                    ensure!(
                        WorkspaceEndpoint::from_profile(Some(&host.profile)) == identity.endpoint
                            && host.files().canonical_path() == identity.root,
                        "delete SSH endpoint or canonical root changed"
                    );
                    let mut remote_hosts = self.remote_hosts.lock().unwrap();
                    if !remote_hosts
                        .iter()
                        .any(|(original, _)| original == identity)
                    {
                        remote_hosts.push((identity.clone(), host.clone()));
                    }
                    Ok(Some(SessionTempBackend::new(&host.files())))
                }
            }
        })
    }

    fn host_session_exists<'a>(&'a self, session: &'a Path) -> BoxFuture<'a, Result<bool>> {
        Box::pin(host_session_exists(session))
    }

    fn remove_host_directory<'a>(
        &'a self,
        anchor: &'a Path,
        path: &'a Path,
    ) -> BoxFuture<'a, Result<(), path_safety::PathSafetyError>> {
        Box::pin(pl_studio_storage::host_execution::remove_directory(
            anchor, path,
        ))
    }

    fn forget_deleted_resources(&self, id: &str) -> Result<()> {
        self.archive.bindings.worktrees.forget_deleted(id)?;
        self.archive.recovery.delete_thread(id);
        crate::studio::runtime::acp_business::saved_config::delete(
            self.archive.store.product().paths(),
            id,
        )?;
        Ok(())
    }
}

fn deletion_error(error: &anyhow::Error, stage: &str, thread_id: &str) -> crate::StudioError {
    use crate::{StudioError, StudioErrorCode};
    let reason = deletion_reason(error);
    let mut public = if let Some(public) = error.downcast_ref::<StudioError>() {
        public.clone()
    } else if matches!(
        deletion_close_reason(error),
        Some(
            DeletionCloseReason::LspReleaseUnconfirmed | DeletionCloseReason::McpReleaseUnconfirmed
        )
    ) {
        // Never expose the underlying command, path or service output in deletion
        // diagnostics, even if a tool's original error wraps an I/O error.
        StudioError::new(
            StudioErrorCode::Unavailable,
            "原会话工具资源尚未确认释放，删除范围已保留",
            true,
        )
    } else if let Some(source) = error
        .chain()
        .find_map(|source| source.downcast_ref::<pl_tool::remote::SshError>())
    {
        crate::error_mapping::studio_error_from_anyhow_ref(&anyhow::Error::new(source.clone()))
    } else if let Some(source) = error
        .chain()
        .find_map(|source| source.downcast_ref::<std::io::Error>())
    {
        StudioError::new(
            if source.kind() == std::io::ErrorKind::PermissionDenied {
                StudioErrorCode::PermissionDenied
            } else {
                StudioErrorCode::Storage
            },
            format!("文件系统操作失败：{source}"),
            true,
        )
    } else if error.chain().any(|source| {
        matches!(
            source.downcast_ref::<path_safety::PathSafetyError>(),
            Some(
                path_safety::PathSafetyError::OutsideRoot { .. }
                    | path_safety::PathSafetyError::LinkOrReparse { .. }
            )
        )
    }) {
        StudioError::new(
            StudioErrorCode::Conflict,
            "原绑定路径已越界或包含链接，现存目录已保留",
            false,
        )
    } else {
        crate::error_mapping::studio_error_from_anyhow_ref(error)
    };
    if public.code == StudioErrorCode::Internal {
        public.message = "操作未能完成，请查看关联编号对应的诊断记录".into();
    }
    public.message = format!("永久删除在「{stage}」阶段失败：{}", public.message);
    let mut details = match public.details.take().map(|value| *value) {
        Some(serde_json::Value::Object(fields)) => fields,
        Some(value) => serde_json::Map::from_iter([("causeDetails".into(), value)]),
        None => serde_json::Map::new(),
    };
    details.extend(serde_json::Map::from_iter([
        ("operation".into(), "deleteThread".into()),
        ("stage".into(), stage.into()),
        ("threadId".into(), thread_id.into()),
        ("deletionReason".into(), reason.into()),
    ]));
    public.with_details(serde_json::Value::Object(details))
}

async fn host_session_exists(session: &Path) -> Result<bool> {
    let anchor = session
        .ancestors()
        .last()
        .context("delete host path has no root")?;
    path_safety::validate_path_for_write_async(anchor, session).await?;
    match tokio::fs::symlink_metadata(session).await {
        Ok(metadata) => {
            ensure!(
                metadata.is_dir() && !path_safety::is_link_or_reparse(&metadata),
                "delete host session is not an original dedicated directory"
            );
            Ok(true)
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error.into()),
    }
}

#[cfg(test)]
mod error_tests {
    use super::*;

    #[tokio::test]
    async fn private_retirement_failure_keeps_stage_and_safe_reason() {
        for (cause, reason) in [
            (
                PrivateDeletionError::BindingChanged,
                "private_binding_changed",
            ),
            (
                PrivateDeletionError::ProducersNotStopped,
                "private_producers_not_stopped",
            ),
        ] {
            let error = deletion_step::<()>("fixture-private", "退役私有准备责任", async {
                Err(cause.into())
            })
            .await
            .unwrap_err();
            let stage = error.downcast_ref::<DeleteStage>().unwrap().0;
            let public = deletion_error(&error, stage, "fixture-root");
            assert_eq!(stage, "退役私有准备责任");
            assert_eq!(deletion_reason(&error), reason);
            assert_eq!(public.details.as_ref().unwrap()["stage"], stage);
            assert!(public.message.contains(stage));
            assert!(!public.message.contains("private deletion"));
        }
    }

    #[test]
    fn deletion_reports_nested_tool_owner_without_exposing_its_source() {
        let source = || Box::new(std::io::Error::other("/private/path and command arguments"));
        for (tool, reason) in [
            (
                ThreadAssemblyError::LspRelease { source: source() },
                "lsp_release_unconfirmed",
            ),
            (
                ThreadAssemblyError::McpRelease { source: source() },
                "mcp_release_unconfirmed",
            ),
        ] {
            let error = anyhow::Error::new(ThreadAssemblyError::SubtreeClose {
                id: "blocked-parent".into(),
                first: Box::new(ThreadAssemblyError::Descendant("failed-child".into())),
                others: vec![(
                    "failed-child".into(),
                    ThreadAssemblyError::ActivationFailed(std::sync::Arc::new(
                        ThreadAssemblyError::Cleanup {
                            id: "failed-child".into(),
                            setup: Box::new(ThreadAssemblyError::Closed),
                            cleanup: Box::new(tool),
                        },
                    )),
                )],
            })
            .context(DeleteStage("停止会话与释放存储"));
            assert_eq!(deletion_reason(&error), reason);
            let public = deletion_error(&error, "停止会话与释放存储", "fixture-root");
            assert_eq!(public.details.as_ref().unwrap()["deletionReason"], reason);
            assert_eq!(public.details.as_ref().unwrap()["threadId"], "fixture-root");
            assert_eq!(public.code, crate::StudioErrorCode::Unavailable);
            assert!(public.retryable);
            assert!(!public.correlation_id.is_empty());
            let serialized = serde_json::to_string(&public).unwrap();
            assert!(!serialized.contains("/private/path"));
            assert!(!serialized.contains("command arguments"));
        }
    }

    #[test]
    fn deletion_context_preserves_typed_permission_and_original_details() {
        use crate::{StudioError, StudioErrorCode};
        let original = StudioError::new(StudioErrorCode::PermissionDenied, "合成权限拒绝", false)
            .with_details(serde_json::json!({"reason": "syntheticPermission"}));
        let correlation = original.correlation_id.clone();
        let error = anyhow::Error::new(original).context(DeleteStage("删除执行端目录"));
        let public = deletion_error(&error, "删除执行端目录", "fixture-root");
        assert_eq!(public.code, StudioErrorCode::PermissionDenied);
        assert_eq!(public.correlation_id, correlation);
        assert!(!public.retryable);
        assert_eq!(
            public.details.as_ref().unwrap()["reason"],
            "syntheticPermission"
        );
        let remote = pl_tool::remote::SshError::AuthenticationFailed(
            pl_tool::remote::SshAuthFailure::new("fixture denied", vec![]),
        );
        let error = anyhow::Error::new(remote).context(DeleteStage("删除执行端目录"));
        let public = deletion_error(&error, "删除执行端目录", "fixture-root");
        assert_eq!(public.code, StudioErrorCode::PermissionDenied);
        assert_eq!(
            public.details.as_ref().unwrap()["sshErrorKind"],
            "authenticationFailed"
        );
    }
}
