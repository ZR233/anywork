//! Creation-time standard catalog; the resulting registrations belong exclusively to core Thread.
use super::host_workspace_tools::{self, HostScheduling, HostToolMetadata, HostWorkspaceSink};
use super::{StudioThreadSpec, ThreadAssemblyError};
use crate::resource_store::FileResourceStore;
use any_agent::{
    context::ResourceAccess,
    model::ToolPresentationContract,
    tool::opaque::{Registration, ToolExposure},
};
use pl_agent_tool::ToolHandle;
use pl_tool::binding::{ToolCallPolicy, prepare_native_tool, prepare_registration};
use pl_tool::thread_catalog::ThreadBuiltin;
use std::sync::Arc;

/// Frozen physical routes and the dedicated workspace file binding.
#[derive(Debug)]
pub struct StudioCommandBinding {
    pub execution: pl_tool::command::WorkspaceExecutionBinding,
    pub domains: Arc<pl_tool::execution_domain::ThreadExecutionDomains>,
}

/// Explicit Git resources and allowed operation kinds selected by the product host.
#[derive(Debug)]
pub struct StudioGitBinding<B, P> {
    pub config: pl_tool::git::GitWorkspaceConfig,
    pub backend: Arc<B>,
    pub credentials: Arc<P>,
    pub kinds: Vec<pl_tool::git::GitToolKind>,
    pub authorization: any_agent::tool::opaque::ToolAuthorization,
}

/// Physical resources and capability policy resolved from one Studio configuration snapshot.
#[derive(Debug)]
pub struct StudioWorkspaceTools {
    pub binding: StudioCommandBinding,
    pub store: FileResourceStore,
    pub capabilities: pl_tool::workspace::ToolCapabilityConfig,
}

