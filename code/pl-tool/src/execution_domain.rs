//! Frozen model-facing domain routing and target leases for commands and patches.

use std::{collections::BTreeMap, fmt, sync::Arc};

use any_agent::{model::ToolExecutionMetadata, tool::opaque::ToolAuthorization};
use pl_remote_helper::{Executor, ExecutorId};

use crate::{
    command::{CommandBackend, ExecutorCommandBackend, WorkspaceExecutionBinding},
    environment::{ExecutionEnvironment, ShellDialect},
    exec::{CommandOutputArchive, FrozenCommandOutputArchive},
    workspace::{SessionFiles, ToolWorkspace, WorkspaceMutability},
    workspace_file::ExecutorWorkspaceFileBackend,
};

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ExecutionDomainId(String);

impl ExecutionDomainId {
    pub fn new(id: impl Into<String>) -> Result<Self, ExecutionDomainError> {
        let id = id.into();
        if !pl_tool_command::exec::valid_domain_id(&id) {
            return Err(ExecutionDomainError::InvalidId(id));
        }
        Ok(Self(id))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExecutionDomainStatus {
    Ready,
    Unavailable(String),
}

/// Public facts about a route. Optional fields can remain unknown when a target is offline.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExecutionDomainSummary {
    pub id: ExecutionDomainId,
    pub display_label: String,
    pub transport: Option<String>,
    pub os: Option<String>,
    pub arch: Option<String>,
    pub shell: Option<ShellDialect>,
    pub default_cwd: Option<String>,
    pub commands: bool,
    pub patch: Option<WorkspaceMutability>,
    pub status: ExecutionDomainStatus,
}

/// Durable identity shared by different Threads and connection generations of one target root.
#[derive(Debug, Clone, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DomainStorageIdentity {
    pub stable_endpoint: String,
    pub canonical_root: String,
}

impl DomainStorageIdentity {
    pub const LOCAL_ENDPOINT: &str = "local";
}

/// An authenticated target with host-selected capabilities. The root must already have been
/// canonicalized on `binding.executor()`. `stable_endpoint` is the host's durable identity for that
/// endpoint and must be shared by workspaces on the same endpoint. Local bindings use `local`.
#[derive(Debug)]
pub struct ExecutionDomainLease<B = ExecutorCommandBackend> {
    binding: WorkspaceExecutionBinding,
    authorization: ToolAuthorization,
    storage: DomainStorageIdentity,
    session_files: Option<SessionFiles>,
    commands: Option<DomainCommands<B>>,
    patch: Option<WorkspaceMutability>,
}

#[derive(Debug)]
struct DomainCommands<B> {
    backend: Arc<B>,
    archive: Arc<dyn FrozenCommandOutputArchive>,
    shell: ShellDialect,
}

impl<B: CommandBackend> ExecutionDomainLease<B> {
    pub fn new(
        binding: WorkspaceExecutionBinding,
        stable_endpoint: impl Into<String>,
        session_files: Option<SessionFiles>,
    ) -> Self {
        let stable_endpoint = if binding.executor().is_local() {
            DomainStorageIdentity::LOCAL_ENDPOINT.to_owned()
        } else {
            stable_endpoint.into()
        };
        let storage = DomainStorageIdentity {
            stable_endpoint,
            canonical_root: binding.root().to_owned(),
        };
        Self {
            binding,
            authorization: ToolAuthorization::unique(),
            storage,
            session_files,
            commands: None,
            patch: Some(WorkspaceMutability::ReadWrite),
        }
    }

    /// Shares the host's revocation authority for this execution lease.
    pub fn with_authorization(mut self, authorization: ToolAuthorization) -> Self {
        self.authorization = authorization;
        self
    }

    /// Sets the lease's maximum mutation capability. The workspace assignment can narrow it.
    pub fn with_patch_capability(mut self, patch: Option<WorkspaceMutability>) -> Self {
        self.patch = patch;
        self
    }

    /// Binds a custom command backend that must use this lease's executor and session files.
    pub fn with_commands(
        mut self,
        backend: Arc<B>,
        shell: ShellDialect,
        archive: Arc<impl CommandOutputArchive>,
    ) -> Self {
        self.commands = Some(DomainCommands {
            backend,
            archive,
            shell,
        });
        self
    }

    pub fn executor(&self) -> &Executor {
        self.binding.executor()
    }

    pub fn storage_identity(&self) -> &DomainStorageIdentity {
        &self.storage
    }

    pub fn session_files(&self) -> Option<&SessionFiles> {
        self.session_files.as_ref()
    }

