//! Opt-in compatibility check against an installed official Dart SDK.
use crate::binding_host;
use any_agent::{
    model::DynModelSession,
    thread::{AgentHost, ToolOutcome},
    tool::opaque::{ToolError, ToolExposure},
};
use pl_agent_tool::{Tool, ToolHandle};
use pl_tool::{
    binding::{ToolCallPolicy, prepare_registration},
    lua::{LuaTool, TOOL_RUN_CODE},
    mcp::{
        McpConnectRequest, McpConnector, McpRuntime,
        config::{
            EffectiveMcpServerConfig, McpExecutionContext, McpServerMutationPolicy,
            McpServerSourceKind, McpServerStatusKind,
        },
        thread::ThreadMcpTool,
    },
    media::{RetainedToolMedia, ToolMedia, ToolMediaHost},
};
use std::{collections::BTreeMap, path::PathBuf, sync::Arc, time::Duration};

#[derive(Debug)]
struct UnusedMediaHost;

impl ToolMediaHost for UnusedMediaHost {
    async fn retain(&self, _media: ToolMedia) -> Result<RetainedToolMedia, ToolError> {
        Err(ToolError::new(std::io::Error::other(
            "unexpected media retention in dart mcp analysis test",
        )))
    }
}

#[tokio::test]
#[ignore = "requires MCP_DART_SDK and MCP_DART_SCRATCH"]
async fn official_dart_sdk_roots_and_analysis() -> anyhow::Result<()> {
    let sdk = PathBuf::from(std::env::var("MCP_DART_SDK")?);
    let scratch = PathBuf::from(std::env::var("MCP_DART_SCRATCH")?);
    let package_dir = scratch.join("package");
    std::fs::create_dir_all(scratch.join("home"))?;
    std::fs::create_dir_all(package_dir.join("lib"))?;
    std::fs::write(
        package_dir.join("pubspec.yaml"),
        "name: mcp_compatibility_probe\nenvironment:\n  sdk: ^3.14.0\n",
    )?;
    std::fs::write(
        package_dir.join("lib/probe.dart"),
        "int answer() => 'not an integer';\n",
    )?;
    let config = EffectiveMcpServerConfig {
        id: "dart".into(),
        source_kind: McpServerSourceKind::User,
        source_label: "test".into(),
        source_detail: None,
        status_kind: McpServerStatusKind::Enabled,
        status_message: None,
        mutation_policy: McpServerMutationPolicy::UserEditable,
        bearer_token: None,
        tool_effect: None,
        execution_context: McpExecutionContext::Host,
        config: serde_json::from_value(serde_json::json!({
            "transport": "stdio",
            "startup_mode": "initialize",
            "command": sdk.join("bin/dart"),
            "args": ["mcp-server", "--dart-sdk", sdk, "--log-file", scratch.join("protocol.log")],
            "env": {"HOME": scratch.join("home")},
            "cwd": package_dir,
            "startup_timeout_secs": 30,
            "tool_timeout_secs": 30
        }))?,
    };

    // 1. Direct connector check: standard MCP roots/list supplies `package_dir` automatically,
    //    so `analyze_files` works without any manual `roots` add call.
    let connector = McpConnector::default();
    let session = tokio::time::timeout(
        Duration::from_secs(40),
        connector.connect(McpConnectRequest {
            server_id: "dart".into(),
            server: config.clone(),
        }),
    )
    .await??;
    let direct_result: anyhow::Result<()> = async {
        let tools = session.list_tools().await?;
        println!("tools/list count={}", tools.len());
        let analysis = session
            .call_tool("analyze_files".into(), serde_json::json!({}))
            .await?;
        let analysis_json = serde_json::to_string(&analysis)?;
        println!("direct analysis (via standard roots/list)={analysis_json}");
        anyhow::ensure!(analysis.is_error != Some(true), "analysis failed");
        anyhow::ensure!(
            analysis_json.contains("return_of_invalid_type"),
            "missing expected semantic diagnostic via standard roots/list"
        );
        Ok(())
    }
    .await;
    session.close().await?;
    direct_result?;

    // 2. Full Program loop: McpRuntime -> ThreadMcpTool -> api discovery -> run_code with
    //    `--! args=raw` + `mcp.call(name, args.payload)` returning plain text directly into Lua.
    let runtime = McpRuntime::new(McpConnector::default()).handle();
    runtime
        .reconcile(BTreeMap::from([("dart".into(), config)]))
        .await?;
    let mut changes = runtime.subscribe();
    let lease = tokio::time::timeout(Duration::from_secs(40), async {
        loop {
            let lease = runtime.acquire_turn_lease().await?;
            if !lease.tools().is_empty() {
                return anyhow::Ok(lease);
            }
            changes.recv().await?;
        }
    })
    .await??;
    let media = Arc::new(UnusedMediaHost);
    let mut mcp_registrations = Vec::new();
    let mut analyze_name = None;
    for descriptor in lease.tools() {
        let tool = ThreadMcpTool::new(lease.clone(), &descriptor.exposed_name, media.clone())?;
        let prepared = prepare_registration(
            descriptor.exposed_name.clone(),
            tool.definition(),
            ToolCallPolicy::DirectOnly,
        )?;
        if descriptor.raw_name == "analyze_files" {
            analyze_name = Some(descriptor.exposed_name.clone());
        }
        mcp_registrations.push(
            prepared
                .attach(ToolHandle::new(tool))
                .with_group(format!("mcp:{}", descriptor.server_id))
                .with_exposure(ToolExposure::Program { parallel: false }),
        );
    }
    let analyze_name = analyze_name.expect("dart mcp-server exposes analyze_files");

    let script = format!(
        "--! args=raw\nlocal text = mcp.call({analyze_name:?}, args.payload)\nassert(type(text) == 'string', tostring(text))\nreturn text\n--! arg payload\n{{}}\n"
    );
    let registrations = binding_host::native_tools(LuaTool::new(), mcp_registrations);

    let thread = AgentHost::start(
        "dart-mcp-e2e".into(),
        DynModelSession::new(binding_host::Calls {
            calls: [
                ("api".into(), r#"{"group":"mcp:dart"}"#.into()),
                (TOOL_RUN_CODE.into(), script),
            ]
            .into(),
            requests: Default::default(),
        }),
    )?;
    thread.register_tools(registrations).await?;
    thread
        .run_turn(binding_host::turn("discover and analyze dart package"))
        .await?;

    let effects = thread.effects().await?;
    let api_delivery = effects
        .iter()
        .flat_map(|effect| effect.deliveries.iter())
        .find(|delivery| delivery.tool_id == "api")
        .expect("api delivery");
    assert!(matches!(api_delivery.outcome, ToolOutcome::Succeeded));
    let api_text = api_delivery.output.data().expect("api output").to_string();
    anyhow::ensure!(
        api_text.contains(&analyze_name),
        "api discovery did not list {analyze_name}: {api_text}"
    );

    let program_delivery = effects
        .iter()
        .flat_map(|effect| effect.deliveries.iter())
        .find(|delivery| delivery.tool_id == TOOL_RUN_CODE)
        .expect("run_code delivery");
    anyhow::ensure!(
        matches!(program_delivery.outcome, ToolOutcome::Succeeded),
        "run_code failed: {:?}",
        program_delivery.outcome
    );
    let lua_output = program_delivery
        .output
        .data()
        .and_then(|v| v["output"].as_str())
        .expect("run_code output string");
    println!("lua direct plain-text output={lua_output}");
    anyhow::ensure!(
        lua_output.contains("return_of_invalid_type"),
        "expected plain-text analysis directly in Lua output, got: {lua_output}"
    );

    thread.close().await?;
    drop(lease);
    runtime.shutdown().await?;
    Ok(())
}
