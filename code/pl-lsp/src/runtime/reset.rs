//! Explicit retry invalidates only selected members and schedules background work.
use super::{LspResult, LspRuntimeError, LspRuntimeRegistry, LspScope};
use std::{path::Path, sync::Arc};
impl LspRuntimeRegistry {
    pub async fn reset_lsp(&self, scope: LspScope) -> LspResult<()> {
        if self.is_global && scope == LspScope::All {
            for partition in self.partition_views() {
                if !partition.execution_closed() {
                    partition.reset_partition(&scope).await?;
                }
            }
            return Ok(());
        }
        self.reset_partition(&scope).await
    }

    /// Reset this exact directory only, and never a directory in use by a
    /// different product owner. No lease or executor is created for an idle root.
    pub async fn reset_owned_workspace(
        &self,
        root: &Path,
        owner: &str,
        server_id: Option<String>,
    ) -> LspResult<()> {
        if self.execution_closed() {
            return Err(LspRuntimeError::Unavailable(
                "LSP executor is closed".into(),
            ));
        }
        let Some(lease) = self.directory_lease(root) else {
            return Ok(());
        };
        let _gate = lease.lock_admission().await;
        if !self
            .directory_lease(root)
            .is_some_and(|current| Arc::ptr_eq(&current, &lease))
        {
            return Err(LspRuntimeError::Unavailable(
                "LSP workspace binding changed".into(),
            ));
        }
        lease.check_mutation_owner(owner)?;
        let workspace_root = root.to_owned();
        let scope = match server_id {
            Some(server_id) => LspScope::Server {
                workspace_root,
                server_id,
            },
            None => LspScope::Workspace { workspace_root },
        };
        self.reset_partition(&scope).await
    }

    async fn reset_partition(&self, scope: &LspScope) -> LspResult<()> {
        let roots = {
            let mut state = self.state.lock().await;
            if state.closed || self.execution_closed() {
                return Err(LspRuntimeError::Unavailable(
                    "LSP runtime is stopped".into(),
                ));
            }
            let mut roots = Vec::new();
            for (root, workspace) in &mut state.workspaces {
                let selected = match scope {
                    LspScope::All => true,
                    LspScope::Workspace { workspace_root }
                    | LspScope::Server { workspace_root, .. } => workspace_root == root,
                };
                if !selected || !workspace.configured {
                    continue;
                }
                for (id, server) in &mut workspace.servers {
                    if matches!(scope, LspScope::Server { server_id, .. } if server_id != id) {
                        continue;
                    }
                    server.cancel.cancel();
                    if let Some(client) = &server.client {
                        client.cancel();
                    }
                }
                roots.push(root.clone());
            }
            roots
        };
        for root in roots {
            self.refresh_workspace_configuration(root).await;
        }
        Ok(())
    }
}
