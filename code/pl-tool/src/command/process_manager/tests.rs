use super::*;
#[cfg(target_os = "linux")]
use crate::command::ExecutorCommandBackend;
use crate::command::{CommandCapturePage, CommandStartControl, CommandStartError};
#[cfg(target_os = "linux")]
use futures::FutureExt as _;

/// A backend that makes any business I/O during synchronous preflight a test failure.
#[derive(Debug)]
struct PreflightOnlyBackend;

impl crate::command::CommandBackend for PreflightOnlyBackend {
    type Error = std::io::Error;
    async fn resolve_cwd(&self, _: Option<&std::path::Path>) -> Result<String, Self::Error> {
        panic!("preflight must not resolve cwd")
    }
    async fn output_target(
        &self,
        _: &str,
        _: &str,
        _: &str,
        _: &str,
    ) -> Result<CommandOutputTarget, Self::Error> {
        panic!("preflight must not create capture identities")
    }
    async fn spawn(
        &self,
        _: CommandSpawnRequest,
    ) -> Result<crate::command::ManagedCommand, Self::Error> {
        panic!("preflight must not spawn")
    }
    async fn prepare_output(
        &self,
        _: &CommandOutputTarget,
        _: &str,
        _: &str,
        _: u64,
    ) -> Result<(), Self::Error> {
        panic!("preflight must not prepare capture files")
    }
    async fn publish_output(&self, _: &CommandOutputTarget) -> Result<(), Self::Error> {
        panic!("preflight must not publish output")
    }
    async fn collect_output_artifacts(
        &self,
        _: &CommandOutputTarget,
        _: crate::command::CommandOutputSizes,
    ) -> Result<Vec<serde_json::Value>, Self::Error> {
        panic!("preflight must not collect artifacts")
    }
}

#[derive(Debug)]
struct NoArchive;
impl crate::exec::CommandOutputArchive for NoArchive {
    async fn retain(
        &self,
        _: &str,
        _: &CommandOutputSnapshot,
        _: crate::command::CommandCaptureStream,
    ) -> Result<any_agent::context::ResourceReference, any_agent::tool::opaque::ToolError> {
        panic!("rejected preflight must not archive")
    }
}

/// No external clock or process is involved: only the production manager/lifecycle owns timing.
#[derive(Debug)]
struct ClockBackend {
    expected_deadline: tokio::time::Instant,
    wait_error: Option<&'static str>,
}
impl crate::command::CommandBackend for ClockBackend {
    type Error = std::io::Error;
    async fn resolve_cwd(&self, _: Option<&std::path::Path>) -> Result<String, Self::Error> {
        Ok(".".into())
    }
    async fn output_target(
        &self,
        _: &str,
        _: &str,
        _: &str,
        _: &str,
    ) -> Result<CommandOutputTarget, Self::Error> {
        Ok(CommandOutputTarget::new(
            "stdout", "stdout", "stderr", "stderr",
        ))
    }
    async fn spawn(
        &self,
        request: CommandSpawnRequest,
    ) -> Result<crate::command::ManagedCommand, Self::Error> {
        assert_eq!(
            request.start_control.deadline(),
            Some(self.expected_deadline)
        );
        assert_eq!(request.start_control.check(), Ok(()));
        request.start_control.mark_start_attempted();
        let wait_error = self.wait_error;
        Ok(crate::command::ManagedCommand::new(
            None,
            crate::command::CommandIo {
                stdin: None,
                stdout: None,
                stderr: None,
            },
            move |cancel| async move {
                cancel.cancelled().await;
                if let Some(error) = wait_error {
                    return Err(crate::command::CommandWaitError::Backend(error.into()));
                }
                Ok(crate::command::CommandExit {
                    exit_code: None,
                    signal: None,
                })
            },
        ))
    }
    async fn prepare_output(
        &self,
        _: &CommandOutputTarget,
        _: &str,
        _: &str,
        _: u64,
    ) -> Result<(), Self::Error> {
        Ok(())
    }
    async fn publish_output(&self, _: &CommandOutputTarget) -> Result<(), Self::Error> {
        Ok(())
    }
    async fn collect_output_artifacts(
        &self,
        _: &CommandOutputTarget,
        _: crate::command::CommandOutputSizes,
    ) -> Result<Vec<serde_json::Value>, Self::Error> {
        Ok(vec![])
    }
}

