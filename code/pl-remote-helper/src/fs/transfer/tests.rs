use super::*;
use crate::Executor;
use std::{
    pin::Pin,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    task::{Context, Poll},
};
use tokio::io::{AsyncRead, AsyncWrite, AsyncWriteExt, ReadBuf};

struct Fixture {
    _temp: tempfile::TempDir,
    source: String,
    destination: String,
    staging: String,
    bytes: Vec<u8>,
}
impl Fixture {
    fn new(length: usize) -> Self {
        let temp = tempfile::tempdir().unwrap();
        let source = temp.path().join("source.bin");
        let destination = temp.path().join("output.bin");
        let staging = temp.path().join("staging");
        std::fs::create_dir(&staging).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&staging, std::fs::Permissions::from_mode(0o700)).unwrap();
        }
        let bytes: Vec<u8> = (0..length)
            .map(|i| (i.wrapping_mul(31) % 251) as u8)
            .collect();
        std::fs::write(&source, &bytes).unwrap();
        Self {
            _temp: temp,
            source: source.to_str().unwrap().into(),
            destination: destination.to_str().unwrap().into(),
            staging: staging.to_str().unwrap().into(),
            bytes,
        }
    }
    async fn begin(&self, executor: &Executor) -> TransferStatus {
        let version = executor
            .fs()
            .read_range(ReadRange {
                path: self.source.clone(),
                expected_version: None,
                offset: 0,
                length: 0,
            })
            .await
            .unwrap()
            .version;
        executor
            .fs()
            .transfer_begin(TransferBegin {
                staging_root: self.staging.clone(),
                destination: self.destination.clone(),
                source_version: version,
                collision: Collision::CreateNew,
            })
            .await
            .unwrap()
    }
    fn commit(&self, status: &TransferStatus) -> CommitRequest {
        CommitRequest {
            locator: status.locator.clone(),
            writer_epoch: status.writer_epoch,
            total_length: self.bytes.len() as u64,
            source_sha256: Sha256::digest(&self.bytes).into(),
        }
    }
}
fn chunk(status: &TransferStatus, offset: u64, length: u64, checkpoint: bool) -> WriteChunk {
    WriteChunk {
        locator: status.locator.clone(),
        writer_epoch: status.writer_epoch,
        expected_offset: offset,
        length,
        checkpoint,
    }
}
async fn recover(executor: &Executor, status: &TransferStatus) -> Result<TransferStatus> {
    executor
        .fs()
        .transfer_status(StatusRequest {
            locator: status.locator.clone(),
            acquire_writer: true,
        })
        .await
}

struct CountIo<T> {
    io: T,
    sent: Arc<AtomicU64>,
    received: Arc<AtomicU64>,
}
impl<T: AsyncRead + Unpin> AsyncRead for CountIo<T> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let before = buf.filled().len();
        let result = Pin::new(&mut self.io).poll_read(cx, buf);
        self.received
            .fetch_add((buf.filled().len() - before) as u64, Ordering::Relaxed);
        result
    }
}
impl<T: AsyncWrite + Unpin> AsyncWrite for CountIo<T> {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        bytes: &[u8],
    ) -> Poll<io::Result<usize>> {
        let result = Pin::new(&mut self.io).poll_write(cx, bytes);
        if let Poll::Ready(Ok(count)) = result {
            self.sent.fetch_add(count as u64, Ordering::Relaxed);
        }
        result
    }
    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.io).poll_flush(cx)
    }
    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.io).poll_shutdown(cx)
    }
}
async fn peer() -> (
    Executor,
    tokio::task::JoinHandle<std::result::Result<(), crate::ServerError>>,
    Arc<AtomicU64>,
    Arc<AtomicU64>,
) {
    let (client, server) = tokio::io::duplex(64 * 1024);
    let sent = Arc::new(AtomicU64::new(0));
    let received = Arc::new(AtomicU64::new(0));
    let server = tokio::spawn(crate::serve_connection(server));
    let executor = Executor::remote(CountIo {
        io: client,
        sent: sent.clone(),
        received: received.clone(),
    })
    .await
    .unwrap();
    (executor, server, sent, received)
}
async fn close(
    executor: Executor,
    server: tokio::task::JoinHandle<std::result::Result<(), crate::ServerError>>,
) {
    executor.close().await.unwrap();
    let result = tokio::time::timeout(std::time::Duration::from_secs(5), server)
        .await
        .unwrap()
        .unwrap();
    // Explicit transport closure may surface a broken pipe, but cleanup must join.
    assert!(!matches!(result, Err(crate::ServerError::CleanupTimedOut)));
}

