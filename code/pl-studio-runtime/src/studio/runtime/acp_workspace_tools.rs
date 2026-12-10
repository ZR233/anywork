//! ACP workspace resources and invocation policy for the common Program runtime.
use crate::studio::thread_factory::PreparedAcpWorkspace;
use crate::studio::thread_factory::StudioThreadFactory;
use crate::studio::thread_factory::mcp::ThreadMcpOwner;
use any_agent::{context::OpaquePayload, tool::opaque::ToolError};
use anyhow::Result;
use std::collections::BTreeMap;
use std::sync::Arc;
use tokio_util::sync::CancellationToken;

use crate::thread_assembler::host_workspace_tools::HostToolDomain as OperationDomain;

#[derive(Debug, thiserror::Error)]
#[error("tool permission denied: {0}")]
struct WorkspacePermissionDenied(&'static str);

pub(in crate::studio) struct WorkspaceTools {
    pub(super) binding: PreparedAcpWorkspace,
    pub(super) commands: crate::thread_assembler::host_workspace_tools::CommandProcesses,
    workspace_authorization: any_agent::tool::opaque::ToolAuthorization,
    capabilities: pl_tool::workspace::ToolCapabilityConfig,
    permission_mode: crate::approval::PermissionMode,
    pub(super) closed: CancellationToken,
    /// This member's own MCP generation; `None` when MCP is not eligible for the member.
    mcp: std::sync::Mutex<Option<AcpMcpCatalog>>,
    /// One authorization identity per `(tool, domain)` for this instance's whole lifetime.
    ///
    /// A reinstalled catalog must reuse the identity an in-flight Program already froze;
    /// otherwise a legitimate next workspace call is rejected as unauthorized.
    policies: std::sync::Mutex<
        BTreeMap<PolicyKey, any_agent::tool::execution_policy::ExecutionPolicyHandle>,
    >,
}

type PolicyKey = (String, OperationDomain);

struct AcpMcpCatalog {
    factory: StudioThreadFactory,
    owner: Arc<ThreadMcpOwner>,
    lease: pl_tool::mcp::McpTurnLease,
    changes: tokio::sync::watch::Receiver<u64>,
}

/// What the single catalog installer needs to reinstall this member's Program catalog.
#[derive(Clone)]
pub(super) struct AcpMcpCatalogSnapshot {
    pub(super) factory: StudioThreadFactory,
    pub(super) owner: Arc<ThreadMcpOwner>,
    pub(super) changes: tokio::sync::watch::Receiver<u64>,
}

impl std::fmt::Debug for WorkspaceTools {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WorkspaceTools").finish_non_exhaustive()
    }
}

impl WorkspaceTools {
    pub(super) fn ask_user_enabled(&self) -> bool {
        self.capabilities.ask_user
    }

    pub(in crate::studio) fn capabilities(&self) -> &pl_tool::workspace::ToolCapabilityConfig {
        &self.capabilities
    }

    pub(in crate::studio) fn workspace(&self) -> &pl_tool::workspace::ToolWorkspace {
        &self.binding.workspace
    }

    pub(in crate::studio) fn remote(&self) -> Option<&pl_tool::remote::SshWorkspaceBinding> {
        self.binding.remote.as_ref()
    }

    pub(super) fn new(
        binding: PreparedAcpWorkspace,
        config: &crate::config::StudioConfig,
    ) -> Arc<Self> {
        Arc::new(Self {
            binding,
            commands: Arc::new(pl_tool::command::CommandProcessManager::unbound()),
            workspace_authorization: any_agent::tool::opaque::ToolAuthorization::unique(),
            capabilities: config.runtime.tool_capabilities.clone(),
            permission_mode: config.runtime.permission_mode,
            closed: CancellationToken::new(),
            mcp: std::sync::Mutex::new(None),
            policies: std::sync::Mutex::new(BTreeMap::new()),
        })
    }

    /// Installs this member's qualified MCP generation into the catalog that will be authored.
    pub(in crate::studio) fn attach_mcp(
        &self,
        factory: StudioThreadFactory,
        owner: Arc<ThreadMcpOwner>,
        lease: pl_tool::mcp::McpTurnLease,
        changes: tokio::sync::watch::Receiver<u64>,
    ) {
        *self
            .mcp
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(AcpMcpCatalog {
            factory,
            owner,
            lease,
            changes,
        });
    }

