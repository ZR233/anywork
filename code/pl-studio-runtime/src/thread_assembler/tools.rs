//! Creation-time standard catalog; the resulting registrations belong exclusively to core Thread.
use super::host_workspace_tools::{self, HostScheduling, HostToolMetadata, HostWorkspaceSink};
use super::{StudioThreadSpec, ThreadAssemblyError};
use crate::resource_store::FileResourceStore;
use pl_agent_tool::ToolHandle;
use pl_core::{
    context::ResourceAccess,
    model::ToolPresentationContract,
    tool::opaque::{Registration, ToolExposure},
};
use pl_tool::binding::{ToolCallPolicy, prepare_native_tool, prepare_registration};
use pl_tool::{exec::CommandAccess, thread_catalog::ThreadBuiltin};
use std::sync::Arc;

/// Explicit physical command binding chosen from the current product configuration.
#[derive(Debug)]
pub struct StudioCommandBinding {
    pub commands: pl_tool::command::ExecutorCommandBackend,
    pub workspace: pl_tool::workspace::ToolWorkspace,
    pub access: CommandAccess,
}

/// Physical command controllers remain unique per Thread across catalog refreshes.
#[derive(Debug, Clone)]
pub(crate) struct StudioCommandProcesses(
    Arc<pl_tool::command::CommandProcessManager<pl_tool::command::ExecutorCommandBackend>>,
);
#[derive(Debug, Clone)]
pub(crate) struct WeakCommandProcesses(
    std::sync::Weak<
        pl_tool::command::CommandProcessManager<pl_tool::command::ExecutorCommandBackend>,
    >,
);
impl StudioCommandProcesses {
    pub(crate) async fn close(&self) {
        self.0.close().await;
    }

    pub(crate) fn downgrade(&self) -> WeakCommandProcesses {
        WeakCommandProcesses(Arc::downgrade(&self.0))
    }
}
impl WeakCommandProcesses {
    pub(crate) fn upgrade(&self) -> Option<StudioCommandProcesses> {
        self.0.upgrade().map(StudioCommandProcesses)
    }
}

/// Explicit Git resources and allowed operation kinds selected by the product host.
#[derive(Debug)]
pub struct StudioGitBinding<B, P> {
    pub config: pl_tool::git::GitWorkspaceConfig,
    pub backend: Arc<B>,
    pub credentials: Arc<P>,
    pub kinds: Vec<pl_tool::git::GitToolKind>,
    pub authorization: pl_core::tool::opaque::ToolAuthorization,
}

/// Physical resources and capability policy resolved from one Studio configuration snapshot.
#[derive(Debug)]
pub struct StudioWorkspaceTools {
    pub binding: StudioCommandBinding,
    pub store: FileResourceStore,
    /// Host-owned transfer scratch for this Thread. Never exposed as model-writable workspace.
    pub host_scratch: std::path::PathBuf,
    pub capabilities: pl_tool::workspace::ToolCapabilityConfig,
}

/// Ready-to-transfer instances and their matching resource reader.
#[derive(Debug)]
pub struct StudioThreadTools {
    pub(crate) registrations: Vec<Registration>,
    pub(crate) command_processes: Option<StudioCommandProcesses>,
    pub(crate) approval_policies:
        std::collections::BTreeMap<String, pl_core::tool::execution_policy::ExecutionPolicyHandle>,
    pub(crate) store: FileResourceStore,
    pub(crate) capabilities: pl_tool::workspace::ToolCapabilityConfig,
}

impl StudioThreadTools {
    /// Replaces only the standard finish registration, preserving the frozen role on refresh.
    pub(crate) fn configure_review_finish(
        &mut self,
        authority: pl_tool::finish_turn::ReviewAuthority,
    ) -> Result<(), ThreadAssemblyError> {
        if !self
            .registrations
            .iter()
            .any(|tool| tool.tool_id() == pl_tool::finish_turn::TOOL_FINISH_TURN)
        {
            return Ok(());
        }
        let definition = pl_tool::finish_turn::review_declaration();
        let registration = pl_tool::finish_turn::registration_with_review(
            prepare_registration(
                pl_tool::finish_turn::TOOL_FINISH_TURN,
                &definition,
                ToolCallPolicy::DirectOnly,
            )?,
            Some(authority),
            definition,
        );
        self.registrations
            .retain(|tool| tool.tool_id() != pl_tool::finish_turn::TOOL_FINISH_TURN);
        self.registrations.push(registration);
        Ok(())
    }
    /// Transfers an explicitly selected catalog, without constructing standard capabilities.
    /// Optional capability builders remain disabled for this restricted catalog.
    #[cfg(all(test, target_os = "linux"))]
    pub fn selected(store: FileResourceStore, registrations: Vec<Registration>) -> Self {
        Self {
            command_processes: None,
            approval_policies: Default::default(),
            store,
            registrations,
            capabilities: pl_tool::workspace::ToolCapabilityConfig {
                exec: false,
                workspace_files: false,
                skills: false,
                mcp: false,
                lsp: false,
                ask_user: false,
                git: false,
            },
        }
    }

