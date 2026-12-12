//! Real SSH is an explicit external suite. Unconfigured runs stay ignored;
//! `--ignored` without host/workspace/helper artifacts fails instead of using a local helper.
#[expect(
    dead_code,
    reason = "remote fixture uses the shared protocol script and config; local script writer is unused"
)]
#[path = "support/mcp_stdio.rs"]
mod mcp_stdio;
#[path = "support/remote_manager.rs"]
mod remote_manager;
#[path = "support/remote_stream.rs"]
mod remote_stream;
use pl_tool::command::{
    CommandProcessFinalResult, CommandProcessManager, CommandStartRequest, ProcessReadOptions,
    ProcessStatus, ProcessWaitResult,
};
use pl_tool::execution::{ExecutionBackend, ExecutionRequest};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use pl_tool::skill::SkillsConfig;
use pl_tool::skill::{SkillLoadInvocation, SkillProviderRequest, SkillRegistry};
use pl_tool::workspace_file::{
    WorkspaceFileBackend, WorkspaceFileReadBytesRequest, WorkspaceFileReadRequest,
    WorkspaceFileRemoveRequest, WorkspaceFileStat, WorkspaceFileStatRequest,
    WorkspaceFileWriteRequest,
};

use pl_tool::remote::{SshConnectionState, SshManager, SshServerProfile};
use pl_tool::skill::ExecutorSkillProvider;

use pl_lsp::host::LspHostBackend;
use pl_lsp::query::{LspQuery, LspQueryOperation};
use pl_lsp::runtime::LspRuntimeRegistry;
use tokio_util::sync::CancellationToken;

