//! This fixture resolves outside the workspace and invokes the public tools.
//! The process port uses an actual shell and pipe; LSP ports isolate service IO
//! while assertions cover tool validation, path sequencing and full result retention.
use pl_agent_tool::Tool;
use pl_tool_command::exec::{ExecContext, ExecTool, exec_definition};
use pl_tool_command::process::{
    CancellationToken, CommandCaptureResult, CommandCaptureState, CommandCapturedStream,
    CommandOutputSnapshot, CommandProcessFinalResult, CommandProcessLifecycle, FinalCommandProcess,
    ProcessExecutor, ProcessRequest, ProcessResult, ProcessStatus, RunningCommandProcess,
};
use pl_tool_lsp::capabilities::{LspCapabilitiesTool, lsp_capabilities_definition};
use pl_tool_lsp::query::{LspQueryTool, QueryError, lsp_query_definition};
use pl_tool_lsp::support::{
    Capabilities, CapabilityReader, LspContext, Operation, QueryRequest, QueryResult, QueryService,
    ServerCapabilities,
};
use std::{
    io,
    path::PathBuf,
    process::Stdio,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
};
use tokio::{
    io::AsyncWriteExt,
    process::ChildStdin,
    sync::{Mutex, Notify},
};

#[derive(Clone, Default)]
struct PipeOwner(Arc<PipeState>);
#[derive(Default)]
struct PipeState {
    stdin: Mutex<Option<ChildStdin>>,
    ready: Notify,
    starts: AtomicUsize,
}

fn observation() -> CommandOutputSnapshot {
    CommandOutputSnapshot {
        state: CommandProcessLifecycle::Running(RunningCommandProcess::healthy()),
        process_id: "fixture-pipe".into(),
        stdout: pl_tool_command::process::TruncatedOutput::empty(),
        stderr: pl_tool_command::process::TruncatedOutput::empty(),
        stdout_omission_marker: None,
        stderr_omission_marker: None,
        output_file: "stdout.raw".into(),
        capture_file: "stdout.raw".into(),
        stderr_output_file: "stderr.raw".into(),
        stderr_capture_file: "stderr.raw".into(),
        message: "observed".into(),
        output_revision: 0,
        exit_code: None,
        signal: None,
        elapsed_ms: 0,
        cancel_requested: false,
        stdout_text_lossy: false,
        stderr_text_lossy: false,
        output_artifacts: vec![],
        output_failure: None,
        capture: None,
        capture_limit_bytes: 16 * 1024 * 1024,
        model_output_bytes_cap: None,
    }
}

