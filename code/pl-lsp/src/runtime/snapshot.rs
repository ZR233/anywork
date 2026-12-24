//! Snapshot reads only clone already-published owner state; no I/O or lifecycle work.
use super::{LspRuntimeRegistry, LspServerSnapshot, workspace_key};
use crate::client::LspClientRuntimeStatus;
use pl_remote_helper::ExecutorId;
use std::{
    path::{Path, PathBuf},
    sync::Arc,
};

/// The observed directory as seen by its actual executor partition.
#[derive(Debug)]
pub struct LspWorkspaceSnapshot {
    pub executor_id: Option<ExecutorId>,
    pub workspace_root: PathBuf,
    pub owners: Vec<Arc<str>>,
    pub servers: Vec<LspServerSnapshot>,
}

impl LspRuntimeRegistry {
    pub async fn snapshots_for_workspace(&self, root: impl AsRef<Path>) -> Vec<LspServerSnapshot> {
        self.workspace_snapshot(workspace_key(root.as_ref()), false)
            .await
            .map_or_else(Vec::new, |workspace| workspace.servers)
    }

    async fn workspace_snapshot(
        &self,
        root: PathBuf,
        include_owners: bool,
    ) -> Option<LspWorkspaceSnapshot> {
        let mut owners;
        let (members, errors) = {
            let state = self.state.lock().await;
            let workspace = state.workspaces.get(&root)?;
            if !workspace.configured
                && let Some(probe) = &workspace.probe
            {
                return Some(LspWorkspaceSnapshot {
                    executor_id: self.executor_id(),
                    workspace_root: root,
                    owners: if include_owners && !self.execution_closed() {
                        probe.owner.iter().cloned().collect()
                    } else {
                        Vec::new()
                    },
                    servers: probe.servers.clone(),
                });
            }
            owners = if include_owners {
                self.directory_lease(&root)
                    .map_or_else(Vec::new, |lease| lease.active_owners())
            } else {
                Vec::new()
            };
            (
                workspace
                    .servers
                    .values()
                    .map(|server| {
                        (
                            server.snapshot(0),
                            server.client.clone(),
                            server.healthy().then(|| server.diagnostics.clone()),
                        )
                    })
                    .collect::<Vec<_>>(),
                workspace.errors.clone(),
            )
        };
        let mut snapshots = Vec::with_capacity(members.len() + errors.len());
        for (mut snapshot, client, diagnostics) in members {
            if let Some(diagnostics) = diagnostics {
                snapshot.diagnostic_count = diagnostics.lock().await.values().map(Vec::len).sum();
            }
            if let Some(client) = client {
                apply_client_status(&mut snapshot, client.runtime_status().await);
            }
            snapshots.push(snapshot);
        }
        snapshots.extend(errors);
        if self.execution_closed() {
            owners.clear();
        }
        Some(LspWorkspaceSnapshot {
            executor_id: self.executor_id(),
            workspace_root: root,
            owners,
            servers: snapshots,
        })
    }

    /// All directories with attribution captured beside their state. Does not
    /// acquire a user, load configuration, or open an execution connection.
    pub async fn workspace_snapshots(&self) -> Vec<LspWorkspaceSnapshot> {
        let mut snapshots = Vec::new();
        for partition in self.partition_views() {
            let roots: Vec<_> = partition
                .state
                .lock()
                .await
                .workspaces
                .keys()
                .cloned()
                .collect();
            for root in roots {
                if let Some(workspace) = partition.workspace_snapshot(root, true).await {
                    snapshots.push(workspace);
                }
            }
        }
        snapshots
    }

    pub async fn snapshots(&self) -> Vec<LspServerSnapshot> {
        self.workspace_snapshots()
            .await
            .into_iter()
            .flat_map(|workspace| workspace.servers)
            .collect()
    }
}
fn apply_client_status(snapshot: &mut LspServerSnapshot, status: LspClientRuntimeStatus) {
    snapshot.activity_kind = status.activity_kind;
    snapshot.activity_title = status.activity_title;
    snapshot.activity_message = status.activity_message;
    snapshot.activity_percentage = status.activity_percentage;
    if status.last_error.is_some() {
        snapshot.last_error = status.last_error;
        snapshot.last_error_at = status.last_error_at;
    }
}