    /// The installer inputs and the generation a catalog build must freeze, read as one fact.
    pub(super) fn mcp_catalog(
        &self,
    ) -> Option<(AcpMcpCatalogSnapshot, pl_tool::mcp::McpTurnLease)> {
        let mcp = self
            .mcp
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mcp = mcp.as_ref()?;
        Some((
            AcpMcpCatalogSnapshot {
                factory: mcp.factory.clone(),
                owner: mcp.owner.clone(),
                changes: mcp.changes.clone(),
            },
            mcp.lease.clone(),
        ))
    }

    /// Replaces the generation the next catalog build freezes, for this owner only.
    pub(super) fn install_mcp_lease(
        &self,
        owner: &Arc<ThreadMcpOwner>,
        lease: pl_tool::mcp::McpTurnLease,
    ) -> bool {
        let mut mcp = self
            .mcp
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(mcp) = mcp.as_mut() else {
            return false;
        };
        if !Arc::ptr_eq(&mcp.owner, owner) {
            return false;
        }
        mcp.lease = lease;
        true
    }

    pub(super) fn stop(&self) {
        self.closed.cancel();
        self.workspace_authorization.revoke();
    }

    pub(super) async fn close(&self) -> Result<()> {
        self.stop();
        if let Some(lsp) = &self.binding.lsp {
            lsp.lease.close().await?;
        }
        Ok(())
    }

    pub(super) async fn registrations(
        self: &Arc<Self>,
    ) -> Result<Vec<any_agent::tool::opaque::Registration>> {
        use crate::thread_assembler::{StudioCommandBinding, host_workspace_tools as family};
        use pl_tool::execution_domain::ThreadExecutionDomains;
        let workspace = &self.binding.workspace;
        let mut registrations = Vec::new();
        // Stable handles: a hot reinstall must not revoke grants an in-flight Program already
        // froze. Only a real tool/domain change creates a new identity.
        let policy = |name: &str, domain| self.policy(name, domain);
        let mut sink = crate::thread_assembler::WorkspaceRegistrationSink::new(&mut registrations)
            .with_policy(&policy);
        let execution = self.binding.execution.clone();
        let remote = self.binding.remote.as_ref();
        let lease = family::workspace_lease(
            workspace,
            &execution,
            crate::studio::worktree::worktree_lease::workspace_execution_key(
                &self.binding.identity,
            ),
            self.workspace_authorization.clone(),
            &self.capabilities,
            self.binding.environment.clone(),
            (&self.binding.store, self.binding.host_scratch.clone()),
        );
        let domains = ThreadExecutionDomains::single(
            workspace.clone(),
            lease,
            "Workspace",
            Some(if remote.is_some() { "ssh" } else { "local" }.into()),
        );
        let resources = family::workspace(
            &mut sink,
            StudioCommandBinding {
                execution,
                domains: Arc::new(domains),
            },
            &self.capabilities,
            self.commands.clone(),
            &self.binding.store,
        )?;
        if self.capabilities.workspace_files
            && let Some(transfer) = &self.binding.transfer
        {
            let mut transfer = transfer.clone();
            transfer.shutdown = self.closed.clone();
            family::transfer(&mut sink, transfer, self.workspace_authorization.clone())?;
        }
        if let Some((catalog, sources)) = &self.binding.skills {
            family::skills(&mut sink, self.capabilities.skills, sources.clone())?;
            family::local_skill_management(
                &mut sink,
                self.capabilities.skills,
                self.binding.remote.is_none(),
                catalog.clone(),
                workspace.clone(),
            )?;
        }
        if let Some(lsp) = &self.binding.lsp {
            family::lsp(
                &mut sink,
                self.capabilities.lsp,
                lsp.registry.clone(),
                lsp.paths.clone(),
                family::LspReadiness::IncludePending,
            )
            .await?;
        }
        if self.capabilities.workspace_files {
            let registration = crate::thread_assembler::show_files_tool(
                resources.files,
                workspace,
                Arc::new(crate::thread_assembler::media::MediaHost(
                    self.binding.store.clone(),
                )),
            )?;
            let access = policy(registration.tool_id(), OperationDomain::Workspace);
            registrations.push(
                registration.with_execution_policy(access).with_exposure(
                    any_agent::tool::opaque::ToolExposure::Program { parallel: false },
                ),
            );
        }
        if let Some((catalog, lease)) = self.mcp_catalog() {
            let media = Arc::new(crate::thread_assembler::media::MediaHost(
                self.binding.store.clone(),
            ));
            registrations.extend(crate::thread_assembler::mcp::thread_mcp_registrations(
                &lease, &media,
            )?);
            registrations.extend(
                catalog
                    .factory
                    .mcp_maintenance_registrations(&catalog.owner)?,
            );
        }
        registrations.push(resources.program);
        Ok(registrations)
    }

