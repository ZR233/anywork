//! Top-level command receipts and stdin startup races through the real Thread owner.
use crate::binding_host as host;
use any_agent::{
    context::{OpaquePayload, ResourceReference},
    model::{
        DynModelSession, ModelRequest, ModelSession, ModelStepOutput, ModelToolCall,
        PreparedModelCall,
    },
    thread::{AgentHost, ToolDeliveryTarget, task::TaskStatus},
    tool::{
        ToolOutput,
        opaque::{ToolError, ToolExposure},
    },
};
use pl_agent_tool::{Tool, ToolDefinition, ToolHandle};
use pl_tool::{
    binding::{ToolCallPolicy, prepare_registration},
    command::*,
    exec::{CommandOutputArchive, ThreadExecTool, ThreadWriteStdinTool},
    invocation::WorkspaceInvocation,
};
use serde_json::{Value, json};
use std::{
    collections::VecDeque,
    future::Future,
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    task::Poll,
    time::Duration,
};
use tokio::sync::Semaphore;

struct Script(VecDeque<Vec<ModelToolCall>>);
impl ModelSession for Script {
    async fn close(&mut self) -> Result<(), any_agent::model::ModelError> {
        Ok(())
    }
    async fn prepare(
        &mut self,
        request: ModelRequest,
    ) -> Result<PreparedModelCall, any_agent::model::ModelError> {
        tokio::task::yield_now().await;
        // Background completion is also an inbox wake. Reissue the same selected-task
        // wait after such a wake, using a new call identity and the original task IDs.
        let latest_wait = request.context.records.iter().rev().find(|record| {
            matches!(
                &record.source,
                any_agent::context::ContextSource::ToolResult { tool_id, .. } if tool_id == "wait"
            )
        });
        let retry = latest_wait.and_then(|record| {
            let any_agent::context::ContextSource::ToolResult { call_id, .. } = &record.source
            else {
                return None;
            };
            let result = record.content.iter().find_map(|content| match content {
                any_agent::context::ContextContent::Text { text } => {
                    serde_json::from_str::<Value>(text).ok()
                }
                _ => None,
            })?;
            let still_running = result["tasks"]
                .as_array()?
                .iter()
                .any(|task| task["status"] == "running");
            if !still_running {
                return None;
            }
            assert_eq!(
                result["timedOut"], false,
                "selected command tasks must settle before the wait deadline"
            );
            let mut call = request
                .context
                .records
                .iter()
                .flat_map(|record| record.tool_calls.iter())
                .find(|call| &call.call_id == call_id)?
                .clone();
            call.call_id = format!("retry-{}", request.attempt_id);
            Some(call)
        });
        let calls = retry
            .map(|call| vec![call])
            .unwrap_or_else(|| self.0.pop_front().unwrap_or_default());
        Ok(PreparedModelCall::new(async move {
            Ok(ModelStepOutput {
                turn_action: Default::default(),
                attempt_id: request.attempt_id,
                base_context_revision: request.context.revision,
                content: Vec::new(),
                tool_calls: calls,
                private_context: None,
                usage: Default::default(),
            })
        }))
    }
}
fn call(id: &str, tool: &str, input: Value) -> ModelToolCall {
    ModelToolCall {
        call_id: id.into(),
        tool_id: tool.into(),
        arguments: OpaquePayload::new("application/json", 1, input.to_string()).unwrap(),
        rejection: None,
        presentation_contract: None,
    }
}
#[derive(Debug)]
struct Archive;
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
        ResourceReference::new(
            path.to_string_lossy().into_owned(),
            format!("sha256:{}", hex::encode(Sha256::digest(&bytes))),
            bytes.len() as u64,
            "text/plain".into(),
        )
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
/// Signals only after the actual stdin author has suspended while startup is still held.
struct ProbeStdin {
    inner: ThreadWriteStdinTool<GatedBackend>,
    pending: Arc<Semaphore>,
}
impl Tool for ProbeStdin {
    type Input = OpaquePayload;
    type Context = WorkspaceInvocation;
    type Output = ToolOutput;
    type Error = ToolError;
    fn definition(&self) -> &ToolDefinition {
        self.inner.definition()
    }
    async fn execute(
        &self,
        input: OpaquePayload,
        context: WorkspaceInvocation,
    ) -> Result<ToolOutput, ToolError> {
        let future = self.inner.execute(input, context);
        tokio::pin!(future);
        let mut signalled = false;
        std::future::poll_fn(|cx| match future.as_mut().poll(cx) {
            Poll::Pending => {
                if !signalled {
                    self.pending.add_permits(1);
                    signalled = true;
                }
                Poll::Pending
            }
            Poll::Ready(result) => Poll::Ready(result),
        })
        .await
    }
}
async fn permit(semaphore: &Semaphore) {
    tokio::time::timeout(Duration::from_secs(10), semaphore.acquire())
        .await
        .expect("lifecycle boundary must be reached")
        .unwrap()
        .forget();
}
fn data(effects: &[Arc<any_agent::thread::ThreadEffectBatch>], id: &str) -> Value {
    effects
        .iter()
        .flat_map(|effect| effect.deliveries.iter())
        .rev()
        .find(|d| d.call_id == id && d.output.data().is_some())
        .unwrap_or_else(|| {
            panic!(
                "missing result for {id}: {:?}",
                effects
                    .iter()
                    .flat_map(|effect| effect.deliveries.iter())
                    .map(|delivery| (&delivery.call_id, delivery.output.data()))
                    .collect::<Vec<_>>()
            )
        })
        .output
        .data()
        .unwrap()
        .clone()
}
fn terminal(effects: &[Arc<any_agent::thread::ThreadEffectBatch>], id: &str) -> TaskStatus {
    effects
        .iter()
        .rev()
        .flat_map(|effect| effect.tasks.iter())
        .find(|task| task.call_id == id && task.status != TaskStatus::Running)
        .unwrap_or_else(|| panic!("missing terminal task {id}"))
        .status
}