    pub(crate) async fn with_command_processes(
        options: StudioWorkspaceTools,
        mut commands: Option<StudioCommandProcesses>,
    ) -> Result<Self, ThreadAssemblyError> {
        let StudioWorkspaceTools {
            binding,
            store,
            host_scratch,
            capabilities,
            ..
        } = options;
        let mut registrations = Vec::new();
        let workspace = binding.workspace.clone();
        let resources = host_workspace_tools::workspace(
            &mut NativeWorkspaceSink(&mut registrations),
            binding,
            &store,
            host_scratch,
            &capabilities,
            commands.map(|commands| commands.0),
        )?;
        commands = resources.commands.map(StudioCommandProcesses);
        if capabilities.workspace_files {
            registrations.extend(media_tools(
                resources.files,
                workspace,
                Arc::new(super::media::MediaHost(store.clone())),
            )?);
        }
        if capabilities.ask_user {
            let ask_user = prepare_native_tool::<pl_tool::ask_user::AskUserTool>()?;
            let prepared = prepare_registration(
                "request_user_input",
                ask_user.definition(),
                ToolCallPolicy::DirectOnly,
            )?;
            registrations.push(
                prepared
                    .attach(ToolHandle::new(
                        ask_user.attach(pl_tool::ask_user::AskUserTool),
                    ))
                    .with_interactions(),
            );
        }
        let definition = ThreadBuiltin::FinishTurn.declaration();
        let prepared =
            prepare_registration(definition.name(), &definition, ToolCallPolicy::DirectOnly)?;
        registrations.push(pl_tool::finish_turn::registration(prepared, definition).deferred());
        let todo = prepare_native_tool::<pl_tool::todo::TodoUpdateTool>()?.with_output_schema(
            pl_tool::todo::todo_update_tool_definition()
                .output_schema()
                .cloned()
                .expect("todo author declares its result"),
        )?;
        let prepared = prepare_registration(
            pl_tool::todo::TOOL_UPDATE_TODO_LIST,
            todo.definition(),
            ToolCallPolicy::DirectOnly,
        )?;
        registrations.push(
            prepared
                .attach(ToolHandle::new(todo.attach(pl_tool::todo::TodoUpdateTool)))
                .with_extension_updates()
                .deferred(),
        );
        // Every standard catalog has discoverable operations, even without optional capabilities.
        let discover = pl_tool::discovery::DiscoverTools::prepare()?;
        let prepared = prepare_registration(
            "discover_tools",
            discover.definition(),
            ToolCallPolicy::DirectOnly,
        )?;
        registrations.push(
            prepared
                .attach(ToolHandle::new(
                    discover.attach(pl_tool::discovery::DiscoverTools),
                ))
                .with_tool_discovery(),
        );
        super::host_task_tools::list(&mut super::host_task_tools::NativeTaskTools(
            &mut registrations,
        ))?;
        registrations.push(sleep_registration()?);
        super::host_task_tools::controls(&mut super::host_task_tools::NativeTaskTools(
            &mut registrations,
        ))?;
        for kind in pl_tool::session_note::SessionNoteToolKind::all() {
            let definition = ThreadBuiltin::Note(*kind).declaration();
            let prepared =
                prepare_registration(definition.name(), &definition, ToolCallPolicy::DirectOnly)?;
            let registration = pl_tool::session_note::registration(*kind, prepared, definition);
            use pl_tool::session_note::SessionNoteToolKind;
            registrations.push(match kind {
                SessionNoteToolKind::Read | SessionNoteToolKind::Search => registration
                    .with_exposure(ToolExposure::NestedOnly { parallel: false })
                    .deferred(),
                SessionNoteToolKind::Write | SessionNoteToolKind::ApplyPatch => {
                    registration.deferred()
                }
            });
        }
        Ok(Self {
            command_processes: commands,
            approval_policies: Default::default(),
            registrations,
            store,
            capabilities,
        })
    }