impl ProcessExecutor for PipeOwner {
    type Error = io::Error;
    async fn run(&self, request: ProcessRequest) -> io::Result<CommandOutputSnapshot> {
        assert_eq!(request.timeout, Some(std::time::Duration::from_secs(17)));
        assert_eq!(request.max_output_bytes, 50000);
        assert_eq!(request.domain.as_deref(), Some("cloud-gpu"));
        assert!(!request.cancellation.is_cancelled());
        let mut child = tokio::process::Command::new("sh")
            .arg("-c")
            .arg(request.command)
            .stdin(if request.interactive {
                Stdio::piped()
            } else {
                Stdio::null()
            })
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()?;
        self.0.starts.fetch_add(1, Ordering::SeqCst);
        *self.0.stdin.lock().await = child.stdin.take();
        self.0.ready.notify_one();
        let output = child.wait_with_output().await?;
        let mut snapshot = observation();
        snapshot.exit_code = output.status.code();
        snapshot.state = CommandProcessLifecycle::Final(FinalCommandProcess::new(
            CommandProcessFinalResult::Succeeded {
                exit_code: output.status.code().unwrap(),
            },
        ));
        snapshot.stdout.content = String::from_utf8(output.stdout).unwrap();
        snapshot.stderr.content = String::from_utf8(output.stderr).unwrap();
        snapshot.stdout.original_length = snapshot.stdout.content.len();
        snapshot.stderr.original_length = snapshot.stderr.content.len();
        let stream = |bytes| CommandCapturedStream {
            state: CommandCaptureState::Complete,
            confirmed_bytes: Some(bytes),
            error: None,
        };
        snapshot.capture = Some(CommandCaptureResult {
            stdout: stream(snapshot.stdout.original_length as u64),
            stderr: stream(snapshot.stderr.original_length as u64),
        });
        Ok(snapshot)
    }
}
#[tokio::test]
async fn exec_and_stdin_use_one_actual_pipe_and_preserve_domain_output() {
    let owner = PipeOwner::default();
    let exec = ExecTool::<PipeOwner>::new(exec_definition());
    let exec_owner = owner.clone();
    let mut running = tokio::spawn(async move {
        exec.execute(
            r#"{"purpose":"验证下游进程执行","command":"cat; printf err >&2","domain":"cloud-gpu","interactive":true,"timeoutMs":17000,"maxOutputBytes":50000}"#
                .into(),
            ExecContext {
                process: exec_owner,
                cancellation: CancellationToken::new(),
            },
        )
        .await
        .unwrap()
    });
    tokio::select! {
        result = &mut running => panic!("exec returned before exposing stdin: {result:?}"),
        () = owner.0.ready.notified() => {}
        () = tokio::time::sleep(std::time::Duration::from_secs(5)) => {
            running.abort();
            let _ = running.await;
            panic!("exec did not expose stdin");
        }
    }
    let mut stdin = owner.0.stdin.lock().await.take().expect("original stdin");
    stdin.write_all("汉字\n".as_bytes()).await.unwrap();
    stdin.shutdown().await.unwrap();
    drop(stdin);
    let result = tokio::time::timeout(std::time::Duration::from_secs(5), running)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(result.snapshot.stdout.content, "汉字\n");
    assert_eq!(result.snapshot.stderr.content, "err");
    assert_eq!(owner.0.starts.load(Ordering::SeqCst), 1);
    assert_eq!(
        result.outcome(),
        pl_tool_command::exec::ExecOutcome::Succeeded
    );
    let authored = result
        .result_with_execution::<String>(
            &[],
            Some("original-receipt"),
            Some(&serde_json::json!({"domain": "cloud-gpu"})),
            None,
        )
        .unwrap();
    let record = &authored.details().unwrap()["command"];
    let value = authored.data().unwrap();
    let wait: ProcessResult = serde_json::from_value(value.clone()).unwrap();
    assert_eq!(wait.info.pid, "original-receipt");
    assert_eq!(wait.info.domain, "cloud-gpu");
    assert_eq!(wait.info.status, ProcessStatus::Exited);
    assert_eq!(wait.info.code, Some(0));
    assert_eq!(wait.stdout, "汉字\n");
    assert_eq!(serde_json::to_value(wait).unwrap(), *value);
    assert_eq!(authored.data().unwrap()["stderr"], "err");
    assert_eq!(record["stdout"]["displayedBytes"], 7);
    assert_eq!(record["stderr"]["displayedBytes"], 3);
    assert_eq!(record["requestedBodyBytes"], 50000);
    assert_eq!(record["effectiveBodyBytes"], 50000);
}

#[tokio::test]
async fn invalid_exec_never_admits_a_process() {
    let owner = PipeOwner::default();
    let tool = ExecTool::<PipeOwner>::new(exec_definition());
    for raw in [
        r#"{"command":"cat"}"#,
        r#"{"command":"cat","purpose":null}"#,
        r#"{"command":"cat","purpose":""}"#,
        r#"{"command":"cat","purpose":" \t　"}"#,
        r#"{"command":"cat","purpose":"检查\n输入"}"#,
        r#"{"command":"cat","purpose":"检查\r输入"}"#,
        r#"{"command":"cat","purpose":"检查\u2028输入"}"#,
        r#"{"purpose":"验证下游进程执行","command":"cat","timeoutMs":0}"#,
        r#"{"purpose":"验证下游进程执行","command":"cat","maxOutputBytes":0}"#,
        r#"{"purpose":"验证下游进程执行","command":"  "}"#,
    ] {
        let error = tool
            .execute(
                raw.into(),
                ExecContext {
                    process: owner.clone(),
                    cancellation: CancellationToken::new(),
                },
            )
            .await
            .unwrap_err();
        let pl_tool_command::exec::ExecError::InvalidInput(error) = error else {
            panic!("input error");
        };
        let diagnostic: serde_json::Value = error.diagnostic_data().unwrap();
        assert_eq!(diagnostic["processStarted"], false);
    }
    assert_eq!(owner.0.starts.load(Ordering::SeqCst), 0);
}

