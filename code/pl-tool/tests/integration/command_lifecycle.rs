//! Command startup, ownership, and input through Native Lua and the process manager.
use crate::binding_host as host;
use any_agent::{
    context::{OpaquePayload, ResourceReference},
    model::DynModelSession,
    thread::{
        AgentHost, ToolDeliveryTarget,
        task::{LifetimeOwner, TaskKind, TaskRecord, TaskStatus},
    },
    tool::opaque::{Registration, ToolError},
};
use pl_agent_tool::{Tool, ToolHandle};
use pl_tool::{
    binding::{ToolCallPolicy, prepare_registration},
    command::*,
    exec::{CommandOutputArchive, ThreadExecTool},
    execution_domain::{ExecutionDomainLease, ThreadExecutionDomains},
    invocation::WorkspaceInvocation,
    lua::LuaTool,
    workspace::{AgentWorkspace, ToolWorkspace},
};
use serde_json::{Value, json};
use std::{
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    task::Poll,
    time::Duration,
};
use tokio::sync::Semaphore;
use tokio_util::sync::CancellationToken;

#[derive(Debug)]
struct Archive(tempfile::TempDir);
impl CommandOutputArchive for Archive {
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
        use sha2::{Digest, Sha256};
        let id = hex::encode(Sha256::digest(&bytes));
        tokio::fs::write(self.0.path().join(&id), &bytes)
            .await
            .map_err(ToolError::new)?;
        ResourceReference::new(id.clone(), bytes.len() as u64, "text/plain".into())
            .map_err(ToolError::new)
    }
}
#[derive(Debug)]
struct GatedBackend {
    inner: ExecutorCommandBackend,
    entered: Semaphore,
    release: Semaphore,
    starts: AtomicUsize,
    fail: bool,
    prefix: Option<PrefixControl>,
}
impl CommandBackend for GatedBackend {
    type Error = String;
    async fn resolve_cwd(&self, cwd: Option<&Path>) -> Result<String, String> {
        self.inner.resolve_cwd(cwd).await.map_err(|e| e.to_string())
    }
    async fn output_target(
        &self,
        session: &str,
        tool: &str,
        call: &str,
        command: &str,
    ) -> Result<CommandOutputTarget, String> {
        self.inner
            .output_target(session, tool, call, command)
            .await
            .map_err(|e| e.to_string())
    }
    async fn prepare_output(
        &self,
        target: &CommandOutputTarget,
        command: &str,
        cwd: &str,
        limit: u64,
    ) -> Result<(), String> {
        self.entered.add_permits(1);
        self.release.acquire().await.unwrap().forget();
        if self.fail {
            return Err("injected startup failure before spawn".into());
        }
        self.inner
            .prepare_output(target, command, cwd, limit)
            .await
            .map_err(|e| e.to_string())
    }
    async fn spawn(&self, request: CommandSpawnRequest) -> Result<ManagedCommand, String> {
        self.starts.fetch_add(1, Ordering::SeqCst);
        if let Some(prefix) = &self.prefix {
            let closed = tokio_util::sync::CancellationToken::new();
            return Ok(ManagedCommand::new(
                None,
                CommandIo {
                    stdin: Some(Box::pin(PrefixWriter {
                        control: prefix.clone(),
                        first: true,
                        closed: closed.clone(),
                    })),
                    stdout: None,
                    stderr: None,
                },
                |cancellation| async move {
                    tokio::select! { _ = closed.cancelled() => {}, _ = cancellation.cancelled() => {} }
                    Ok(CommandExit {
                        signal: None,
                        exit_code: Some(0),
                    })
                },
            ));
        }
        self.inner.spawn(request).await.map_err(|e| e.to_string())
    }
    async fn publish_output(&self, target: &CommandOutputTarget) -> Result<(), String> {
        self.inner
            .publish_output(target)
            .await
            .map_err(|e| e.to_string())
    }
    async fn collect_output_artifacts(
        &self,
        target: &CommandOutputTarget,
        sizes: CommandOutputSizes,
    ) -> Result<Vec<Value>, String> {
        self.inner
            .collect_output_artifacts(target, sizes)
            .await
            .map_err(|e| e.to_string())
    }
}
async fn permit(semaphore: &Semaphore) {
    tokio::time::timeout(Duration::from_secs(10), semaphore.acquire())
        .await
        .expect("lifecycle boundary must be reached")
        .unwrap()
        .forget();
}
fn gated_exec(
    backend: Arc<GatedBackend>,
    manager: Arc<CommandProcessManager<GatedBackend>>,
    archive: Arc<Archive>,
) -> Registration {
    let binding = backend.inner.binding();
    let workspace = ToolWorkspace::new(AgentWorkspace::local(binding.root()));
    let shell = backend.inner.environment().shell;
    let domains = Arc::new(ThreadExecutionDomains::single(
        workspace,
        ExecutionDomainLease::new(binding, "local", None).with_commands(backend, shell, archive),
        "Workspace",
        Some("local".into()),
    ));
    let definition = domains.exec_definition();
    let prepared = prepare_registration("exec", &definition, ToolCallPolicy::DirectOnly).unwrap();
    ThreadExecTool::from_process_manager(manager, domains, definition).registration(prepared)
}

