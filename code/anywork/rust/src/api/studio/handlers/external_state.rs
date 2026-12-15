use crate::api::studio::bridge_runtime::active_bridge;
use crate::api::studio::convert::runtime::bridge_lsp_state;
use crate::api::studio::types::{
    BridgeComputerUseDetection, BridgeCreateMcpDocumentInput, BridgeDeleteMcpDocumentInput,
    BridgeError, BridgeLspStateSnapshot, BridgeMcpCatalogSnapshot, BridgeMcpDocumentCommitReceipt,
    BridgeMcpDocumentContent, BridgeMcpDocumentRef, BridgeMcpDraft, BridgeMcpForm, BridgeMcpScope,
    BridgeReconnectThreadMcpInput, BridgeThreadLspStateSnapshot, BridgeThreadMcpStateSnapshot,
    BridgeUpdateMcpDocumentInput, LspScopeInput, ThreadLspResetInput,
};

pub async fn read_mcp_catalog(
    scope: BridgeMcpScope,
) -> Result<BridgeMcpCatalogSnapshot, BridgeError> {
    let bridge = active_bridge().await?;
    let snapshot = bridge.studio.mcp().read_catalog(&scope.into())?;
    Ok(snapshot.into())
}

pub async fn reload_mcp_catalog(
    scope: BridgeMcpScope,
) -> Result<BridgeMcpCatalogSnapshot, BridgeError> {
    let bridge = active_bridge().await?;
    let snapshot = bridge.studio.mcp().reload_catalog(&scope.into()).await?;
    Ok(snapshot.into())
}

pub async fn read_mcp_document(
    document: BridgeMcpDocumentRef,
) -> Result<BridgeMcpDocumentContent, BridgeError> {
    let bridge = active_bridge().await?;
    let content = bridge
        .studio
        .mcp()
        .read_document(&document.into())
        .map_err(anyhow::Error::from)?;
    Ok(content.into())
}

pub async fn create_mcp_document(
    input: BridgeCreateMcpDocumentInput,
) -> Result<BridgeMcpDocumentCommitReceipt, BridgeError> {
    let bridge = active_bridge().await?;
    let receipt = bridge
        .studio
        .mcp()
        .create_document(&input.into())
        .await
        .map_err(anyhow::Error::from)?;
    Ok(receipt.into())
}

pub async fn update_mcp_document(
    input: BridgeUpdateMcpDocumentInput,
) -> Result<BridgeMcpDocumentCommitReceipt, BridgeError> {
    let bridge = active_bridge().await?;
    let receipt = bridge
        .studio
        .mcp()
        .update_document(&input.into())
        .await
        .map_err(anyhow::Error::from)?;
    Ok(receipt.into())
}

pub async fn delete_mcp_document(
    input: BridgeDeleteMcpDocumentInput,
) -> Result<BridgeMcpDocumentCommitReceipt, BridgeError> {
    let bridge = active_bridge().await?;
    let receipt = bridge
        .studio
        .mcp()
        .delete_document(&input.into())
        .await
        .map_err(anyhow::Error::from)?;
    Ok(receipt.into())
}

pub async fn reconnect_thread_mcp(
    input: BridgeReconnectThreadMcpInput,
) -> Result<BridgeThreadMcpStateSnapshot, BridgeError> {
    let bridge = active_bridge().await?;
    let snapshot = bridge.studio.mcp().reconnect_thread(input.into()).await?;
    Ok(snapshot.into())
}

pub async fn read_thread_lsp_state(
    thread_id: String,
) -> Result<BridgeThreadLspStateSnapshot, BridgeError> {
    let bridge = active_bridge().await?;
    Ok(bridge
        .studio
        .lsp()
        .read_thread_state(&thread_id)
        .await?
        .into())
}

pub async fn reset_thread_lsp_server(
    input: ThreadLspResetInput,
) -> Result<BridgeThreadLspStateSnapshot, BridgeError> {
    let bridge = active_bridge().await?;
    Ok(bridge
        .studio
        .lsp()
        .reset_thread_server(input.into())
        .await?
        .into())
}

pub async fn read_lsp_state() -> Result<BridgeLspStateSnapshot, BridgeError> {
    let bridge = active_bridge().await?;
    let state = bridge.studio.lsp().read_state().await;
    Ok(bridge_lsp_state(state.state))
}

pub async fn probe_lsp_server(workspace_id: String) -> Result<BridgeLspStateSnapshot, BridgeError> {
    let bridge = active_bridge().await?;
    bridge.studio.lsp().probe_server(&workspace_id).await?;
    read_lsp_state().await
}

pub async fn reset_lsp(input: LspScopeInput) -> Result<BridgeLspStateSnapshot, BridgeError> {
    let bridge = active_bridge().await?;
    let request = match input {
        LspScopeInput::Server {
            workspace_id,
            server_id,
        } => pl_studio_runtime::LspResetRequest::Server {
            workspace_id,
            server_id,
        },
        LspScopeInput::Workspace { workspace_id } => {
            pl_studio_runtime::LspResetRequest::Workspace { workspace_id }
        }
        LspScopeInput::All => pl_studio_runtime::LspResetRequest::All,
    };
    bridge.studio.lsp().reset_request(request).await?;
    read_lsp_state().await
}