/// Ready-to-transfer instances and their matching resource reader.
#[derive(Debug)]
pub struct StudioThreadTools {
    pub(crate) registrations: Vec<Registration>,
    pub(crate) execution_facts: Vec<any_agent::thread::RuntimeFact>,
    pub(crate) approval_policies: std::collections::BTreeMap<
        String,
        any_agent::tool::execution_policy::ExecutionPolicyHandle,
    >,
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
    #[cfg(test)]
    pub fn selected(store: FileResourceStore, registrations: Vec<Registration>) -> Self {
        Self {
            execution_facts: Vec::new(),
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
        commands: Option<host_workspace_tools::CommandProcesses>,
    ) -> Result<Self, ThreadAssemblyError> {
        let StudioWorkspaceTools {
            binding,
            store,
            capabilities,
            ..
        } = options;
        let mut registrations = Vec::new();
        let workspace = binding.domains.workspace().clone();
        let execution_facts = crate::agent_host::tools::execution_facts(&binding.domains);
        let resources = host_workspace_tools::workspace(
            &mut NativeWorkspaceSink(&mut registrations),
            binding,
            &capabilities,
            commands,
        )?;
        if capabilities.workspace_files {
            registrations.extend(media_tools(
                resources.files,
                workspace,
                Arc::new(super::media::MediaHost(store.clone())),
            )?);
        }
        if capabilities.ask_user {
            let ask_user = prepare_native_tool::<pl_tool::request_user_input::AskUserTool>()?;
            let prepared = prepare_registration(
                "request_user_input",
                ask_user.definition(),
                ToolCallPolicy::DirectOnly,
            )?;
            registrations.push(
                prepared
                    .attach(ToolHandle::new(
                        ask_user.attach(pl_tool::request_user_input::AskUserTool),
                    ))
                    .with_interactions(),
            );
        }
        let definition = ThreadBuiltin::FinishTurn.declaration();
        let prepared =
            prepare_registration(definition.name(), &definition, ToolCallPolicy::DirectOnly)?;
        registrations.push(pl_tool::finish_turn::registration(prepared, definition).deferred());
        registrations.push(crate::agent_host::tools::todo()?);
        registrations.push(crate::agent_host::tools::discovery()?);
        super::host_task_tools::list(&mut super::host_task_tools::NativeTaskTools(
            &mut registrations,
        ))?;
        registrations.push(sleep_registration()?);
        super::host_task_tools::controls(&mut super::host_task_tools::NativeTaskTools(
            &mut registrations,
        ))?;
        crate::agent_host::tools::session_notes(&mut registrations)?;
        Ok(Self {
            execution_facts,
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
        runtime: crate::connectors::manager::ConnectorManager,
        workspace_id: String,
    ) -> Result<Self, ThreadAssemblyError> {
        let host =
            std::sync::Arc::new(crate::connectors::manager::StudioBotSessionHost { runtime });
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
    let sleep = prepare_native_tool::<any_agent::control::sleep::SleepTool>()?
        .with_output_schema(pl_agent_tool::typed::output_schema_for::<String>())?;
    Ok(
        prepare_registration("sleep", sleep.definition(), ToolCallPolicy::DirectOnly)?
            .attach(ToolHandle::new(
                sleep.attach(any_agent::control::sleep::SleepTool),
            ))
            .with_presentation_contract(ToolPresentationContract::new("builtin.sleep@1"))
            .with_background_request(any_agent::control::sleep::SleepTool::requests_background)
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
    let prepared = prepare_registration(
        pl_tool::lua::TOOL_RUN_CODE,
        tool.definition(),
        ToolCallPolicy::DirectOnly,
    )
    .expect("static Lua registration");
    registrations.push(
        prepared
            .attach(ToolHandle::new(tool))
            .with_presentation_contract(ToolPresentationContract::new("builtin.run_code@1"))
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
pub(crate) struct NativeWorkspaceSink<'a>(pub(crate) &'a mut Vec<Registration>);
pub(crate) struct PreparedNativeWorkspace {
    registration: any_agent::tool::opaque::PreparedRegistration,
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
                Input = any_agent::context::OpaquePayload,
                Context = pl_tool::invocation::WorkspaceInvocation,
                Output = any_agent::tool::ToolOutput,
                Error = any_agent::tool::opaque::ToolError,
            >,
    {
        let PreparedNativeWorkspace {
            registration,
            metadata,
        } = prepared;
        let author = pl_tool::binding::NativeWorkspaceTool::new(author);
        let author = if metadata.records_skill_view {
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
            HostScheduling::HandoffAfter(window) => registration.with_handoff_after(window),
        };
        if metadata.deferred {
            registration = registration.deferred();
        }
        if metadata.records_skill_view {
            registration = registration.with_extension_updates();
        }
        self.0.push(registration.with_exposure(metadata.exposure));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use any_agent::{
        context::OpaquePayload,
        model::{
            DynModelSession, ModelError, ModelRequest, ModelSession, ModelStepOutput,
            ModelToolCall, PreparedModelCall,
        },
        thread::{AgentHost, StepInput, ToolDispatch, ToolOutcome, task::TaskCancellationReceipt},
    };
    #[cfg(target_os = "linux")]
    use anyhow::Context as _;
    use tokio_util::sync::CancellationToken;

    #[cfg(target_os = "linux")]
    struct HostProcessModel;

    #[cfg(target_os = "linux")]
    impl ModelSession for HostProcessModel {
        async fn prepare(
            &mut self,
            request: ModelRequest,
        ) -> Result<PreparedModelCall, ModelError> {
            let (call_id, tool_id, arguments) = match request.attempt_id.as_str() {
                "start" => (
                    "host-command",
                    "exec_command",
                    serde_json::json!({
                        "domain": "host", "command": "cat; printf host-done",
                        "interactive": true, "background": true, "timeoutSeconds": 30
                    }),
                ),
                "eof" => (
                    "host-eof",
                    "write_stdin",
                    serde_json::json!({
                        "taskId": "task:host-command", "chars": "host-input\n", "closeStdin": true
                    }),
                ),
                "denied" => (
                    "revoked-workspace",
                    "exec_command",
                    serde_json::json!({
                        "command": "printf forbidden > denied",
                        "background": true, "timeoutSeconds": 10
                    }),
                ),
                other => panic!("unexpected attempt {other}"),
            };
            Ok(PreparedModelCall::new(async move {
                Ok(ModelStepOutput {
                    attempt_id: request.attempt_id,
                    base_context_revision: request.context.revision,
                    tool_calls: vec![ModelToolCall {
                        call_id: call_id.into(),
                        tool_id: tool_id.into(),
                        arguments: OpaquePayload::new("application/json", 1, arguments.to_string())
                            .unwrap(),
                        presentation_contract: None,
                        rejection: None,
                    }],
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

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn host_process_survives_rejected_catalog_offline_workspace_and_reconnect()
    -> anyhow::Result<()> {
        use any_agent::thread::{RuntimeBinding, RuntimeBundle, RuntimeTools};
        use pl_tool::{
            execution_domain::{
                ExecutionDomainId, ExecutionDomainLease, ExecutionDomainStatus,
                ThreadExecutionDomains,
            },
            workspace::{AgentWorkspace, SessionFiles, ToolCapabilityConfig, ToolWorkspace},
        };

        let root = tempfile::tempdir()?;
        let host_root = tempfile::tempdir()?;
        let store = FileResourceStore::new(root.path().join("resources"));
        let manager = Arc::new(pl_tool::command::CommandProcessManager::unbound());
        let workspace_authorization = any_agent::tool::opaque::ToolAuthorization::unique();
        let thread = AgentHost::start(
            "host-process-refresh".into(),
            DynModelSession::new(HostProcessModel),
        )?;
        let result: anyhow::Result<()> = async {
            for (generation, offline, current) in [
                ("initial", false, true),
                ("rejected", false, false),
                ("offline", true, true),
                ("reconnected", false, true),
            ] {
                if generation == "rejected" {
                    workspace_authorization.revoke();
                    thread
                        .step(StepInput {
                            turn_id: "turn".into(),
                            attempt_id: "denied".into(),
                            content: vec![],
                            cancellation: CancellationToken::new(),
                        })
                        .await?;
                    let _ = thread
                        .execute_tool("revoked-workspace".into(), CancellationToken::new())
                        .await;
                    let denied = tokio::time::timeout(
                        std::time::Duration::from_secs(10),
                        thread.wait_task("task:revoked-workspace", CancellationToken::new()),
                    )
                    .await??;
                    anyhow::ensure!(
                        matches!(denied.outcome, ToolOutcome::Failed(_)),
                        "the already-frozen workspace route accepted a revoked lease"
                    );
                    anyhow::ensure!(
                        !root.path().join("denied").exists(),
                        "revoked workspace command started"
                    );
                }
                // Each candidate has a different workspace executor generation.
                let execution = pl_tool::command::WorkspaceExecutionBinding::new(
                    pl_remote_helper::Executor::local()?,
                    root.path().to_str().unwrap(),
                )?;
                let host = pl_tool::command::WorkspaceExecutionBinding::new(
                    pl_remote_helper::Executor::local()?,
                    host_root.path().to_str().unwrap(),
                )?;
                let workspace = ToolWorkspace::new(AgentWorkspace::local(root.path()));
                let mut domains = ThreadExecutionDomains::single(
                    workspace,
                    ExecutionDomainLease::new(
                        execution.clone(),
                        "local",
                        Some(SessionFiles::new("workspace-process-refresh")),
                    )
                    .with_authorization(if generation == "initial" || generation == "rejected" {
                        workspace_authorization.clone()
                    } else {
                        any_agent::tool::opaque::ToolAuthorization::unique()
                    })
                    .with_executor_commands(
                        pl_tool::environment::ExecutionEnvironment::detect_local(),
                        Default::default(),
                        Arc::new(store.command_archive(
                            Arc::new(execution.files()),
                            root.path().join("transfer"),
                        )),
                    ),
                    "Workspace",
                    Some("local".into()),
                );
                if offline {
                    let mut summary = domains.summaries().next().unwrap().clone();
                    summary.status =
                        ExecutionDomainStatus::Unavailable("fixture disconnect".into());
                    domains = ThreadExecutionDomains::unavailable_workspace(
                        domains.workspace().clone(),
                        summary,
                    )?;
                }
                let host_files = host.files();
                domains =
                    domains.with_domain(
                        ExecutionDomainId::new("host")?,
                        ExecutionDomainLease::new(
                            host,
                            "local",
                            Some(SessionFiles::flat("host-process-refresh")),
                        )
                        .with_executor_commands(
                            pl_tool::environment::ExecutionEnvironment::detect_local(),
                            Default::default(),
                            Arc::new(store.command_archive(
                                Arc::new(host_files),
                                root.path().join("transfer"),
                            )),
                        ),
                        "Studio host",
                        Some("local".into()),
                        None,
                    )?;
                let tools = StudioThreadTools::with_command_processes(
                    StudioWorkspaceTools {
                        binding: StudioCommandBinding {
                            execution,
                            domains: Arc::new(domains),
                        },
                        store: store.clone(),
                        capabilities: ToolCapabilityConfig {
                            exec: true,
                            workspace_files: false,
                            skills: false,
                            mcp: false,
                            lsp: false,
                            ask_user: false,
                            git: false,
                        },
                    },
                    Some(manager.clone()),
                )
                .await?;
                let facts = tools.execution_facts.clone();
                let snapshot = thread.snapshot();
                let receipt = thread
                    .apply_runtime_update(RuntimeBundle {
                        base: thread.runtime_bundle_base(&snapshot),
                        desired: generation.into(),
                        model: None,
                        require_idle: false,
                        wait_for_model_before_input: false,
                        model_context_revision: None,
                        tools: Some(RuntimeTools {
                            registrations: tools.into_registrations(),
                            binding: RuntimeBinding::new(()),
                            facts,
                        }),
                        application: None,
                        is_current: Arc::new(move || current),
                    })
                    .await;
                if !current {
                    let rejected = match receipt {
                        Ok(receipt) => receipt.installed().await.is_err(),
                        Err(_) => true,
                    };
                    anyhow::ensure!(rejected, "obsolete candidate installed");
                    continue;
                }
                receipt?.installed().await?;
                if generation == "initial" {
                    thread
                        .step(StepInput {
                            turn_id: "turn".into(),
                            attempt_id: "start".into(),
                            content: vec![],
                            cancellation: CancellationToken::new(),
                        })
                        .await?;
                    anyhow::ensure!(
                        matches!(
                            thread
                                .execute_tool("host-command".into(), CancellationToken::new())
                                .await?,
                            ToolDispatch::Running(_)
                        ),
                        "host command did not retain a background task"
                    );
                }
            }
            thread
                .step(StepInput {
                    turn_id: "turn".into(),
                    attempt_id: "eof".into(),
                    content: vec![],
                    cancellation: CancellationToken::new(),
                })
                .await?;
            thread
                .execute_tool("host-eof".into(), CancellationToken::new())
                .await?;
            let delivery = tokio::time::timeout(
                std::time::Duration::from_secs(10),
                thread.wait_task("task:host-command", CancellationToken::new()),
            )
            .await??;
            anyhow::ensure!(
                matches!(delivery.outcome, ToolOutcome::Succeeded),
                "host task failed after workspace replacement: {:?}",
                delivery.outcome
            );
            let output = delivery.output.data().context("host command result")?;
            anyhow::ensure!(output["stdout"] == "host-input\nhost-done", "{output}");
            anyhow::ensure!(output["execution"]["domain"] == "host", "{output}");
            Ok(())
        }
        .await;
        manager.close().await;
        let closed = thread.close().await;
        result?;
        closed?;
        Ok(())
    }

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
                assert_eq!(names, ["get_tool_task", "run_code", "sleep"]);
                vec![ModelToolCall {
                    call_id: "timer".into(),
                    tool_id: "sleep".into(),
                    arguments: OpaquePayload::new("application/json", 1, r#"{"durationMs":60000}"#)
                        .unwrap(),
                    presentation_contract: None,
                    rejection: None,
                }]
            } else {
                assert_eq!(names, ["get_tool_task", "run_code"]);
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
        let thread = AgentHost::start(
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
                "get_tool_task",
                "run_code",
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
                        "finish_turn",
                        "get_tool_task",
                        "run_code",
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
                        "finish_turn",
                        "get_tool_task",
                        "run_code",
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
                call_id: "patch_in_lua".into(),
                tool_id: "run_code".into(),
                arguments: OpaquePayload::new(
                    "application/json",
                    1,
                    r#"{"code":"return tools.apply_patch(args.patch).added[1] == 'added.txt'","args":{"patch":"*** Begin Patch\n*** Add File: added.txt\n+hi\n*** End Patch"}}"#,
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
        let thread = AgentHost::start(
            "studio-file-catalog".into(),
            DynModelSession::new(FileCatalogProbe),
        )?;
        let media_ids = ["show_files", "view_image"];
        for (attempt, workspace_files) in [("first", true), ("discovered", true), ("review", false)]
        {
            if attempt != "discovered" {
                let mut tools = StudioThreadTools::with_command_processes(
                    StudioWorkspaceTools {
                        binding: StudioCommandBinding {
                            execution: execution.clone(),
                            domains: Arc::new(
                                pl_tool::execution_domain::ThreadExecutionDomains::single(
                                    ToolWorkspace::new(AgentWorkspace::confined(
                                        root.path(),
                                        WorkspaceMutability::ReadWrite,
                                    )),
                                    pl_tool::execution_domain::ExecutionDomainLease::new(
                                        execution.clone(),
                                        "local",
                                        None,
                                    ),
                                    "Workspace",
                                    Some("local".into()),
                                )
                                .with_local_host_alias()?,
                            ),
                        },
                        store: FileResourceStore::new(root.path().join("resources")),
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
                        media_ids
                            .into_iter()
                            .chain(["finish_turn"])
                            .map(str::to_owned)
                            .collect(),
                    )
                    .await?;
            }
            if attempt == "review" {
                for id in media_ids.into_iter().chain(["apply_patch"]) {
                    assert!(matches!(
                        thread.reveal_tools(vec![id.into()]).await,
                        Err(any_agent::thread::ThreadError::Registry(
                            any_agent::tool::opaque::RegistryError::UnknownIdentity(_)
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
                    .execute_tool("patch_in_lua".into(), CancellationToken::new())
                    .await?
                else {
                    panic!("Lua patch must complete in the foreground");
                };
                assert_eq!(output.data().unwrap()["output"], "true");
            }
        }
        thread.close().await?;
        Ok(())
    }
}
