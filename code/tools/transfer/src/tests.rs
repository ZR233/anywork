use super::*;
use std::{collections::VecDeque, sync::Mutex};
use std::{
    pin::Pin,
    sync::atomic::{AtomicU64, Ordering},
    task::{Context, Poll},
};
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};

struct CountIo<T> {
    io: T,
    sent: Arc<AtomicU64>,
    received: Arc<AtomicU64>,
}
impl<T: AsyncRead + Unpin> AsyncRead for CountIo<T> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buffer: &mut ReadBuf<'_>,
    ) -> Poll<std::io::Result<()>> {
        let before = buffer.filled().len();
        let result = Pin::new(&mut self.io).poll_read(cx, buffer);
        self.received
            .fetch_add((buffer.filled().len() - before) as u64, Ordering::Relaxed);
        result
    }
}
impl<T: AsyncWrite + Unpin> AsyncWrite for CountIo<T> {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        bytes: &[u8],
    ) -> Poll<std::io::Result<usize>> {
        let result = Pin::new(&mut self.io).poll_write(cx, bytes);
        if let Poll::Ready(Ok(count)) = result {
            self.sent.fetch_add(count as u64, Ordering::Relaxed);
        }
        result
    }
    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.io).poll_flush(cx)
    }
    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.io).poll_shutdown(cx)
    }
}

struct Host {
    endpoints: Mutex<ResolvedTransfer>,
    binding: Mutex<Option<BoundTransfer>>,
    checkpoints: Mutex<VecDeque<SourceCheckpoint>>,
    progress: Mutex<Vec<TransferProgress>>,
    interrupt_at: Mutex<Option<u64>>,
    cancel_at: Mutex<Option<(u64, CancellationToken)>>,
    mutate_at: Mutex<Option<u64>>,
    source_path: String,
}
impl TransferPort for Host {
    async fn resolve_start(&self, _request: Start) -> Result<ResolvedTransfer> {
        Ok(self.endpoints.lock().unwrap().clone())
    }
    async fn resolve_resume(&self, _id: &str) -> Result<BoundTransfer> {
        let mut bound = self
            .binding
            .lock()
            .unwrap()
            .clone()
            .ok_or_else(|| Error::Invalid("no binding".into()))?;
        let current = self.endpoints.lock().unwrap().clone();
        let destination = bound
            .endpoints
            .destination
            .path
            .as_ref()
            .unwrap()
            .as_str()
            .to_owned();
        bound.endpoints = current;
        bound.endpoints.destination.path =
            Some(bound.endpoints.destination.executor.path(destination)?);
        Ok(bound)
    }
    async fn bind(&self, transfer: BoundTransfer) -> Result<()> {
        *self.binding.lock().unwrap() = Some(transfer);
        Ok(())
    }
    async fn check(&self, transfer: &BoundTransfer) -> Result<()> {
        let interrupt = {
            let mut threshold = self.interrupt_at.lock().unwrap();
            if threshold.is_some_and(|t| transfer.target.durable_offset >= t) {
                threshold.take();
                true
            } else {
                false
            }
        };
        if interrupt {
            let endpoint = if transfer.endpoints.source.executor.is_local() {
                &transfer.endpoints.destination.executor
            } else {
                &transfer.endpoints.source.executor
            };
            endpoint.close().await?;
            return Err(TransferError::Transport("injected physical disconnect".into()).into());
        }
        {
            let mut cancel = self.cancel_at.lock().unwrap();
            if cancel
                .as_ref()
                .is_some_and(|(threshold, _)| transfer.target.durable_offset >= *threshold)
            {
                let (_, token) = cancel.take().unwrap();
                token.cancel();
            }
        }
        {
            let mut mutate = self.mutate_at.lock().unwrap();
            if mutate.is_some_and(|threshold| transfer.target.durable_offset >= threshold) {
                mutate.take();
                use std::io::Write;
                std::fs::OpenOptions::new()
                    .append(true)
                    .open(&self.source_path)
                    .unwrap()
                    .write_all(b"changed")
                    .unwrap();
            }
        }
        Ok(())
    }
    async fn load_source_checkpoint(
        &self,
        _id: &str,
        offset: u64,
    ) -> Result<Option<SourceCheckpoint>> {
        Ok(self
            .checkpoints
            .lock()
            .unwrap()
            .iter()
            .find(|c| c.offset == offset)
            .cloned())
    }
    async fn save_source_checkpoint(&self, _id: &str, checkpoint: SourceCheckpoint) -> Result<()> {
        let mut checkpoints = self.checkpoints.lock().unwrap();
        checkpoints.push_back(checkpoint);
        while checkpoints.len() > 2 {
            checkpoints.pop_front();
        }
        Ok(())
    }
    fn progress(&self, progress: TransferProgress) {
        self.progress.lock().unwrap().push(progress);
    }
}

