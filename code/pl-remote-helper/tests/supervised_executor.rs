#![cfg(target_os = "linux")]

use std::{error::Error, path::Path, process::Stdio as ProcessStdio, time::Duration};

use pl_remote_helper::{
    CaptureFiles, CaptureState, Executor, ProcessExit, Stdio, capture_to_files,
};
use tokio::{io::AsyncReadExt, process::Command, time::timeout};
use tokio_util::sync::CancellationToken;

async fn connect() -> Result<(Executor, tokio::process::Child), Box<dyn Error>> {
    let mut helper = Command::new(env!("CARGO_BIN_EXE_pl-remote-helper"))
        .arg("--stdio")
        .stdin(ProcessStdio::piped())
        .stdout(ProcessStdio::piped())
        .kill_on_drop(true)
        .spawn()?;
    let io = tokio::io::join(helper.stdout.take().unwrap(), helper.stdin.take().unwrap());
    let executor = Executor::remote(io).await?;
    assert!(executor.supervises_process_tree());
    Ok((executor, helper))
}

#[tokio::test]
async fn normal_exit_and_kill_wait_for_descendants_in_other_sessions() -> Result<(), Box<dyn Error>>
{
    let (executor, mut helper) = connect().await?;
    for cancelled in [false, true] {
        let temp = tempfile::tempdir()?;
        let child_pid = temp.path().join("pid");
        let mut command = executor.command("/bin/sh");
        command.args([
            "-c",
            "setsid /bin/sleep 80 </dev/null >/dev/null 2>&1 & echo $! > \"$1\"; if [ \"$2\" = wait ]; then wait; fi; exit 23",
            "fixture",
            child_pid.to_str().unwrap(),
            if cancelled { "wait" } else { "exit" },
        ]);
        let mut child = command.spawn().await?;
        let pid = timeout(Duration::from_secs(5), async {
            loop {
                if let Ok(text) = tokio::fs::read_to_string(&child_pid).await
                    && let Ok(pid) = text.trim().parse::<u32>()
                {
                    return pid;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await?;
        if cancelled {
            child.start_kill().await?;
        }
        let status = timeout(Duration::from_secs(5), child.wait()).await??;
        if !cancelled {
            assert_eq!(status, ProcessExit::Code(23));
        }
        assert!(
            !Path::new(&format!("/proc/{pid}")).exists(),
            "unreaped descendant {pid}"
        );
    }
    executor.close().await?;
    assert!(
        timeout(Duration::from_secs(5), helper.wait())
            .await??
            .success()
    );
    Ok(())
}

#[tokio::test]
async fn host_capture_is_bounded_and_writes_the_opened_inode() -> Result<(), Box<dyn Error>> {
    let (executor, mut helper) = connect().await?;
    let staging = tempfile::tempdir()?;
    let stdout_path = staging.path().join("stdout");
    let old_stdout = staging.path().join("held-stdout");
    let stderr_path = staging.path().join("stderr");
    let stdout_file = tokio::fs::File::create_new(&stdout_path).await?;
    let stderr_file = tokio::fs::File::create_new(&stderr_path).await?;
    tokio::fs::rename(&stdout_path, &old_stdout).await?;
    tokio::fs::write(&stdout_path, b"original").await?;
    let limit = 32 * 1024;
    let mut command = executor.command("/bin/sh");
    command
        .args(["-c", "printf 'out'; printf 'err' >&2; yes flood"])
        .stdout(Stdio::Piped)
        .stderr(Stdio::Piped);
    let mut child = command.spawn().await?;
    let cancelled = CancellationToken::new();
    let (mut stdout, mut stderr, finish) = capture_to_files(
        CaptureFiles {
            stdout: stdout_file,
            stderr: stderr_file,
        },
        Box::pin(child.stdout.take().unwrap()),
        Box::pin(child.stderr.take().unwrap()),
        limit,
        cancelled.clone(),
    );
    let (mut out, mut err) = (Vec::new(), Vec::new());
    timeout(Duration::from_secs(5), async {
        let drain =
            async { tokio::try_join!(stdout.read_to_end(&mut out), stderr.read_to_end(&mut err)) };
        let cancel = async {
            cancelled.cancelled().await;
            child.kill().await
        };
        let (drained, killed) = tokio::join!(drain, cancel);
        drained?;
        killed?;
        Ok::<_, Box<dyn Error>>(())
    })
    .await??;
    let receipt = finish.await;
    assert_eq!(receipt.stdout.state, CaptureState::LimitExceeded);
    assert_eq!(out, tokio::fs::read(old_stdout).await?);
    assert_eq!(err, tokio::fs::read(stderr_path).await?);
    assert_eq!((out.len() + err.len()) as u64, limit);
    assert_eq!(tokio::fs::read(stdout_path).await?, b"original");
    executor.close().await?;
    assert!(
        timeout(Duration::from_secs(5), helper.wait())
            .await??
            .success()
    );
    Ok(())
}

#[tokio::test]
async fn closing_the_transport_reaps_a_term_ignoring_descendant() -> Result<(), Box<dyn Error>> {
    use tokio::io::{AsyncBufReadExt, BufReader};
    let (executor, mut helper) = connect().await?;
    let mut command = executor.command("/bin/sh");
    command
        .args([
            "-c",
            "setsid /bin/sh -c 'trap \"\" TERM; echo $$; exec sleep 80' & wait",
        ])
        .stdout(Stdio::Piped);
    let mut child = command.spawn().await?;
    let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
    let pid = timeout(Duration::from_secs(5), lines.next_line())
        .await??
        .unwrap()
        .parse::<u32>()?;
    assert!(Path::new(&format!("/proc/{pid}")).exists());
    executor.close().await?;
    assert!(
        timeout(Duration::from_secs(6), helper.wait())
            .await??
            .success()
    );
    assert!(!Path::new(&format!("/proc/{pid}")).exists());
    Ok(())
}

#[tokio::test]
async fn an_unobserved_worker_exit_contaminates_the_helper_receipt() -> Result<(), Box<dyn Error>> {
    let (executor, mut helper) = connect().await?;
    let mut command = executor.command("/bin/sh");
    use tokio::io::AsyncWriteExt;
    command
        .args(["-c", r#"read line; kill -KILL "$PPID""#])
        .stdin(Stdio::Piped);
    let mut child = command.spawn().await?;
    child.stdin.take().unwrap().write_all(b"start\n").await?;
    assert!(
        timeout(Duration::from_secs(5), child.wait())
            .await?
            .is_err()
    );
    executor.close().await?;
    assert!(
        !timeout(Duration::from_secs(5), helper.wait())
            .await??
            .success()
    );
    Ok(())
}