    /// Confined file access over this physical target for host-owned layout and capture work.
    pub fn files(&self) -> ExecutorWorkspaceFileBackend {
        self.binding.files()
    }
}

impl ExecutionDomainLease {
    pub fn with_executor_commands(
        self,
        environment: ExecutionEnvironment,
        child_environment: BTreeMap<String, String>,
        archive: Arc<impl CommandOutputArchive>,
    ) -> Self {
        let shell = environment.shell;
        let backend = self
            .binding
            .commands(environment)
            .with_child_environment(child_environment);
        let backend = match &self.session_files {
            Some(files) => backend.with_session_files(files.clone()),
            None => backend,
        };
        self.with_commands(Arc::new(backend), shell, archive)
    }
}

#[derive(Debug, thiserror::Error)]
pub enum ExecutionDomainError {
    #[error("invalid execution domain ID {0:?}")]
    InvalidId(String),
    #[error("execution domain {0:?} is already registered")]
    Duplicate(String),
    #[error("execution domain {0:?} is not registered")]
    Unknown(String),
    #[error("execution domain {id:?} is unavailable: {reason}")]
    Unavailable { id: String, reason: String },
    #[error("execution domain {0:?} permission was revoked")]
    PermissionDenied(String),
    #[error("execution domain {0:?} has no command capability")]
    NoCommands(String),
    #[error("execution domain {0:?} has no patch capability")]
    NoPatch(String),
    #[error("execution domain {0:?} is read-only")]
    ReadOnly(String),
    #[error("a local host alias requires a local workspace executor")]
    NonlocalAlias,
    #[error("an unavailable entry must have an unavailable status")]
    MissingUnavailableReason,
    #[error("the default execution domain must be named 'workspace', got {0:?}")]
    InvalidWorkspaceId(String),
}

#[derive(Debug)]
struct DomainRoute<B> {
    summary: ExecutionDomainSummary,
    selection: DomainSelection<B>,
}

#[derive(Debug)]
enum DomainSelection<B> {
    Ready(Box<ReadyDomain<B>>),
    Alias(ExecutionDomainId),
    Unavailable,
}

#[derive(Debug)]
struct ReadyDomain<B> {
    lease: ExecutionDomainLease<B>,
    workspace: ToolWorkspace,
}

/// The complete set of routes frozen for one tool catalog. `single` grants only `workspace`.
/// A local host alias shares its exact lease and policy, including capture and write locks.
#[derive(Debug)]
pub struct ThreadExecutionDomains<B = ExecutorCommandBackend> {
    routes: BTreeMap<ExecutionDomainId, DomainRoute<B>>,
    workspace: ToolWorkspace,
}

impl<B: CommandBackend> ThreadExecutionDomains<B> {
    pub fn single(
        workspace: ToolWorkspace,
        lease: ExecutionDomainLease<B>,
        display_label: impl Into<String>,
        transport: Option<String>,
    ) -> Self {
        let id = Self::workspace_id();
        let workspace = workspace.with_storage_identity(lease.storage.clone());
        let workspace = match &lease.session_files {
            Some(files) => workspace.with_session_files(files.clone()),
            None => workspace,
        };
        let route = Self::ready(
            id.clone(),
            workspace.clone(),
            lease,
            display_label.into(),
            transport,
        );
        Self {
            routes: BTreeMap::from([(id, route)]),
            workspace,
        }
    }

    /// Registers an offline workspace and its policy, so independent domains can remain usable.
    pub fn unavailable_workspace(
        workspace: ToolWorkspace,
        summary: ExecutionDomainSummary,
    ) -> Result<Self, ExecutionDomainError> {
        if summary.id != Self::workspace_id() {
            return Err(ExecutionDomainError::InvalidWorkspaceId(summary.id.0));
        }
        if !matches!(summary.status, ExecutionDomainStatus::Unavailable(_)) {
            return Err(ExecutionDomainError::MissingUnavailableReason);
        }
        let route = DomainRoute {
            summary,
            selection: DomainSelection::Unavailable,
        };
        Ok(Self {
            routes: BTreeMap::from([(Self::workspace_id(), route)]),
            workspace,
        })
    }

