//! 工作树分支、状态与迁移操作的桥接转换。

use crate::api::studio::types::*;

pub(crate) fn bridge_branch_listing(
    listing: pl_studio_runtime::RepositoryBranchListingDto,
) -> BridgeRepositoryBranchListingDto {
    BridgeRepositoryBranchListingDto {
        current_branch: listing.current_branch,
        head_commit: listing.head_commit,
        branches: listing
            .branches
            .into_iter()
            .map(|branch| BridgeBranchInfoDto {
                name: branch.name,
                commit: branch.commit,
                is_head: branch.is_head,
            })
            .collect(),
    }
}

pub(crate) fn bridge_thread_worktree_status(
    status: pl_studio_runtime::ThreadWorktreeStatusDto,
) -> BridgeThreadWorktreeStatusDto {
    use pl_studio_runtime::StudioWorktreeInspection;
    BridgeThreadWorktreeStatusDto {
        inspection: match status.inspection {
            StudioWorktreeInspection::Available => BridgeWorktreeInspection::Available,
            StudioWorktreeInspection::Missing => BridgeWorktreeInspection::Missing,
            StudioWorktreeInspection::IdentityMismatch => {
                BridgeWorktreeInspection::IdentityMismatch
            }
            StudioWorktreeInspection::Unavailable => BridgeWorktreeInspection::Unavailable,
        },
        path: status.path,
        repository_root: status.repository_root,
        base_ref: status.base_ref,
        base_commit: status.base_commit,
        head_commit: status.head_commit,
        branch_name: status.branch_name,
        dirty: status.dirty,
        changed_count: status.changed_count,
        has_snapshot: status.has_snapshot,
        migration_state: status.migration_state,
        state: status.state,
    }
}