fn command_domains<B: CommandBackend>(
    backend: Arc<B>,
    target: &ExecutorCommandBackend,
) -> Arc<pl_tool::execution_domain::ThreadExecutionDomains<B>> {
    use pl_tool::{
        execution_domain::{ExecutionDomainLease, ThreadExecutionDomains},
        workspace::{AgentWorkspace, ToolWorkspace},
    };
    let binding = target.binding();
    let workspace = ToolWorkspace::new(AgentWorkspace::local(binding.root()));
    Arc::new(ThreadExecutionDomains::single(
        workspace,
        ExecutionDomainLease::new(binding, "local", None).with_commands(
            backend,
            target.environment().shell,
            Arc::new(Archive),
        ),
        "Workspace",
        Some("local".into()),
    ))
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
            Arc::new(Archive),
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
    let tool = ThreadExecTool::new(domains.clone(), domains.exec_definition());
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
        json!({"command":"printf executed > forbidden"}),
    ));
    tokio::select! {
        result = &mut workspace_call => panic!("workspace call finished before preparation: {result:?}"),
        () = permit(&workspace_backend.entered) => {}
    }
    authority.revoke();
    workspace_backend.release.add_permits(1);
    let error = workspace_call.await.unwrap_err();
    let data = error.observed_output().unwrap().data().unwrap();
    assert_eq!(data["diagnostic"]["code"], "exec.target_unavailable");
    assert_eq!(data["processStarted"], false);
    assert_eq!(data["execution"]["domain"], "workspace");
    assert_eq!(data["execution"]["cwd"], workspace.path().to_str().unwrap());
    assert_eq!(workspace_backend.starts.load(Ordering::SeqCst), 0);
    assert!(!workspace.path().join("forbidden").exists());

    let host_output = invoke("host", json!({"command":"printf host", "domain":"host"})).await?;
    let data = host_output.data().unwrap();
    assert_eq!(data["execution"]["domain"], "host");
    assert_eq!(data["execution"]["cwd"], host.path().to_str().unwrap());
    assert_eq!(data["stdout"], "host");
    tool.close().await?;
    Ok(())
}