struct Fixture {
    _temp: tempfile::TempDir,
    host: Arc<Host>,
    bytes: Vec<u8>,
    output: String,
}
impl Fixture {
    fn new(length: usize) -> Self {
        let temp = tempfile::tempdir().unwrap();
        let source = temp.path().join("source.bin");
        let uploads = temp.path().join("uploads");
        let staging = temp.path().join("staging");
        std::fs::create_dir(&uploads).unwrap();
        std::fs::create_dir(&staging).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&staging, std::fs::Permissions::from_mode(0o700)).unwrap();
        }
        let bytes: Vec<_> = (0..length)
            .map(|i| (i.wrapping_mul(37) % 251) as u8)
            .collect();
        std::fs::write(&source, &bytes).unwrap();
        let executor = Executor::local().unwrap();
        let host = Host {
            endpoints: Mutex::new(ResolvedTransfer {
                source: SourceEndpoint {
                    domain: Domain::Host,
                    executor: executor.clone(),
                    path: executor.path(source.to_str().unwrap()).unwrap(),
                    filename: "source.bin".into(),
                },
                destination: DestinationEndpoint {
                    domain: Domain::Workspace,
                    executor: executor.clone(),
                    path: None,
                    uploads: executor.path(uploads.to_str().unwrap()).unwrap(),
                    staging_root: executor.path(staging.to_str().unwrap()).unwrap(),
                },
            }),
            binding: Mutex::new(None),
            checkpoints: Mutex::new(VecDeque::new()),
            progress: Mutex::new(Vec::new()),
            interrupt_at: Mutex::new(None),
            cancel_at: Mutex::new(None),
            mutate_at: Mutex::new(None),
            source_path: source.to_str().unwrap().into(),
        };
        Self {
            _temp: temp,
            host: Arc::new(host),
            bytes,
            output: uploads.join("source.bin").to_str().unwrap().into(),
        }
    }
    fn start(&self) -> TransferArgs {
        let endpoints = self.host.endpoints.lock().unwrap();
        TransferArgs::Start {
            source: Source::SessionPath {
                domain: endpoints.source.domain,
                path: self.host.source_path.clone(),
            },
            destination: Destination {
                domain: endpoints.destination.domain,
                path: None,
            },
            collision: CollisionPolicy::CreateNew,
        }
    }
    fn id(&self) -> String {
        self.host
            .binding
            .lock()
            .unwrap()
            .as_ref()
            .unwrap()
            .target
            .locator
            .transfer_id
            .clone()
    }
}

#[test]
fn safe_names_and_mutually_exclusive_actions_protect_the_author_boundary() {
    for name in [
        "",
        ".",
        "..",
        "../x",
        "a/b",
        "a\\b",
        "CON",
        "nul.txt",
        "COM1",
        "LPT².log",
        "file.part",
        "MANIFEST.json",
    ] {
        assert!(safe_filename(name).is_err(), "{name}");
    }
    assert_eq!(
        safe_filename("report:2026?.txt").unwrap(),
        "report_2026_.txt"
    );
    assert_eq!(safe_filename("文档.txt").unwrap(), "文档.txt");
    assert!(
        pl_agent_tool::typed::decode_json::<TransferArgs>(
            r#"{"action":"resume","transfer_id":"id","source":{}}"#
        )
        .is_err()
    );
    assert!(
        pl_agent_tool::typed::decode_json::<TransferArgs>(
            r#"{"action":"start","transfer_id":"id"}"#
        )
        .is_err()
    );
    let prepared = pl_agent_tool::typed::prepare_json::<TransferFileTool<Host>>()
        .unwrap()
        .with_output_schema()
        .unwrap();
    assert_eq!(prepared.definition().name(), TRANSFER_FILE_TOOL);
}