async fn start_program(
    name: &str,
    code: &str,
    args: Value,
    business: impl IntoIterator<Item = Registration>,
) -> AgentHost {
    let thread = AgentHost::start(
        name.into(),
        DynModelSession::new(host::Calls {
            calls: [(
                "run_code".into(),
                format!(
                    "--! wake_ms=-1\n{}",
                    pl_provider_fixture::source_with_args(code, &args)
                ),
            )]
            .into(),
            requests: Default::default(),
        }),
    )
    .unwrap();
    thread
        .register_tools(host::native_tools(LuaTool::new(), business))
        .await
        .unwrap();
    thread
}

async fn await_process(thread: &AgentHost, pid: &str) -> TaskRecord {
    let mut snapshots = thread.subscribe();
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let snapshot = snapshots
                .next()
                .await
                .expect("Thread closed while waiting for process");
            if let Some(task) = snapshot.terminal_tasks.iter().find(|task| task.id == pid) {
                return task.clone();
            }
        }
    })
    .await
    .expect("process must settle")
}

fn program_output(thread: &AgentHost) -> (String, Value) {
    let snapshot = thread.snapshot();
    let [(_, receipt)] = crate::program_evidence::program_receipts(&snapshot.context)
        .try_into()
        .unwrap();
    let [report] = crate::program_evidence::program_reports(&snapshot.context)
        .try_into()
        .unwrap();
    assert_eq!(report.event["id"], receipt["id"]);
    assert_eq!(report.event["status"], "succeeded", "{report:?}");
    let [any_agent::context::ContextContent::Text { text }] = report.content else {
        panic!("expected Lua output: {report:?}");
    };
    (
        receipt["id"].as_str().unwrap().to_owned(),
        serde_json::from_str(text).unwrap(),
    )
}

