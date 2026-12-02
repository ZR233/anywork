//! Exercise the foreground executable's actual stdin/stdout transport.
#![cfg(target_os = "linux")]
use pl_remote_helper::{Executor, fs::transfer::*};
use sha2::{Digest, Sha256};
use std::{process::Stdio, time::Duration};
use tokio::io::AsyncReadExt;
use tokio::io::AsyncWriteExt;

#[tokio::test]
async fn stdio_v3_transfer_reconnects_to_persistent_checkpoint() {
    let directory = tempfile::tempdir().unwrap();
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(directory.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
    }
    let source = directory.path().join("source");
    let target = directory.path().join("target");
    let bytes = b"stdio-v3-streamed-file";
    std::fs::write(&source, bytes).unwrap();
    let local = Executor::local().unwrap();
    let version = local
        .fs()
        .read_range(ReadRange {
            path: source.to_str().unwrap().into(),
            expected_version: None,
            offset: 0,
            length: 0,
        })
        .await
        .unwrap()
        .version;
    let mut saved = None;
    for round in 0..2 {
        let mut process = tokio::process::Command::new(env!("CARGO_BIN_EXE_pl-remote-helper"))
            .arg("--stdio")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        let io = tokio::io::join(
            process.stdout.take().unwrap(),
            process.stdin.take().unwrap(),
        );
        let remote = tokio::time::timeout(Duration::from_secs(15), Executor::remote(io))
            .await
            .unwrap()
            .unwrap();
        let status = if let Some(locator) = saved {
            remote
                .fs()
                .transfer_status(StatusRequest {
                    locator,
                    acquire_writer: true,
                })
                .await
                .unwrap()
        } else {
            remote
                .fs()
                .transfer_begin(TransferBegin {
                    staging_root: directory.path().to_str().unwrap().into(),
                    destination: target.to_str().unwrap().into(),
                    source_version: version.clone(),
                    collision: Collision::CreateNew,
                })
                .await
                .unwrap()
        };
        let offset = status.durable_offset;
        let end = if round == 0 { 10 } else { bytes.len() as u64 };
        let status = remote
            .fs()
            .transfer_write_chunk(
                WriteChunk {
                    locator: status.locator,
                    writer_epoch: status.writer_epoch,
                    expected_offset: offset,
                    length: end - offset,
                    checkpoint: true,
                },
                &bytes[offset as usize..end as usize],
            )
            .await
            .unwrap();
        if round == 1 {
            assert_eq!(offset, 10);
            let published = remote
                .fs()
                .transfer_commit(CommitRequest {
                    locator: status.locator.clone(),
                    writer_epoch: status.writer_epoch,
                    total_length: bytes.len() as u64,
                    source_sha256: Sha256::digest(bytes).into(),
                })
                .await
                .unwrap();
            assert_eq!(published.state, TransferState::Published);
            assert_eq!(published.recovery_bytes_read, 0);
            assert_eq!(std::fs::read(&target).unwrap(), bytes);
            let mut range = remote
                .fs()
                .read_range(ReadRange {
                    path: target.to_str().unwrap().into(),
                    expected_version: None,
                    offset: 10,
                    length: bytes.len() as u64 - 10,
                })
                .await
                .unwrap();
            let mut suffix = Vec::new();
            range.reader.read_to_end(&mut suffix).await.unwrap();
            assert_eq!(suffix, bytes[10..]);
        }
        saved = Some(status.locator);
        remote.close().await.unwrap();
        let output = tokio::time::timeout(Duration::from_secs(5), process.wait_with_output())
            .await
            .unwrap()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
    local.close().await.unwrap();
}

#[tokio::test]
async fn another_process_can_revoke_an_idle_chunk_and_join_its_disk_io() {
    use std::os::unix::fs::PermissionsExt;
    let directory = tempfile::tempdir().unwrap();
    std::fs::set_permissions(directory.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
    let source = directory.path().join("source");
    let target = directory.path().join("target");
    std::fs::write(&source, [0; 100]).unwrap();
    let local = Executor::local().unwrap();
    let version = local
        .fs()
        .read_range(ReadRange {
            path: source.to_str().unwrap().into(),
            expected_version: None,
            offset: 0,
            length: 0,
        })
        .await
        .unwrap()
        .version;
    let mut process = tokio::process::Command::new(env!("CARGO_BIN_EXE_pl-remote-helper"))
        .arg("--serve-connection")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let remote = Executor::remote(tokio::io::join(
        process.stdout.take().unwrap(),
        process.stdin.take().unwrap(),
    ))
    .await
    .unwrap();
    let status = remote
        .fs()
        .transfer_begin(TransferBegin {
            staging_root: directory.path().to_str().unwrap().into(),
            destination: target.to_str().unwrap().into(),
            source_version: version,
            collision: Collision::CreateNew,
        })
        .await
        .unwrap();
    let (mut producer, consumer) = tokio::io::duplex(100);
    let fs = remote.fs();
    let request = WriteChunk {
        locator: status.locator.clone(),
        writer_epoch: status.writer_epoch,
        expected_offset: 0,
        length: 100,
        checkpoint: true,
    };
    let upload = tokio::spawn(async move { fs.transfer_write_chunk(request, consumer).await });
    producer.write_all(&[1; 50]).await.unwrap();
    let part = directory
        .path()
        .join(&status.locator.transfer_id)
        .join("data.part");
    tokio::time::timeout(Duration::from_secs(5), async {
        while std::fs::metadata(&part).unwrap().len() != 50 {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    let abort_fs = local.fs();
    let abort = tokio::spawn(async move {
        abort_fs
            .transfer_abort(AbortRequest {
                locator: status.locator,
                writer_epoch: status.writer_epoch,
            })
            .await
    });
    // Bound revocation of the idle stream, independently of filesystem fsync
    // latency. Completion still must join the abort and prove durable cleanup.
    assert!(
        tokio::time::timeout(Duration::from_secs(5), upload)
            .await
            .unwrap()
            .unwrap()
            .is_err()
    );
    let aborted = abort.await.unwrap().unwrap();
    assert_eq!(aborted.state, TransferState::Aborted);
    assert!(!part.exists());
    assert!(!target.exists());
    drop(producer);
    remote.close().await.unwrap();
    let output = tokio::time::timeout(Duration::from_secs(5), process.wait_with_output())
        .await
        .unwrap()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    local.close().await.unwrap();
}