#[tokio::test]
async fn independent_author_handles_empty_and_non_aligned_files_with_exact_digest() {
    for length in [0, 10 * 1024 * 1024 + 314_573] {
        let fixture = Fixture::new(length);
        let tool = TransferFileTool::new(fixture.host.clone());
        let output = tool
            .execute(fixture.start(), CancellationToken::new())
            .await
            .unwrap();
        assert_eq!(output.bytes, length.to_string());
        assert_eq!(
            output.sha256,
            Sha256::digest(&fixture.bytes)
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect::<String>()
        );
        assert_eq!(std::fs::read(&fixture.output).unwrap(), fixture.bytes);
        let resume = tool
            .execute(
                TransferArgs::Resume {
                    transfer_id: output.transfer_id,
                },
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert_eq!(resume.sha256, output.sha256);
        let events = fixture.host.progress.lock().unwrap();
        assert_eq!(events.last().unwrap().durable_bytes, length as u64);
        assert!(
            events
                .iter()
                .all(|event| event.durable_bytes <= event.bytes_received
                    && event.bytes_received <= event.total_bytes)
        );
        assert!(
            events
                .windows(2)
                .all(|pair| pair[0].bytes_received <= pair[1].bytes_received
                    && pair[0].durable_bytes <= pair[1].durable_bytes)
        );
    }
}

#[cfg(unix)]
#[tokio::test]
async fn native_source_punctuation_is_cleaned_only_for_the_default_destination() {
    let mut fixture = Fixture::new(100);
    let renamed = fixture._temp.path().join("report:2026?.bin");
    std::fs::rename(&fixture.host.source_path, &renamed).unwrap();
    let host = Arc::get_mut(&mut fixture.host).unwrap();
    host.source_path = renamed.to_str().unwrap().into();
    let endpoints = host.endpoints.get_mut().unwrap();
    endpoints.source.path = endpoints.source.executor.path(&host.source_path).unwrap();
    endpoints.source.filename = "report:2026?.bin".into();
    let tool = TransferFileTool::new(fixture.host.clone());
    let output = tool
        .execute(fixture.start(), CancellationToken::new())
        .await
        .unwrap();
    assert!(output.destination.ends_with("/uploads/report_2026_.bin"));
    assert_eq!(std::fs::read(output.destination).unwrap(), fixture.bytes);
}

#[tokio::test]
async fn two_explicit_resumes_restore_source_hash_checkpoint_in_both_directions() {
    let run_direction = |remote_source: bool| async move {
        let fixture = Fixture::new(2 * (transfer::CHECKPOINT_BYTES as usize) + 17);
        let tool = TransferFileTool::new(fixture.host.clone());
        for round in 0..3 {
            let (client, server) = tokio::io::duplex(64 * 1024);
            let server = tokio::spawn(pl_remote_helper::serve_connection(server));
            let sent = Arc::new(AtomicU64::new(0));
            let received = Arc::new(AtomicU64::new(0));
            let remote = Executor::remote(CountIo {
                io: client,
                sent: sent.clone(),
                received: received.clone(),
            })
            .await
            .unwrap();
            let baseline = if remote_source {
                received.load(Ordering::Relaxed)
            } else {
                sent.load(Ordering::Relaxed)
            };
            {
                let mut endpoints = fixture.host.endpoints.lock().unwrap();
                if remote_source {
                    endpoints.source.executor = remote.clone();
                    endpoints.source.path = remote.path(&fixture.host.source_path).unwrap();
                    endpoints.source.domain = Domain::Workspace;
                    endpoints.destination.domain = Domain::Host;
                } else {
                    let destination = &mut endpoints.destination;
                    destination.uploads = remote.path(destination.uploads.as_str()).unwrap();
                    destination.staging_root =
                        remote.path(destination.staging_root.as_str()).unwrap();
                    destination.executor = remote.clone();
                }
            }
            if round < 2 {
                *fixture.host.interrupt_at.lock().unwrap() =
                    Some((round + 1) * transfer::CHECKPOINT_BYTES);
            }
            let args = if round == 0 {
                fixture.start()
            } else {
                TransferArgs::Resume {
                    transfer_id: fixture.id(),
                }
            };
            let result = tool.execute(args, CancellationToken::new()).await;
            let actual = if remote_source {
                received.load(Ordering::Relaxed)
            } else {
                sent.load(Ordering::Relaxed)
            } - baseline;
            let expected = if round < 2 {
                transfer::CHECKPOINT_BYTES
            } else {
                fixture.bytes.len() as u64 - 2 * transfer::CHECKPOINT_BYTES
            };
            assert!(
                actual >= expected && actual < expected + 128 * 1024,
                "round {round}, remote_source={remote_source}: expected only {expected} payload bytes, observed {actual} wire bytes"
            );
            if round < 2 {
                assert!(matches!(
                    result,
                    Err(Error::Transfer(TransferError::Transport(_)))
                ));
                let checkpoint = fixture
                    .host
                    .checkpoints
                    .lock()
                    .unwrap()
                    .back()
                    .unwrap()
                    .clone();
                assert_eq!(checkpoint.offset, (round + 1) * transfer::CHECKPOINT_BYTES);
            } else {
                let output = result.unwrap();
                assert_eq!(
                    output.sha256,
                    Sha256::digest(&fixture.bytes)
                        .iter()
                        .map(|b| format!("{b:02x}"))
                        .collect::<String>()
                );
                assert_eq!(std::fs::read(&fixture.output).unwrap(), fixture.bytes);
                assert_eq!(
                    fixture
                        .host
                        .binding
                        .lock()
                        .unwrap()
                        .as_ref()
                        .unwrap()
                        .target
                        .recovery_bytes_read,
                    0
                );
            }
            remote.close().await.unwrap();
            let server = tokio::time::timeout(Duration::from_secs(5), server)
                .await
                .unwrap()
                .unwrap();
            assert!(!matches!(
                server,
                Err(pl_remote_helper::ServerError::CleanupTimedOut)
            ));
        }
        assert!(
            fixture.host.checkpoints.lock().unwrap().len() <= 2,
            "source checkpoint storage grew with file size"
        );
    };
    tokio::join!(run_direction(false), run_direction(true));
}

#[tokio::test]
async fn explicit_cancellation_aborts_and_source_changes_reject_dirty_resume() {
    let fixture = Fixture::new(20 * 1024 * 1024 + 1);
    let token = CancellationToken::new();
    *fixture.host.cancel_at.lock().unwrap() = Some((transfer::CHECKPOINT_BYTES, token.clone()));
    let tool = TransferFileTool::new(fixture.host.clone());
    assert!(matches!(
        tool.execute(fixture.start(), token).await,
        Err(Error::Cancelled)
    ));
    let bound = fixture
        .host
        .binding
        .lock()
        .unwrap()
        .as_ref()
        .unwrap()
        .clone();
    let status = bound
        .endpoints
        .destination
        .executor
        .fs()
        .transfer_status(StatusRequest {
            locator: bound.target.locator,
            acquire_writer: false,
        })
        .await
        .unwrap();
    assert_eq!(status.state, TransferState::Aborted);
    assert!(!std::path::Path::new(&fixture.output).exists());

    let fixture = Fixture::new(20 * 1024 * 1024 + 1);
    *fixture.host.mutate_at.lock().unwrap() = Some(transfer::CHECKPOINT_BYTES);
    let tool = TransferFileTool::new(fixture.host.clone());
    assert!(matches!(
        tool.execute(fixture.start(), CancellationToken::new())
            .await,
        Err(Error::Transfer(TransferError::SourceChanged))
    ));
    assert!(matches!(
        tool.execute(
            TransferArgs::Resume {
                transfer_id: fixture.id()
            },
            CancellationToken::new()
        )
        .await,
        Err(Error::Transfer(TransferError::SourceChanged))
    ));
    assert!(!std::path::Path::new(&fixture.output).exists());
}
