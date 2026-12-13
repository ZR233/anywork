//! Shared workspace-family assembly. Consumers prepare transport material before
//! attaching a static author, and erase that author exactly once at their boundary.
use super::ThreadAssemblyError;
use super::tools::{StudioCommandBinding, WorkspaceRegistrationSink};
use any_agent::tool::opaque::ToolDocumentation;
use any_agent::{
    context::OpaquePayload,
    tool::{
        ToolOutput,
        opaque::{ProcessAdmission, ToolAuthorization, ToolError},
    },
};
use pl_agent_tool::{Tool, ToolDefinition};
use pl_tool::{binding::prepare_native_tool, invocation::WorkspaceInvocation};
use std::sync::Arc;

pub(crate) type CommandProcesses =
    Arc<pl_tool::command::CommandProcessManager<pl_tool::command::ExecutorCommandBackend>>;

pub(crate) struct WorkspaceResources {
    /// Shared physical file binding for the session's workspace tools.
    pub files: Arc<pl_tool::workspace_file::ExecutorWorkspaceFileBackend>,
    pub program: any_agent::tool::opaque::Registration,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum HostToolDomain {
    Workspace,
    Command,
    Skill,
    Transfer,
    Lsp,
}

impl HostToolDomain {
    pub(crate) fn group(self) -> &'static str {
        match self {
            Self::Workspace | Self::Command | Self::Transfer => "workspace",
            Self::Skill => "skill",
            Self::Lsp => "lsp",
        }
    }
}

#[derive(Debug)]
pub(crate) struct HostToolMetadata {
    pub domain: HostToolDomain,
    pub presentation: Option<&'static str>,
    pub authorization: Option<ToolAuthorization>,
    pub parallel: bool,
    pub documentation: ToolDocumentation,
    pub process_admission: Option<ProcessAdmission>,
    /// The owner records a successful view using its own skill state.
    pub records_skill_view: bool,
}
impl HostToolMetadata {
    fn workspace(authorization: ToolAuthorization) -> Self {
        Self {
            authorization: Some(authorization),
            ..Self::plain()
        }
    }
    fn plain() -> Self {
        Self {
            domain: HostToolDomain::Workspace,
            presentation: None,
            authorization: None,
            parallel: false,
            documentation: ToolDocumentation::OnDemand,
            process_admission: None,
            records_skill_view: false,
        }
    }
}

pub(in crate::studio) fn transfer(
    sink: &mut WorkspaceRegistrationSink<'_>,
    binding: crate::studio::transfer::TransferBinding,
    authorization: ToolAuthorization,
) -> Result<(), ThreadAssemblyError> {
    let definition = pl_agent_tool::typed::prepare_json::<
        pl_tool_transfer::TransferFileTool<crate::studio::transfer::Port>,
    >()?
    .with_output_schema()?
    .definition()
    .clone();
    let metadata = HostToolMetadata {
        domain: HostToolDomain::Transfer,
        ..HostToolMetadata::workspace(authorization)
    };
    let prepared = sink.prepare(&definition, metadata)?;
    sink.attach(
        prepared,
        TransferTool {
            definition,
            binding,
        },
    );
    Ok(())
}

struct TransferTool {
    definition: ToolDefinition,
    binding: crate::studio::transfer::TransferBinding,
}

impl Tool for TransferTool {
    type Input = OpaquePayload;
    type Context = WorkspaceInvocation;
    type Output = ToolOutput;
    type Error = ToolError;

    fn definition(&self) -> &ToolDefinition {
        &self.definition
    }

    async fn execute(
        &self,
        input: OpaquePayload,
        context: WorkspaceInvocation,
    ) -> Result<ToolOutput, ToolError> {
        let args = crate::tool_json::JsonToolInput::new(&input)?.decode()?;
        let outcome = self.binding.execute(args, context).await?;
        crate::tool_json::json_output(&outcome).map(ToolOutput::with_committed_external_effect)
    }
}