#[tokio::test]
#[ignore = "external SSH; requires PURE_SSH_TEST_SERVER, PURE_SSH_TEST_WORKSPACE, and PURE_REMOTE_HELPER_*"]
async fn ssh_remote_validation() -> anyhow::Result<()> {
    let scope = match std::env::var("PURE_SSH_TEST_SCOPE").as_deref() {
        Ok("exec_command") => "exec_command",
        Ok("lsp") => "lsp",
        Ok("full") | Err(std::env::VarError::NotPresent) => "full",
        other => anyhow::bail!("invalid PURE_SSH_TEST_SCOPE: {other:?}"),
    };
    let exec_only = scope == "exec_command";
    let host = required("PURE_SSH_TEST_SERVER")?;
    let workspace = required("PURE_SSH_TEST_WORKSPACE")?;
    let aarch64 = std::env::var_os("PURE_REMOTE_HELPER_AARCH64").map(PathBuf::from);
    let x86_64 = std::env::var_os("PURE_REMOTE_HELPER_X86_64").map(PathBuf::from);
    anyhow::ensure!(
        aarch64.is_some() || x86_64.is_some(),
        "provide a remote helper artifact"
    );
    let isolated_config = tempfile::tempdir()?;
    let ssh_config_path = isolated_config.path().join("ssh_config");
    let known_hosts = std::env::var("PURE_SSH_TEST_KNOWN_HOSTS").unwrap_or_else(|_| {
        format!(
            "{}/.ssh/known_hosts",
            std::env::var("HOME").unwrap_or_default()
        )
    });
    std::fs::write(
        &ssh_config_path,
        format!("UserKnownHostsFile {known_hosts}\nIdentitiesOnly yes\n"),
    )?;
    let ssh_config = pl_tool::remote::SshConfigFile::at(ssh_config_path);
    let manager = SshManager::new(aarch64, x86_64).with_ssh_config(ssh_config.clone());
    let identity_file = std::env::var("PURE_SSH_TEST_IDENTITY").ok();
    let profile = SshServerProfile {
        alias: "validation".to_string(),
        host_name: host,
        port: std::env::var("PURE_SSH_TEST_PORT")
            .ok()
            .map(|port| port.parse())
            .transpose()?
            .unwrap_or(22),
        username: std::env::var("PURE_SSH_TEST_USERNAME").unwrap_or_else(|_| "root".to_string()),
        identity_file,
    };
    remote_manager::cancellation_joins_connect(profile.clone(), std::path::Path::new(&known_hosts))
        .await?;
    manager.save_server(profile, |_| {}).await?.into_result()?;
    let snapshot = manager.test_connection("validation").await?;
    println!("connection={:?}", snapshot.state);

    let host = manager
        .open_workspace_binding("validation", workspace.clone())
        .await?;
    let cached = manager
        .open_workspace_binding("validation", workspace.clone())
        .await?;
    anyhow::ensure!(host.files().is_same_binding(&cached.files()));
    drop(cached);
    let backend =
        pl_tool::execution::ExecutorExecutionBackend::new(host.execution.executor().clone());
    let files = Arc::new(host.files().clone());
    if scope == "lsp" {
        // A focused protocol entry, independent of unrelated command/capture-layout checks.
        // The default full suite below remains unchanged.
        let observed = async {
            let environment = run_remote(
                &backend,
                host.files().canonical_path(),
                vec!["sh".into(), "-c".into(), "printf '%s' \"$PATH\"".into()],
            )
            .await?;
            anyhow::ensure!(environment.status == 0, "read remote execution PATH");
            files
                .write_text(WorkspaceFileWriteRequest {
                    mode: pl_tool::workspace::WriteMode::Overwrite,
                    path: "expected-path.json".into(),
                    cwd: None,
                    content: serde_json::to_string(&environment.stdout)?,
                })
                .await?;
            validate_lsp_backend(host.clone(), files.as_ref()).await
        }
        .await;
        let old_executor = host.files().executor().clone();
        drop(host);
        drop(files);
        let cleanup = manager.disconnect_server("validation").await;
        observed?;
        cleanup?;
        assert!(old_executor.is_closed());
        assert!(
            manager
                .active_workspace_binding("validation", workspace.clone())
                .await
                .is_err()
        );
        let reconnected = manager
            .open_workspace_binding("validation", workspace.clone())
            .await?;
        assert_ne!(reconnected.files().executor().id(), old_executor.id());
        let active = manager
            .active_workspace_binding("validation", workspace)
            .await?;
        assert!(reconnected.files().is_same_binding(&active.files()));
        drop(active);
        drop(reconnected);
        manager.disconnect_server("validation").await?;
        manager.shutdown().await?;
        println!("SSH_LSP_RECONNECT_EXECUTOR_GENERATION=PASS");
        println!("SSH_LSP_CONFIGURATION_QUERY_AND_SHUTDOWN=PASS");
        return Ok(());
    }
    if !exec_only {
        files.create_directory("leases".into(), None).await?;
        for cycle in 0..50 {
            let path = format!("leases/{cycle}");
            files.create_directory(path.clone(), None).await?;
            let path = format!("{workspace}/{path}");
            let opened = manager
                .open_workspace_binding("validation", path.clone())
                .await?;
            let identity = opened.files().executor().id();
            drop(opened);
            let reopened = manager.open_workspace_binding("validation", path).await?;
            anyhow::ensure!(
                reopened.files().executor().id() == identity,
                "workspaces on the same connection must share its executor"
            );
            drop(reopened);
        }
        files.remove_path("leases".into(), None, true).await?;
        println!("workspace bindings: 50 open/drop/reopen cycles on one executor PASS");
        remote_manager::verify_single_business_channel("multiple-workspaces")?;
    }
    files.create_directory("nested".to_string(), None).await?;
    files
        .write_text(WorkspaceFileWriteRequest {
            mode: pl_tool::workspace::WriteMode::Overwrite,
            path: "nested/input.txt".to_string(),
            cwd: None,
            content: "alpha\nbeta\n".to_string(),
        })
        .await?;
    assert_eq!(
        files
            .read_text(WorkspaceFileReadRequest {
                path: "nested/input.txt".to_string(),
                cwd: None,
            })
            .await?,
        "alpha\nbeta\n"
    );
    let stat = files
        .stat(WorkspaceFileStatRequest {
            path: "nested/input.txt".to_string(),
            cwd: None,
        })
        .await?;
    assert!(stat.is_file);
    files
        .copy_path(
            "nested/input.txt".to_string(),
            "nested/copied.txt".to_string(),
            None,
            false,
            pl_tool::workspace_file::PathCollision::FailIfExists,
        )
        .await?;
    files
        .rename_path(
            "nested/copied.txt".to_string(),
            "nested/moved.txt".to_string(),
            None,
            pl_tool::workspace_file::PathCollision::FailIfExists,
        )
        .await?;
    let processes = CommandProcessManager::new(Arc::new(host.commands().clone()));
    let first_id = "pid:ssh-round-trip";
    let request = ssh_command(
        "printf 'stdout-one\n'; printf 'stderr-one\n' >&2; read line; printf 'stdin:%s\n' \"$line\"",
        "validation",
        "call-1",
        Duration::from_secs(20),
        true,
    );
    let check_live = async {
        tokio::time::timeout(
            Duration::from_secs(5),
            processes.wait_for_registration(first_id),
        )
        .await??;
        let running = processes.process_result(first_id, None, 0).await?.info;
        anyhow::ensure!(running.pid == first_id && running.status == ProcessStatus::Running);
        let waited = processes
            .wait(
                first_id,
                None,
                Some(Duration::from_millis(10)),
                CancellationToken::new(),
            )
            .await?;
        anyhow::ensure!(
            matches!(waited, ProcessWaitResult::Timeout(wait) if wait.pid == first_id && wait.timed_out)
        );
        let receipt = processes
            .write(first_id, 0, b"hello\n", None, CancellationToken::new())
            .await?;
        anyhow::ensure!(receipt.written_bytes == 6);
        Ok::<_, anyhow::Error>(())
    };
    let (final_output, ()) = tokio::try_join!(
        async { Ok(processes.run_task(first_id, request).await?) },
        check_live
    )?;
    assert_eq!(final_output.exit_code, Some(0));
    assert_eq!(final_output.stdout.content, "stdout-one\nstdin:hello\n");
    assert_eq!(final_output.stderr.content, "stderr-one\n");
    for (fd, expected, path) in [
        (1, "stdout-one\nstdin:hello\n", &final_output.capture_file),
        (2, "stderr-one\n", &final_output.stderr_capture_file),
    ] {
        let page = processes
            .read(first_id, fd, ProcessReadOptions::default())
            .await?;
        assert_eq!(page.data, expected);
        assert_eq!(page.next_cursor, expected.len() as u64);
        assert!(page.eof);
        let capture = files
            .read_text(WorkspaceFileReadRequest {
                path: path.to_string_lossy().into_owned(),
                cwd: None,
            })
            .await?;
        assert_eq!(capture, expected);
    }
    validate_session_capture_layout(files.as_ref(), &final_output.capture_file).await?;

    let eof_id = "pid:ssh-eof";
    let input = "中文🌙\nfinite input\n";
    let eof = ssh_command(
        "cat > ssh-stdin-eof.txt",
        "validation",
        "eof",
        Duration::from_secs(20),
        true,
    );
    let send_eof = async {
        tokio::time::timeout(
            Duration::from_secs(5),
            processes.wait_for_registration(eof_id),
        )
        .await??;
        let receipt = processes
            .write(eof_id, 0, input.as_bytes(), None, CancellationToken::new())
            .await?;
        anyhow::ensure!(receipt.written_bytes == 24);
        anyhow::ensure!(
            processes
                .close_stdin(eof_id, 0, None, CancellationToken::new())
                .await?
                .closed
        );
        Ok::<_, anyhow::Error>(())
    };
    let (eof, ()) = tokio::try_join!(
        async { Ok(processes.run_task(eof_id, eof).await?) },
        send_eof
    )?;
    anyhow::ensure!(eof.exit_code == Some(0));
    anyhow::ensure!(eof.capture_file != final_output.capture_file);
    let first_page = processes
        .read(first_id, 1, ProcessReadOptions::default())
        .await?;
    anyhow::ensure!(first_page.data == "stdout-one\nstdin:hello\n" && first_page.eof);
    anyhow::ensure!(
        files
            .read_text(WorkspaceFileReadRequest {
                path: "ssh-stdin-eof.txt".into(),
                cwd: None
            })
            .await?
            == input
    );
    println!("SSH raw dual-stream capture and finite input: PASS");

    if exec_only {
        for (id, marker, kill) in [
            ("pid:ssh-timeout", "timeout-marker", false),
            ("pid:ssh-kill", "cancel-marker", true),
        ] {
            let timeout = if kill {
                Duration::from_secs(20)
            } else {
                Duration::from_millis(100)
            };
            let command = format!("sleep 5; touch {marker}");
            let mut request = ssh_command(&command, "validation", marker, timeout, false);
            let cancellation = CancellationToken::new();
            request.cancellation_token = Some(cancellation.clone());
            let terminate = async {
                if kill {
                    tokio::time::timeout(
                        Duration::from_secs(5),
                        processes.wait_for_registration(id),
                    )
                    .await??;
                    cancellation.cancel();
                }
                Ok::<_, anyhow::Error>(())
            };
            let (result, ()) = tokio::time::timeout(Duration::from_secs(10), async {
                tokio::try_join!(
                    async { Ok(processes.run_task(id, request).await?) },
                    terminate
                )
            })
            .await??;
            anyhow::ensure!(if kill {
                matches!(
                    result.state.final_result(),
                    Some(CommandProcessFinalResult::Cancelled)
                )
            } else {
                result.state.is_timed_out()
            });
            anyhow::ensure!(files.inspect_path(marker.into(), None).await?.is_none());
        }
        processes.close().await;
        manager.disconnect_server("validation").await?;
        println!(
            "SSH_EXEC_CONTRACT_ACCEPTANCE=PASS: raw dual streams, stdin EOF, timeout and cancellation"
        );
        return Ok(());
    }

    let environment = run_remote(
        &backend,
        host.files().canonical_path(),
        vec!["sh".into(), "-c".into(), "printf '%s' \"$PATH\"".into()],
    )
    .await?;
    anyhow::ensure!(environment.status == 0, "read remote execution PATH");
    let command_environment = processes
        .run_task(
            "pid:ssh-environment",
            ssh_command(
                "printf '%s' \"$PATH\"",
                "validation",
                "environment",
                Duration::from_secs(10),
                false,
            ),
        )
        .await?;
    assert_eq!(command_environment.stdout.content, environment.stdout);
    files
        .write_text(WorkspaceFileWriteRequest {
            mode: pl_tool::workspace::WriteMode::Overwrite,
            path: "expected-path.json".into(),
            cwd: None,
            content: serde_json::to_string(&environment.stdout)?,
        })
        .await?;
    if let Ok(tool) = std::env::var("PURE_SSH_TEST_TOOL") {
        let output = run_remote(
            &backend,
            host.files().canonical_path(),
            vec![tool, "--version".into()],
        )
        .await?;
        anyhow::ensure!(
            output.status == 0,
            "configured remote tool must be discoverable"
        );
    }
    let budget = processes
        .run_task(
            "task-remote-budget",
            CommandStartRequest {
                max_output_bytes: 256,
                ..ssh_command(
                    "head -c 20000000 /dev/zero",
                    "budget",
                    "remote-budget",
                    Duration::from_secs(30),
                    false,
                )
            },
        )
        .await?;
    let limit = budget
        .output_limit_exceeded()
        .expect("remote manager must return typed capacity termination");
    let capture = budget.capture.as_ref().expect("target capture result");
    anyhow::ensure!(capture.confirmed_total() == Some(pl_tool::command::MAX_CAPTURE_BYTES));

    let disk = files
        .stat(WorkspaceFileStatRequest {
            path: budget.capture_file.to_string_lossy().into_owned(),
            cwd: None,
        })
        .await?;
    anyhow::ensure!(disk.len == capture.stdout.confirmed_bytes);
    println!("remote capacity termination={limit:?}, disk={:?}", disk.len);

    processes.close().await;

    // Git/worktree 没有归档读者，直传结果不应继承 exec 的磁盘额度。
    let large = run_remote(
        &backend,
        host.files().canonical_path(),
        vec![
            "sh".into(),
            "-c".into(),
            "head -c 20000000 /dev/zero".into(),
        ],
    )
    .await?;
    anyhow::ensure!(large.status == 0 && large.stdout.len() == 20_000_000);
    validate_git(&backend, files.as_ref()).await?;
    validate_skills(files.clone()).await?;
    validate_image_bytes(files.as_ref()).await?;
    validate_lsp_backend(host.clone(), files.as_ref()).await?;

    let mut connection_state = manager.subscribe_state("validation").await;
    use pl_tool::command::{CommandBackend, CommandOutputTarget, CommandSpawnRequest};
    use tokio::io::{AsyncBufReadExt, AsyncReadExt, BufReader};
    let mut tree = host.commands().spawn(CommandSpawnRequest {
        interactive: true,
        start_control: pl_tool::command::CommandStartControl::new(
            Some(tokio::time::Instant::now() + Duration::from_secs(60)),
            CancellationToken::new(),
            CancellationToken::new(),
        ),
        process_id: "closed-connection-process".into(),
        command: "printf '%s' \"$$\" > tree.pid; printf 'ready\\n'; read line; printf 'continued:%s\\n' \"$line\"".into(),
        cwd:host.files().canonical_path().into(), output_target: CommandOutputTarget::new(format!("{}/disconnect.log",host.files().canonical_path()), "disconnect.log",format!("{}/disconnect.stderr.log",host.files().canonical_path()),"disconnect.stderr.log"),
        capture_limit_bytes: 1024 * 1024,
    }).await?;
    let mut stdout = BufReader::new(tree.take_stdout().expect("command stdout"));
    let mut stderr = tree.take_stderr().expect("command stderr");
    let stdin = tree.take_stdin().expect("command stdin");
    let mut line = String::new();
    stdout.read_line(&mut line).await?;
    anyhow::ensure!(
        line == "ready\n",
        "command must be running before disconnect"
    );
    manager.reconnect_server("validation").await?;
    wait_until_ready(&mut connection_state).await?;
    let reconnected = manager
        .open_workspace_binding("validation", workspace.clone())
        .await?;
    anyhow::ensure!(
        !host.files().is_same_binding(&reconnected.files()),
        "a new connection must have a new immutable executor identity"
    );
    manager
        .disconnect_server_if_executor("validation", host.execution.executor().id())
        .await?;
    anyhow::ensure!(
        reconnected
            .files()
            .inspect_path(".".into(), None)
            .await?
            .is_some(),
        "a conditional disconnect for the old executor must leave the new connection usable"
    );
    anyhow::ensure!(
        files.inspect_path(".".into(), None).await.is_err(),
        "old file handles must not discover a new connection"
    );
    drop(stdin);
    let (output, _errors, root_result) = tokio::time::timeout(Duration::from_secs(5), async {
        tokio::join!(
            async {
                let mut text = String::new();
                let result = stdout.read_to_string(&mut text).await;
                (text, result)
            },
            async {
                let mut bytes = Vec::new();
                stderr.read_to_end(&mut bytes).await
            },
            tree.wait()
        )
    })
    .await?;
    anyhow::ensure!(
        !output.0.contains("continued:"),
        "a disconnected command must never be continued on the new server"
    );
    println!("old connection ended; root observation={root_result:?}; new executor is distinct");
    let reconnected_files = Arc::new(reconnected.files());

    let transfer_bytes = std::env::var("PURE_SSH_TEST_TRANSFER_BYTES")
        .ok()
        .map(|value| value.parse::<u64>())
        .transpose()?
        .unwrap_or(1024 * 1024 * 1024);
    anyhow::ensure!(transfer_bytes >= 2);
    let (reached, at_gate) = tokio::sync::oneshot::channel();
    let (resume, continued) = tokio::sync::oneshot::channel();
    let uploader = reconnected_files.clone();
    reconnected_files
        .write_bytes_atomic("streamed.bin".into(), None, b"preserved")
        .await?;
    let mut upload = tokio::spawn(async move {
        let mut source = remote_stream::GatedPattern::new(transfer_bytes, reached, continued);
        uploader
            .copy_file_from(
                "streamed.bin",
                pl_tool::workspace::WriteMode::Overwrite,
                transfer_bytes,
                &mut source,
            )
            .await
    });
    tokio::select! {
        reached = at_gate => reached?,
        result = &mut upload => { anyhow::bail!("upload completed before the disconnect gate: {result:?}"); }
    }
    remote_manager::verify_single_business_channel("file-transfer-active")?;
    let original = reconnected.profile.as_ref().clone();
    let retained = SshServerProfile {
        alias: "reload-retained".into(),
        ..original.clone()
    };
    let removed = SshServerProfile {
        alias: "reload-removed".into(),
        ..original.clone()
    };
    manager
        .save_server(retained.clone(), |_| {})
        .await?
        .into_result()?;
    manager
        .save_server(removed.clone(), |_| {})
        .await?
        .into_result()?;
    let unchanged = manager.reload_servers().await?;
    anyhow::ensure!(unchanged.changed_aliases.is_empty() && unchanged.disconnect_errors.is_empty());
    anyhow::ensure!(!reconnected_files.executor().is_closed());

    let changed = SshServerProfile {
        port: if original.port == 22 { 23 } else { 22 },
        ..original.clone()
    };
    ssh_config
        .upsert_managed(std::slice::from_ref(&changed))
        .await?;
    ssh_config.remove_managed(&removed.alias).await?;
    let restoring = std::time::Instant::now();
    let report = manager.reload_servers().await?;
    anyhow::ensure!(report.changed_aliases == ["reload-removed", "validation"]);
    anyhow::ensure!(
        report.disconnect_errors.is_empty(),
        "{:?}",
        report.disconnect_errors
    );
    anyhow::ensure!(reconnected_files.executor().is_closed());
    let profiles: Vec<_> = manager
        .list_servers()
        .await
        .into_iter()
        .map(|entry| entry.profile)
        .collect();
    anyhow::ensure!(profiles == [retained, changed]);
    ssh_config.upsert_managed(&[original]).await?;
    manager.reload_servers().await?;
    manager.connect_server("validation").await?;
    let new_connection_seconds = restoring.elapsed().as_secs_f64();
    remote_manager::verify_single_business_channel("new-connection-ready")?;
    resume
        .send(())
        .map_err(|_| anyhow::anyhow!("upload source retired early"))?;
    anyhow::ensure!(
        upload.await?.is_err(),
        "in-flight transfer must fail with its original connection, without replay"
    );
    anyhow::ensure!(
        reconnected_files
            .inspect_path(".".into(), None)
            .await
            .is_err()
    );
    let reconnected_files = Arc::new(manager.open_workspace("validation", workspace).await?);
    anyhow::ensure!(
        reconnected_files
            .read_text(WorkspaceFileReadRequest {
                path: "streamed.bin".into(),
                cwd: None
            })
            .await?
            == "preserved"
    );
    let upload_started = std::time::Instant::now();
    let mut source = tokio::io::repeat(0xa5).take(transfer_bytes);
    anyhow::ensure!(
        reconnected_files
            .copy_file_from(
                "streamed.bin",
                pl_tool::workspace::WriteMode::Overwrite,
                transfer_bytes,
                &mut source
            )
            .await?
            == transfer_bytes
    );
    let upload_seconds = upload_started.elapsed().as_secs_f64();
    let download_started = std::time::Instant::now();
    let mut sink = remote_stream::PatternSink::default();
    anyhow::ensure!(
        reconnected_files
            .copy_file_to("streamed.bin", &mut sink)
            .await?
            == transfer_bytes
    );
    anyhow::ensure!(sink.bytes == transfer_bytes);
    println!(
        "{}",
        serde_json::json!({"scenario":"ssh-streaming-transfer", "bytes":transfer_bytes,
        "uploadSeconds":upload_seconds, "downloadSeconds":download_started.elapsed().as_secs_f64(),
        "newConnectionSeconds":new_connection_seconds, "wholeFileResident":false, "verifiedPattern":true})
    );

    for path in [
        "nested",
        ".agents/skills",
        ".git",
        ".anywork",
        "target",
        "pixel.png",
        "fixture.py",
        "lsp_fixture.py",
        "mcp_fixture.py",
        "parallel.bin",
        "expected-path.json",
        "tracked.txt",
        "tree.pid",
        "disconnect.log",
        "disconnect.stderr.log",
        "streamed.bin",
    ] {
        if reconnected_files
            .inspect_path(path.to_string(), None)
            .await?
            .is_some()
        {
            reconnected_files
                .remove_path(path.to_string(), None, true)
                .await?;
        }
    }

    let current_executor = reconnected_files.executor();
    manager
        .disconnect_server_if_executor("validation", current_executor.id())
        .await?;
    anyhow::ensure!(current_executor.is_closed());
    let disconnected = manager.subscribe_state("validation").await;
    anyhow::ensure!(matches!(
        &*disconnected.borrow(),
        SshConnectionState::Disconnected
    ));
    manager
        .disconnect_server_if_executor("validation", current_executor.id())
        .await?;
    anyhow::ensure!(
        !disconnected.has_changed()?,
        "an absent connection must not change alias state"
    );
    println!("remote SSH validation passed");
    Ok(())
}