#[tokio::test(start_paused = true)]
async fn preflight_occupies_capacity_without_charging_approval_wait_to_process_deadline() {
    let now = tokio::time::Instant::now();
    let backend = Arc::new(ClockBackend {
        expected_deadline: now + Duration::from_secs(605),
        wait_error: None,
    });
    let manager = CommandProcessManager::with_limits(CommandProcessLimits {
        total: Some(1),
        ..Default::default()
    });
    let target = Arc::new(CommandTarget::standalone(backend));
    let prepared = manager
        .prepare_bound_task(target.clone(), "thread", "pid:timed")
        .unwrap();
    tokio::time::advance(Duration::from_secs(600)).await;
    assert!(matches!(
        manager.prepare_bound_task(target, "thread", "pid:other"),
        Err(CommandAdmissionError::Capacity)
    ));
    let request = CommandStartRequest {
        command: "clock-controlled".into(),
        interactive: false,
        cwd: None,
        timeout: Some(Duration::from_secs(5)),
        max_output_bytes: 1024,
        session_id: "thread".into(),
        tool_id: "capture".into(),
        call_id: "call".into(),
        cancellation_token: None,
        output_observer: None,
    };
    let mut execution =
        Box::pin(manager.run_prepared_task(prepared, "thread", "pid:timed", request, None));
    assert!(futures::poll!(execution.as_mut()).is_pending());
    tokio::time::advance(Duration::from_secs(5)).await;
    let snapshot = execution.await.unwrap();
    manager.close().await;
    assert!(matches!(
        snapshot.state.final_result(),
        Some(CommandProcessFinalResult::TimedOut)
    ));
    assert_eq!(snapshot.elapsed_ms, 5000);
    assert_eq!((snapshot.exit_code, snapshot.signal), (None, None));
}

#[tokio::test(start_paused = true)]
async fn cancelled_command_without_separate_capture_reports_wait_failure_and_releases_capacity() {
    let manager = CommandProcessManager::with_limits(CommandProcessLimits {
        total: Some(1),
        ..Default::default()
    });
    let target = Arc::new(CommandTarget::standalone(Arc::new(ClockBackend {
        expected_deadline: tokio::time::Instant::now() + Duration::from_secs(30),
        wait_error: Some("未确认命令清理"),
    })));
    let cancel = CancellationToken::new();
    let request = CommandStartRequest {
        timeout: Some(Duration::from_secs(30)),
        cancellation_token: Some(cancel.clone()),
        ..request("cancel".into(), false)
    };
    let mut execution =
        Box::pin(manager.run_bound_task(target.clone(), "pid:cancel", request, None));
    assert!(futures::poll!(execution.as_mut()).is_pending());
    manager.wait_for_registration("pid:cancel").await.unwrap();
    cancel.cancel();
    let outcome = tokio::time::timeout(Duration::from_secs(1), execution).await;
    let capacity = manager.prepare_bound_task(target, "proc-unit", "pid:next");
    manager.close().await;
    let snapshot = outcome.expect("命令等待失败后应交付终态").unwrap();
    assert_eq!(
        snapshot.state.final_result(),
        Some(&CommandProcessFinalResult::Failed {
            failure: CommandProcessFailure::Wait {
                message: "failed to wait for process: 未确认命令清理".into(),
            },
        })
    );
    assert_eq!((snapshot.exit_code, snapshot.signal), (None, None));
    assert!(capacity.is_ok(), "失败的命令仍占用执行名额");
}