    /// Installs fresh Git tool instances over shared execution and credential services.
    ///
    /// # Errors
    /// Returns model declaration or registry errors.
    pub fn with_git<
        B: pl_tool::execution::ExecutionBackend + 'static,
        P: pl_tool::git::GitCredentialProvider + 'static,
    >(
        mut self,
        binding: StudioGitBinding<B, P>,
    ) -> Result<Self, ThreadAssemblyError>
    where
        B::Error: Into<Box<dyn std::error::Error + Send + Sync>>,
    {
        host_workspace_tools::git(
            &mut NativeWorkspaceSink(&mut self.registrations),
            self.capabilities.git,
            binding,
        )?;
        Ok(self)
    }

    /// Installs independent image generation over the selected account backend and media host.
    ///
    /// The caller resolves the backend from the current directory observation, so an absent
    /// service capability, online image model or credential never reaches this builder.
    ///
    /// # Errors
    /// Returns service construction, declaration encoding or registry errors.
    pub fn with_image_generation<H: pl_tool::media::ToolMediaHost + 'static>(
        mut self,
        backend: pl_model::config::ImageGenerationBackend,
        media: std::sync::Arc<H>,
    ) -> Result<Self, ThreadAssemblyError> {
        let adapter =
            prepare_native_tool::<pl_tool::image_generation::ThreadImageGenerationTool<H>>()?
                .with_output_schema(
                    pl_tool::image_generation::ThreadImageGenerationTool::<H>::declaration()
                        .output_schema()
                        .cloned()
                        .expect("image generation author declares its result"),
                )?;
        let declaration = prepare_registration(
            adapter.definition().name(),
            adapter.definition(),
            ToolCallPolicy::DirectOnly,
        )?;
        let client =
            pl_model_openai::images::ImagesClient::new(backend.endpoint).map_err(|error| {
                ThreadAssemblyError::Resource {
                    operation: "bind image generation",
                    source: Box::new(error),
                }
            })?;
        self.registrations.push(
            declaration
                .attach(ToolHandle::new(adapter.attach(
                    pl_tool::image_generation::ThreadImageGenerationTool::new(
                        client,
                        backend.model,
                        backend.account_id.to_string(),
                        media,
                    ),
                )))
                .with_background_request(|_| true)
                .with_exposure(ToolExposure::NestedOnly { parallel: false })
                .deferred(),
        );
        Ok(self)
    }

    /// Installs per-call Skill discovery over fixed workspace/configuration and Providers.
    ///
    /// # Errors
    /// Returns declaration encoding or registry errors.
    pub fn with_skills(
        mut self,
        sources: pl_tool::skill::SkillDiscoverySources,
    ) -> Result<Self, ThreadAssemblyError> {
        host_workspace_tools::skills(
            &mut NativeWorkspaceSink(&mut self.registrations),
            self.capabilities.skills,
            sources,
        )?;
        Ok(self)
    }

    /// Adds project Skill mutations only for an explicitly local writable binding.
    ///
    /// # Errors
    /// Returns declaration or tool registration failures.
    pub fn with_local_skill_management(
        mut self,
        catalog: Arc<pl_tool::skill::FrozenSkillCatalog>,
        workspace: pl_tool::workspace::ToolWorkspace,
    ) -> Result<Self, ThreadAssemblyError> {
        host_workspace_tools::local_skill_management(
            &mut NativeWorkspaceSink(&mut self.registrations),
            self.capabilities.skills,
            true,
            catalog,
            workspace,
        )?;
        Ok(self)
    }

    pub fn with_bot_tools(
        mut self,
        runtime: crate::bots::BotRuntime,
        workspace_id: String,
    ) -> Result<Self, ThreadAssemblyError> {
        let host = std::sync::Arc::new(crate::bots::StudioBotSessionHost { runtime });
        for kind in [
            pl_tool::bots::BotToolKind::ListBots,
            pl_tool::bots::BotToolKind::ListConversations,
            pl_tool::bots::BotToolKind::ReadMessages,
            pl_tool::bots::BotToolKind::SendMessage,
        ] {
            let definition = kind.declaration();
            let declaration =
                prepare_registration(definition.name(), &definition, ToolCallPolicy::DirectOnly)?;
            let tool = pl_tool::bots::ThreadBotTool::new(
                host.clone(),
                kind,
                workspace_id.clone(),
                definition,
            );
            let registration = tool.registration(declaration);
            let registration = match kind {
                pl_tool::bots::BotToolKind::SendMessage => registration,
                _ => registration.with_exposure(ToolExposure::NestedOnly { parallel: false }),
            };
            self.registrations.push(registration.deferred());
        }
        Ok(self)
    }

    /// Binds language-service tools to the selected physical workspace without rebuilding them each Turn.
    ///
    /// # Errors
    /// Returns declaration encoding or registration errors.
    pub async fn with_lsp(
        mut self,
        registry: pl_lsp::runtime::LspRuntimeRegistry,
        paths: pl_tool::lsp::LspPathBinding,
    ) -> Result<Self, ThreadAssemblyError> {
        host_workspace_tools::lsp(
            &mut NativeWorkspaceSink(&mut self.registrations),
            self.capabilities.lsp,
            registry,
            paths,
            host_workspace_tools::LspReadiness::ReadyOnly,
        )
        .await?;
        Ok(self)
    }

    /// Adds host-selected file, MCP, LSP or product tools before transferring the complete catalog.
    pub fn with_tools(mut self, tools: impl IntoIterator<Item = Registration>) -> Self {
        self.registrations.extend(tools);
        self
    }

    pub(crate) fn into_registrations(self) -> Vec<Registration> {
        lua_registrations(self.registrations)
    }

    /// Transfers this catalog and reader into the one assembly specification.
    pub fn install(self, mut spec: StudioThreadSpec) -> StudioThreadSpec {
        spec.tools.extend(lua_registrations(self.registrations));
        spec.resources = ResourceAccess::new(self.store);
        spec
    }
}