fn ssh_command(
    command: &str,
    session: &str,
    call: &str,
    timeout: Duration,
    interactive: bool,
) -> CommandStartRequest {
    CommandStartRequest {
        command: command.into(),
        interactive,
        cwd: None,
        timeout: Some(timeout),
        max_output_bytes: 64 * 1024,
        session_id: session.into(),
        tool_id: call.into(),
        call_id: call.into(),
        cancellation_token: None,
        output_observer: None,
    }
}

async fn validate_session_capture_layout(
    files: &pl_tool::workspace_file::ExecutorWorkspaceFileBackend,
    capture: &std::path::Path,
) -> anyhow::Result<()> {
    use pl_tool::workspace::{
        AgentWorkspace, POOL_GITIGNORE, SessionFiles, prepare_session_files, prepare_worktree_pool,
    };
    let capture = capture.to_str().expect("UTF-8 capture");
    let prefix = format!("{}/", files.canonical_path().trim_end_matches('/'));
    let capture = capture.strip_prefix(&prefix).unwrap_or(capture);
    anyhow::ensure!(
        capture.starts_with(".anywork/sessions/") && capture.ends_with("/stdout.log"),
        "remote capture must use session commands layout: {capture}"
    );
    anyhow::ensure!(!capture.contains("target/pure"));
    let alpha = SessionFiles::new("validation");
    anyhow::ensure!(capture.contains(alpha.thread_key()));
    if files
        .inspect_path(".anywork/sessions/.gitignore".into(), None)
        .await?
        .is_none()
    {
        files
            .write_text(WorkspaceFileWriteRequest {
                mode: pl_tool::workspace::WriteMode::Create,
                path: ".anywork/sessions/.gitignore".into(),
                cwd: None,
                content: "keep-remote\n".into(),
            })
            .await?;
    }
    let existing = files
        .read_text(WorkspaceFileReadRequest {
            path: ".anywork/sessions/.gitignore".into(),
            cwd: None,
        })
        .await?;
    prepare_session_files(files, &alpha).await?;
    prepare_worktree_pool(files).await?;
    let after = files
        .read_text(WorkspaceFileReadRequest {
            path: ".anywork/sessions/.gitignore".into(),
            cwd: None,
        })
        .await?;
    anyhow::ensure!(
        after == existing,
        "existing sessions ignore must be preserved"
    );
    let worktree_ignore = files
        .read_text(WorkspaceFileReadRequest {
            path: ".anywork/worktrees/.gitignore".into(),
            cwd: None,
        })
        .await?;
    anyhow::ensure!(worktree_ignore == POOL_GITIGNORE);
    files.create_directory("nested".into(), None).await?;
    let relative = files
        .write_text(WorkspaceFileWriteRequest {
            mode: pl_tool::workspace::WriteMode::Overwrite,
            path: "from-cwd.txt".into(),
            cwd: Some("nested".into()),
            content: "cwd-ok\n".into(),
        })
        .await;
    anyhow::ensure!(relative.is_ok());
    anyhow::ensure!(
        files
            .create_directory("../escape".into(), None)
            .await
            .is_err()
    );
    let root = std::path::Path::new(files.canonical_path());
    let workspace =
        AgentWorkspace::directory(root, Some(vec![root.join("src")])).with_session_id("validation");
    let bound = files
        .clone()
        .with_workspace(pl_tool::workspace::ToolWorkspace::new(workspace));
    bound
        .create_directory(
            alpha
                .scratch()
                .join("policy-probe")
                .to_string_lossy()
                .into_owned(),
            None,
        )
        .await?;
    bound
        .write_bytes_atomic(
            alpha
                .commands()
                .join("policy-probe.log")
                .to_string_lossy()
                .into_owned(),
            None,
            b"owned",
        )
        .await?;
    let empty = AgentWorkspace::directory(root, Some(Vec::new())).with_session_id("validation");
    let bound = files
        .clone()
        .with_workspace(pl_tool::workspace::ToolWorkspace::new(empty));
    bound
        .create_directory(
            alpha
                .scratch()
                .join("empty-probe")
                .to_string_lossy()
                .into_owned(),
            None,
        )
        .await?;
    bound
        .create_directory(
            alpha
                .artifacts()
                .join("empty-probe")
                .to_string_lossy()
                .into_owned(),
            None,
        )
        .await?;
    anyhow::ensure!(
        bound
            .write_bytes_atomic("src/lib.rs".into(), None, b"denied")
            .await
            .is_err()
    );
    bound
        .write_bytes_atomic(
            alpha
                .commands()
                .join("empty-probe.log")
                .to_string_lossy()
                .into_owned(),
            None,
            b"owned",
        )
        .await?;
    let neighbor = SessionFiles::new("neighbor");
    anyhow::ensure!(
        bound
            .write_bytes_atomic(
                neighbor
                    .commands()
                    .join("policy-probe.log")
                    .to_string_lossy()
                    .into_owned(),
                None,
                b"denied"
            )
            .await
            .is_err()
    );
    concurrent_remote_pool_ignore(files).await?;
    println!("OK  remote SessionFiles capture, ignore, relative cwd");
    Ok(())
}