#[tokio::test]
async fn empty_and_non_aligned_multichunk_files_are_standard_sha256_with_zero_commit_reads() {
    for remote in [false, true] {
        for length in [0, 10 * 1024 * 1024 + 314_573] {
            let fixture = Fixture::new(length);
            let (executor, server) = if remote {
                let (executor, server, _, _) = peer().await;
                (executor, Some(server))
            } else {
                (Executor::local().unwrap(), None)
            };
            let mut status = fixture.begin(&executor).await;
            for (index, bytes) in fixture.bytes.chunks(CHUNK_SIZE as usize).enumerate() {
                let offset = index as u64 * CHUNK_SIZE;
                status = executor
                    .fs()
                    .transfer_write_chunk(chunk(&status, offset, bytes.len() as u64, true), bytes)
                    .await
                    .unwrap();
            }
            let published = executor
                .fs()
                .transfer_commit(fixture.commit(&status))
                .await
                .unwrap();
            assert_eq!(published.state, TransferState::Published);
            assert_eq!(
                published.recovery_bytes_read, 0,
                "normal commit reread target data"
            );
            assert_eq!(
                published.sha256.unwrap(),
                <[u8; 32]>::from(Sha256::digest(&fixture.bytes))
            );
            assert_eq!(std::fs::read(&fixture.destination).unwrap(), fixture.bytes);
            let again = executor
                .fs()
                .transfer_commit(fixture.commit(&status))
                .await
                .unwrap();
            assert_eq!(again.state, TransferState::Published);
            let cancelled = executor
                .fs()
                .transfer_abort(AbortRequest {
                    locator: again.locator.clone(),
                    writer_epoch: again.writer_epoch,
                })
                .await
                .unwrap();
            assert_eq!(cancelled.state, TransferState::Published);
            assert_eq!(std::fs::read(&fixture.destination).unwrap(), fixture.bytes);
            if let Some(server) = server {
                close(executor, server).await;
            } else {
                executor.close().await.unwrap();
            }
        }
    }
}

#[tokio::test]
async fn two_h2_reconnections_only_send_missing_bytes_and_reject_stale_writers() {
    let fixture = Fixture::new(10 * 1024 * 1024 + 314_573);
    let mut saved = None;
    let mut network_payload_upper_bound = 0;
    for round in 0..3 {
        let (executor, server, sent, received) = peer().await;
        let status = if let Some(status) = saved {
            recover(&executor, &status).await.unwrap()
        } else {
            fixture.begin(&executor).await
        };
        let offset = status.durable_offset;
        let end = (offset + CHUNK_SIZE).min(fixture.bytes.len() as u64);
        if round > 0 {
            let mut stale = chunk(&status, offset, 0, true);
            stale.writer_epoch -= 1;
            assert!(matches!(
                executor.fs().transfer_write_chunk(stale, &[][..]).await,
                Err(TransferError::StaleWriter)
            ));
        }
        let baseline = sent.load(Ordering::Relaxed);
        let bytes = &fixture.bytes[offset as usize..end as usize];
        let status = executor
            .fs()
            .transfer_write_chunk(chunk(&status, offset, end - offset, true), bytes)
            .await
            .unwrap();
        let actual = sent.load(Ordering::Relaxed) - baseline;
        assert!(actual >= bytes.len() as u64);
        assert!(
            actual < bytes.len() as u64 + 64 * 1024,
            "wire resent a confirmed prefix: {actual}"
        );
        network_payload_upper_bound += actual;
        // Reverse-direction range also crosses the real h2 DATA transport.
        let baseline = received.load(Ordering::Relaxed);
        let mut range = executor
            .fs()
            .read_range(ReadRange {
                path: fixture.source.clone(),
                expected_version: Some(status.source_version.clone()),
                offset,
                length: end - offset,
            })
            .await
            .unwrap();
        let mut output = Vec::new();
        range.reader.read_to_end(&mut output).await.unwrap();
        assert_eq!(output, bytes);
        let actual = received.load(Ordering::Relaxed) - baseline;
        assert!(actual >= bytes.len() as u64 && actual < bytes.len() as u64 + 64 * 1024);
        if round == 2 {
            let published = executor
                .fs()
                .transfer_commit(fixture.commit(&status))
                .await
                .unwrap();
            assert_eq!(published.recovery_bytes_read, 0);
            assert_eq!(
                published.sha256.unwrap(),
                <[u8; 32]>::from(Sha256::digest(&fixture.bytes))
            );
        }
        saved = Some(status);
        close(executor, server).await;
    }
    assert!(network_payload_upper_bound < fixture.bytes.len() as u64 + 3 * 64 * 1024);
    assert_eq!(std::fs::read(&fixture.destination).unwrap(), fixture.bytes);
}

