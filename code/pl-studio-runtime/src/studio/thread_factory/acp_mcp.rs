//! The ACP member's own Thread MCP owner: qualification, registration and `required` admission.
//!
//! The member owns exactly one connection table even when several ACP sessions share one account
//! process. Nothing here copies upstream configuration, credentials or commands to the external
//! agent: only the frozen tool catalog of this member's own runtime is installed.

use std::sync::Arc;

use anyhow::Result;
use pl_tool::mcp::McpRuntime;
use pl_tool::workspace::{WorkspaceBoundary, WorkspaceMutability};
use tokio_util::sync::CancellationToken;

use super::StudioThreadFactory;
use super::errors::resource_error;
use super::mcp::{OwnerMembership, ThreadMcpOwner};
use crate::McpScope;
use crate::studio::WorkspaceRecord;
use crate::studio::runtime::acp_business::AcpResources;
use crate::studio::runtime::acp_workspace_tools::WorkspaceTools;
use crate::thread_assembler::ThreadAssemblyError;

/// Product inputs of one physical ACP member's MCP generation.
pub(in crate::studio) struct AcpMcpRequest<'a> {
    pub thread_id: &'a str,
    pub project: &'a WorkspaceRecord,
    pub cancellation: &'a CancellationToken,
}

impl StudioThreadFactory {
    /// Registers this member's own MCP owner, then admits `required` servers.
    ///
    /// The slot is published before the first await so a cancelled or failed open still closes
    /// the worker and its stdio children. `optional` servers keep preparing in the background:
    /// only `required` admission can fail the open. Returns whether a generation was installed.
    pub(in crate::studio) async fn prepare_acp_thread_mcp(
        &self,
        resources: &AcpResources,
        tools: &Arc<WorkspaceTools>,
        request: AcpMcpRequest<'_>,
    ) -> Result<bool, ThreadAssemblyError> {
        // Eligibility is decided before `required` admission: a disabled capability, a
        // write-protected member or a workspace whose root is confined never spawns a configured
        // command, never installs a tool and never waits on a handshake, so an ineligible member
        // has no upstream side effect at all.
        //
        // `Confined` is rejected because it bounds this member's built-in workspace tools only.
        // Configured MCP servers start as host-context stdio children, and no process or network
        // sandbox enclosing them by that root is implemented or proven today; a bounded root on
        // the tool layer therefore cannot stand in for a safety decision about those children.
        // Worktree Threads under the Native backend keep their pre-existing eligibility; this gate
        // covers the ACP member decided here.
        let assignment = tools.workspace().workspace();
        if !tools.capabilities().mcp
            || assignment.mutability() == WorkspaceMutability::ReadOnly
            || assignment.boundary() == WorkspaceBoundary::Confined
        {
            return Ok(false);
        }
        let settings_revision = self
            .services
            .config_runtime
            .read()
            .map_err(|error| resource_error("read ACP member MCP settings revision", error))?
            .revision;
        let scope = match &request.project.ssh_alias {
            Some(ssh_alias) => McpScope::Ssh {
                ssh_alias: ssh_alias.clone(),
            },
            None => McpScope::Host,
        };
        // The member's own frozen physical executor. An SSH loss reports failure instead of
        // silently rebinding this scope to the host executor or another endpoint.
        let remote_binding = tools.remote().map(|remote| remote.execution.clone());
        let resolved = self
            .services
            .config_runtime
            .resolve_thread_mcp_snapshot(
                &scope,
                tools.workspace().root(),
                self.services.store.paths().home(),
                remote_binding.clone(),
            )
            .map_err(|error| resource_error("resolve ACP member MCP servers", error))?;
        let owner = ThreadMcpOwner::new(
            OwnerMembership::instance(
                request.thread_id.to_owned(),
                self.mcp_index.observation(request.thread_id),
            ),
            scope,
            tools.workspace().root().to_path_buf(),
            remote_binding.clone(),
            McpRuntime::new(self.services.mcp_connector.clone()).handle(),
            resolved.servers.clone(),
        );
        // Slot first: a cancellation between here and the handshake still leaves the member's
        // close path with the owner it must shut down.
        resources.attach_mcp_owner(self.clone(), &owner);
        self.publish_mcp_owner(&owner, resources.mcp_slot(), settings_revision);
        let changes = owner.catalog_changes();
        let lease = owner
            .prepare_required(
                resolved.servers,
                Some(resolved.authorization.clone()),
                remote_binding,
                &self.services.product_events,
                request.cancellation,
            )
            .await;
        let lease = match lease {
            Ok(lease) => lease,
            Err(setup) => {
                // A `required` server that could not be prepared blocks the open. The slot is
                // released only when the owner really closed: a failed close keeps the owner in
                // `resources.mcp_slot()`, so this member's close/retry path still owns the last
                // cleanup responsibility for its worker and stdio children.
                let cleanup = self.close_mcp_owner(&owner).await;
                return match cleanup {
                    Ok(()) => {
                        resources.mcp_slot().remove(&owner);
                        Err(setup)
                    }
                    Err(cleanup) => {
                        tracing::error!(
                            thread_id = request.thread_id,
                            %cleanup,
                            "ACP member MCP close failed after a required handshake failure; the \
                             slot keeps the cleanup responsibility"
                        );
                        Err(ThreadAssemblyError::Cleanup {
                            id: request.thread_id.into(),
                            setup: Box::new(setup),
                            cleanup: Box::new(resource_error(
                                "close failed ACP member MCP",
                                cleanup,
                            )),
                        })
                    }
                };
            }
        };
        self.ensure_mcp_authorization(&owner, &resolved.authorization)
            .map_err(|error| resource_error("check ACP member MCP authorization", error))?;
        tools.attach_mcp(self.clone(), owner, lease, changes);
        Ok(true)
    }
}