async fn concurrent_remote_pool_ignore(
    files: &pl_tool::workspace_file::ExecutorWorkspaceFileBackend,
) -> anyhow::Result<()> {
    use pl_tool::workspace::{POOL_GITIGNORE, prepare_worktree_pool};
    use tokio::sync::Barrier;

    files
        .remove_path(".anywork/worktrees/.gitignore".into(), None, false)
        .await
        .ok();
    files
        .remove_path(".anywork/worktrees".into(), None, true)
        .await
        .ok();
    let barrier = Arc::new(Barrier::new(2));
    let left = RacingRemoteIgnore {
        inner: files.clone(),
        barrier: barrier.clone(),
        ignore_path: ".anywork/worktrees/.gitignore".into(),
    };
    let right = RacingRemoteIgnore {
        inner: files.clone(),
        barrier,
        ignore_path: ".anywork/worktrees/.gitignore".into(),
    };
    let (left_result, right_result) =
        tokio::join!(prepare_worktree_pool(&left), prepare_worktree_pool(&right));
    left_result?;
    right_result?;
    let ignore = files
        .read_text(WorkspaceFileReadRequest {
            path: ".anywork/worktrees/.gitignore".into(),
            cwd: None,
        })
        .await?;
    anyhow::ensure!(ignore == POOL_GITIGNORE);
    println!("OK  remote concurrent worktree ignore create");
    Ok(())
}

