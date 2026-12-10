//! Stable path derivation shared by the host layout and Storage operations.
use std::path::{Path, PathBuf};

use anyhow::{Result, ensure};
use sha2::{Digest, Sha256};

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
pub fn storage_key(id: &str, kind: &str) -> Result<String> {
    ensure!(!id.is_empty(), "{kind} identity must not be empty");
    Ok(hex::encode(Sha256::digest(id.as_bytes())))
}