/// Binds workspace-scoped patching and optional process capture to the same physical route.
pub(crate) fn workspace_lease(
    workspace: &pl_tool::workspace::ToolWorkspace,
    execution: &pl_tool::command::WorkspaceExecutionBinding,
    endpoint: String,
    authorization: any_agent::tool::opaque::ToolAuthorization,
    capabilities: &pl_tool::workspace::ToolCapabilityConfig,
    environment: pl_tool::environment::ExecutionEnvironment,
    archive: (
        &pl_studio_storage::resource_store::FileResourceStore,
        std::path::PathBuf,
    ),
) -> pl_tool::execution_domain::ExecutionDomainLease {
    let mut lease = pl_tool::execution_domain::ExecutionDomainLease::new(
        execution.clone(),
        endpoint,
        workspace.workspace().session_files().cloned(),
    )
    .with_authorization(authorization)
    .with_patch_capability(
        capabilities
            .workspace_files
            .then(|| workspace.workspace().mutability()),
    );
    if capabilities.exec {
        lease = lease.with_executor_commands(
            environment,
            Default::default(),
            Arc::new(
                archive
                    .0
                    .command_archive(Arc::new(execution.files()), archive.1),
            ),
        );
    }
    lease
}

/// Resolves the physical file and command backends and selects enabled families.
/// The supplied manager belongs to the activation and survives route replacement.
pub(crate) fn workspace(
    sink: &mut WorkspaceRegistrationSink<'_>,
    binding: StudioCommandBinding,
    capabilities: &pl_tool::workspace::ToolCapabilityConfig,
    commands: CommandProcesses,
    store: &pl_studio_storage::resource_store::FileResourceStore,
) -> Result<WorkspaceResources, ThreadAssemblyError> {
    let StudioCommandBinding { execution, domains } = binding;
    let workspace = domains.workspace().clone();
    let files = Arc::new(execution.files().with_workspace(workspace.clone()));
    let mut program = pl_tool::lua::LuaTool::new();
    if capabilities.exec {
        let definition = domains.exec_definition();
        let author = pl_tool::exec::ThreadExecTool::from_process_manager(
            commands.clone(),
            domains.clone(),
            definition.clone(),
        );
        let mut metadata = HostToolMetadata::plain();
        metadata.domain = HostToolDomain::Command;
        metadata.presentation = Some("builtin.exec@3");
        metadata.documentation = ToolDocumentation::Resident;
        metadata.parallel = true;
        metadata.process_admission = Some(author.process_admission());
        let prepared = sink.prepare(&definition, metadata)?;
        sink.attach(prepared, author);
        let query = pl_tool::exec::ThreadCommandQuery::tool(commands.clone(), domains.clone());
        let adapter = pl_tool::binding::prepare_json_tool(|context| context.tasks, ToolError::new)?
            .with_output_schema()?;
        let prepared = sink.prepare(
            adapter.definition(),
            HostToolMetadata {
                domain: HostToolDomain::Command,
                parallel: true,
                ..HostToolMetadata::plain()
            },
        )?;
        sink.attach_native(prepared, adapter.attach(query));
        program = program.with_processes(
            commands,
            domains.clone(),
            any_agent::context::ResourceAccess::new(store.clone()),
        );
    }
    if capabilities.workspace_files {
        let writable = workspace.ensure_workspace_writable().is_ok();
        for &kind in pl_tool::workspace_file::WorkspaceFileToolKind::all()
            .iter()
            .filter(|_| writable)
        {
            let definition = kind.definition();
            let mut metadata = HostToolMetadata::plain();
            metadata.presentation = Some("builtin.apply_patch@1");
            metadata.documentation = ToolDocumentation::Resident;
            let prepared = sink.prepare(&definition, metadata)?;
            sink.attach(
                prepared,
                pl_tool::workspace_file::ThreadWorkspaceFileTool::new(domains.clone(), definition),
            );
        }
    }
    git(sink, capabilities.git, &workspace, &execution)?;
    Ok(WorkspaceResources {
        files,
        program: program.registration()?,
    })
}

fn git(
    sink: &mut WorkspaceRegistrationSink<'_>,
    enabled: bool,
    workspace: &pl_tool::workspace::ToolWorkspace,
    execution: &pl_tool::command::WorkspaceExecutionBinding,
) -> Result<(), ThreadAssemblyError> {
    if !enabled {
        return Ok(());
    }
    for &kind in pl_tool::git::GitToolKind::all() {
        let read = matches!(
            kind,
            pl_tool::git::GitToolKind::Status | pl_tool::git::GitToolKind::Diff
        );
        // Index and ref writes affect the whole checkout. A path-scoped writer
        // cannot be granted these operations even for files under its prefix.
        if !read
            && (workspace.workspace().mutability()
                == pl_tool::workspace::WorkspaceMutability::ReadOnly
                || workspace.workspace().writable_paths().is_some())
        {
            continue;
        }
        let mut metadata = HostToolMetadata::workspace(workspace.authorization());
        metadata.parallel = read;
        let definition = kind.definition();
        let prepared = sink.prepare(&definition, metadata)?;
        sink.attach(
            prepared,
            pl_tool::git::GitTool::new(kind, execution.clone(), definition),
        );
    }
    Ok(())
}

