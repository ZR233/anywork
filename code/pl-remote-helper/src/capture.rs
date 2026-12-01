use std::sync::{
    Arc,
    atomic::{AtomicU64, Ordering},
};
use std::{
    pin::Pin,
    task::{Context, Poll},
};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt, ReadBuf};
use tokio_util::{
    sync::{CancellationToken, DropGuard},
    task::TaskTracker,
};

use tokio::sync::watch;

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct CaptureSpec {
    pub stdout_path: String,
    pub stderr_path: String,
    pub max_bytes: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum CaptureState {
    Complete,
    LimitExceeded,
    IoFailed,
    Incomplete,
}

#[derive(Debug, Clone)]
pub struct CapturedStream {
    pub state: CaptureState,
    pub confirmed_bytes: Option<u64>,
    pub error: Option<Arc<std::io::Error>>,
}

#[derive(Debug, Clone)]
pub struct CaptureResult {
    pub stdout: CapturedStream,
    pub stderr: CapturedStream,
}

pub(crate) type CaptureCompletion = watch::Receiver<Option<CapturedStream>>;

pub(crate) async fn completion(receiver: &mut CaptureCompletion) -> CapturedStream {
    loop {
        if let Some(result) = receiver.borrow().clone() {
            return result;
        }
        if receiver.changed().await.is_err() {
            return CapturedStream {
                state: CaptureState::Incomplete,
                confirmed_bytes: None,
                error: None,
            };
        }
    }
}

/// Publication follows the public reader's EOF, not the pump receiving trailers.
/// Abandoning buffered output must settle capture as incomplete immediately.
pub(crate) fn observe(
    reader: std::pin::Pin<Box<dyn tokio::io::AsyncRead + Send>>,
    outcome: impl Fn() -> CapturedStream + Send + 'static,
) -> (
    std::pin::Pin<Box<dyn tokio::io::AsyncRead + Send>>,
    CaptureCompletion,
) {
    let (completion, observed) = watch::channel(None);
    (
        Box::pin(CaptureReader {
            reader,
            outcome: Box::new(outcome),
            completion: Some(completion),
        }),
        observed,
    )
}

struct CaptureReader {
    reader: std::pin::Pin<Box<dyn tokio::io::AsyncRead + Send>>,
    outcome: Box<dyn Fn() -> CapturedStream + Send>,
    completion: Option<watch::Sender<Option<CapturedStream>>>,
}
impl Drop for CaptureReader {
    fn drop(&mut self) {
        if let Some(completion) = self.completion.take() {
            completion.send_replace(Some(CapturedStream {
                state: CaptureState::Incomplete,
                confirmed_bytes: None,
                error: None,
            }));
        }
    }
}
impl tokio::io::AsyncRead for CaptureReader {
    fn poll_read(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
        buffer: &mut tokio::io::ReadBuf<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        let before = buffer.filled().len();
        let capacity = buffer.remaining();
        let result = self.reader.as_mut().poll_read(cx, buffer);
        if matches!(result, std::task::Poll::Ready(Err(_)))
            || (matches!(result, std::task::Poll::Ready(Ok(())))
                && capacity != 0
                && before == buffer.filled().len())
        {
            let outcome = (self.outcome)();
            if let Some(completion) = self.completion.take() {
                completion.send_replace(Some(outcome));
            }
        }
        result
    }
}

/// Two files opened by the host under its own publication policy.
pub struct CaptureFiles {
    pub stdout: tokio::fs::File,
    pub stderr: tokio::fs::File,
}

pub type PipeReader = Pin<Box<dyn AsyncRead + Send>>;

/// Reuses the local capture pump for streams whose physical owner may run elsewhere.
/// The caller consumes both readers and uses `cancel` to request orderly process termination.
pub fn capture_to_files(
    files: CaptureFiles,
    stdout: PipeReader,
    stderr: PipeReader,
    limit: u64,
    cancel: CancellationToken,
) -> (
    PipeReader,
    PipeReader,
    impl std::future::Future<Output = CaptureResult> + Send + use<>,
) {
    let budget = Arc::new(AtomicU64::new(limit));
    let tasks = TaskTracker::new();
    let closing = CancellationToken::new();
    let fault = CancellationToken::new();
    let (stdout, mut out) = capture_pipe(
        stdout,
        files.stdout,
        budget.clone(),
        cancel.clone(),
        &tasks,
        closing.clone(),
        fault.clone(),
    );
    let (stderr, mut err) =
        capture_pipe(stderr, files.stderr, budget, cancel, &tasks, closing, fault);
    let finish = async move {
        let (stdout, stderr) = tokio::join!(completion(&mut out), completion(&mut err));
        CaptureResult { stdout, stderr }
    };
    (stdout, stderr, finish)
}

struct StopReader {
    reader: PipeReader,
    _stop: DropGuard,
}

impl AsyncRead for StopReader {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        output: &mut ReadBuf<'_>,
    ) -> Poll<std::io::Result<()>> {
        self.reader.as_mut().poll_read(cx, output)
    }
}