fn sleep_registration() -> Result<Registration, ThreadAssemblyError> {
    let sleep = prepare_native_tool::<pl_tool::session::SleepTool>()?
        .with_output_schema(pl_agent_tool::typed::output_schema_for::<String>())?;
    Ok(
        prepare_registration("sleep", sleep.definition(), ToolCallPolicy::DirectOnly)?
            .attach(ToolHandle::new(sleep.attach(pl_tool::session::SleepTool)))
            .with_presentation_contract(ToolPresentationContract::new("builtin.sleep@1"))
            .with_background_request(pl_tool::session::SleepTool::requests_background)
            .deferred(),
    )
}

/// Adds the Lua entry point when at least one family selected a nested binding.
fn lua_registrations(mut registrations: Vec<Registration>) -> Vec<Registration> {
    if !registrations
        .iter()
        .any(|registration| registration.exposure() != ToolExposure::TopLevelOnly)
    {
        return registrations;
    }
    let tool = pl_tool::lua::LuaTool::new();
    use pl_agent_tool::Tool;
    let prepared = prepare_registration("exec", tool.definition(), ToolCallPolicy::DirectOnly)
        .expect("static Lua registration");
    registrations.push(
        prepared
            .attach(ToolHandle::new(tool))
            .with_nested_calls()
            .with_background_request(pl_tool::lua::LuaTool::requests_background),
    );
    registrations
}