    pub fn with_local_host_alias(mut self) -> Result<Self, ExecutionDomainError> {
        let workspace = Self::workspace_id();
        let entry = &self.routes[&workspace];
        let DomainSelection::Ready(ready) = &entry.selection else {
            return Err(ExecutionDomainError::NonlocalAlias);
        };
        if !ready.lease.executor().is_local() {
            return Err(ExecutionDomainError::NonlocalAlias);
        }
        let mut summary = entry.summary.clone();
        summary.id = ExecutionDomainId("host".into());
        self.insert(DomainRoute {
            summary,
            selection: DomainSelection::Alias(workspace),
        })?;
        Ok(self)
    }

    pub fn with_domain(
        mut self,
        id: ExecutionDomainId,
        lease: ExecutionDomainLease<B>,
        display_label: impl Into<String>,
        transport: Option<String>,
        lsp: Option<pl_lsp::runtime::LspRuntimeRegistry>,
    ) -> Result<Self, ExecutionDomainError> {
        let assignment = self.workspace().workspace().for_execution_domain(
            lease.storage.canonical_root.clone().into(),
            lease.session_files.clone(),
        );
        let workspace = ToolWorkspace::new(assignment)
            .with_storage_identity(lease.storage.clone())
            .with_lsp_runtime(lsp);
        self.insert(Self::ready(
            id,
            workspace,
            lease,
            display_label.into(),
            transport,
        ))?;
        Ok(self)
    }

    pub fn with_unavailable(
        mut self,
        summary: ExecutionDomainSummary,
    ) -> Result<Self, ExecutionDomainError> {
        if !matches!(summary.status, ExecutionDomainStatus::Unavailable(_)) {
            return Err(ExecutionDomainError::MissingUnavailableReason);
        }
        self.insert(DomainRoute {
            summary,
            selection: DomainSelection::Unavailable,
        })?;
        Ok(self)
    }

    pub fn summaries(&self) -> impl Iterator<Item = &ExecutionDomainSummary> {
        // In human-facing projections put the default route first.
        let workspace = &self.routes[&Self::workspace_id()].summary;
        std::iter::once(workspace).chain(
            self.routes
                .values()
                .map(|route| &route.summary)
                .filter(|summary| summary.id != workspace.id),
        )
    }

    /// Builds the model declaration with the command routes from this catalog.
    pub fn exec_definition(&self) -> pl_agent_tool::ToolDefinition {
        pl_tool_command::exec::exec_definition_for_domains(
            self.summaries()
                .filter(|route| route.commands)
                .map(|route| route.id.as_str()),
        )
    }

    pub fn workspace(&self) -> &ToolWorkspace {
        &self.workspace
    }

    /// Looks up the original lease, including an executor that has since closed.
    pub fn lease(&self, id: &str) -> Result<&ExecutionDomainLease<B>, ExecutionDomainError> {
        self.lookup(Some(id)).map(|(_, lease, _)| lease)
    }

    /// Checks the policy for retained process facts without requiring a live executor.
    pub(crate) fn authorize_process(
        &self,
        id: &str,
    ) -> Result<Option<ToolAuthorization>, ExecutionDomainError> {
        let route = ExecutionDomainId::new(id)?;
        let summary = &self
            .routes
            .get(&route)
            .ok_or_else(|| ExecutionDomainError::Unknown(id.into()))?
            .summary;
        if !summary.commands {
            return Err(ExecutionDomainError::NoCommands(id.into()));
        }
        match self.lease(id) {
            Ok(lease) if !lease.authorization.is_active() => {
                Err(ExecutionDomainError::PermissionDenied(id.into()))
            }
            Ok(lease) => Ok(Some(lease.authorization.clone())),
            Err(ExecutionDomainError::Unavailable { .. }) => Ok(None),
            Err(error) => Err(error),
        }
    }

    pub fn canonical_domain_id(
        &self,
        id: &str,
    ) -> Result<&ExecutionDomainId, ExecutionDomainError> {
        self.lookup(Some(id)).map(|(summary, _, _)| &summary.id)
    }

    fn workspace_id() -> ExecutionDomainId {
        ExecutionDomainId("workspace".into())
    }

    fn insert(&mut self, route: DomainRoute<B>) -> Result<(), ExecutionDomainError> {
        use std::collections::btree_map::Entry;
        match self.routes.entry(route.summary.id.clone()) {
            Entry::Occupied(entry) => Err(ExecutionDomainError::Duplicate(entry.key().0.clone())),
            Entry::Vacant(entry) => {
                entry.insert(route);
                Ok(())
            }
        }
    }