#[tokio::test]
async fn prepared_target_rechecks_its_original_revoked_lease_without_starting() -> anyhow::Result<()>
{
    use crate::{
        command::WorkspaceExecutionBinding,
        environment::ShellDialect,
        execution_domain::{ExecutionDomainLease, ThreadExecutionDomains},
        workspace::{AgentWorkspace, ToolWorkspace},
    };
    let root = tempfile::tempdir()?;
    let executor = pl_remote_helper::Executor::local()?;
    let authority = any_agent::tool::opaque::ToolAuthorization::unique();
    let binding = WorkspaceExecutionBinding::new(executor.clone(), root.path().to_str().unwrap())?;
    let domains = ThreadExecutionDomains::single(
        ToolWorkspace::new(AgentWorkspace::local(root.path())),
        ExecutionDomainLease::new(binding, "local", None)
            .with_authorization(authority.clone())
            .with_commands(
                Arc::new(PreflightOnlyBackend),
                ShellDialect::Bash,
                Arc::new(NoArchive),
            ),
        "original",
        Some("local".into()),
    );
    let manager = CommandProcessManager::with_limits(CommandProcessLimits {
        total: Some(1),
        ..Default::default()
    });
    let target = Arc::new(domains.command(None)?);
    let prepared = manager.prepare_bound_task(target.clone(), "thread", "pid:revoked")?;
    authority.revoke();
    assert!(matches!(
        manager.prepare_bound_task(target, "thread", "pid:other"),
        Err(CommandAdmissionError::Target(
            crate::execution_domain::ExecutionDomainError::PermissionDenied(_)
        ))
    ));
    let request = CommandStartRequest {
        command: "never-start".into(),
        interactive: false,
        cwd: None,
        timeout: None,
        max_output_bytes: 1024,
        session_id: "thread".into(),
        tool_id: "capture".into(),
        call_id: "call".into(),
        cancellation_token: None,
        output_observer: None,
    };
    let outcome = manager
        .run_prepared_task(prepared, "thread", "pid:revoked", request, None)
        .await;
    manager.close().await;
    executor.close().await?;
    let error = outcome.unwrap_err();
    assert!(matches!(error.failure, CommandRunFailure::PermissionDenied));
    assert_eq!(error.process_started, Some(false));
    Ok(())
}

#[tokio::test]
async fn prepared_admission_reserves_capacity_but_cannot_delay_physical_shutdown() {
    let manager =
        CommandProcessManager::<PreflightOnlyBackend>::with_limits(CommandProcessLimits {
            total: Some(2),
            per_endpoint: BTreeMap::from([("local".into(), 1)]),
        });
    let target = Arc::new(CommandTarget::standalone(Arc::new(PreflightOnlyBackend)));
    let first = manager
        .prepare_bound_task(target.clone(), "thread", "pid:first")
        .unwrap();
    assert!(matches!(
        manager.prepare_bound_task(target.clone(), "thread", "pid:second"),
        Err(CommandAdmissionError::Capacity)
    ));
    // ACP uses the same prepare path inside run_bound_task; neither entry exists yet.
    assert_eq!(
        manager
            .process_result("pid:first", None, 0)
            .await
            .unwrap_err()
            .code,
        ProcessErrorCode::NotFound
    );
    drop(first);
    let second = manager
        .prepare_bound_task(target, "thread", "pid:second")
        .unwrap();
    // The owner may still be waiting on approval or a History fence with this reservation.
    tokio::time::timeout(Duration::from_secs(5), manager.stop_and_join())
        .await
        .expect("a pre-start reservation must not block physical shutdown");
    let error = manager
        .run_prepared_task(
            second,
            "thread",
            "pid:second",
            CommandStartRequest {
                command: "must not start".into(),
                interactive: false,
                cwd: None,
                timeout: None,
                max_output_bytes: 65536,
                session_id: "proc-unit".into(),
                tool_id: "proc-unit".into(),
                call_id: "proc-unit".into(),
                cancellation_token: None,
                output_observer: None,
            },
            None,
        )
        .await
        .unwrap_err();
    assert!(matches!(error.failure, CommandRunFailure::Cancelled));
    assert_eq!(error.process_started, Some(false));
    manager.close().await;
    assert_eq!(manager.lifecycle(), ProcessManagerLifecycle::Closed);
}