#[tokio::test]
async fn revoked_workspace_lease_blocks_spawn_after_preparation_and_leaves_host_usable()
-> anyhow::Result<()> {
    use any_agent::tool::opaque::ToolAuthorization;
    use pl_tool::{
        execution_domain::{ExecutionDomainId, ExecutionDomainLease, ThreadExecutionDomains},
        workspace::{AgentWorkspace, ToolWorkspace},
    };

    let workspace = tempfile::tempdir()?;
    let host = tempfile::tempdir()?;
    let backend = |root: &Path, permits| -> anyhow::Result<_> {
        Ok(Arc::new(GatedBackend {
            inner: ExecutorCommandBackend::local(root)?,
            entered: Semaphore::new(0),
            release: Semaphore::new(permits),
            starts: AtomicUsize::new(0),
            fail: false,
            prefix: None,
        }))
    };
    let workspace_backend = backend(workspace.path(), 0)?;
    let host_backend = backend(host.path(), 1)?;
    let lease = |backend: &Arc<GatedBackend>| {
        ExecutionDomainLease::new(backend.inner.binding(), "local", None).with_commands(
            backend.clone(),
            backend.inner.environment().shell,
            Arc::new(Archive(tempfile::tempdir().unwrap())),
        )
    };
    let authority = ToolAuthorization::unique();
    let domains = Arc::new(
        ThreadExecutionDomains::single(
            ToolWorkspace::new(AgentWorkspace::local(workspace.path())),
            lease(&workspace_backend).with_authorization(authority.clone()),
            "Workspace",
            None,
        )
        .with_domain(
            ExecutionDomainId::new("host")?,
            lease(&host_backend),
            "Host",
            None,
            None,
        )?,
    );
    let manager = Arc::new(CommandProcessManager::unbound());
    let tool =
        ThreadExecTool::from_process_manager(manager, domains.clone(), domains.exec_definition());
    let invoke = |id: &str, raw: Value| {
        tool.execute(
            OpaquePayload::new("application/json", 1, raw.to_string()).unwrap(),
            WorkspaceInvocation {
                owner_id: "revoked-domain".into(),
                call_id: id.into(),
                cancellation: Default::default(),
                grant: Default::default(),
                tasks: None,
            },
        )
    };
    let mut workspace_call = Box::pin(invoke(
        "workspace",
        json!({"purpose":"验证命令生命周期","command":"printf executed > forbidden"}),
    ));
    tokio::select! {
        result = &mut workspace_call => panic!("workspace call finished before preparation: {result:?}"),
        () = permit(&workspace_backend.entered) => {}
    }
    authority.revoke();
    workspace_backend.release.add_permits(1);
    let error = workspace_call.await.unwrap_err();
    let output = error.observed_output().unwrap();
    let data = output.data().unwrap();
    let details = output.details().unwrap();
    assert_eq!(data["domain"], "workspace");
    assert_eq!(data["error"]["code"], "permission_denied");
    assert_eq!(details["command"]["processStarted"], false);
    assert_eq!(details["execution"]["domain"], "workspace");
    assert_eq!(
        details["execution"]["cwd"],
        workspace.path().to_str().unwrap()
    );
    assert_eq!(workspace_backend.starts.load(Ordering::SeqCst), 0);
    assert!(!workspace.path().join("forbidden").exists());

    let host_output = invoke(
        "host",
        json!({"purpose":"验证命令生命周期","command":"printf host", "domain":"host"}),
    )
    .await?;
    let data = host_output.data().unwrap();
    let details = host_output.details().unwrap();
    assert_eq!(data["domain"], "host");
    assert_eq!(details["execution"]["cwd"], host.path().to_str().unwrap());
    assert_eq!(data["stdout"], "host");
    tool.close().await?;
    Ok(())
}