#[test]
fn ranges_and_json_preserve_u64_above_four_gib_and_reject_overflow() {
    for offset in [u32::MAX as u64, 10 * 1024 * 1024 * 1024, u64::MAX - 1] {
        let request = ReadRange {
            path: "/source".into(),
            expected_version: None,
            offset,
            length: 1,
        };
        let json = serde_json::to_string(&request).unwrap();
        assert!(json.contains(&format!("\"offset\":{offset}")));
        assert_eq!(
            serde_json::from_str::<ReadRange>(&json)
                .unwrap()
                .checked_end()
                .unwrap(),
            offset + 1
        );
    }
    assert!(
        ReadRange {
            path: "/source".into(),
            expected_version: None,
            offset: u64::MAX,
            length: 1
        }
        .checked_end()
        .is_err()
    );
    let injected = serde_json::json!({
        "locator": {"staging_root": "/private", "transfer_id": "0".repeat(48)},
        "writer_epoch": 1, "expected_offset": 0, "length": 1, "checkpoint": true,
        "hash_state": [0, 1, 2]
    });
    assert!(
        serde_json::from_value::<WriteChunk>(injected).is_err(),
        "accepted caller-injected hash state"
    );
}

#[tokio::test]
async fn sparse_source_ranges_work_beyond_four_gib() {
    let fixture = Fixture::new(0);
    let offset = 5 * 1024 * 1024 * 1024_u64;
    let mut source = std::fs::OpenOptions::new()
        .write(true)
        .open(&fixture.source)
        .unwrap();
    source.seek(SeekFrom::Start(offset)).unwrap();
    source.write_all(b"range").unwrap();
    let (executor, server, _, _) = peer().await;
    let mut range = executor
        .fs()
        .read_range(ReadRange {
            path: fixture.source,
            expected_version: None,
            offset,
            length: 5,
        })
        .await
        .unwrap();
    assert_eq!(range.version.size, offset + 5);
    let mut bytes = Vec::new();
    range.reader.read_to_end(&mut bytes).await.unwrap();
    assert_eq!(bytes, b"range");
    close(executor, server).await;
}

#[tokio::test]
async fn corruption_short_or_oversized_chunks_and_source_changes_are_rejected() {
    let fixture = Fixture::new(100);
    let (executor, server, _, _) = peer().await;
    let status = fixture.begin(&executor).await;
    for (declared, body) in [(99, vec![1; 100]), (100, vec![1; 99]), (u64::MAX, vec![])] {
        assert!(
            executor
                .fs()
                .transfer_write_chunk(chunk(&status, 0, declared, true), body.as_slice())
                .await
                .is_err()
        );
    }
    let status = recover(&executor, &status).await.unwrap();
    let mut wrong = fixture.bytes.clone();
    wrong[50] ^= 1;
    let status = executor
        .fs()
        .transfer_write_chunk(chunk(&status, 0, 100, true), wrong.as_slice())
        .await
        .unwrap();
    assert!(matches!(
        executor.fs().transfer_commit(fixture.commit(&status)).await,
        Err(TransferError::DigestMismatch)
    ));
    assert!(!Path::new(&fixture.destination).exists());
    std::fs::write(&fixture.source, b"changed source").unwrap();
    assert!(
        executor
            .fs()
            .read_range(ReadRange {
                path: fixture.source.clone(),
                expected_version: Some(status.source_version),
                offset: 0,
                length: 1
            })
            .await
            .is_err()
    );
    close(executor, server).await;
}

#[tokio::test]
async fn lost_publication_receipt_is_rebuilt_but_replaced_target_is_unknown() {
    let fixture = Fixture::new(17);
    let executor = Executor::local().unwrap();
    let status = fixture.begin(&executor).await;
    let status = executor
        .fs()
        .transfer_write_chunk(chunk(&status, 0, 17, true), fixture.bytes.as_slice())
        .await
        .unwrap();
    let published = executor
        .fs()
        .transfer_commit(fixture.commit(&status))
        .await
        .unwrap();
    let tx = Transaction::open(published.locator.clone(), false).unwrap();
    tx.dir
        .remove(&format!("checkpoint-{}", tx.record.generation % 2))
        .unwrap();
    drop(tx); // Simulate publication completed, durable Published record/ACK lost.
    let rebuilt = recover(&executor, &published).await.unwrap();
    assert_eq!(rebuilt.state, TransferState::Published);
    let replacement = fixture._temp.path().join("replacement");
    std::fs::write(&replacement, &fixture.bytes).unwrap();
    std::fs::rename(replacement, &fixture.destination).unwrap();
    assert!(matches!(
        recover(&executor, &rebuilt).await,
        Err(TransferError::UnknownPublication)
    ));
    assert!(matches!(
        executor
            .fs()
            .transfer_commit(fixture.commit(&rebuilt))
            .await,
        Err(TransferError::UnknownPublication)
    ));
    assert!(matches!(
        executor
            .fs()
            .transfer_abort(AbortRequest {
                locator: rebuilt.locator,
                writer_epoch: rebuilt.writer_epoch
            })
            .await,
        Err(TransferError::UnknownPublication)
    ));
    assert_eq!(std::fs::read(&fixture.destination).unwrap(), fixture.bytes);
    executor.close().await.unwrap();
}