    fn ready(
        id: ExecutionDomainId,
        workspace: ToolWorkspace,
        lease: ExecutionDomainLease<B>,
        display_label: String,
        transport: Option<String>,
    ) -> DomainRoute<B> {
        let info = lease.executor().target_info();
        let summary = ExecutionDomainSummary {
            id,
            display_label,
            transport,
            os: Some(info.os.clone()),
            arch: Some(info.arch.clone()),
            shell: lease.commands.as_ref().map(|command| command.shell),
            default_cwd: Some(lease.storage.canonical_root.clone()),
            commands: lease.commands.is_some(),
            patch: lease
                .patch
                .map(|mutability| match workspace.workspace().mutability() {
                    WorkspaceMutability::ReadOnly => WorkspaceMutability::ReadOnly,
                    WorkspaceMutability::ReadWrite => mutability,
                }),
            status: ExecutionDomainStatus::Ready,
        };
        DomainRoute {
            summary,
            selection: DomainSelection::Ready(Box::new(ReadyDomain { lease, workspace })),
        }
    }

    fn lookup(
        &self,
        requested: Option<&str>,
    ) -> Result<
        (
            &ExecutionDomainSummary,
            &ExecutionDomainLease<B>,
            &ToolWorkspace,
        ),
        ExecutionDomainError,
    > {
        let id = ExecutionDomainId::new(requested.unwrap_or("workspace"))?;
        let mut route = self
            .routes
            .get(&id)
            .ok_or_else(|| ExecutionDomainError::Unknown(id.0.clone()))?;
        if let DomainSelection::Alias(canonical) = &route.selection {
            route = &self.routes[canonical];
        }
        match &route.selection {
            DomainSelection::Ready(ready) => Ok((&route.summary, &ready.lease, &ready.workspace)),
            DomainSelection::Unavailable => {
                let ExecutionDomainStatus::Unavailable(reason) = &route.summary.status else {
                    unreachable!()
                };
                Err(ExecutionDomainError::Unavailable {
                    id: id.0,
                    reason: reason.clone(),
                })
            }
            DomainSelection::Alias(_) => unreachable!(),
        }
    }

    fn resolve(
        &self,
        requested: Option<&str>,
    ) -> Result<
        (
            &ExecutionDomainSummary,
            &ExecutionDomainLease<B>,
            &ToolWorkspace,
            DomainAdmission,
        ),
        ExecutionDomainError,
    > {
        let (summary, lease, workspace) = self.lookup(requested)?;
        let admission = DomainAdmission {
            domain: requested.unwrap_or(summary.id.as_str()).into(),
            authorization: lease.authorization.clone(),
            executor: lease.binding.executor_lease().clone(),
        };
        admission.check()?;
        Ok((summary, lease, workspace, admission))
    }

    pub(crate) fn command(
        &self,
        requested: Option<&str>,
    ) -> Result<CommandTarget<B>, ExecutionDomainError> {
        let (summary, lease, _, admission) = self.resolve(requested)?;
        let commands = lease
            .commands
            .as_ref()
            .ok_or_else(|| ExecutionDomainError::NoCommands(summary.id.0.clone()))?;
        // A process keeps the selected public domain ID even when that route aliases
        // the same physical lease. Owner registered this ID before physical startup.
        let mut metadata = summary.metadata(requested);
        metadata.domain = admission.domain.clone();
        Ok(CommandTarget {
            backend: commands.backend.clone(),
            archive: Some(commands.archive.clone()),
            metadata,
            executor: Some(lease.executor().id()),
            stable_endpoint: lease.storage.stable_endpoint.clone(),
            output_root: Some(lease.storage.canonical_root.clone()),
            admission: Some(admission),
        })
    }

    pub(crate) fn patch(
        &self,
        requested: Option<&str>,
    ) -> Result<PatchTarget, ExecutionDomainError> {
        let (summary, lease, workspace, admission) = self.resolve(requested)?;
        match summary.patch {
            None => return Err(ExecutionDomainError::NoPatch(summary.id.0.clone())),
            Some(WorkspaceMutability::ReadOnly) => {
                return Err(ExecutionDomainError::ReadOnly(summary.id.0.clone()));
            }
            Some(WorkspaceMutability::ReadWrite) => {}
        }
        let mut metadata = summary.metadata(requested);
        metadata.resolved_cwd = Some(lease.storage.canonical_root.clone());
        Ok(PatchTarget {
            backend: lease.files().with_workspace(workspace.clone()),
            workspace: workspace.clone(),
            execution: metadata,
            admission,
        })
    }
}