#[tokio::test]
async fn prepared_admission_cannot_transfer_to_another_thread_pid_or_manager() {
    let owner = CommandProcessManager::<PreflightOnlyBackend>::with_limits(CommandProcessLimits {
        total: Some(1),
        ..Default::default()
    });
    let other = CommandProcessManager::<PreflightOnlyBackend>::unbound();
    let target = Arc::new(CommandTarget::standalone(Arc::new(PreflightOnlyBackend)));
    for (thread, pid, use_other_manager) in [
        ("wrong-thread", "pid:original", false),
        ("thread", "pid:wrong", false),
        ("thread", "pid:original", true),
    ] {
        let prepared = owner
            .prepare_bound_task(target.clone(), "thread", "pid:original")
            .unwrap();
        let manager = if use_other_manager { &other } else { &owner };
        let request = CommandStartRequest {
            command: "never-start".into(),
            interactive: false,
            cwd: None,
            timeout: None,
            max_output_bytes: 1024,
            session_id: thread.into(),
            tool_id: "capture".into(),
            call_id: "call".into(),
            cancellation_token: None,
            output_observer: None,
        };
        let error = manager
            .run_prepared_task(prepared, thread, pid, request, None)
            .await
            .unwrap_err();
        assert!(matches!(error.failure, CommandRunFailure::PermissionDenied));
        assert_eq!(error.process_started, Some(false));
        // The consumed invalid handoff must release its original owner's capacity too.
        drop(
            owner
                .prepare_bound_task(target.clone(), "thread", "pid:replacement")
                .unwrap(),
        );
    }
    owner.close().await;
    other.close().await;
}

#[tokio::test]
async fn cancelled_prepared_start_releases_capacity_without_entering_backend() {
    let manager =
        CommandProcessManager::<PreflightOnlyBackend>::with_limits(CommandProcessLimits {
            total: Some(1),
            ..Default::default()
        });
    let target = Arc::new(CommandTarget::standalone(Arc::new(PreflightOnlyBackend)));
    let prepared = manager
        .prepare_bound_task(target.clone(), "thread", "pid:cancelled")
        .unwrap();
    let cancellation = CancellationToken::new();
    cancellation.cancel();
    let request = CommandStartRequest {
        command: "never-start".into(),
        interactive: false,
        cwd: None,
        timeout: None,
        max_output_bytes: 1024,
        session_id: "thread".into(),
        tool_id: "capture".into(),
        call_id: "call".into(),
        cancellation_token: Some(cancellation),
        output_observer: None,
    };
    let error = manager
        .run_prepared_task(prepared, "thread", "pid:cancelled", request, None)
        .await
        .unwrap_err();
    assert!(matches!(error.failure, CommandRunFailure::Cancelled));
    assert_eq!(error.process_started, Some(false));
    drop(
        manager
            .prepare_bound_task(target, "thread", "pid:replacement")
            .unwrap(),
    );
    manager.close().await;
    assert_eq!(manager.lifecycle(), ProcessManagerLifecycle::Closed);
}

fn page(
    raw: &[u8],
    cursor: u64,
    limit: usize,
    encoding: ProcessEncoding,
    settled: bool,
) -> Result<ProcessReadPage, ProcessError> {
    super::capture_page(
        "pid:bytes",
        1,
        ProcessReadOptions {
            cursor: Some(cursor),
            limit: Some(limit),
            encoding: Some(encoding),
            ..Default::default()
        },
        CommandCapturePage {
            bytes: raw.get(cursor as usize..).unwrap_or_default().to_vec(),
            available_bytes: raw.len() as u64,
        },
        settled,
        false,
    )
}

#[test]
fn utf8_pages_preserve_scalars_and_advance_raw_byte_offsets() {
    let raw = "a中🌙".as_bytes();
    for (cursor, text, next, eof) in [(0, "a", 1, false), (1, "中", 4, false), (4, "🌙", 8, true)]
    {
        let result = page(raw, cursor, 2, ProcessEncoding::Utf8, true).unwrap();
        assert_eq!(
            (result.data.as_str(), result.next_cursor, result.eof),
            (text, next, eof)
        );
        assert_eq!(result.cursor, cursor);
        assert!(!result.truncated);
    }
}

#[test]
fn base64_pages_preserve_invalid_utf8_and_binary_bytes() {
    let raw = [255, 0, 97, 226];
    for (cursor, text, next, eof) in [(0, "/wA=", 2, false), (2, "YeI=", 4, true)] {
        let result = page(&raw, cursor, 2, ProcessEncoding::Base64, true).unwrap();
        assert_eq!(
            (result.data.as_str(), result.next_cursor, result.eof),
            (text, next, eof)
        );
    }
    let lossy = page(&[255, 97, 226], 0, 16, ProcessEncoding::Utf8, true).unwrap();
    assert_eq!(lossy.data, "\u{fffd}a\u{fffd}");
    assert_eq!(lossy.next_cursor, 3);
}