#[tokio::test]
async fn top_level_background_receipt_accepts_immediate_input_or_eof_before_startup() {
    for (chars, fail, cancel, revoke, expire) in [
        ("hello\n", false, false, false, false),
        ("", false, false, false, false),
        ("never sent", true, false, false, false),
        ("never sent", false, true, false, false),
        ("revoked input", false, false, true, false),
        ("expired input", false, false, false, true),
    ] {
        let root = tempfile::tempdir().unwrap();
        let backend = Arc::new(GatedBackend {
            inner: ExecutorCommandBackend::local(root.path()).unwrap(),
            entered: Semaphore::new(0),
            release: Semaphore::new(0),
            starts: AtomicUsize::new(0),
            fail,
            prefix: None,
        });
        let manager = Arc::new(CommandProcessManager::unbound());
        let domains = command_domains(backend.clone(), &backend.inner);
        let definition = pl_tool::exec::exec_definition();
        let exec =
            ThreadExecTool::from_process_manager(manager.clone(), domains, definition.clone())
                .registration(
                    prepare_registration("exec_command", &definition, ToolCallPolicy::DirectOnly)
                        .unwrap(),
                );
        let pending = Arc::new(Semaphore::new(0));
        let definition = pl_tool::exec::write_stdin_definition();
        let authority = any_agent::tool::opaque::ToolAuthorization::unique();
        let stdin = prepare_registration("write_stdin", &definition, ToolCallPolicy::DirectOnly)
            .unwrap()
            .attach(ToolHandle::new(pl_tool::binding::NativeWorkspaceTool::new(
                ProbeStdin {
                    inner: ThreadWriteStdinTool::new(manager.clone(), definition),
                    pending: pending.clone(),
                },
            )))
            .with_background_request(|_| true)
            .with_authorization(authority.clone());
        let definition = pl_tool::task_control::wait_definition();
        let wait = pl_tool::task_control::TaskControlKind::Wait.registration(
            definition.clone(),
            prepare_registration("wait", &definition, ToolCallPolicy::DirectOnly).unwrap(),
        );
        let definition = pl_tool::task_control::query_definition();
        let query = pl_tool::task_control::TaskControlKind::Query.registration(
            definition.clone(),
            prepare_registration("get_tool_task", &definition, ToolCallPolicy::DirectOnly).unwrap(),
        );
        let model = Script([
            vec![call("original", "exec_command", json!({"command":"printf 'once\\n' >> launches; cat", "interactive":true,"background":true,"timeoutSeconds":if expire {1} else {10}}))],
            vec![call("input", "write_stdin", json!({"taskId":"task:original","chars":chars,"closeStdin":true}))],
            vec![call("joined", "wait", json!({"kind":"task","mode":"all","refs":[{"taskId":"task:original"},{"taskId":"task:input"}],"timeoutMs":10000}))],
            vec![call("saved", "get_tool_task", json!({"taskId":"task:original","resultCursor":0}))],
        ].into());
        let thread =
            AgentHost::start("command-startup".into(), DynModelSession::new(model)).unwrap();
        thread
            .register_tools(vec![exec, stdin, wait, query])
            .await
            .unwrap();
        let runner = tokio::spawn({
            let thread = thread.clone();
            async move {
                let mut input = host::turn("start");
                input.max_model_steps =
                    any_agent::thread::ModelStepLimit::Limited(8.try_into().unwrap());
                thread.run_turn(input).await
            }
        });
        permit(&backend.entered).await;
        let snapshot = thread.snapshot();
        let progress = &snapshot.tool_progress["task:original"];
        let execution = progress
            .execution()
            .expect("startup publishes its selected execution target");
        assert_eq!(execution.domain, "workspace");
        assert_eq!(execution.resolved_cwd.as_deref(), root.path().to_str());
        assert!(progress.parts().is_empty(), "startup is silent");
        permit(&pending).await;
        assert_eq!(backend.starts.load(Ordering::SeqCst), 0);
        if cancel {
            thread.cancel_task("task:original".into()).await.unwrap();
        }
        if revoke {
            authority.revoke();
        }
        if !cancel && !expire {
            backend.release.add_permits(1);
        }
        if revoke {
            tokio::time::timeout(Duration::from_secs(5), async {
                loop {
                    let snapshot = thread.snapshot();
                    if snapshot
                        .tasks
                        .values()
                        .chain(snapshot.terminal_tasks.iter())
                        .any(|task| task.call_id == "input" && task.status != TaskStatus::Running)
                    {
                        break;
                    }
                    tokio::task::yield_now().await;
                }
            })
            .await
            .expect("revoked input must stop after startup readiness");
            thread.cancel_task("task:original".into()).await.unwrap();
        }
        tokio::time::timeout(Duration::from_secs(15), runner)
            .await
            .expect("startup/input must settle")
            .unwrap()
            .unwrap();
        let effects = thread.effects().await.unwrap();
        let receipt = thread.snapshot().context.records.iter()
            .filter(|record| matches!(&record.source, any_agent::context::ContextSource::ToolResult { call_id, .. } if call_id == "original"))
            .flat_map(|record| record.content.iter())
            .filter_map(|content| match content { any_agent::context::ContextContent::Text { text } => serde_json::from_str::<Value>(text).ok(), _ => None })
            .find(|value| value["status"] == "running")
            .expect("the original command must acknowledge its own task identity");
        assert_eq!(receipt["taskId"], "task:original");
        if fail || cancel || revoke || expire {
            if revoke {
                assert!(backend.starts.load(Ordering::SeqCst) <= 1);
            } else {
                assert_eq!(backend.starts.load(Ordering::SeqCst), 0);
            }
            if !revoke {
                assert!(!root.path().join("launches").exists());
            }
            assert_eq!(terminal(&effects, "input"), TaskStatus::Failed);
            if !revoke {
                let input = data(&effects, "input");
                assert_eq!(input["targetTaskId"], "task:original");
                assert_eq!(input["inputReceipt"]["acceptedBytes"], 0);
                assert_eq!(input["inputReceipt"]["outcome"], "notSent");
            }
        } else {
            assert_eq!(terminal(&effects, "original"), TaskStatus::Succeeded);
            assert_eq!(terminal(&effects, "input"), TaskStatus::Succeeded);
            assert_eq!(backend.starts.load(Ordering::SeqCst), 1);
            assert_eq!(
                std::fs::read_to_string(root.path().join("launches")).unwrap(),
                "once\n"
            );
            let input = data(&effects, "input");
            assert_eq!(input["targetTaskId"], "task:original");
            assert_eq!(input["inputReceipt"]["acceptedBytes"], chars.len());
            assert_eq!(input["inputReceipt"]["closeState"], "closed");
        }
        let saved = data(&effects, "saved");
        assert_eq!(saved["task"]["taskId"], "task:original");
        let saved_result: Value = serde_json::from_str(
            saved["result"]["content"]
                .as_str()
                .unwrap_or_else(|| panic!("terminal result missing: {saved}")),
        )
        .unwrap();
        if fail {
            assert!(
                saved_result
                    .to_string()
                    .contains("injected startup failure")
            );
        } else if cancel || revoke {
            assert!(saved_result.to_string().contains("cancel"));
        } else if expire {
            assert!(saved_result.to_string().contains("timed_out"));
        } else {
            assert_eq!(saved_result["data"]["value"]["stdout"], chars);
            assert_eq!(saved_result["data"]["value"]["taskId"], "task:original");
        }
        if revoke {
            assert!(
                !saved["result"]["content"]
                    .as_str()
                    .unwrap()
                    .contains("revoked input")
            );
        }
        thread.close().await.unwrap();
        manager.close().await;
        backend.inner.executor().close().await.unwrap();
    }
}

