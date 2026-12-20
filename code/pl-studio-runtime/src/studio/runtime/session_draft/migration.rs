//! Startup-only migration of the legacy active first-input pointer.

use super::*;
use crate::studio::store::thread_archive::ArchiveScope;
use pl_studio_session::session_draft::{DraftScope, read_draft, read_draft_scope_at, write_json};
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
                let legacy_path = paths.draft_scope_file()?;
                let Some(request) = scope.start.clone() else {
                    // One-time migration of a legacy global editable draft into its bound workspace slot.
                    // Unassigned drafts (`workspace_id == None`) stay in the unassigned slot.
                    if let Ok(draft) = read_draft(&paths, &scope.thread_id)
                        && let Some(workspace_id) = draft.content.workspace_id.as_deref()
                    {
                        let target_scope =
                            paths.draft_scope_file_for_workspace(Some(workspace_id))?;
                        if read_draft_scope_at(&paths, &target_scope)?.is_none() {
                            write_json(&paths, &target_scope, &Some(&scope))?;
                            write_json(&paths, &legacy_path, &Option::<DraftScope>::None)?;
                        }
                    }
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
                    _ => {
                        // Migrate an unsettled legacy first-input scope into its target workspace slot.
                        let target_scope =
                            paths.draft_scope_file_for_workspace(Some(&request.workspace_id))?;
                        if read_draft_scope_at(&paths, &target_scope)?.is_none() {
                            write_json(&paths, &target_scope, &Some(&scope))?;
                            write_json(&paths, &legacy_path, &Option::<DraftScope>::None)?;
                        }
                        Ok(None)
                    }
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