#[test]
fn incomplete_live_utf8_and_current_tail_are_not_eof() {
    let partial = page(&[0xe4, 0xb8], 0, 16, ProcessEncoding::Utf8, false).unwrap();
    assert_eq!(
        (partial.data.as_str(), partial.next_cursor, partial.eof),
        ("", 0, false)
    );
    let completed = page("中".as_bytes(), 0, 16, ProcessEncoding::Utf8, true).unwrap();
    assert_eq!(
        (
            completed.data.as_str(),
            completed.next_cursor,
            completed.eof
        ),
        ("中", 3, true)
    );
    for settled in [false, true] {
        let tail = page(b"abc", 3, 16, ProcessEncoding::Utf8, settled).unwrap();
        assert_eq!(
            (tail.data.as_str(), tail.next_cursor, tail.eof),
            ("", 3, settled)
        );
    }
    assert_eq!(
        page(b"abc", 4, 16, ProcessEncoding::Utf8, true)
            .unwrap_err()
            .code,
        ProcessErrorCode::StaleCursor
    );
}

#[test]
fn read_rejects_non_output_fd_and_invalid_limits() {
    for (fd, limit) in [(0, 1), (3, 1), (1, 0), (2, 65537)] {
        let error = super::capture_page(
            "pid:bytes",
            fd,
            ProcessReadOptions {
                limit: Some(limit),
                ..Default::default()
            },
            CommandCapturePage {
                bytes: vec![],
                available_bytes: 0,
            },
            true,
            false,
        )
        .unwrap_err();
        assert_eq!(error.code, ProcessErrorCode::InvalidArgument);
    }
}

#[tokio::test(start_paused = true)]
async fn unbounded_start_preserves_cancellation_and_start_knowledge_past_old_deadlines() {
    let cancel = CancellationToken::new();
    let control = CommandStartControl::new(None, cancel.clone(), CancellationToken::new());
    let other = control.clone();
    tokio::time::advance(Duration::from_secs(121)).await;
    assert_eq!(control.deadline(), None);
    assert_eq!(control.check(), Ok(()));
    assert!(!control.start_attempted());
    other.mark_start_attempted();
    assert!(control.start_attempted());
    cancel.cancel();
    control.stopped().await;
    assert_eq!(control.check(), Err(CommandStartError::Cancelled));
    assert!(
        control.start_attempted(),
        "cancellation does not prove that business Start was rejected"
    );
    other.confirm_not_started();
    assert!(!control.start_attempted());
    let shutdown = CancellationToken::new();
    let control = CommandStartControl::new(None, CancellationToken::new(), shutdown.clone());
    shutdown.cancel();
    control.stopped().await;
    assert_eq!(control.check(), Err(CommandStartError::Cancelled));
    assert!(!control.start_attempted());
}

#[tokio::test(start_paused = true)]
async fn explicit_start_deadline_does_not_turn_into_a_cancellation_request() {
    let cancel = CancellationToken::new();
    let deadline = tokio::time::Instant::now() + Duration::from_millis(5);
    let control =
        CommandStartControl::new(Some(deadline), cancel.clone(), CancellationToken::new());
    tokio::time::advance(Duration::from_millis(5)).await;
    control.stopped().await;
    assert_eq!(control.check(), Err(CommandStartError::Expired));
    assert!(!cancel.is_cancelled());
    assert!(!control.start_attempted());
}

fn request(command: String, interactive: bool) -> CommandStartRequest {
    CommandStartRequest {
        command,
        interactive,
        cwd: None,
        timeout: None,
        max_output_bytes: 65536,
        session_id: "proc-unit".into(),
        tool_id: "proc-unit".into(),
        call_id: "proc-unit".into(),
        cancellation_token: None,
        output_observer: None,
    }
}