pub(crate) fn skills(
    sink: &mut WorkspaceRegistrationSink<'_>,
    enabled: bool,
    sources: pl_tool::skill::SkillDiscoverySources,
) -> Result<(), ThreadAssemblyError> {
    if !enabled {
        return Ok(());
    }
    for kind in [
        pl_tool::skill::ThreadSkillKind::List,
        pl_tool::skill::ThreadSkillKind::View,
    ] {
        let definition = kind.declaration();
        let mut metadata = HostToolMetadata::workspace(sources.authorization());
        metadata.domain = HostToolDomain::Skill;
        metadata.documentation = ToolDocumentation::Resident;
        metadata.records_skill_view = matches!(kind, pl_tool::skill::ThreadSkillKind::View);
        if matches!(kind, pl_tool::skill::ThreadSkillKind::View) {
            metadata.presentation = Some(pl_tool::skill::SKILL_VIEW_PRESENTATION);
        }
        let prepared = sink.prepare(&definition, metadata)?;
        sink.attach(
            prepared,
            pl_tool::skill::ThreadSkillTool::new(sources.clone(), kind, definition),
        );
    }
    Ok(())
}

/// The host must supply actual locality; remote discovery does not imply a local writer.
pub(crate) fn local_skill_management(
    sink: &mut WorkspaceRegistrationSink<'_>,
    enabled: bool,
    local: bool,
    catalog: Arc<pl_tool::skill::FrozenSkillCatalog>,
    workspace: pl_tool::workspace::ToolWorkspace,
) -> Result<(), ThreadAssemblyError> {
    if !enabled || !local || workspace.ensure_workspace_writable().is_err() {
        return Ok(());
    }
    let adapter = prepare_native_tool::<pl_tool::skill::ThreadSkillManageTool>()?
        .with_output_schema(
            pl_tool::skill::ThreadSkillManageTool::declaration()
                .output_schema()
                .cloned()
                .expect("skill author declares its result"),
        )?;
    let mut metadata = HostToolMetadata::workspace(workspace.authorization());
    metadata.domain = HostToolDomain::Skill;
    let prepared = sink.prepare(adapter.definition(), metadata)?;
    sink.attach(
        prepared,
        adapter.attach(pl_tool::skill::ThreadSkillManageTool::new(
            catalog, workspace,
        )),
    );
    Ok(())
}

/// Both hosts publish semantic operations as soon as a healthy server is available.
/// Work-done progress is independent of tool visibility.
pub(crate) async fn lsp(
    sink: &mut WorkspaceRegistrationSink<'_>,
    enabled: bool,
    registry: pl_lsp::runtime::LspRuntimeRegistry,
    paths: pl_tool::lsp::LspPathBinding,
) -> Result<(), ThreadAssemblyError> {
    if !enabled {
        return Ok(());
    }
    let mut kinds = vec![pl_tool::lsp::LspToolKind::Status];
    if registry.has_ready_servers(paths.workspace_root()).await {
        kinds.extend([
            pl_tool::lsp::LspToolKind::Capabilities,
            pl_tool::lsp::LspToolKind::Query,
        ]);
    }
    for kind in kinds {
        let definition = kind.declaration();
        let mut metadata = HostToolMetadata::workspace(paths.workspace().authorization());
        metadata.domain = HostToolDomain::Lsp;
        metadata.parallel = true;
        metadata.presentation = Some(match kind {
            pl_tool::lsp::LspToolKind::Status => "builtin.lsp_status@1",
            pl_tool::lsp::LspToolKind::Capabilities => "builtin.lsp_capabilities@1",
            pl_tool::lsp::LspToolKind::Query => "builtin.lsp_query@1",
        });
        let prepared = sink.prepare(&definition, metadata)?;
        sink.attach(
            prepared,
            pl_tool::lsp::ThreadLspTool::new(registry.clone(), paths.clone(), kind, definition),
        );
    }
    Ok(())
}
