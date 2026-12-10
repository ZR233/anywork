//! Stable path derivation shared by the host layout and Storage operations.
use std::path::{Path, PathBuf};

use anyhow::Result;

/// Local execution root for the independent host domain of an SSH Thread.
pub fn host_execution_workspace(
    home: &Path,
    workspace_id: &str,
    thread_id: &str,
) -> Result<PathBuf> {
    Ok(home
        .join("host-workspaces")
        .join(storage_key(workspace_id, "Workspace")?)
        .join(storage_key(thread_id, "Thread")?))
}

/// Stable on-disk key for a Project or Thread directory.
///
/// 稳定键的派生只有一处实现；存储域与配置域共用同一 helper，磁盘格式不变。
pub fn storage_key(id: &str, kind: &str) -> Result<String> {
    pl_studio_config::paths::storage_key(id, kind)
}