#[tokio::test]
async fn lua_exec_returns_pid_before_start_and_keeps_capacity_until_settlement() {
    for (case, expected_status, expected_error) in [
        ("success", TaskStatus::Succeeded, None),
        ("failed", TaskStatus::Failed, Some("execution_failed")),
        ("cancelled", TaskStatus::Cancelled, Some("cancelled")),
        ("expired", TaskStatus::TimedOut, Some("timed_out")),
    ] {
        let root = tempfile::tempdir().unwrap();
        let backend = Arc::new(GatedBackend {
            inner: ExecutorCommandBackend::local(root.path()).unwrap(),
            entered: Semaphore::new(0),
            release: Semaphore::new(0),
            starts: AtomicUsize::new(0),
            fail: case == "failed",
            prefix: None,
        });
        let manager = Arc::new(CommandProcessManager::with_limits(CommandProcessLimits {
            total: Some(1),
            ..Default::default()
        }));
        let archive = Arc::new(Archive(tempfile::tempdir().unwrap()));
        let thread = start_program(
            "command-startup",
            r#"
            local valid, invalid = pcall(tools.exec, {purpose='验证命令执行与输出', command="touch invalid-launch", timeoutMs=0})
            assert(not valid and invalid.code == "invalid_argument", json.encode(invalid))
            local pid = tools.exec(args)
            assert(type(pid) == "string")
            local ok, err = pcall(tools.exec, {purpose='验证命令执行与输出', command="touch extra-launch"})
            assert(not ok and err.code == "capacity_unavailable", json.encode(err))
            return {pid=pid}
            "#,
            json!({"purpose":"验证命令生命周期","command":"printf 'once\n' > launches; printf ready; printf diagnostic >&2", "timeoutMs": if case == "expired" {2000} else {10000}}),
            [gated_exec(backend.clone(), manager.clone(), archive.clone())],
        ).await;
        let runner = tokio::spawn({
            let thread = thread.clone();
            async move { thread.run_turn(host::turn("launch")).await }
        });
        permit(&backend.entered).await;
        let (program_id, pid) = tokio::time::timeout(Duration::from_secs(5), async {
            let mut snapshots = thread.subscribe();
            loop {
                let snapshot = snapshots.next().await.unwrap();
                if !crate::program_evidence::program_reports(&snapshot.context).is_empty() {
                    let (id, output) = program_output(&thread);
                    return (id, output["pid"].as_str().unwrap().to_owned());
                }
            }
        })
        .await
        .expect("Lua must return the logical PID while physical startup is gated");
        let snapshot = thread.snapshot();
        let process = &snapshot.tasks[&pid];
        assert_eq!(process.kind, TaskKind::Process);
        assert_eq!(process.lifetime_owner, LifetimeOwner::Thread);
        assert_eq!(
            process.origin_program_id.as_deref(),
            Some(program_id.as_str())
        );
        assert_eq!(
            snapshot.tool_progress[&pid]
                .execution()
                .unwrap()
                .resolved_cwd
                .as_deref(),
            root.path().to_str()
        );
        assert!(snapshot.tool_progress[&pid].parts().is_empty());
        assert_eq!(backend.starts.load(Ordering::SeqCst), 0);
        assert!(manager.snapshot(&pid, 0).await.is_none());
        assert!(!root.path().join("launches").exists());
        match case {
            "cancelled" => {
                thread.cancel_task(pid.clone()).await.unwrap();
            }
            "expired" => {}
            _ => backend.release.add_permits(1),
        }
        let task = await_process(&thread, &pid).await;
        assert_eq!(task.status, expected_status, "{case}");
        tokio::time::timeout(Duration::from_secs(10), runner)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        let effects = thread.effects().await.unwrap();
        let deliveries: Vec<_> = effects
            .iter()
            .flat_map(|effect| effect.deliveries.iter())
            .filter(|delivery| delivery.call_id == task.call_id)
            .collect();
        let [delivery] = deliveries.as_slice() else {
            panic!("expected one terminal delivery for {pid}: {deliveries:?}");
        };
        assert!(!matches!(delivery.target, ToolDeliveryTarget::CallResult));
        let output = delivery.output.data().unwrap();
        assert_eq!(output["pid"], pid);
        let details = delivery.output.details().unwrap();
        if let Some(error) = expected_error {
            assert_eq!(output["error"]["code"], error, "{case}: {output}");
            assert_eq!(details["command"]["processStarted"], false);
            assert_eq!(backend.starts.load(Ordering::SeqCst), 0);
            assert!(!root.path().join("launches").exists());
        } else {
            assert_eq!(output["status"], "exited");
            assert_eq!(output["code"], 0);
            assert_eq!(output["stdout"], "ready");
            assert_eq!(output["stderr"], "diagnostic");
            for (field, expected) in [("stdoutRef", "ready"), ("stderrRef", "diagnostic")] {
                let id = output[field].as_str().expect("durable capture reference");
                assert_eq!(
                    std::fs::read_to_string(archive.0.path().join(id)).unwrap(),
                    expected
                );
            }
            assert_eq!(details["command"]["archiveStatus"], "retained");
            assert_eq!(
                std::fs::read_to_string(root.path().join("launches")).unwrap(),
                "once\n"
            );
            assert_eq!(backend.starts.load(Ordering::SeqCst), 1);
        }
        assert!(!root.path().join("invalid-launch").exists());
        assert!(!root.path().join("extra-launch").exists());
        thread.close().await.unwrap();
        manager.close().await;
        backend.inner.executor().close().await.unwrap();
    }
}