#[derive(Debug, Clone)]
struct RacingRemoteIgnore {
    inner: pl_tool::workspace_file::ExecutorWorkspaceFileBackend,
    barrier: Arc<tokio::sync::Barrier>,
    ignore_path: String,
}

impl WorkspaceFileBackend for RacingRemoteIgnore {
    async fn default_cwd(&self) -> pl_protocol::Result<String> {
        self.inner.default_cwd().await
    }

    async fn stat_optional(
        &self,
        request: WorkspaceFileStatRequest,
    ) -> pl_protocol::Result<Option<WorkspaceFileStat>> {
        let racing = request.path == self.ignore_path;
        let result = WorkspaceFileBackend::stat_optional(&self.inner, request).await?;
        if racing && result.is_none() {
            self.barrier.wait().await;
        }
        Ok(result)
    }

    async fn read_text(&self, request: WorkspaceFileReadRequest) -> pl_protocol::Result<String> {
        self.inner.read_text(request).await
    }

    async fn read_bytes(
        &self,
        request: WorkspaceFileReadBytesRequest,
    ) -> pl_protocol::Result<Vec<u8>> {
        self.inner.read_bytes(request).await
    }

    async fn write_text(&self, request: WorkspaceFileWriteRequest) -> pl_protocol::Result<()> {
        self.inner.write_text(request).await
    }