    /// Reuses one authorization identity per `(tool, domain)` for this instance's lifetime.
    ///
    /// The policy holds a weak owner handle, so the cache never forms a
    /// `WorkspaceTools → handles → WorkspacePolicy → WorkspaceTools` cycle.
    fn policy(
        self: &Arc<Self>,
        name: &str,
        domain: OperationDomain,
    ) -> any_agent::tool::execution_policy::ExecutionPolicyHandle {
        let key = (name.to_owned(), domain);
        let mut policies = self
            .policies
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        policies
            .entry(key)
            .or_insert_with(|| {
                any_agent::tool::execution_policy::ExecutionPolicyHandle::new(WorkspacePolicy {
                    owner: Arc::downgrade(self),
                    name: name.to_owned(),
                    domain,
                })
            })
            .clone()
    }

    async fn authorize(
        &self,
        name: &str,
        input: &OpaquePayload,
        domain: OperationDomain,
    ) -> Result<any_agent::tool::execution_policy::ExecutionGrant, ToolError> {
        use any_agent::tool::execution_policy::ExecutionGrant;
        if matches!(
            domain,
            OperationDomain::Command | OperationDomain::Skill | OperationDomain::Transfer
        ) {
            // These authors check their own host-authorized endpoints.
            return Ok(ExecutionGrant::default());
        }
        if self.binding.remote.is_some() {
            return crate::thread_assembler::authorize_remote_workspace(
                name,
                input,
                self.permission_mode,
                self.binding.workspace.root(),
            )
            .await;
        }
        if crate::thread_assembler::execution_routes_authorize(name, input)? {
            return Ok(ExecutionGrant::default());
        }
        let may_escape = self
            .binding
            .workspace
            .workspace()
            .boundary()
            .allows_host_paths();
        if self.permission_mode == crate::approval::PermissionMode::FullAccess {
            return Ok(if may_escape {
                ExecutionGrant::default().with_capability(pl_tool::approval::HOST_WORKSPACE_ACCESS)
            } else {
                ExecutionGrant::default()
            });
        }
        let root = self.binding.workspace.root().to_owned();
        let tool_name = name.to_owned();
        let raw = input.content().to_owned();
        let assessment =
            tokio::task::spawn_blocking(move || pl_tool::approval::assess(&tool_name, &raw, &root))
                .await
                .map_err(ToolError::new)?;
        if !assessment.requested_access.allows_external() {
            return Ok(ExecutionGrant::default());
        }
        let error = WorkspacePermissionDenied(if may_escape {
            "ACP has no Native approval/review owner for external workspace access"
        } else {
            "the assigned workspace is confined"
        });
        Err(ToolError::new(error))
    }
}

#[derive(Debug)]
struct WorkspacePolicy {
    /// Weak so the cached handles never keep their own catalog owner alive.
    owner: std::sync::Weak<WorkspaceTools>,
    name: String,
    domain: OperationDomain,
}

impl any_agent::tool::execution_policy::ExecutionPolicy for WorkspacePolicy {
    async fn authorize(
        &self,
        input: &OpaquePayload,
        context: &any_agent::tool::opaque::CallContext,
    ) -> Result<any_agent::tool::execution_policy::ExecutionGrant, ToolError> {
        let Some(owner) = self.owner.upgrade() else {
            return Err(ToolError::new(any_agent::thread::ThreadError::Closed));
        };
        tokio::select! {
            biased;
            _ = owner.closed.cancelled() => Err(ToolError::new(any_agent::thread::ThreadError::Closed)),
            _ = context.cancellation.cancelled() => Err(ToolError::new(any_agent::thread::ThreadError::Cancelled)),
            result = owner.authorize(&self.name, input, self.domain) => result,
        }
    }
}