#[tokio::test]
async fn two_lua_exec_calls_start_before_either_process_is_released() {
    let root = tempfile::tempdir().unwrap();
    let backend = Arc::new(GatedBackend {
        inner: ExecutorCommandBackend::local(root.path()).unwrap(),
        entered: Semaphore::new(0),
        release: Semaphore::new(0),
        starts: AtomicUsize::new(0),
        fail: false,
        prefix: None,
    });
    let manager = Arc::new(CommandProcessManager::unbound());
    let thread = start_program(
        "parallel-command",
        "local a=tools.exec({purpose='验证命令执行与输出', command='printf first'}); local b=tools.exec({purpose='验证命令执行与输出', command='printf second'}); return {a=a,b=b}",
        json!({}),
        [gated_exec(
            backend.clone(),
            manager.clone(),
            Arc::new(Archive(tempfile::tempdir().unwrap())),
        )],
    ).await;
    let runner = tokio::spawn({
        let thread = thread.clone();
        async move { thread.run_turn(host::turn("parallel")).await }
    });
    permit(&backend.entered).await;
    permit(&backend.entered).await;
    assert_eq!(backend.starts.load(Ordering::SeqCst), 0);
    backend.release.add_permits(2);
    tokio::time::timeout(Duration::from_secs(10), runner)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    let (_, pids) = program_output(&thread);
    assert_ne!(pids["a"], pids["b"]);
    for (key, expected) in [("a", "first"), ("b", "second")] {
        let pid = pids[key].as_str().unwrap();
        let task = await_process(&thread, pid).await;
        assert_eq!(task.status, TaskStatus::Succeeded);
        let effects = thread.effects().await.unwrap();
        let deliveries: Vec<_> = effects
            .iter()
            .flat_map(|effect| effect.deliveries.iter())
            .filter(|delivery| delivery.call_id == task.call_id)
            .collect();
        let [delivery] = deliveries.as_slice() else {
            panic!("expected one terminal delivery for {pid}: {deliveries:?}");
        };
        let data = delivery.output.data().unwrap();
        assert_eq!(data["pid"], pid);
        assert_eq!(data["stdout"], expected);
        assert_eq!(data["code"], 0);
    }
    assert_eq!(backend.starts.load(Ordering::SeqCst), 2);
    thread.close().await.unwrap();
    manager.close().await;
    backend.inner.executor().close().await.unwrap();
}

#[derive(Clone, Debug)]
struct PrefixControl {
    bytes: Arc<std::sync::Mutex<Vec<u8>>>,
    cancel_input: tokio_util::sync::CancellationToken,
}
struct PrefixWriter {
    control: PrefixControl,
    first: bool,
    closed: tokio_util::sync::CancellationToken,
}
impl tokio::io::AsyncWrite for PrefixWriter {
    fn poll_write(
        mut self: std::pin::Pin<&mut Self>,
        _: &mut std::task::Context<'_>,
        bytes: &[u8],
    ) -> Poll<std::io::Result<usize>> {
        let count = if self.first {
            bytes.len().min(3)
        } else {
            bytes.len()
        };
        self.control
            .bytes
            .lock()
            .unwrap()
            .extend_from_slice(&bytes[..count]);
        if self.first {
            self.first = false;
            self.control.cancel_input.cancel();
        }
        Poll::Ready(Ok(count))
    }
    fn poll_flush(
        self: std::pin::Pin<&mut Self>,
        _: &mut std::task::Context<'_>,
    ) -> Poll<std::io::Result<()>> {
        Poll::Ready(Ok(()))
    }
    fn poll_shutdown(
        self: std::pin::Pin<&mut Self>,
        _: &mut std::task::Context<'_>,
    ) -> Poll<std::io::Result<()>> {
        Poll::Ready(Ok(()))
    }
}
impl Drop for PrefixWriter {
    fn drop(&mut self) {
        self.closed.cancel();
    }
}

#[tokio::test]
async fn cancelled_partial_input_preserves_exact_acceptance_and_keeps_target_owned()
-> anyhow::Result<()> {
    let root = tempfile::tempdir()?;
    let prefix = PrefixControl {
        bytes: Default::default(),
        cancel_input: CancellationToken::new(),
    };
    let backend = Arc::new(GatedBackend {
        inner: ExecutorCommandBackend::local(root.path())?,
        entered: Semaphore::new(0),
        release: Semaphore::new(1),
        starts: AtomicUsize::new(0),
        fail: false,
        prefix: Some(prefix.clone()),
    });
    let manager = CommandProcessManager::new(backend.clone());
    let pid = "pid:partial";
    let request = CommandStartRequest {
        command: "deterministic input transport".into(),
        interactive: true,
        cwd: None,
        timeout: Some(Duration::from_secs(10)),
        max_output_bytes: 4096,
        session_id: "partial".into(),
        tool_id: "exec".into(),
        call_id: "original".into(),
        cancellation_token: None,
        output_observer: None,
    };
    let write = async {
        tokio::time::timeout(Duration::from_secs(5), manager.wait_for_registration(pid)).await??;
        let first = manager
            .write(pid, 0, b"abcdef", None, prefix.cancel_input.clone())
            .await?;
        assert_eq!(first.written_bytes, 3);
        assert!(prefix.cancel_input.is_cancelled());
        let cancelled = manager
            .write(pid, 0, b"def", None, prefix.cancel_input.clone())
            .await
            .unwrap_err();
        assert_eq!(cancelled.code, ProcessErrorCode::Cancelled);
        assert_eq!(
            manager.process_result(pid, None, 0).await?.info.status,
            ProcessStatus::Running
        );
        let second = manager
            .write(pid, 0, b"tail", None, CancellationToken::new())
            .await?;
        assert_eq!(second.written_bytes, 4);
        assert!(
            manager
                .close_stdin(pid, 0, None, CancellationToken::new())
                .await?
                .closed
        );
        Ok::<_, anyhow::Error>(())
    };
    let (snapshot, ()) =
        tokio::try_join!(async { Ok(manager.run_task(pid, request).await?) }, write)?;
    assert_eq!(snapshot.exit_code, Some(0));
    assert_eq!(snapshot.process_id, pid);
    assert_eq!(&*prefix.bytes.lock().unwrap(), b"abctail");
    assert_eq!(backend.starts.load(Ordering::SeqCst), 1);
    manager.close().await;
    backend.inner.executor().close().await?;
    Ok(())
}