pub async fn detect_computer_use(
    command: Option<String>,
    automatic: bool,
) -> Result<BridgeComputerUseDetection, BridgeError> {
    use pl_studio_runtime::ComputerUseDetection as Detection;
    let bridge = active_bridge().await?;
    Ok(
        match bridge
            .studio
            .files()
            .detect_computer_use(command, automatic)
            .await?
        {
            Detection::Unsupported => BridgeComputerUseDetection::Unsupported,
            Detection::NotFound => BridgeComputerUseDetection::NotFound,
            Detection::Disabled => BridgeComputerUseDetection::Disabled,
            Detection::Configured { command, version } => {
                BridgeComputerUseDetection::Configured { command, version }
            }
        },
    )
}

/// Convert both directions against the same strict parser used by the catalog.
pub async fn mcp_document_draft(
    scope: BridgeMcpScope,
    source: String,
    edit: Option<BridgeMcpForm>,
) -> Result<BridgeMcpDraft, BridgeError> {
    use pl_studio_runtime::{
        McpFileSpecV1 as Spec, McpFileV1,
        config::{
            McpServerStartupMode as Mode, McpServerTransport as Transport,
            StudioMcpServerEntry as Server,
        },
    };
    let scope = scope.into();
    let Some(form) = edit else {
        let file = McpFileV1::parse_and_validate(&source, &scope)?;
        let (kind, server) = match file.spec {
            Spec::Server(server) => ("server", *server),
            Spec::Builtin {
                enabled,
                required,
                cwd,
                ..
            } => (
                "builtin",
                Server {
                    enabled,
                    required,
                    cwd,
                    ..Default::default()
                },
            ),
            Spec::ComputerUse {
                enabled, command, ..
            } => (
                "computerUse",
                Server {
                    enabled,
                    command: Some(command),
                    ..Default::default()
                },
            ),
            Spec::Disabled => (
                "disabled",
                Server {
                    enabled: false,
                    ..Default::default()
                },
            ),
        };
        let (endpoint, variables) = match server.transport {
            Transport::Stdio => (server.command, server.env),
            Transport::StreamableHttp => (server.url, server.headers),
        };
        return Ok(BridgeMcpDraft {
            source,
            form: BridgeMcpForm {
                kind: kind.into(),
                id: file.id,
                enabled: server.enabled,
                required: server.required,
                transport: server.transport.as_str().into(),
                endpoint: endpoint.unwrap_or_default(),
                args: server.args,
                variables: variables.into_iter().collect(),
                cwd: server.cwd,
                bearer_token_env_var: server.bearer_token_env_var,
                startup_mode: match server.startup_mode {
                    Mode::Auto => "auto",
                    Mode::Initialize => "initialize",
                    Mode::Discover => "discover",
                }
                .into(),
                startup_timeout: server.startup_timeout_secs.map(|v| v.to_string()),
                tool_timeout: server.tool_timeout_secs.map(|v| v.to_string()),
                enabled_tools: server.enabled_tools,
                disabled_tools: server.disabled_tools,
            },
        });
    };
    let spec = match form.kind.as_str() {
        "disabled" => Spec::Disabled,
        "builtin" => Spec::Builtin {
            builtin_id: form.id.clone(),
            enabled: form.enabled,
            required: form.required,
            cwd: form.cwd.clone(),
        },
        "computerUse" => {
            let mut original = McpFileV1::parse_and_validate(&source, &scope)?;
            let Spec::ComputerUse { enabled, .. } = &mut original.spec else {
                return Err(anyhow::anyhow!("Expected managed Computer Use").into());
            };
            *enabled = form.enabled;
            original.spec
        }
        "server" => {
            let mut config = Server {
                enabled: form.enabled,
                required: form.required,
                startup_mode: match form.startup_mode.as_str() {
                    "auto" => Mode::Auto,
                    "initialize" => Mode::Initialize,
                    "discover" => Mode::Discover,
                    _ => return Err(anyhow::anyhow!("Invalid startup mode").into()),
                },
                startup_timeout_secs: form
                    .startup_timeout
                    .as_deref()
                    .map(str::parse)
                    .transpose()
                    .map_err(anyhow::Error::from)?,
                tool_timeout_secs: form
                    .tool_timeout
                    .as_deref()
                    .map(str::parse)
                    .transpose()
                    .map_err(anyhow::Error::from)?,
                enabled_tools: form.enabled_tools.clone(),
                disabled_tools: form.disabled_tools.clone(),
                ..Default::default()
            };
            let vars = form.variables.clone().into_iter().collect();
            match form.transport.as_str() {
                "stdio" => {
                    config.command = Some(form.endpoint.clone());
                    config.args = form.args.clone();
                    config.env = vars;
                    config.cwd = form.cwd.clone();
                }
                "streamableHttp" => {
                    config.transport = Transport::StreamableHttp;
                    config.url = Some(form.endpoint.clone());
                    config.headers = vars;
                    config.bearer_token_env_var = form.bearer_token_env_var.clone();
                }
                _ => return Err(anyhow::anyhow!("Invalid transport").into()),
            }
            Spec::Server(Box::new(config))
        }
        _ => return Err(anyhow::anyhow!("Invalid MCP document kind").into()),
    };
    let file = McpFileV1 {
        schema_version: pl_studio_runtime::config::MCP_DOCUMENT_SCHEMA_VERSION,
        id: form.id.clone(),
        spec,
    };
    Ok(BridgeMcpDraft {
        source: file.render_edit(&scope, &source)?,
        form,
    })
}