#[tokio::test]
async fn lua_child_background_request_is_rejected_without_starting_a_process() {
    let root = tempfile::tempdir().unwrap();
    let definition = pl_tool::exec::exec_definition();
    let backend = Arc::new(ExecutorCommandBackend::local(root.path()).unwrap());
    let exec = ThreadExecTool::new(
        command_domains(backend.clone(), &backend),
        definition.clone(),
    )
    .registration(
        prepare_registration("exec_command", &definition, ToolCallPolicy::DirectOnly).unwrap(),
    )
    .with_exposure(ToolExposure::Dual { parallel: true });
    let lua = pl_tool::lua::LuaTool::new();
    let lua = prepare_registration(
        pl_tool::lua::TOOL_RUN_CODE,
        lua.definition(),
        ToolCallPolicy::DirectOnly,
    )
    .unwrap()
    .attach(ToolHandle::new(lua))
    .with_nested_calls();
    let model = Script([vec![call("program", pl_tool::lua::TOOL_RUN_CODE, json!({"code":"local ok, err = pcall(tools.exec_command, {command='touch forbidden', background=true}); assert(not ok); return err"}))]].into());
    let thread = AgentHost::start("nested-background".into(), DynModelSession::new(model)).unwrap();
    thread.register_tools(vec![exec, lua]).await.unwrap();
    thread.run_turn(host::turn("nested")).await.unwrap();
    assert!(!root.path().join("forbidden").exists());
    let effects = thread.effects().await.unwrap();
    assert!(
        effects
            .iter()
            .flat_map(|effect| effect.deliveries.iter())
            .any(|d| {
                d.output
                    .data()
                    .is_some_and(|v| v["diagnostic"]["code"] == "exec.nested_background")
            })
    );
    thread.close().await.unwrap();
    backend.executor().close().await.unwrap();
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
async fn cancelled_partial_input_preserves_exact_acceptance_and_keeps_target_owned() {
    let root = tempfile::tempdir().unwrap();
    let prefix = PrefixControl {
        bytes: Default::default(),
        cancel_input: Default::default(),
    };
    let backend = Arc::new(GatedBackend {
        inner: ExecutorCommandBackend::local(root.path()).unwrap(),
        entered: Semaphore::new(0),
        release: Semaphore::new(1),
        starts: AtomicUsize::new(0),
        fail: false,
        prefix: Some(prefix.clone()),
    });
    let manager = CommandProcessManager::new(backend.clone());
    let snapshot = manager
        .start(CommandStartRequest {
            command: "deterministic input transport".into(),
            interactive: true,
            cwd: None,

            timeout: Duration::from_secs(10),
            yield_time: Duration::ZERO,
            max_output_chars: 4096,
            session_id: "partial".into(),
            tool_id: "exec_command".into(),
            call_id: "original".into(),
            cancellation_token: None,
            output_observer: None,
        })
        .await
        .unwrap();
    let process_id = snapshot.process_id.unwrap();
    let first = manager
        .write_stdin(CommandWriteRequest {
            process_id: process_id.clone(),
            chars: "abcdef".into(),
            close_stdin: true,
            cancellation: prefix.cancel_input.clone(),
            yield_time: Duration::ZERO,
            max_output_chars: 4096,
        })
        .await
        .unwrap();
    let receipt = first.input_receipt.unwrap();
    assert_eq!(receipt.accepted_bytes, 3);
    assert!(matches!(receipt.outcome, CommandInputOutcome::Cancelled));
    assert_eq!(receipt.close_state, Some(StdinCloseState::Open));
    assert!(
        first.process_id.is_some(),
        "input cancellation must leave the original process owned"
    );
    let second = manager
        .write_stdin(CommandWriteRequest {
            process_id,
            chars: "tail".into(),
            close_stdin: true,
            cancellation: Default::default(),
            yield_time: Duration::ZERO,
            max_output_chars: 4096,
        })
        .await
        .unwrap();
    let receipt = second.input_receipt.unwrap();
    assert_eq!(receipt.accepted_bytes, 4);
    assert!(matches!(receipt.outcome, CommandInputOutcome::Complete));
    assert_eq!(receipt.close_state, Some(StdinCloseState::Closed));
    assert_eq!(&*prefix.bytes.lock().unwrap(), b"abctail");
    assert_eq!(backend.starts.load(Ordering::SeqCst), 1);
    manager.close().await;
    backend.inner.executor().close().await.unwrap();
}

#[tokio::test]
async fn ordinary_top_level_commands_in_one_batch_start_concurrently() {
    let root = tempfile::tempdir().unwrap();
    let backend = Arc::new(GatedBackend {
        inner: ExecutorCommandBackend::local(root.path()).unwrap(),
        entered: Semaphore::new(0),
        release: Semaphore::new(0),
        starts: AtomicUsize::new(0),
        fail: false,
        prefix: None,
    });
    let definition = pl_tool::exec::exec_definition();
    let exec = ThreadExecTool::new(
        command_domains(backend.clone(), &backend.inner),
        definition.clone(),
    )
    .registration(
        prepare_registration("exec_command", &definition, ToolCallPolicy::DirectOnly).unwrap(),
    );
    let model = Script(
        [vec![
            call("first", "exec_command", json!({"command":"printf first"})),
            call("second", "exec_command", json!({"command":"printf second"})),
        ]]
        .into(),
    );
    let thread = AgentHost::start("parallel-command".into(), DynModelSession::new(model)).unwrap();
    thread.register_tools(vec![exec]).await.unwrap();
    let runner = tokio::spawn({
        let thread = thread.clone();
        async move { thread.run_turn(host::turn("parallel")).await }
    });
    permit(&backend.entered).await;
    permit(&backend.entered).await; // Neither command has been released yet.
    backend.release.add_permits(2);
    tokio::time::timeout(Duration::from_secs(15), runner)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    let effects = thread.effects().await.unwrap();
    assert_eq!(data(&effects, "first")["stdout"], "first");
    assert_eq!(data(&effects, "second")["stdout"], "second");
    for id in ["first", "second"] {
        assert_eq!(data(&effects, id)["taskId"], format!("task:{id}"));
        assert_eq!(data(&effects, id)["exitCode"], 0);
        assert_eq!(
            effects
                .iter()
                .flat_map(|effect| effect.deliveries.iter())
                .filter(|delivery| delivery.call_id == id
                    && delivery.target == ToolDeliveryTarget::CallResult)
                .count(),
            1
        );
    }
    assert_eq!(backend.starts.load(Ordering::SeqCst), 2);
    thread.close().await.unwrap();
    backend.inner.executor().close().await.unwrap();
}

#[tokio::test]
async fn top_level_raw_patches_in_one_batch_finish_in_submission_order() {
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
        )))
        .foreground_coexisting()
        .with_exposure(ToolExposure::Dual { parallel: false });
    let patches = [
        "*** Begin Patch\n*** Add File: order.txt\n+first\n*** End Patch",
        "*** Begin Patch\n*** Update File: order.txt\n@@\n-first\n+second\n*** End Patch",
    ];
    let calls = patches
        .into_iter()
        .enumerate()
        .map(|(index, patch)| ModelToolCall {
            call_id: format!("patch-{index}"),
            tool_id: "apply_patch".into(),
            arguments: OpaquePayload::text(patch),
            rejection: None,
            presentation_contract: None,
        })
        .collect();
    let thread = AgentHost::start(
        "ordered-patches".into(),
        DynModelSession::new(Script([calls].into())),
    )
    .unwrap();
    thread.register_tools(vec![patch]).await.unwrap();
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
    runner.await.unwrap().unwrap();
    assert_eq!(
        std::fs::read_to_string(root.path().join("order.txt")).unwrap(),
        "second\n"
    );
    let effects = thread.effects().await.unwrap();
    assert_eq!(terminal(&effects, "patch-0"), TaskStatus::Succeeded);
    assert_eq!(terminal(&effects, "patch-1"), TaskStatus::Succeeded);
    thread.close().await.unwrap();
}
