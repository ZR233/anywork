use super::*;
use crate::execution_domain::{DomainAdmission, ExecutionDomainError};
use crate::workspace::FileNotification;

#[derive(Debug, thiserror::Error)]
pub(crate) enum WorkspacePatchError {
    #[error(transparent)]
    Target(#[from] ExecutionDomainError),
    #[error(transparent)]
    Patch(#[from] pl_patch::PatchFailure),
}

impl ExecutorWorkspaceFileBackend {
    pub(crate) async fn execute_patch(
        &self,
        cwd: String,
        patch: &str,
        cancel: &tokio_util::sync::CancellationToken,
        admission: Option<&DomainAdmission>,
        guard: Option<crate::workspace::WorkspaceWriteGuard>,
    ) -> std::result::Result<pl_patch::PatchReport, WorkspacePatchError> {
        let failed = |error: String| pl_patch::PatchFailure {
            diagnostic: error,
            applied_changes: Vec::new(),
            changes_may_be_incomplete: false,
        };
        if let Some(workspace) = &self.workspace {
            workspace
                .ensure_workspace_writable()
                .map_err(|error| failed(error.to_string()))?;
        }
        let paths = pl_patch::affected_paths(patch).map_err(|error| failed(error.to_string()))?;
        if let Some(admission) = admission {
            admission.check()?;
        }
        // Validate every role, including both move endpoints, before the single submission.
        let preflight = async {
            use crate::workspace::PathAccess;
            let cwd = self
                .resolve_target(
                    self.path_request(cwd, None)
                        .map_err(|error| failed(error.to_string()))?,
                    true,
                    PathAccess::External,
                )
                .await
                .map_err(|error| failed(error.to_string()))?;
            let fs = self.executor.fs();
            let cwd = fs
                .canonicalize(&cwd)
                .await
                .map_err(|error| failed(error.to_string()))?;
            if !fs
                .metadata(&cwd)
                .await
                .map_err(|error| failed(error.to_string()))?
                .is_some_and(|metadata| metadata.is_dir)
            {
                return Err(failed("patch working directory is not a directory".into()));
            }
            for path in paths {
                let target = self
                    .executor
                    .join_path(&cwd, &path.path)
                    .map_err(|error| failed(error.to_string()))?;
                let target = self
                    .resolve_target(target, true, PathAccess::External)
                    .await
                    .map_err(|error| failed(error.to_string()))?;
                self.check_write_scope(&target, true)
                    .await
                    .map_err(|error| failed(error.to_string()))?;
            }
            Ok(cwd)
        };
        let cwd = tokio::select! {
            biased;
            _ = cancel.cancelled() => return Err(failed("patch cancelled before submission".into()).into()),
            cwd = preflight => cwd,
        };
        if cancel.is_cancelled() {
            return Err(failed("patch cancelled before submission".into()).into());
        }
        if let Some(admission) = admission {
            admission.check()?;
        }
        let cwd = cwd?;
        let mut result = match self.executor.fs().apply_patch(&cwd, patch).await {
            Ok(report) => Ok(report),
            Err(pl_remote_helper::PatchExecutionError::Patch(failure)) => Err(failure),
            Err(pl_remote_helper::PatchExecutionError::Execution(error)) => {
                Err(pl_patch::PatchFailure {
                    diagnostic: error.to_string(),
                    applied_changes: Vec::new(),
                    changes_may_be_incomplete: true,
                })
            }
        };
        let changes = match &mut result {
            Ok(report) => &mut report.changes,
            Err(failure) => &mut failure.applied_changes,
        };
        // Notifications are recorded in write order while the caller's write lease is
        // still held; the possibly blocking document sync runs after that lease is
        // released, without letting a later mutation overtake an earlier one.
        let mut notifications = Vec::new();
        for change in changes {
            use pl_patch::PatchChange;
            let (changed, deleted) = match change {
                PatchChange::Add { path } | PatchChange::Update { path } => (Some(path), None),
                PatchChange::Delete { path } => (None, Some(path)),
                PatchChange::Move { source, target } => (Some(target), Some(source)),
            };
            for (path, removed) in changed
                .into_iter()
                .map(|path| (path, false))
                .chain(deleted.into_iter().map(|path| (path, true)))
            {
                let Ok(target) = self.executor.join_path(&cwd, &*path) else {
                    continue;
                };
                // The helper reports actual changes. Re-resolve deleted entries through their
                // surviving ancestor and never send a lexical `..` path to a subscription.
                if let Ok(canonical) = self
                    .resolve_target(target.clone(), true, crate::workspace::PathAccess::External)
                    .await
                    && !self.has_parent_component(canonical.as_str())
                {
                    notifications.push(FileNotification {
                        executor: self.executor.clone(),
                        path: canonical.clone(),
                        deleted: removed,
                    });
                    *path = self.display_path(&canonical);
                } else {
                    *path = self.display_path(&target);
                }
            }
        }
        if let Some(workspace) = &self.workspace {
            workspace.notify_patch(notifications, guard).await;
        }
        result.map_err(Into::into)
    }
}