pub(crate) fn capture_pipe(
    mut input: PipeReader,
    mut file: tokio::fs::File,
    budget: Arc<AtomicU64>,
    cancellation: CancellationToken,
    tasks: &tokio_util::task::TaskTracker,
    closing: CancellationToken,
    capture_fault: CancellationToken,
) -> (PipeReader, CaptureCompletion) {
    let (writer, reader) = tokio::io::duplex(64 * 1024);
    let (done, completion) = watch::channel(None);
    let cancelled = CancellationToken::new();
    let stop = cancelled.clone();
    tasks.spawn(async move {
        let mut writer = writer;
        let mut count = 0;
        let mut state = CaptureState::Complete;
        let result: std::io::Result<()> = async {
            let mut bytes = vec![0; 64 * 1024];
            loop {
                let length = tokio::select! {
                    biased;
                    _ = stop.cancelled() => { state = CaptureState::Incomplete; break; }
                    _ = closing.cancelled() => { state = CaptureState::Incomplete; break; }
                    _ = capture_fault.cancelled() => { state = CaptureState::Incomplete; break; }
                    result = input.read(&mut bytes) => result?,
                };
                if length == 0 {
                    break;
                }
                let mut available = budget.load(Ordering::Relaxed);
                let accepted = loop {
                    let accepted = available.min(length as u64);
                    match budget.compare_exchange_weak(
                        available,
                        available - accepted,
                        Ordering::Relaxed,
                        Ordering::Relaxed,
                    ) {
                        Ok(_) => break accepted as usize,
                        Err(current) => available = current,
                    }
                };
                file.write_all(&bytes[..accepted]).await?;
                count += accepted as u64;
                if accepted < length {
                    state = CaptureState::LimitExceeded;
                    cancellation.cancel();
                }
                tokio::select! {
                    _ = stop.cancelled() => { state = CaptureState::Incomplete; break; }
                    _ = closing.cancelled() => { state = CaptureState::Incomplete; break; }
                    result = writer.write_all(&bytes[..accepted]) => result?,
                }
                if accepted < length {
                    capture_fault.cancel();
                    break;
                }
            }
            file.flush().await
        }
        .await;
        let error = result.err().map(Arc::new);
        if error.is_some() {
            state = CaptureState::IoFailed;
            cancellation.cancel();
            capture_fault.cancel();
        }
        done.send_replace(Some(CapturedStream {
            state,
            confirmed_bytes: if error.is_some() { None } else { Some(count) },
            error,
        }));
    });
    let (reader, observed) = crate::capture::observe(Box::pin(reader), move || {
        completion.borrow().clone().unwrap_or(CapturedStream {
            state: CaptureState::Incomplete,
            confirmed_bytes: None,
            error: None,
        })
    });
    (
        Box::pin(StopReader {
            reader,
            _stop: cancelled.drop_guard(),
        }),
        observed,
    )
}
