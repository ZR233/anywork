//! Model-facing guidance for locating source in the bound execution workspace.

use std::path::Path;

/// Describes the current source scope without probing or guessing repository layout.
pub(crate) fn instruction(current_root: &Path, project_root: &Path) -> String {
    format!(
        "\nRepository source evidence (workspace execution target):\n\
         Search source in the current bound workspace root: {}.\n\
         Project ownership root: {}; it does not replace the current workspace root.\n\
         Product-managed session directories and other worktree checkouts are not evidence for the current source. \
         If the current workspace itself is in a managed worktree pool, it remains in scope; exclude only other checkouts. \
         Follow explicit commit, comparison-range, or file targets in the task when given. \
         This is search guidance, not an access-control boundary.\n",
        current_root.display(),
        project_root.display(),
    )
}