#[cfg(target_os = "linux")]
fn fixture(mode: &str) -> String {
    let script =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/support/command_capture_fixture.py");
    format!(
        "python3 '{}' {mode}",
        script.to_string_lossy().replace('\'', "'\\''")
    )
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn prepared_admission_starts_on_its_original_backend_without_reserving_twice()
-> anyhow::Result<()> {
    let root = tempfile::tempdir()?;
    let backend = Arc::new(ExecutorCommandBackend::local(root.path())?);
    let manager = CommandProcessManager::with_limits(CommandProcessLimits {
        total: Some(1),
        ..Default::default()
    });
    let target = Arc::new(CommandTarget::standalone(backend.clone()));
    let prepared = manager.prepare_bound_task(target.clone(), "thread", "pid:prepared")?;
    assert!(matches!(
        manager.prepare_bound_task(target.clone(), "thread", "pid:overflow"),
        Err(CommandAdmissionError::Capacity)
    ));
    let mut command = request("pwd".into(), false);
    command.session_id = "thread".into();
    let outcome = manager
        .run_prepared_task(prepared, "thread", "pid:prepared", command, None)
        .await;
    manager.close().await;
    backend.executor().close().await?;
    let snapshot = outcome?;
    assert_eq!(snapshot.process_id, "pid:prepared");
    assert_eq!(snapshot.exit_code, Some(0));
    assert_eq!(
        snapshot.stdout.content.trim(),
        root.path().to_str().unwrap()
    );
    Ok(())
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn stdin_fd_eof_and_wait_timeout_keep_the_same_logical_process() -> anyhow::Result<()> {
    use tokio::io::AsyncReadExt;
    let root = tempfile::tempdir()?;
    let backend = Arc::new(ExecutorCommandBackend::local(root.path())?);
    let manager = Arc::new(CommandProcessManager::new(backend.clone()));
    let pid = "pid:stdin/original";
    let mut running = tokio::spawn({
        let manager = manager.clone();
        async move { manager.run_task(pid, request(fixture("stdin"), true)).await }
    });
    tokio::time::timeout(Duration::from_secs(10), manager.wait_for_registration(pid)).await??;
    let verification = std::panic::AssertUnwindSafe(async {
        let info = manager.process_result(pid, None, 0).await?.info;
        assert_eq!(info.pid, pid);
        assert_eq!(info.status, ProcessStatus::Running);
        assert_eq!((info.code, info.signal), (None, None));
        assert_eq!(
            manager
                .process_result(pid, Some("host"), 0)
                .await
                .unwrap_err()
                .code,
            ProcessErrorCode::DomainMismatch
        );
        let waiting = manager
            .wait(
                pid,
                None,
                Some(Duration::from_millis(1)),
                CancellationToken::new(),
            )
            .await?;
        assert!(matches!(
            waiting,
            ProcessWaitResult::Timeout(ProcessWaitTimeout {
                timed_out: true,
                ..
            })
        ));
        assert!(
            !manager
                .process_result(pid, None, 0)
                .await?
                .info
                .cancel_requested
        );
        assert_eq!(
            manager
                .read(pid, 0, Default::default())
                .await
                .unwrap_err()
                .code,
            ProcessErrorCode::InvalidArgument
        );
        assert_eq!(
            manager
                .write(pid, 1, b"no", None, CancellationToken::new())
                .await
                .unwrap_err()
                .code,
            ProcessErrorCode::InvalidArgument
        );
        assert_eq!(
            manager
                .as_ref()
                .close_stdin(pid, 2, None, CancellationToken::new())
                .await
                .unwrap_err()
                .code,
            ProcessErrorCode::InvalidArgument
        );
        // A bounded in-memory writer reproduces a physical partial write without relying
        // on the platform's pipe capacity. The running process still has its own Executor.
        let (writer, mut received) = tokio::io::duplex(3);
        let entry = manager.entry(pid).await.unwrap();
        let original = entry.stdin.lock().await.writer.replace(Box::pin(writer));
        let written = tokio::time::timeout(
            Duration::from_secs(5),
            manager.write(pid, 0, b"abcdef", None, CancellationToken::new()),
        )
        .await??;
        assert_eq!(written.written_bytes, 3);
        manager
            .as_ref()
            .close_stdin(pid, 0, None, CancellationToken::new())
            .await?;
        manager
            .as_ref()
            .close_stdin(pid, 0, None, CancellationToken::new())
            .await?;
        let mut bytes = Vec::new();
        tokio::time::timeout(Duration::from_secs(5), received.read_to_end(&mut bytes)).await??;
        assert_eq!(
            bytes, b"abc",
            "write must not silently retry the unaccepted suffix"
        );
        drop(original); // EOF to the original real fixture; it then exits normally.
        Ok::<_, anyhow::Error>(())
    })
    .catch_unwind()
    .await;
    if !matches!(verification, Ok(Ok(()))) {
        manager.close().await;
    }
    let snapshot = tokio::time::timeout(Duration::from_secs(10), &mut running).await;
    manager.close().await;
    backend.executor().close().await?;
    verification.unwrap_or_else(|panic| std::panic::resume_unwind(panic))?;
    let snapshot = match snapshot {
        Ok(result) => result??,
        Err(error) => {
            let _ = running.await;
            return Err(error.into());
        }
    };
    assert_eq!(snapshot.process_id, pid);
    assert_eq!((snapshot.exit_code, snapshot.signal), (Some(0), None));
    assert_eq!(std::fs::read(root.path().join("stdin.txt"))?, b"");
    Ok(())
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn actual_captures_read_as_bytes_and_logical_pid_does_not_encode_exit_signal()
-> anyhow::Result<()> {
    let root = tempfile::tempdir()?;
    let backend = Arc::new(ExecutorCommandBackend::local(root.path())?);
    let manager = CommandProcessManager::new(backend.clone());
    let verification = std::panic::AssertUnwindSafe(async {
        let pid = "pid:utf8";
        let snapshot = manager
            .run_task(pid, request(fixture("utf8-split"), false))
            .await?;
        assert_eq!(snapshot.process_id, pid);
        let first = manager
            .read(
                pid,
                1,
                ProcessReadOptions {
                    limit: Some(4),
                    ..Default::default()
                },
            )
            .await?;
        assert_eq!(
            (first.data.as_str(), first.next_cursor, first.eof),
            ("中", 3, false)
        );
        let rest = manager
            .read(
                pid,
                1,
                ProcessReadOptions {
                    cursor: Some(3),
                    ..Default::default()
                },
            )
            .await?;
        assert_eq!(
            (rest.data.as_str(), rest.next_cursor, rest.eof),
            ("文🌙", 10, true)
        );
        let stderr = manager.read(pid, 2, Default::default()).await?;
        assert_eq!(
            (stderr.data.as_str(), stderr.next_cursor, stderr.eof),
            ("error", 5, true)
        );
        assert_eq!(
            manager
                .write(pid, 0, b"no", None, CancellationToken::new())
                .await
                .unwrap_err()
                .code,
            ProcessErrorCode::NotAvailable
        );
        manager
            .run_task("pid:binary", request(fixture("invalid-utf8"), false))
            .await?;
        let binary = manager
            .read(
                "pid:binary",
                1,
                ProcessReadOptions {
                    encoding: Some(ProcessEncoding::Base64),
                    ..Default::default()
                },
            )
            .await?;
        assert_eq!(
            (binary.data.as_str(), binary.next_cursor, binary.eof),
            ("/2Hi", 3, true)
        );
        for (pid, command, status, code, signal) in [
            (
                "pid:nonzero",
                "exit 7",
                ProcessStatus::Exited,
                Some(7),
                None,
            ),
            (
                "pid:signal",
                "kill -TERM $$",
                ProcessStatus::Signaled,
                None,
                Some(15),
            ),
        ] {
            manager
                .run_task(pid, request(command.into(), false))
                .await?;
            let result = manager.process_result(pid, None, 1024).await?;
            assert_eq!(
                (
                    result.info.pid.as_str(),
                    result.info.status,
                    result.info.code,
                    result.info.signal
                ),
                (pid, status, code, signal)
            );
        }
        Ok::<_, anyhow::Error>(())
    })
    .catch_unwind()
    .await;
    manager.close().await;
    backend.executor().close().await?;
    verification.unwrap_or_else(|panic| std::panic::resume_unwind(panic))
}