#[derive(Clone, Default)]
struct Service {
    queries: Arc<AtomicUsize>,
    resolutions: Arc<AtomicUsize>,
    cancel_after_resolve: Option<CancellationToken>,
}
impl CapabilityReader for Service {
    type Error = io::Error;
    async fn capabilities(&self) -> io::Result<Capabilities> {
        Ok(Capabilities {
            servers: vec![ServerCapabilities {
                id: "rust".into(),
                display_name: "Rust".into(),
                language_ids: vec!["rust".into()],
                operations: vec!["hover".into()],
                availability: "available".into(),
                ready: true,
            }],
        })
    }
}
impl QueryService for Service {
    type Error = io::Error;
    async fn resolve_path(&self, path: PathBuf, operation: Operation) -> io::Result<PathBuf> {
        self.resolutions.fetch_add(1, Ordering::SeqCst);
        assert_eq!(path, PathBuf::from("src/lib.rs"));
        assert_eq!(operation, Operation::Hover);
        if let Some(cancel) = &self.cancel_after_resolve {
            cancel.cancel();
        }
        Ok(PathBuf::from("/authorized/src/lib.rs"))
    }
    async fn query(&self, request: QueryRequest) -> io::Result<QueryResult> {
        self.queries.fetch_add(1, Ordering::SeqCst);
        assert_eq!(request.language_id, "rust");
        assert_eq!(
            request.file_path,
            Some(PathBuf::from("/authorized/src/lib.rs"))
        );
        assert_eq!((request.line, request.character), (Some(2), Some(3)));
        Ok(QueryResult {
            success: true,
            operation: request.operation,
            server_id: Some("rust".into()),
            result: "type information 汉字 ".repeat(2000),
            result_count: Some(1),
            file_count: Some(1),
        })
    }
}
fn hover() -> String {
    r#"{"languageId":"rust","operation":"hover","filePath":"src/lib.rs","line":2,"character":3}"#
        .into()
}

#[tokio::test]
async fn lsp_tools_execute_validate_resolve_and_retain_full_results() {
    let service = Service::default();
    let capabilities = LspCapabilitiesTool::<Service>::new(lsp_capabilities_definition())
        .execute(
            "{}".into(),
            LspContext {
                service: service.clone(),
                cancellation: CancellationToken::new(),
            },
        )
        .await
        .unwrap();
    assert_eq!(capabilities.value.servers[0].language_ids, ["rust"]);
    let tool = LspQueryTool::<Service>::new(lsp_query_definition());
    let result = tool
        .execute(
            hover(),
            LspContext {
                service: service.clone(),
                cancellation: CancellationToken::new(),
            },
        )
        .await
        .unwrap();
    let output = result.into_result().unwrap();
    let full = output.data().unwrap()["result"].as_str().unwrap();
    assert!(full.len() > 12 * 1024);
    assert!(output.content()[0].contains("LSP preview omitted"));
    assert!(full.contains("type information"));
    assert_eq!(service.resolutions.load(Ordering::SeqCst), 1);
    assert_eq!(service.queries.load(Ordering::SeqCst), 1);
    let invalid = hover().replace("\"line\":2", "\"line\":0");
    assert!(matches!(
        tool.execute(
            invalid,
            LspContext {
                service: service.clone(),
                cancellation: CancellationToken::new()
            }
        )
        .await,
        Err(QueryError::Invalid(_))
    ));
    assert_eq!(service.resolutions.load(Ordering::SeqCst), 1);
    assert_eq!(service.queries.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn lsp_cancellation_after_authorization_does_not_query_service() {
    let cancellation = CancellationToken::new();
    let service = Service {
        cancel_after_resolve: Some(cancellation.clone()),
        ..Default::default()
    };
    let result = LspQueryTool::<Service>::new(lsp_query_definition())
        .execute(
            hover(),
            LspContext {
                service: service.clone(),
                cancellation,
            },
        )
        .await;
    assert!(matches!(result, Err(QueryError::Cancelled)));
    assert_eq!(service.queries.load(Ordering::SeqCst), 0);
}