fn media_tools<B: pl_tool::workspace_file::WorkspaceFileBackend + 'static>(
    backend: Arc<B>,
    workspace: pl_tool::workspace::ToolWorkspace,
    media: Arc<super::media::MediaHost>,
) -> Result<Vec<Registration>, ThreadAssemblyError> {
    let mut tools = Vec::new();
    let view_image =
        prepare_native_tool::<pl_tool::image::ThreadViewImageTool<B, super::media::MediaHost>>()?
            .with_output_schema(
            pl_tool::image::thread_view_image_tool_definition()
                .output_schema()
                .cloned()
                .expect("image author declares its result"),
        )?;
    let view_registration = prepare_registration(
        "view_image",
        view_image.definition(),
        ToolCallPolicy::DirectOnly,
    )?;
    let show_files = prepare_native_tool::<
        pl_tool::file_display::ThreadShowFilesTool<B, super::media::MediaHost>,
    >()?
    .with_output_schema(
        pl_tool::file_display::thread_show_files_tool_definition()
            .output_schema()
            .cloned()
            .expect("file display author declares its result"),
    )?;
    let show_registration = prepare_registration(
        "show_files",
        show_files.definition(),
        ToolCallPolicy::DirectOnly,
    )?;
    tools.push(
        view_registration
            .attach(ToolHandle::new(view_image.attach(
                pl_tool::image::ThreadViewImageTool::new(backend.clone(), media.clone()),
            )))
            .with_presentation_contract(ToolPresentationContract::new("builtin.view_image@1"))
            .with_authorization(workspace.authorization())
            .with_exposure(ToolExposure::Dual { parallel: false })
            .deferred(),
    );
    tools.push(
        show_registration
            .attach(ToolHandle::new(show_files.attach(
                pl_tool::file_display::ThreadShowFilesTool::new(backend.clone(), media),
            )))
            .with_presentation_contract(ToolPresentationContract::new(
                pl_tool::file_display::FILE_DISPLAY_PRESENTATION,
            ))
            .with_authorization(workspace.authorization())
            .foreground_coexisting()
            .with_exposure(ToolExposure::Dual { parallel: false })
            .deferred(),
    );
    Ok(tools)
}