#[tokio::test]
async fn exclusive_collision_abort_and_commit_race_never_delete_published_target() {
    let fixture = Fixture::new(31);
    let executor = Executor::local().unwrap();
    let status = fixture.begin(&executor).await;
    let status = executor
        .fs()
        .transfer_write_chunk(chunk(&status, 0, 31, true), fixture.bytes.as_slice())
        .await
        .unwrap();
    std::fs::write(&fixture.destination, b"user file").unwrap();
    assert!(
        executor
            .fs()
            .transfer_commit(fixture.commit(&status))
            .await
            .is_err()
    );
    assert_eq!(std::fs::read(&fixture.destination).unwrap(), b"user file");
    let aborted = executor
        .fs()
        .transfer_abort(AbortRequest {
            locator: status.locator.clone(),
            writer_epoch: status.writer_epoch,
        })
        .await
        .unwrap();
    assert_eq!(aborted.state, TransferState::Aborted);
    assert!(
        !Path::new(&fixture.staging)
            .join(&aborted.locator.transfer_id)
            .join("proof")
            .exists()
    );
    assert_eq!(
        recover(&executor, &aborted).await.unwrap().state,
        TransferState::Aborted
    );
    for _ in 0..2 {
        let fixture = Fixture::new(31);
        let status = fixture.begin(&executor).await;
        let status = executor
            .fs()
            .transfer_write_chunk(chunk(&status, 0, 31, true), fixture.bytes.as_slice())
            .await
            .unwrap();
        let fs = executor.fs();
        let commit = fs.transfer_commit(fixture.commit(&status));
        let abort = fs.transfer_abort(AbortRequest {
            locator: status.locator.clone(),
            writer_epoch: status.writer_epoch,
        });
        let (commit, abort) = tokio::join!(commit, abort);
        let final_state = recover(&executor, &status).await.unwrap().state;
        match final_state {
            TransferState::Published => {
                assert_eq!(commit.unwrap().state, TransferState::Published);
                assert_eq!(abort.unwrap().state, TransferState::Published);
                assert_eq!(std::fs::read(&fixture.destination).unwrap(), fixture.bytes);
            }
            TransferState::Aborted => {
                assert!(commit.is_err());
                assert!(!Path::new(&fixture.destination).exists());
            }
            TransferState::InProgress => panic!("race retained a live writer"),
        }
    }
    executor.close().await.unwrap();
}

#[tokio::test]
async fn recovery_truncates_unconfirmed_tail_and_incompatible_hash_state_rehashes_only_prefix() {
    let fixture = Fixture::new(100);
    let executor = Executor::local().unwrap();
    let status = fixture.begin(&executor).await;
    let status = executor
        .fs()
        .transfer_write_chunk(chunk(&status, 0, 50, true), &fixture.bytes[..50])
        .await
        .unwrap();
    let tail = executor
        .fs()
        .transfer_write_chunk(chunk(&status, 50, 25, false), &fixture.bytes[50..75])
        .await
        .unwrap();
    assert_eq!((tail.bytes_received, tail.durable_offset), (75, 50));
    let recovered = recover(&executor, &tail).await.unwrap();
    assert_eq!(
        (recovered.bytes_received, recovered.durable_offset),
        (50, 50)
    );
    let mut tx = Transaction::open(recovered.locator.clone(), false).unwrap();
    assert_eq!(tx.part().unwrap().metadata().unwrap().len(), 50);
    tx.record.hash_format = "future-incompatible".into();
    tx.checkpoint().unwrap();
    drop(tx);
    let status = executor
        .fs()
        .transfer_write_chunk(chunk(&recovered, 50, 50, true), &fixture.bytes[50..])
        .await
        .unwrap();
    assert_eq!(status.recovery_bytes_read, 50);
    let published = executor
        .fs()
        .transfer_commit(fixture.commit(&status))
        .await
        .unwrap();
    assert_eq!(
        published.recovery_bytes_read, 50,
        "commit repeated prefix recovery"
    );
    assert_eq!(std::fs::read(&fixture.destination).unwrap(), fixture.bytes);
    executor.close().await.unwrap();
}