    async fn remove_file(&self, request: WorkspaceFileRemoveRequest) -> pl_protocol::Result<()> {
        self.inner.remove_file(request).await
    }

    async fn create_directory(&self, path: String, cwd: Option<String>) -> pl_protocol::Result<()> {
        self.inner.create_directory(path, cwd).await
    }
}

async fn validate_git(
    backend: &pl_tool::execution::ExecutorExecutionBackend,
    files: &pl_tool::workspace_file::ExecutorWorkspaceFileBackend,
) -> anyhow::Result<()> {
    assert_eq!(
        run_remote(
            backend,
            files.canonical_path(),
            vec!["git".to_string(), "init".to_string(), "-q".to_string()]
        )
        .await?
        .status,
        0
    );
    files
        .write_text(WorkspaceFileWriteRequest {
            mode: pl_tool::workspace::WriteMode::Overwrite,
            path: "tracked.txt".to_string(),
            cwd: None,
            content: "remote git\n".to_string(),
        })
        .await?;
    for args in [
        vec!["git", "config", "user.email", "remote@example.invalid"],
        vec!["git", "config", "user.name", "Remote Validation"],
        vec!["git", "add", "tracked.txt"],
        vec!["git", "commit", "-q", "-m", "validation"],
        vec![
            "git",
            "worktree",
            "add",
            "-q",
            "-b",
            "validation/worktree",
            ".anywork/worktree",
        ],
        vec!["git", "worktree", "remove", "-f", ".anywork/worktree"],
    ] {
        let output = run_remote(
            backend,
            files.canonical_path(),
            args.into_iter().map(str::to_string).collect(),
        )
        .await?;
        anyhow::ensure!(output.status == 0, "git failed: {}", output.stderr);
    }
    Ok(())
}