impl ExecutionDomainSummary {
    fn metadata(&self, requested: Option<&str>) -> ToolExecutionMetadata {
        ToolExecutionMetadata {
            domain: self.id.0.clone(),
            requested_domain: requested.map(str::to_owned),
            target_label: Some(self.display_label.clone()),
            transport: self.transport.clone(),
            resolved_cwd: None,
        }
    }
}

/// A frozen route's authority and physical executor, checked before submission.
#[derive(Debug)]
pub(crate) struct DomainAdmission {
    domain: String,
    authorization: ToolAuthorization,
    executor: Arc<Executor>,
}

impl DomainAdmission {
    fn check_authority(&self) -> Result<(), ExecutionDomainError> {
        if !self.authorization.is_active() {
            return Err(ExecutionDomainError::PermissionDenied(self.domain.clone()));
        }
        Ok(())
    }

    pub(crate) fn check(&self) -> Result<(), ExecutionDomainError> {
        self.check_authority()?;
        let reason = if self.executor.is_closed() {
            "executor is closed"
        } else {
            return Ok(());
        };
        Err(ExecutionDomainError::Unavailable {
            id: self.domain.clone(),
            reason: reason.into(),
        })
    }
}

pub(crate) struct PatchTarget {
    pub backend: ExecutorWorkspaceFileBackend,
    pub workspace: ToolWorkspace,
    pub execution: ToolExecutionMetadata,
    pub admission: DomainAdmission,
}

/// The per-call backend, archive and identity retained by an admitted process.
pub(crate) struct CommandTarget<B> {
    pub backend: Arc<B>,
    pub archive: Option<Arc<dyn FrozenCommandOutputArchive>>,
    pub metadata: ToolExecutionMetadata,
    pub executor: Option<ExecutorId>,
    pub stable_endpoint: String,
    pub output_root: Option<String>,
    admission: Option<DomainAdmission>,
}

impl<B> CommandTarget<B> {
    pub(crate) fn observe_executor_lease(&self) -> Option<std::sync::Weak<Executor>> {
        self.admission
            .as_ref()
            .map(|admission| Arc::downgrade(&admission.executor))
    }

    pub(crate) fn authorization(&self) -> Option<&ToolAuthorization> {
        self.admission
            .as_ref()
            .map(|admission| &admission.authorization)
    }

    pub(crate) fn check_authority(&self) -> Result<(), ExecutionDomainError> {
        if let Some(admission) = &self.admission {
            admission.check_authority()?;
        }
        Ok(())
    }

    pub(crate) fn standalone(backend: Arc<B>) -> Self {
        Self {
            backend,
            archive: None,
            metadata: ToolExecutionMetadata {
                domain: "workspace".into(),
                requested_domain: None,
                target_label: None,
                transport: None,
                resolved_cwd: None,
            },
            executor: None,
            stable_endpoint: DomainStorageIdentity::LOCAL_ENDPOINT.into(),
            output_root: None,
            admission: None,
        }
    }

    pub(crate) fn check_available(&self) -> Result<(), ExecutionDomainError> {
        if let Some(admission) = &self.admission {
            admission.check()?;
        }
        Ok(())
    }
}

impl<B: fmt::Debug> fmt::Debug for CommandTarget<B> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CommandTarget")
            .field("metadata", &self.metadata)
            .field("executor", &self.executor)
            .field("backend", &self.backend)
            .finish_non_exhaustive()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workspace::AgentWorkspace;

    #[test]
    fn local_host_alias_uses_the_exact_workspace_lease() -> anyhow::Result<()> {
        let root = tempfile::tempdir()?;
        let binding =
            WorkspaceExecutionBinding::new(Executor::local()?, root.path().to_str().unwrap())?;
        let workspace = ToolWorkspace::new(AgentWorkspace::local(root.path()));
        let domains: ThreadExecutionDomains = ThreadExecutionDomains::single(
            workspace,
            ExecutionDomainLease::new(binding, "local", Some(SessionFiles::new("alias-test"))),
            "Project",
            Some("local".into()),
        );
        assert!(matches!(
            domains.lease("host"),
            Err(ExecutionDomainError::Unknown(_))
        ));
        let domains = domains.with_local_host_alias()?;
        assert!(std::ptr::eq(
            domains.lease("workspace")?,
            domains.lease("host")?
        ));
        assert_eq!(domains.canonical_domain_id("host")?.as_str(), "workspace");
        let execution = domains.patch(Some("host"))?.execution;
        assert_eq!(execution.domain, "workspace");
        assert_eq!(execution.requested_domain.as_deref(), Some("host"));
        assert!(!domains.lease("host")?.session_files().unwrap().is_flat());
        Ok(())
    }
}
