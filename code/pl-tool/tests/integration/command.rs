//! Local Lua process integration through the Thread's shared command services.
use crate::binding_host as host;
use any_agent::{
    context::{ResourceAccess, ResourceReadError, ResourceReader, ResourceReference},
    model::DynModelSession,
    thread::{
        AgentHost, ToolOutcome,
        task::{LifetimeOwner, TaskKind},
    },
    tool::opaque::{ExecutionMode, ToolError},
};
use pl_tool::{
    binding::{ToolCallPolicy, prepare_registration},
    command::{
        CommandCaptureStream, CommandOutputSnapshot, CommandProcessManager, ExecutorCommandBackend,
    },
    exec::{CommandOutputArchive, ThreadExecTool},
    execution_domain::{ExecutionDomainLease, ThreadExecutionDomains},
    lua::LuaTool,
    workspace::{AgentWorkspace, ToolWorkspace},
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{path::PathBuf, sync::Arc, time::Duration};
use tokio_util::sync::CancellationToken;

#[derive(Debug)]
struct Captures(PathBuf);

impl CommandOutputArchive for Captures {
    async fn retain(
        &self,
        _: &str,
        snapshot: &CommandOutputSnapshot,
        stream: CommandCaptureStream,
    ) -> Result<ResourceReference, ToolError> {
        let path = match stream {
            CommandCaptureStream::Stdout => &snapshot.capture_file,
            CommandCaptureStream::Stderr => &snapshot.stderr_capture_file,
        };
        let bytes = tokio::fs::read(path).await.map_err(ToolError::new)?;
        let id = hex::encode(Sha256::digest(&bytes));
        tokio::fs::write(self.0.join(&id), &bytes)
            .await
            .map_err(ToolError::new)?;
        ResourceReference::new(id.clone(), bytes.len() as u64, "text/plain".into())
            .map_err(ToolError::new)
    }
}

impl ResourceReader for Captures {
    async fn read(
        &self,
        reference: ResourceReference,
        cancellation: CancellationToken,
    ) -> Result<Arc<[u8]>, ResourceReadError> {
        tokio::select! {
            () = cancellation.cancelled() => Err(ResourceReadError::Cancelled),
            bytes = tokio::fs::read(self.0.join(reference.id())) => bytes
                .map(Arc::from)
                .map_err(|source| ResourceReadError::Unavailable { source: Box::new(source) }),
        }
    }
}

#[tokio::test]
async fn lua_exec_spawns_a_pid_and_wait_observes_real_stdin_and_exit() {
    let root = tempfile::tempdir().unwrap();
    let captures = tempfile::tempdir().unwrap();
    let archive = Arc::new(Captures(captures.path().into()));
    let resources = ResourceAccess::new(Captures(captures.path().into()));
    let backend = ExecutorCommandBackend::local(root.path()).unwrap();
    let binding = backend.binding();
    let workspace = ToolWorkspace::new(AgentWorkspace::local(binding.root()));
    let shell = backend.environment().shell;
    let domains = Arc::new(ThreadExecutionDomains::single(
        workspace,
        ExecutionDomainLease::new(binding, "local", None).with_commands(
            Arc::new(backend),
            shell,
            archive,
        ),
        "Workspace",
        Some("local".into()),
    ));
    let processes = Arc::new(CommandProcessManager::unbound());
    let definition = domains.exec_definition();
    let prepared = prepare_registration("exec", &definition, ToolCallPolicy::DirectOnly).unwrap();
    let exec = ThreadExecTool::from_process_manager(processes.clone(), domains.clone(), definition)
        .registration(prepared);
    assert_eq!(exec.execution_mode(), ExecutionMode::Spawned);
    assert!(exec.permits_nesting());
    let lua = LuaTool::new().with_processes(processes.clone(), domains, resources.clone());
    let calls = [
        ("api".into(), json!({"query":"file contents"}).to_string()),
        (
            "api".into(),
            json!({"full":true,"ids":["exec"]}).to_string(),
        ),
        (
            "run_code".into(),
            format!(
                "--! wake_ms=-1\n--! timeout_ms=10000\n{}",
                pl_provider_fixture::source_with_args(
                    r#"
                    for _, input in ipairs({
                        {command="touch rejected-purpose"},
                        {command="touch rejected-purpose", purpose=json.null},
                        {command="touch rejected-purpose", purpose=""},
                        {command="touch rejected-purpose", purpose=" \t　"},
                        {command="touch rejected-purpose", purpose="检查\n目录"},
                        {command="touch rejected-purpose", purpose="检查\r目录"},
                        {command="touch rejected-purpose", purpose="检查目录\n"},
                    }) do
                        local ok, err = pcall(tools.exec, input)
                        assert(not ok and err.code=="invalid_argument", json.encode(err))
                    end
                    assert(#proc.ps()==0)
                    local pid = tools.exec(args)
                    assert(type(pid) == "string" and proc.ps({pid=pid}).pid == pid)
                    assert(proc.write(pid, 0, "input consumed\n").writtenBytes == 15)
                    assert(proc.close(pid, 0).closed)
                    local result = proc.wait(pid, {timeoutMs=5000})
                    assert(result.status == "exited" and result.code == 7)
                    return {pid=pid, stdout=result.stdout, stderr=result.stderr, code=result.code}
                "#,
                    &json!({
                        "purpose":"验证交互进程输出与退出", "command": "printf 'once\\n' >> command-count; cat; printf 'diagnostic' >&2; exit 7",
                        "interactive": true
                    })
                )
            ),
        ),
    ];
    let thread = AgentHost::start(
        "lua-command".into(),
        DynModelSession::new(host::Calls {
            calls: calls.into(),
            requests: Default::default(),
        }),
    )
    .unwrap();
    thread.set_resources(resources).await.unwrap();
    thread
        .register_tools(host::native_tools(lua, [exec]))
        .await
        .unwrap();
    let result =
        tokio::time::timeout(Duration::from_secs(15), thread.run_turn(host::turn("exec"))).await;
    let snapshot = thread.snapshot();
    let effects = thread.effects().await.unwrap();
    thread.close().await.unwrap();
    processes.close().await;
    result.unwrap().unwrap();

    let deliveries = || effects.iter().flat_map(|effect| effect.deliveries.iter());
    let mut discoveries = deliveries().filter(|delivery| delivery.tool_id == "api");
    let search = discoveries.next().unwrap();
    assert_eq!(
        search.output.data().unwrap()["tools"][0]["id"],
        "exec",
        "query 'file contents' returned: {:?}",
        search.output.data()
    );
    let discovery = discoveries.next().unwrap();
    let guide = &discovery.output.data().unwrap()["tools"][0];
    assert_eq!(guide["execution"], "spawned");
    assert_eq!(guide["call"], "tools[\"exec\"](args)");
    assert_eq!(
        guide["input"]["schema"]["required"],
        json!(["command", "purpose"])
    );
    assert_eq!(guide["outputSchema"]["type"], "string");
    let context = &snapshot.context;
    let [(_, receipt)]: [_; 1] = crate::program_evidence::program_receipts(context)
        .try_into()
        .unwrap();
    let [report]: [_; 1] = crate::program_evidence::program_reports(context)
        .try_into()
        .unwrap();
    assert_eq!(report.event["id"], receipt["id"]);
    assert_eq!(report.event["status"], "succeeded", "{report:?}");
    let parent = deliveries()
        .find(|delivery| delivery.tool_id == "run_code")
        .unwrap();
    let output: Value =
        serde_json::from_str(parent.output.data().unwrap()["output"].as_str().unwrap()).unwrap();
    let pid = output["pid"].as_str().unwrap();
    assert_eq!(
        output,
        json!({"pid":pid,"stdout":"input consumed\n","stderr":"diagnostic","code":7})
    );
    let process = effects
        .iter()
        .rev()
        .flat_map(|effect| effect.tasks.iter())
        .find(|task| task.id == pid)
        .unwrap();
    assert_eq!(process.kind, TaskKind::Process);
    assert_eq!(process.lifetime_owner, LifetimeOwner::Thread);
    assert_eq!(process.origin_program_id.as_deref(), receipt["id"].as_str());
    let delivery = deliveries()
        .find(|delivery| delivery.call_id == process.call_id)
        .unwrap();
    assert!(matches!(delivery.outcome, ToolOutcome::Failed(_)));
    assert!(context.records.iter().all(|record| !matches!(
        &record.source,
        any_agent::context::ContextSource::AgentMessage { source_id, .. } if source_id == pid
    )));
    assert_eq!(
        std::fs::read_to_string(root.path().join("command-count")).unwrap(),
        "once\n"
    );
    assert!(!root.path().join("rejected-purpose").exists());
}