async fn validate_skills(
    files: Arc<pl_tool::workspace_file::ExecutorWorkspaceFileBackend>,
) -> anyhow::Result<()> {
    files
        .create_directory(".agents/skills/remote".to_string(), None)
        .await?;
    files
        .write_text(WorkspaceFileWriteRequest {
            mode: pl_tool::workspace::WriteMode::Overwrite,
            path: ".agents/skills/remote/SKILL.md".to_string(),
            cwd: None,
            content: "---\nname: remote-validation\ndescription: Validate remote Skills.\n---\n\n# Remote validation\n"
                .to_string(),
        })
        .await?;
    files
        .create_directory(".agents/skills/remote/references".to_string(), None)
        .await?;
    files
        .write_text(WorkspaceFileWriteRequest {
            mode: pl_tool::workspace::WriteMode::Overwrite,
            path: ".agents/skills/remote/references/info.md".to_string(),
            cwd: None,
            content: "remote reference".to_string(),
        })
        .await?;
    let registry = SkillRegistry::new();
    let _registration = registry.register(Arc::new(ExecutorSkillProvider::new(files)?))?;
    let catalog = registry
        .discover(SkillProviderRequest {
            workspace_root: PathBuf::from("remote-validation"),
            config: SkillsConfig::default(),
            system_dir: None,
            cancellation: CancellationToken::new(),
        })
        .await?;
    assert!(catalog.find("remote-validation").is_some());
    let loaded = catalog
        .load(
            "remote-validation",
            SkillLoadInvocation::Model,
            CancellationToken::new(),
        )
        .await?;
    assert!(loaded.content.contains("# Remote validation"));
    assert_eq!(
        catalog
            .read_resource(
                "remote-validation",
                "references/info.md",
                SkillLoadInvocation::Model,
                CancellationToken::new(),
            )
            .await?,
        "remote reference"
    );
    Ok(())
}

async fn validate_image_bytes(
    files: &pl_tool::workspace_file::ExecutorWorkspaceFileBackend,
) -> anyhow::Result<()> {
    let png = base64::Engine::decode(
        &base64::engine::general_purpose::STANDARD,
        "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=",
    )?;
    files
        .write_bytes_atomic("pixel.png".to_string(), None, &png)
        .await?;
    assert_eq!(
        files
            .read_bytes(WorkspaceFileReadBytesRequest {
                path: "pixel.png".to_string(),
                cwd: None,
                max_bytes: Some(1024),
            })
            .await?,
        png
    );
    Ok(())
}