/// Native-only policy projection, after the shared family has selected its author.
struct NativeWorkspaceSink<'a>(&'a mut Vec<Registration>);
struct PreparedNativeWorkspace {
    registration: pl_core::tool::opaque::PreparedRegistration,
    metadata: HostToolMetadata,
}
impl HostWorkspaceSink for NativeWorkspaceSink<'_> {
    type Prepared = PreparedNativeWorkspace;
    type Error = ThreadAssemblyError;
    fn prepare(
        &mut self,
        definition: &pl_agent_tool::ToolDefinition,
        metadata: HostToolMetadata,
    ) -> Result<Self::Prepared, Self::Error> {
        let registration = prepare_registration(definition.name(), definition, metadata.policy)?;
        Ok(PreparedNativeWorkspace {
            registration,
            metadata,
        })
    }
    fn attach<T>(&mut self, prepared: Self::Prepared, author: T)
    where
        T: pl_agent_tool::Tool<
                Input = pl_core::context::OpaquePayload,
                Context = pl_tool::invocation::WorkspaceInvocation,
                Output = pl_core::tool::ToolOutput,
                Error = pl_core::tool::opaque::ToolError,
            >,
    {
        let PreparedNativeWorkspace {
            registration,
            metadata,
        } = prepared;
        let author = pl_tool::binding::NativeWorkspaceTool::new(author);
        let author = if metadata.native_skill_view_effect {
            author.with_skill_view_effect()
        } else {
            author
        };
        let mut registration = registration.attach(ToolHandle::new(author));
        if let Some(contract) = metadata.presentation {
            registration =
                registration.with_presentation_contract(ToolPresentationContract::new(contract));
        }
        if let Some(authorization) = metadata.authorization {
            registration = registration.with_authorization(authorization);
        }
        registration = match metadata.scheduling {
            HostScheduling::Default => registration,
            HostScheduling::BackgroundIf(requested) => {
                registration.with_background_request(requested)
            }
            HostScheduling::Foreground => registration.foreground(),
            HostScheduling::ForegroundCoexisting => registration.foreground_coexisting(),
        };
        if metadata.deferred {
            registration = registration.deferred();
        }
        if metadata.native_skill_view_effect {
            registration = registration.with_extension_updates();
        }
        self.0.push(registration.with_exposure(metadata.exposure));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pl_core::{
        context::OpaquePayload,
        model::{
            DynModelSession, ModelError, ModelRequest, ModelSession, ModelStepOutput,
            ModelToolCall, PreparedModelCall,
        },
        thread::{
            StepInput, ThreadHandle, ToolDispatch, ToolOutcome, task::TaskCancellationReceipt,
        },
    };
    use tokio_util::sync::CancellationToken;

    struct ObserveCatalog {
        after_discovery: bool,
    }
    impl ModelSession for ObserveCatalog {
        async fn prepare(
            &mut self,
            request: ModelRequest,
        ) -> Result<PreparedModelCall, ModelError> {
            let names = request
                .tools
                .iter()
                .map(|tool| tool.tool_id.as_str())
                .collect::<Vec<_>>();
            let tool_calls = if self.after_discovery {
                assert_eq!(names, ["exec", "get_tool_task", "sleep"]);
                vec![ModelToolCall {
                    call_id: "timer".into(),
                    tool_id: "sleep".into(),
                    arguments: OpaquePayload::new("application/json", 1, r#"{"durationMs":60000}"#)
                        .unwrap(),
                    presentation_contract: None,
                    rejection: None,
                }]
            } else {
                assert_eq!(names, ["exec", "get_tool_task"]);
                self.after_discovery = true;
                Vec::new()
            };
            Ok(PreparedModelCall::new(async move {
                Ok(ModelStepOutput {
                    attempt_id: request.attempt_id,
                    base_context_revision: request.context.revision,
                    tool_calls,
                    content: vec![],
                    turn_action: Default::default(),
                    private_context: None,
                    usage: Default::default(),
                })
            }))
        }
        async fn close(&mut self) -> Result<(), ModelError> {
            Ok(())
        }
    }

    #[tokio::test]
    async fn studio_catalog_reveals_sleep_as_a_cancellable_top_level_task() -> anyhow::Result<()> {
        let mut registrations = vec![sleep_registration()?];
        super::super::host_task_tools::controls(
            &mut super::super::host_task_tools::NativeTaskTools(&mut registrations),
        )?;
        // Keep this probe focused on discovery, direct query, and the timer.
        registrations.retain(|tool| matches!(tool.tool_id(), "get_tool_task" | "sleep"));
        let thread = ThreadHandle::start(
            "studio-sleep-exposure".into(),
            DynModelSession::new(ObserveCatalog {
                after_discovery: false,
            }),
        )?;
        thread
            .register_tools(lua_registrations(registrations))
            .await?;
        for attempt in ["first", "discovered"] {
            if attempt == "discovered" {
                thread.reveal_tools(vec!["sleep".into()]).await?;
            }
            thread
                .step(StepInput {
                    turn_id: "turn".into(),
                    attempt_id: attempt.into(),
                    content: vec![],
                    cancellation: CancellationToken::new(),
                })
                .await?;
        }
        let ToolDispatch::Running(timer) = thread
            .execute_tool("timer".into(), CancellationToken::new())
            .await?
        else {
            panic!("direct sleep must return a background task receipt");
        };
        assert_eq!(timer.id, "task:timer");
        assert_eq!(
            thread.cancel_task(timer.id.clone()).await?,
            TaskCancellationReceipt::Requested
        );
        let delivery = tokio::time::timeout(
            std::time::Duration::from_secs(5),
            thread.wait_task(&timer.id, CancellationToken::new()),
        )
        .await??;
        assert!(matches!(delivery.outcome, ToolOutcome::Cancelled));
        thread.close().await?;
        Ok(())
    }

    struct FileCatalogProbe;
    impl ModelSession for FileCatalogProbe {
        async fn prepare(
            &mut self,
            request: ModelRequest,
        ) -> Result<PreparedModelCall, ModelError> {
            let attempt = request.attempt_id.as_str();
            let names = request
                .tools
                .iter()
                .map(|tool| tool.tool_id.as_str())
                .collect::<Vec<_>>();
            let file_tools = [
                "apply_patch",
                "cancel_tool_task",
                "discover_tools",
                "exec",
                "get_tool_task",
                "wait",
            ];
            match attempt {
                "first" => assert_eq!(names, file_tools),
                "discovered" => assert_eq!(
                    names,
                    [
                        "apply_patch",
                        "cancel_tool_task",
                        "discover_tools",
                        "exec",
                        "finish_turn",
                        "get_tool_task",
                        "show_files",
                        "view_image",
                        "wait"
                    ]
                ),
                "review" => assert_eq!(
                    names,
                    [
                        "cancel_tool_task",
                        "discover_tools",
                        "exec",
                        "finish_turn",
                        "get_tool_task",
                        "wait"
                    ]
                ),
                _ => panic!("unexpected attempt {attempt}"),
            }
            if let Some(finish) = request
                .tools
                .iter()
                .find(|tool| tool.tool_id == "finish_turn")
            {
                let pl_agent_tool::InputFormat::JsonSchema(schema) = finish.definition.input()
                else {
                    panic!("finish_turn must have a JSON schema");
                };
                assert_eq!(
                    schema["properties"].get("review").is_some(),
                    attempt == "review"
                );
            }
            let tool_calls = (attempt == "discovered").then(|| ModelToolCall {
                call_id: "stat".into(),
                tool_id: "exec".into(),
                arguments: OpaquePayload::new(
                    "application/json",
                    1,
                    r#"{"code":"return tools.stat_path(args).exists","args":{"path":"fixture.txt"}}"#,
                ).unwrap(),
                presentation_contract: None,
                rejection: None,
            });
            Ok(PreparedModelCall::new(async move {
                Ok(ModelStepOutput {
                    attempt_id: request.attempt_id,
                    base_context_revision: request.context.revision,
                    tool_calls: tool_calls.into_iter().collect(),
                    content: vec![],
                    turn_action: Default::default(),
                    private_context: None,
                    usage: Default::default(),
                })
            }))
        }

        async fn close(&mut self) -> Result<(), ModelError> {
            Ok(())
        }
    }

    #[tokio::test]
    async fn studio_catalog_exposes_file_only_and_review_tools_at_their_own_boundaries()
    -> anyhow::Result<()> {
        use pl_tool::workspace::{
            AgentWorkspace, ToolCapabilityConfig, ToolWorkspace, WorkspaceMutability,
        };

        let root = tempfile::tempdir()?;
        std::fs::write(root.path().join("fixture.txt"), b"Studio")?;
        let execution = pl_tool::command::WorkspaceExecutionBinding::new(
            pl_remote_helper::Executor::local()?,
            root.path().to_str().unwrap(),
        )?;
        let thread = ThreadHandle::start(
            "studio-file-catalog".into(),
            DynModelSession::new(FileCatalogProbe),
        )?;
        let file_ids = [
            "stat_path",
            "create_directory",
            "delete_path",
            "copy_path",
            "move_path",
            "write_file",
        ];
        let media_ids = ["show_files", "view_image"];
        for (attempt, workspace_files) in [("first", true), ("discovered", true), ("review", false)]
        {
            if attempt != "discovered" {
                let mut tools = StudioThreadTools::with_command_processes(
                    StudioWorkspaceTools {
                        binding: StudioCommandBinding {
                            commands: execution.commands(
                                pl_tool::environment::ExecutionEnvironment::detect_local(),
                            ),
                            workspace: ToolWorkspace::new(AgentWorkspace::confined(
                                root.path(),
                                WorkspaceMutability::ReadWrite,
                            )),
                            access: CommandAccess::WorkspaceOnly,
                        },
                        store: FileResourceStore::new(root.path().join("resources")),
                        host_scratch: root.path().join("scratch"),
                        capabilities: ToolCapabilityConfig {
                            exec: false,
                            workspace_files,
                            skills: false,
                            mcp: false,
                            lsp: false,
                            ask_user: false,
                            git: false,
                        },
                    },
                    None,
                )
                .await?;
                if attempt == "review" {
                    tools.configure_review_finish(pl_tool::finish_turn::ReviewAuthority {
                        feedback_prefix: "review fixture".into(),
                    })?;
                }
                thread.register_tools(tools.into_registrations()).await?;
            }
            if attempt == "discovered" {
                thread
                    .reveal_tools(
                        file_ids
                            .into_iter()
                            .chain(media_ids)
                            .chain(["finish_turn"])
                            .map(str::to_owned)
                            .collect(),
                    )
                    .await?;
            }
            if attempt == "review" {
                for id in file_ids.into_iter().chain(media_ids).chain(["apply_patch"]) {
                    assert!(matches!(
                        thread.reveal_tools(vec![id.into()]).await,
                        Err(pl_core::thread::ThreadError::Registry(
                            pl_core::tool::opaque::RegistryError::UnknownIdentity(_)
                        ))
                    ));
                }
            }
            thread
                .step(StepInput {
                    turn_id: attempt.into(),
                    attempt_id: attempt.into(),
                    content: vec![],
                    cancellation: CancellationToken::new(),
                })
                .await?;
            if attempt == "discovered" {
                let ToolDispatch::Completed(output) = thread
                    .execute_tool("stat".into(), CancellationToken::new())
                    .await?
                else {
                    panic!("Lua stat must complete in the foreground");
                };
                assert_eq!(output.data().unwrap()["output"], "true");
            }
        }
        thread.close().await?;
        Ok(())
    }
}