#[tokio::test]
async fn cancelling_inflight_io_joins_before_abort_removes_only_owned_staging() {
    let fixture = Fixture::new(100);
    let executor = Executor::local().unwrap();
    let status = fixture.begin(&executor).await;
    let fs = executor.fs();
    let (mut producer, consumer) = tokio::io::duplex(64);
    let write = tokio::spawn(async move {
        fs.transfer_write_chunk(chunk(&status, 0, 100, true), consumer)
            .await
    });
    producer.write_all(&[1; 50]).await.unwrap();
    let directory = Path::new(&fixture.staging);
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            let transfer = std::fs::read_dir(directory)
                .unwrap()
                .next()
                .unwrap()
                .unwrap()
                .path();
            if std::fs::metadata(transfer.join("data.part")).unwrap().len() == 50 {
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    let id = std::fs::read_dir(directory)
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .file_name()
        .into_string()
        .unwrap();
    let locator = TransferLocator {
        staging_root: fixture.staging.clone(),
        transfer_id: id,
    };
    write.abort();
    assert!(write.await.unwrap_err().is_cancelled());
    drop(producer);
    let aborted = executor
        .fs()
        .transfer_abort(AbortRequest {
            locator: locator.clone(),
            writer_epoch: 1,
        })
        .await
        .unwrap();
    assert_eq!(aborted.state, TransferState::Aborted);
    assert!(!Path::new(&fixture.destination).exists());
    assert!(
        !Path::new(&fixture.staging)
            .join(locator.transfer_id)
            .join("data.part")
            .exists()
    );
    executor.close().await.unwrap();
}

#[cfg(unix)]
#[tokio::test]
async fn traversal_links_devices_and_stage_confusion_are_rejected() {
    use std::os::unix::fs::symlink;
    let fixture = Fixture::new(100);
    let executor = Executor::local().unwrap();
    for path in [
        format!("{}/../source.bin", fixture.staging),
        "/dev/null".into(),
        fixture.staging.clone(),
    ] {
        assert!(
            executor
                .fs()
                .read_range(ReadRange {
                    path,
                    expected_version: None,
                    offset: 0,
                    length: 0
                })
                .await
                .is_err()
        );
    }
    let linked = fixture._temp.path().join("link");
    symlink(&fixture.source, &linked).unwrap();
    assert!(
        executor
            .fs()
            .read_range(ReadRange {
                path: linked.to_str().unwrap().into(),
                expected_version: None,
                offset: 0,
                length: 0
            })
            .await
            .is_err()
    );
    let directory_link = fixture._temp.path().join("directory-link");
    symlink(fixture._temp.path(), &directory_link).unwrap();
    assert!(
        executor
            .fs()
            .read_range(ReadRange {
                path: directory_link.join("source.bin").to_str().unwrap().into(),
                expected_version: None,
                offset: 0,
                length: 0
            })
            .await
            .is_err()
    );
    for name in ["file.part", "manifest.json", "CON", "..", "NUL.txt"] {
        assert!(storage::public_leaf(name).is_err(), "{name}");
    }
    let status = fixture.begin(&executor).await;
    for id in ["../source.bin", "data.part", "manifest", ""] {
        assert!(
            executor
                .fs()
                .transfer_status(StatusRequest {
                    locator: TransferLocator {
                        staging_root: fixture.staging.clone(),
                        transfer_id: id.into()
                    },
                    acquire_writer: true
                })
                .await
                .is_err()
        );
    }
    let tx = Transaction::open(status.locator.clone(), false).unwrap();
    tx.dir.remove("data.part").unwrap();
    let part = Path::new(&fixture.staging)
        .join(&status.locator.transfer_id)
        .join("data.part");
    symlink(&fixture.source, part).unwrap();
    drop(tx);
    assert!(
        executor
            .fs()
            .transfer_write_chunk(chunk(&status, 0, 100, true), fixture.bytes.as_slice())
            .await
            .is_err()
    );
    assert_eq!(std::fs::read(&fixture.source).unwrap(), fixture.bytes);
    executor.close().await.unwrap();
}

#[tokio::test]
async fn paused_transfer_streams_keep_process_control_and_metadata_available() {
    let fixture = Fixture::new(4 * 1024 * 1024);
    let (executor, server, _, _) = peer().await;
    let mut paused = Vec::new();
    for _ in 0..4 {
        paused.push(
            executor
                .fs()
                .read_range(ReadRange {
                    path: fixture.source.clone(),
                    expected_version: None,
                    offset: 0,
                    length: fixture.bytes.len() as u64,
                })
                .await
                .unwrap(),
        );
    }
    let source = executor.path(&fixture.source).unwrap();
    let metadata = tokio::time::timeout(
        std::time::Duration::from_secs(5),
        executor.fs().metadata(&source),
    )
    .await
    .unwrap()
    .unwrap()
    .unwrap();
    assert_eq!(metadata.len, fixture.bytes.len() as u64);
    #[cfg(unix)]
    {
        let mut command = executor.command("/bin/sh");
        command.args(["-c", "exit 7"]);
        assert_eq!(
            tokio::time::timeout(std::time::Duration::from_secs(5), command.status())
                .await
                .unwrap()
                .unwrap(),
            crate::ProcessExit::Code(7)
        );
    }
    drop(paused);
    close(executor, server).await;
}

#[tokio::test]
async fn replace_atomic_and_damaged_latest_checkpoint_preserve_recovery_contract() {
    let fixture = Fixture::new(100);
    let executor = Executor::local().unwrap();
    let version = executor
        .fs()
        .read_range(ReadRange {
            path: fixture.source.clone(),
            expected_version: None,
            offset: 0,
            length: 0,
        })
        .await
        .unwrap()
        .version;
    let status = executor
        .fs()
        .transfer_begin(TransferBegin {
            staging_root: fixture.staging.clone(),
            destination: fixture.destination.clone(),
            source_version: version,
            collision: Collision::ReplaceAtomic,
        })
        .await
        .unwrap();
    std::fs::write(&fixture.destination, b"old user bytes").unwrap();
    let status = executor
        .fs()
        .transfer_write_chunk(chunk(&status, 0, 50, true), &fixture.bytes[..50])
        .await
        .unwrap();
    let tx = Transaction::open(status.locator.clone(), false).unwrap();
    tx.dir
        .store(
            &format!("checkpoint-{}", tx.record.generation % 2),
            &"torn-record",
            true,
        )
        .unwrap();
    drop(tx);
    let recovered = recover(&executor, &status).await.unwrap();
    assert_eq!(
        recovered.durable_offset, 0,
        "did not retain previous valid checkpoint"
    );
    let recovered = executor
        .fs()
        .transfer_write_chunk(chunk(&recovered, 0, 100, true), fixture.bytes.as_slice())
        .await
        .unwrap();
    let published = executor
        .fs()
        .transfer_commit(fixture.commit(&recovered))
        .await
        .unwrap();
    assert_eq!(published.state, TransferState::Published);
    assert_eq!(std::fs::read(&fixture.destination).unwrap(), fixture.bytes);
    executor.close().await.unwrap();
}

#[tokio::test]
async fn executor_close_joins_unpolled_range_and_upload_owners() {
    let fixture = Fixture::new(4 * 1024 * 1024);
    let executor = Executor::local().unwrap();
    let status = fixture.begin(&executor).await;
    let range = executor
        .fs()
        .read_range(ReadRange {
            path: fixture.source.clone(),
            expected_version: None,
            offset: 0,
            length: fixture.bytes.len() as u64,
        })
        .await
        .unwrap();
    let fs = executor.fs();
    let (_producer, consumer) = tokio::io::duplex(64);
    let mut upload = Box::pin(fs.transfer_write_chunk(chunk(&status, 0, 100, true), consumer));
    assert!(futures::poll!(&mut upload).is_pending());
    tokio::time::timeout(std::time::Duration::from_secs(3), executor.close())
        .await
        .unwrap()
        .unwrap();
    assert!(matches!(upload.await, Err(TransferError::Cancelled)));
    drop(range);
}

#[tokio::test]
async fn intent_before_rename_survives_recovery_and_stale_abort_cannot_revoke_new_epoch() {
    let fixture = Fixture::new(100);
    let executor = Executor::local().unwrap();
    let status = fixture.begin(&executor).await;
    let status = executor
        .fs()
        .transfer_write_chunk(chunk(&status, 0, 100, true), fixture.bytes.as_slice())
        .await
        .unwrap();
    let tx = Transaction::open(status.locator.clone(), false).unwrap();
    let version = FileVersion::of(&tx.part().unwrap()).unwrap();
    tx.dir.link("data.part", "proof").unwrap();
    let intent = Intent {
        version,
        digest: Sha256::digest(&fixture.bytes).into(),
    };
    let checksum = Sha256::digest(serde_json::to_vec(&intent).unwrap()).into();
    tx.dir
        .store("intent", &CheckedIntent { intent, checksum }, true)
        .unwrap();
    drop(tx); // Crash after durable intent, before the publication syscall.
    let recovered = recover(&executor, &status).await.unwrap();
    for old_epoch in [status.writer_epoch, u64::MAX] {
        assert!(matches!(
            executor
                .fs()
                .transfer_abort(AbortRequest {
                    locator: recovered.locator.clone(),
                    writer_epoch: old_epoch,
                })
                .await,
            Err(TransferError::StaleWriter)
        ));
    }
    let published = executor
        .fs()
        .transfer_commit(fixture.commit(&recovered))
        .await
        .unwrap();
    assert_eq!(published.state, TransferState::Published);
    assert_eq!(std::fs::read(&fixture.destination).unwrap(), fixture.bytes);
    executor.close().await.unwrap();
}

fn damage_latest_checkpoint(locator: &TransferLocator) {
    let root = Directory::open(Path::new(&locator.staging_root)).unwrap();
    let dir = root.child(&locator.transfer_id, false).unwrap();
    let record = load_record(&dir).unwrap();
    dir.store(
        &format!("checkpoint-{}", record.generation % 2),
        &"torn-record",
        true,
    )
    .unwrap();
}

#[tokio::test]
async fn review_checkpoint_fallback_never_reuses_an_issued_epoch() {
    let fixture = Fixture::new(100);
    let executor = Executor::local().unwrap();
    let first = fixture.begin(&executor).await;
    let issued = recover(&executor, &first).await.unwrap();
    damage_latest_checkpoint(&issued.locator);
    let renewed = recover(&executor, &issued).await.unwrap();
    assert!(
        renewed.writer_epoch > issued.writer_epoch,
        "reissued a fenced writer epoch"
    );
    assert!(writers::is_revoked(&issued.locator, issued.writer_epoch).unwrap());
    assert!(matches!(
        executor
            .fs()
            .transfer_write_chunk(chunk(&issued, 0, 0, true), &[][..],)
            .await,
        Err(TransferError::StaleWriter)
    ));
    executor.close().await.unwrap();
}

#[tokio::test]
async fn review_epoch_reservation_survives_an_uncommitted_data_checkpoint() {
    let fixture = Fixture::new(0);
    let executor = Executor::local().unwrap();
    let first = fixture.begin(&executor).await;
    let mut lease = writers::revoke(&first.locator, None).unwrap();
    let reserved = lease.advance(first.writer_epoch).unwrap();
    assert!(
        lease.advance(u64::MAX).is_err(),
        "epoch overflow must fail closed"
    );
    drop(lease); // Reserved, but checkpoint/ACK did not complete.
    let recovered = recover(&executor, &first).await.unwrap();
    assert!(recovered.writer_epoch > reserved);
    assert!(writers::is_revoked(&first.locator, reserved).unwrap());
    executor.close().await.unwrap();
}

#[tokio::test]
async fn review_legacy_epoch_marker_is_migrated_without_reissuing_its_successor() {
    let fixture = Fixture::new(0);
    let executor = Executor::local().unwrap();
    let first = fixture.begin(&executor).await;
    let issued = recover(&executor, &first).await.unwrap();
    let root = Directory::open(Path::new(&fixture.staging)).unwrap();
    let dir = root.child(&first.locator.transfer_id, false).unwrap();
    let checksum: [u8; 32] = Sha256::digest(first.writer_epoch.to_le_bytes()).into();
    dir.store(
        "revoked",
        &serde_json::json!({
            "format_version": 1, "epoch": first.writer_epoch, "checksum": checksum,
        }),
        true,
    )
    .unwrap();
    damage_latest_checkpoint(&issued.locator);
    let recovered = recover(&executor, &issued).await.unwrap();
    assert!(recovered.writer_epoch > issued.writer_epoch);
    let ledger: serde_json::Value = dir.read_json("revoked").unwrap();
    assert_eq!(ledger["format_version"], 2);
    assert_eq!(ledger["issued_epoch"], recovered.writer_epoch);
    assert!(ledger["epoch"].as_u64().unwrap() >= issued.writer_epoch);
    executor.close().await.unwrap();
}

#[tokio::test]
async fn review_missing_or_damaged_epoch_ledger_does_not_allocate_a_lease() {
    for missing in [false, true] {
        let fixture = Fixture::new(0);
        let executor = Executor::local().unwrap();
        let first = fixture.begin(&executor).await;
        let tx = Transaction::open(first.locator.clone(), false).unwrap();
        if missing {
            tx.dir.remove("revoked").unwrap();
        } else {
            tx.dir.store("revoked", &"corrupt", true).unwrap();
        }
        drop(tx);
        assert!(recover(&executor, &first).await.is_err());
        assert!(
            executor
                .fs()
                .transfer_write_chunk(chunk(&first, 0, 0, true), &[][..])
                .await
                .is_err()
        );
        let tx = Transaction::open(first.locator, false).unwrap();
        assert_eq!(tx.record.writer_epoch, first.writer_epoch);
        assert_eq!(tx.record.state, TransferState::InProgress);
        drop(tx);
        executor.close().await.unwrap();
    }
}

async fn checkpoint_fallback_revokes_idle_writer(aborting: bool) {
    let fixture = Fixture::new(100);
    let executor = Executor::local().unwrap();
    let first = fixture.begin(&executor).await;
    let issued = recover(&executor, &first).await.unwrap();
    let (mut producer, consumer) = tokio::io::duplex(100);
    let fs = executor.fs();
    let request = chunk(&issued, 0, 100, true);
    let mut upload = tokio::spawn(async move { fs.transfer_write_chunk(request, consumer).await });
    producer.write_all(&[1; 50]).await.unwrap();
    let part = Path::new(&fixture.staging)
        .join(&issued.locator.transfer_id)
        .join("data.part");
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        while std::fs::metadata(&part).unwrap().len() != 50 {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    damage_latest_checkpoint(&issued.locator);
    let fs = executor.fs();
    let locator = issued.locator.clone();
    let epoch = issued.writer_epoch;
    let control = tokio::spawn(async move {
        if aborting {
            fs.transfer_abort(AbortRequest {
                locator,
                writer_epoch: epoch,
            })
            .await
        } else {
            fs.transfer_status(StatusRequest {
                locator,
                acquire_writer: true,
            })
            .await
        }
    });
    let revoked = tokio::time::timeout(std::time::Duration::from_secs(5), &mut upload).await;
    let promptly_revoked = revoked.is_ok();
    // Even the broken implementation must release its waiting writer before a
    // failing assertion, rather than leaving a blocking worker behind.
    drop(producer);
    if revoked.is_err() {
        let _ = upload.await;
    }
    let outcome = control.await.unwrap();
    executor.close().await.unwrap();
    assert!(
        promptly_revoked,
        "checkpoint fallback left the issued writer waiting for body"
    );
    let outcome = outcome.unwrap();
    assert!(outcome.writer_epoch > issued.writer_epoch);
    assert_eq!(
        outcome.state,
        if aborting {
            TransferState::Aborted
        } else {
            TransferState::InProgress
        }
    );
    if aborting {
        assert!(!part.exists());
    } else {
        assert_eq!(std::fs::metadata(part).unwrap().len(), 0);
    }
}

#[tokio::test]
async fn review_checkpoint_fallback_recovery_revokes_a_waiting_writer() {
    checkpoint_fallback_revokes_idle_writer(false).await;
}

#[tokio::test]
async fn review_checkpoint_fallback_abort_revokes_a_waiting_writer() {
    checkpoint_fallback_revokes_idle_writer(true).await;
}

#[tokio::test]
async fn review_missing_intent_preserves_publication_evidence() {
    for lost_receipt in [false, true] {
        for replaced in [false, true] {
            let fixture = Fixture::new(17);
            let executor = Executor::local().unwrap();
            let status = fixture.begin(&executor).await;
            let status = executor
                .fs()
                .transfer_write_chunk(chunk(&status, 0, 17, true), fixture.bytes.as_slice())
                .await
                .unwrap();
            let published = executor
                .fs()
                .transfer_commit(fixture.commit(&status))
                .await
                .unwrap();
            let tx = Transaction::open(published.locator.clone(), false).unwrap();
            tx.dir.remove("intent").unwrap();
            if lost_receipt {
                tx.dir
                    .remove(&format!("checkpoint-{}", tx.record.generation % 2))
                    .unwrap();
            }
            let expected_state = load_record(&tx.dir).unwrap().state;
            let proof = FileVersion::of(&tx.dir.open_file("proof", false, false).unwrap()).unwrap();
            drop(tx);
            let expected = if replaced {
                let replacement = fixture._temp.path().join("replacement");
                std::fs::write(&replacement, b"user replacement").unwrap();
                std::fs::rename(replacement, &fixture.destination).unwrap();
                b"user replacement".to_vec()
            } else {
                fixture.bytes.clone()
            };
            for acquire_writer in [false, true] {
                assert!(matches!(
                    executor
                        .fs()
                        .transfer_status(StatusRequest {
                            locator: published.locator.clone(),
                            acquire_writer,
                        })
                        .await,
                    Err(TransferError::UnknownPublication)
                ));
            }
            assert!(matches!(
                executor
                    .fs()
                    .transfer_commit(fixture.commit(&published))
                    .await,
                Err(TransferError::UnknownPublication)
            ));
            assert!(matches!(
                executor
                    .fs()
                    .transfer_abort(AbortRequest {
                        locator: published.locator.clone(),
                        writer_epoch: published.writer_epoch,
                    })
                    .await,
                Err(TransferError::UnknownPublication)
            ));
            let tx = Transaction::open(published.locator, false).unwrap();
            assert_eq!(
                tx.record.state, expected_state,
                "lost evidence changed publication state"
            );
            assert_eq!(
                FileVersion::of(&tx.dir.open_file("proof", false, false).unwrap()).unwrap(),
                proof
            );
            assert_eq!(std::fs::read(&fixture.destination).unwrap(), expected);
            drop(tx);
            executor.close().await.unwrap();
        }
    }
}

#[tokio::test]
async fn review_proof_before_intent_or_missing_part_is_ambiguous() {
    for (keep_part, already_aborted) in [(false, false), (true, false), (true, true)] {
        let fixture = Fixture::new(0);
        let executor = Executor::local().unwrap();
        let status = fixture.begin(&executor).await;
        let mut tx = Transaction::open(status.locator.clone(), false).unwrap();
        if keep_part {
            tx.dir.link("data.part", "proof").unwrap();
        } else {
            tx.dir.remove("data.part").unwrap();
        }
        if already_aborted {
            tx.record.state = TransferState::Aborted;
            tx.checkpoint().unwrap();
        }
        drop(tx);
        assert!(matches!(
            recover(&executor, &status).await,
            Err(TransferError::UnknownPublication)
        ));
        assert!(matches!(
            executor
                .fs()
                .transfer_abort(AbortRequest {
                    locator: status.locator.clone(),
                    writer_epoch: status.writer_epoch,
                })
                .await,
            Err(TransferError::UnknownPublication)
        ));
        assert!(!Path::new(&fixture.destination).exists());
        if keep_part {
            assert!(
                Path::new(&fixture.staging)
                    .join(status.locator.transfer_id)
                    .join("proof")
                    .exists()
            );
        }
        executor.close().await.unwrap();
    }
}