async fn validate_lsp_backend(
    host: pl_tool::remote::SshWorkspaceBinding,
    files: &pl_tool::workspace_file::ExecutorWorkspaceFileBackend,
) -> anyhow::Result<()> {
    let server = r#"import json
import os
import sys

with open("expected-path.json") as expected:
    assert os.environ["PATH"] == json.load(expected), "LSP must inherit the execution environment"
assert os.environ["LSP_FIXTURE_ENV"] == os.getcwd() + "/environment value; $(literal)", "LSP env/cwd must be execution-side values without shell expansion"

def read_message():
    length = None
    while True:
        line = sys.stdin.buffer.readline()
        if not line:
            return None
        if line == b"\r\n":
            break
        name, value = line.decode().split(":", 1)
        if name.lower() == "content-length":
            length = int(value.strip())
    return json.loads(sys.stdin.buffer.read(length))

def send(value):
    body = json.dumps(value, separators=(",", ":")).encode()
    sys.stdout.buffer.write(b"Content-Length: " + str(len(body)).encode() + b"\r\n\r\n" + body)
    sys.stdout.buffer.flush()

while True:
    message = read_message()
    if message is None:
        break
    method = message.get("method")
    if method == "exit":
        break
    if "id" not in message:
        continue
    if method == "initialize":
        assert message["params"]["initializationOptions"]["root"] == os.getcwd() + "/init"
        result = {"capabilities": {"documentSymbolProvider": True}}
    elif method == "textDocument/documentSymbol":
        result = [{"name": "remote_symbol", "kind": 12, "range": {"start": {"line": 0, "character": 0}, "end": {"line": 0, "character": 5}}, "selectionRange": {"start": {"line": 0, "character": 0}, "end": {"line": 0, "character": 5}}}]
    elif method == "shutdown":
        result = None
    else:
        result = None
    send({"jsonrpc": "2.0", "id": message["id"], "result": result})
"#;
    files
        .write_text(WorkspaceFileWriteRequest {
            mode: pl_tool::workspace::WriteMode::Overwrite,
            path: "lsp_fixture.py".to_string(),
            cwd: None,
            content: server.to_string(),
        })
        .await?;
    files
        .write_text(WorkspaceFileWriteRequest {
            mode: pl_tool::workspace::WriteMode::Overwrite,
            path: "fixture.py".to_string(),
            cwd: None,
            content: "def remote_symbol():\n    pass\n".to_string(),
        })
        .await?;

    files.create_directory(".anywork/lsp".into(), None).await?;
    files
        .write_text(WorkspaceFileWriteRequest {
            mode: pl_tool::workspace::WriteMode::Overwrite,
            path: ".anywork/lsp/remote-python-fixture.toml".into(),
            cwd: None,
            content: r#"schema_version = 1
id = "remote-python-fixture"
command = "python3"
args = ["-u", "{workspaceRoot}/lsp_fixture.py"]
language_ids = ["python"]
extensions = [".py"]
detection = ["fixture.py"]
operations = ["documentSymbol"]
[env]
LSP_FIXTURE_ENV = "{workspaceRoot}/environment value; $(literal)"
[initialization_options]
root = "{workspaceRoot}/init"
"#
            .into(),
        })
        .await?;
    let execution = host.execution.clone();
    let sample = || async {
        run_remote(
            &pl_tool::execution::ExecutorExecutionBackend::new(execution.executor().clone()),
            execution.root(),
            vec![
                "sh".into(),
                "-c".into(),
                "printf 'server_pid=%s rss_kib=' \"$PPID\"; ps -o rss= -p \"$PPID\"; sed -n '/VmHWM/p' /proc/\"$PPID\"/status".into(),
            ],
        )
        .await
    };
    let before = sample().await?;
    let lsp_owner = LspRuntimeRegistry::new();
    let registry = lsp_owner.execution_scope_for(execution.executor())?;
    let workspace_root = PathBuf::from(files.canonical_path());
    let host: Arc<dyn LspHostBackend> = Arc::new(pl_lsp::host::ExecutorLspHost::new(
        host.files().executor().clone(),
        host.files().canonical_path(),
    )?);
    let _lease = registry
        .acquire_workspace(&workspace_root, Some(host), None)
        .await?;
    let mut updates = registry.subscribe();
    tokio::time::timeout(Duration::from_secs(30), async {
        while !registry.has_ready_servers(&workspace_root).await {
            updates.recv().await?;
        }
        Ok::<_, anyhow::Error>(())
    })
    .await??;
    files
        .write_bytes_atomic(
            "mcp_fixture.py".into(),
            None,
            mcp_stdio::STDIO_MCP_SCRIPT.as_bytes(),
        )
        .await?;
    let script = execution.executor().join_path(
        &execution.executor().path(execution.root())?,
        "mcp_fixture.py",
    )?;
    let mcp = pl_tool::mcp::McpConnector::default()
        .connect(pl_tool::mcp::McpConnectRequest {
            server_id: "parallel-fixture".into(),
            server: mcp_stdio::stdio_effective_config(
                "parallel-fixture",
                std::path::Path::new(script.as_str()),
                vec![],
                Default::default(),
                Some(execution.root().into()),
                pl_tool::mcp::config::McpExecutionContext::Remote {
                    binding: execution.clone(),
                },
            ),
        })
        .await?;
    let mut first = execution
        .executor()
        .command("/bin/cat")
        .stdin(pl_remote_helper::Stdio::Piped)
        .spawn()
        .await?;
    let first_input = first.stdin.take();
    let mut neighbor = execution
        .executor()
        .command("/bin/cat")
        .stdin(pl_remote_helper::Stdio::Piped)
        .spawn()
        .await?;
    let neighbor_input = neighbor.stdin.take();
    files
        .write_bytes_atomic("parallel.bin".into(), None, &vec![0x6d; 65536])
        .await?;
    let call = mcp
        .call_tool("inspect_env".into(), serde_json::json!({}))
        .await?;
    anyhow::ensure!(!call.is_error.unwrap_or(false));
    remote_manager::verify_single_business_channel("two-exec-mcp-lsp-files-active")?;
    let loaded = sample().await?;
    let result = registry
        .query_in_workspace(
            &workspace_root,
            LspQuery {
                server_id: None,
                operation: LspQueryOperation::DocumentSymbol,
                file_path: Some(
                    files
                        .executor()
                        .join_path(
                            &files.executor().path(files.canonical_path())?,
                            "fixture.py",
                        )?
                        .as_str()
                        .into(),
                ),
                line: None,
                character: None,
                query: None,
                max_results: None,
                language_id: Some("python".to_string()),
            },
        )
        .await?;
    assert!(result.success);
    assert!(result.result.contains("remote_symbol"));
    first.kill().await?;
    drop(first_input);
    anyhow::ensure!(neighbor.try_wait()?.is_none());
    lsp_owner.shutdown().await?;
    anyhow::ensure!(
        neighbor.try_wait()?.is_none(),
        "closing LSP killed the neighboring exec"
    );
    anyhow::ensure!(
        !mcp.call_tool("inspect_env".into(), serde_json::json!({}))
            .await?
            .is_error
            .unwrap_or(false)
    );
    mcp.close().await?;
    anyhow::ensure!(
        neighbor.try_wait()?.is_none(),
        "closing MCP killed the neighboring exec"
    );
    neighbor.kill().await?;
    drop(neighbor_input);
    let after = sample().await?;
    println!(
        "{}",
        serde_json::json!({"scenario":"shared-consumer-load", "before":before.stdout.trim(),"loaded":loaded.stdout.trim(),"after":after.stdout.trim(),"independentClose":true,"explicitKillCalls":2,"bytesTransferredWhileActive":65536})
    );
    Ok(())
}

async fn run_remote(
    backend: &pl_tool::execution::ExecutorExecutionBackend,
    cwd: &str,
    command: Vec<String>,
) -> anyhow::Result<pl_tool::execution::ExecutionOutput> {
    anyhow::ensure!(
        cwd.starts_with('/'),
        "remote fixture requires an explicit absolute target cwd"
    );
    let (program, args) = command
        .split_first()
        .ok_or_else(|| anyhow::anyhow!("remote command must not be empty"))?;
    backend
        .run(ExecutionRequest {
            program: PathBuf::from(program),
            args: args.to_vec(),
            cwd: PathBuf::from(cwd),
            env: Default::default(),
            timeout: Some(Duration::from_secs(30)),
        })
        .await
        .map_err(anyhow::Error::msg)
}

async fn wait_until_ready(
    state: &mut tokio::sync::watch::Receiver<SshConnectionState>,
) -> anyhow::Result<()> {
    tokio::time::timeout(Duration::from_secs(20), async {
        loop {
            state
                .changed()
                .await
                .map_err(|_| anyhow::anyhow!("SSH state stream closed"))?;
            if matches!(&*state.borrow(), SshConnectionState::Ready { .. }) {
                return Ok::<_, anyhow::Error>(());
            }
        }
    })
    .await
    .map_err(|_| anyhow::anyhow!("SSH reconnect did not become ready"))??;
    Ok(())
}

fn required(name: &str) -> anyhow::Result<String> {
    std::env::var(name).map_err(|_| anyhow::anyhow!("{name} must be set"))
}
