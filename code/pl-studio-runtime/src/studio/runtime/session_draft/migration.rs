//! Startup-only migration of the legacy active first-input pointer.

use super::*;
use crate::studio::store::thread_archive::ArchiveScope;
use pl_studio_storage::thread_delete::DeletePhase;
use sha2::{Digest, Sha256};

impl StudioRuntime {
    pub(in crate::studio::runtime) async fn migrate_legacy_draft_scope(&self) -> Result<()> {
        let paths = self.store.product().paths().clone();
        let Some(request) = tokio::task::spawn_blocking({
            let paths = paths.clone();
            move || -> Result<_> {
                let Some(scope) = read_draft_scope(&paths)? else {
                    return Ok(None);
                };
                if scope.discarding || scope.reopening {
                    return Ok(None);
                }
                let Some(request) = scope.start else {
                    return Ok(None);
                };
                ensure!(
                    request.thread_id == scope.thread_id,
                    "draft scope identity differs"
                );
                let start = DraftStart::bind(paths.clone(), request.clone())?;
                match start.directory_presence()? {
                    (false, true) if start.is_settled()? => {
                        retire_scope_if_matches(&paths, &request)?;
                        Ok(None)
                    }
                    (false, false) => Ok(Some(request)),
                    (true, true) => Err(StudioError::new(
                        StudioErrorCode::Conflict,
                        "Both first input directories exist",
                        false,
                    )
                    .into()),
                    _ => Ok(None),
                }
            }
        })
        .await??
        else {
            return Ok(());
        };
        let root = request.thread_id.as_str();
        let deletion = self.store.product().thread_delete(root).await?;
        if deletion.as_ref().is_some_and(|operation| {
            matches!(
                operation.phase,
                DeletePhase::DataDeleted | DeletePhase::Published
            )
        }) {
            return tokio::task::spawn_blocking(move || retire_scope_if_matches(&paths, &request))
                .await?;
        }
        ensure!(
            deletion.is_none()
                && self.store.directory_member(root)?.is_none()
                && self.store.thread_preparation(root).await?.is_none()
                && self.store.workspace_identity(root).await?.is_none()
                && self.store.host_execution_allocation(root).await?.is_none()
                && self
                    .store
                    .thread_archive(&ArchiveScope::Thread(root.to_owned()))
                    .await?
                    .is_none()
                && self.workspaces.worktrees.get(root).is_none(),
            StudioError::new(
                StudioErrorCode::Conflict,
                "The missing draft still has stored session or workspace obligations",
                false
            ),
        );
        tokio::task::spawn_blocking(move || {
            let scope_path = paths.draft_scope_file()?;
            let bytes = std::fs::read(&scope_path)?;
            let backup = scope_path.parent().context("draft scope has no directory")?
                .join("quarantine")
                .join(format!("{}.json", hex::encode(Sha256::digest(&bytes))));
            validate_path(&paths, &backup)?;
            std::fs::create_dir_all(backup.parent().context("quarantine has no directory")?)?;
            pl_tool::workspace::write_file_atomically_in_existing_directory(&backup, &bytes)?;
            retire_scope_if_matches(&paths, &request)?;
            tracing::warn!(thread_id = %request.thread_id, workspace_id = %request.workspace_id,
                operation_id = %request.operation_id, source_present = false, target_present = false,
                backup = %backup.display(), "Quarantined a legacy first input scope with both directories missing");
            Ok(())
        }).await?
    }
}