#[tokio::test]
async fn lua_raw_patches_finish_in_program_order() {
    use pl_tool::workspace::{AgentWorkspace, ToolWorkspace, WorkspaceMutability};
    use pl_tool::workspace_file::{
        ExecutorWorkspaceFileBackend, ThreadWorkspaceFileTool, WorkspaceFileToolKind,
    };
    let root = tempfile::tempdir().unwrap();
    let workspace = ToolWorkspace::new(AgentWorkspace::confined(
        root.path(),
        WorkspaceMutability::ReadWrite,
    ));
    let backend = Arc::new(
        ExecutorWorkspaceFileBackend::confined(workspace.clone())
            .await
            .unwrap(),
    );
    let kind = WorkspaceFileToolKind::ApplyPatch;
    let definition = kind.definition();
    let patch = prepare_registration("apply_patch", &definition, ToolCallPolicy::DirectOnly)
        .unwrap()
        .attach(ToolHandle::new(pl_tool::binding::NativeWorkspaceTool::new(
            ThreadWorkspaceFileTool::new(
                Arc::new(pl_tool::execution_domain::ThreadExecutionDomains::single(
                    workspace.clone(),
                    pl_tool::execution_domain::ExecutionDomainLease::<ExecutorCommandBackend>::new(
                        backend.binding(),
                        "local",
                        None,
                    ),
                    "Workspace",
                    Some("local".into()),
                )),
                definition,
            ),
        )));
    let thread = start_program(
        "ordered-patches",
        "tools.apply_patch(args.first); tools.apply_patch(args.second)",
        json!({
            "first": "*** Begin Patch\n*** Add File: order.txt\n+first\n*** End Patch",
            "second": "*** Begin Patch\n*** Update File: order.txt\n@@\n-first\n+second\n*** End Patch"
        }),
        [patch],
    )
    .await;
    let guard = workspace.write_lock().await;
    let mut snapshots = thread.subscribe();
    let runner = tokio::spawn({
        let thread = thread.clone();
        async move { thread.run_turn(host::turn("patches")).await }
    });
    tokio::time::timeout(Duration::from_secs(5), async {
        while let Some(snapshot) = snapshots.next().await {
            if let Some(progress) = snapshot
                .tool_progress
                .values()
                .find(|progress| progress.execution().is_some())
            {
                let execution = progress.execution().unwrap();
                assert_eq!(execution.domain, "workspace");
                assert_eq!(execution.resolved_cwd.as_deref(), root.path().to_str());
                assert!(progress.parts().is_empty());
                assert!(!root.path().join("order.txt").exists());
                return;
            }
        }
        panic!("patch execution metadata was never published");
    })
    .await
    .unwrap();
    drop(guard);
    tokio::time::timeout(Duration::from_secs(10), runner)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert_eq!(
        std::fs::read_to_string(root.path().join("order.txt")).unwrap(),
        "second\n"
    );
    let snapshot = thread.snapshot();
    let [report] = crate::program_evidence::program_reports(&snapshot.context)
        .try_into()
        .unwrap();
    assert_eq!(report.event["status"], "succeeded");
    let effects = thread.effects().await.unwrap();
    assert_eq!(
        effects
            .iter()
            .flat_map(|effect| effect.deliveries.iter())
            .filter(|delivery| {
                delivery.tool_id == "apply_patch"
                    && matches!(delivery.outcome, any_agent::thread::ToolOutcome::Succeeded)
            })
            .count(),
        2
    );
    thread.close().await.unwrap();
}
