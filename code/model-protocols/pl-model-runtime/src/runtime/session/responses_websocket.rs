use codex_socket::WebSocketStream;
use codex_socket::tungstenite::Message;
use futures::{SinkExt, StreamExt};
use pl_protocol::PureError;
use responses_frames::protocol::frame::{Fragment, Frame, coding::Data};
use std::sync::Arc;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::sync::{OwnedSemaphorePermit, Semaphore, mpsc, oneshot};

use crate::runtime::invocation::AttemptSubmission;
use crate::runtime::responses_websocket::error::{connection_error, protocol_error, socket_error};

const MAX_QUEUED_BYTES: u32 = 64 * 1024 * 1024;
const FRAGMENT_SIZE: usize = 1024 * 1024;

enum WebSocketCommand {
    Send {
        message: Message,
        cancellation: tokio_util::sync::CancellationToken,
        admission: Option<super::super::ModelRequestAdmission>,
        submission: Arc<AttemptSubmission>,
        result: oneshot::Sender<std::result::Result<(), PureError>>,
    },
}

struct QueuedMessage {
    message: Message,
    observed_at: pl_model_wire::provider_error::ErrorObservedAt,
    _bytes: OwnedSemaphorePermit,
}

/// 持续驱动物理 WebSocket 的连接句柄。
///
/// 收包循环独立于模型事件消费者，因此 agent 执行工具或等待下一轮输入时仍会及时
/// 回复 ping。有响应积压时以原帧数和字节预算向套接字施加背压，不把消费者暂慢
/// 当作断线。该类型只管理物理连接，不持有 continuation 或 provider 配置。
pub(crate) struct ResponsesWebSocketConnection {
    connected_at: tokio::time::Instant,
    pub(crate) max_message_bytes: Option<usize>,
    pub(crate) reasoning_included: bool,
    command_tx: mpsc::Sender<WebSocketCommand>,
    message_rx: mpsc::Receiver<QueuedMessage>,
    terminal_rx: Option<oneshot::Receiver<PureError>>,
    pump_task: Option<tokio::task::JoinHandle<()>>,
}

impl ResponsesWebSocketConnection {
    pub(crate) fn new<S>(socket: WebSocketStream<S>) -> Self
    where
        S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
    {
        let (command_tx, mut command_rx) = mpsc::channel(8);
        let (message_tx, message_rx) = mpsc::channel(32);
        let (terminal_tx, terminal_rx) = oneshot::channel();
        // Bound bytes as well as frame count; otherwise 32 large JSON frames could
        // retain gigabytes while the consumer is stalled. Ping/Pong never enter this queue.
        let queued_bytes = Arc::new(Semaphore::new(MAX_QUEUED_BYTES as usize));
        let pump_task = tokio::spawn(async move {
            let (mut writer, mut reader) = socket.split();
            let terminal = loop {
                tokio::select! {
                    command = command_rx.recv() => {
                        let Some(command) = command else {
                            break connection_error("connection owner closed");
                        };
                        match command {
                            WebSocketCommand::Send { message, cancellation, admission, submission, result } => {
                                if cancellation.is_cancelled() || result.is_closed() {
                                    let _ = result.send(Err(connection_error("WebSocket request cancelled before send")));
                                    continue;
                                }
                                if let Some(admit) = admission && let Err(error) = admit() {
                                    let _ = result.send(Err(error));
                                    continue;
                                }
                                if cancellation.is_cancelled() || result.is_closed() {
                                    let _ = result.send(Err(connection_error("WebSocket request cancelled before send")));
                                    continue;
                                }
                                if let Err(error) = submission.submitting() {
                                    let _ = result.send(Err(error));
                                    continue;
                                }
                                let send_result = send_message(&mut writer, &mut reader, message, &message_tx, &queued_bytes).await;
                                match send_result {
                                    Ok(()) => { let _ = result.send(Ok(())); }
                                    Err(error) => {
                                        let _ = result.send(Err(error));
                                        break connection_error("request send failed");
                                    }
                                }
                            }
                        }
                    }
                    message = reader.next() => {
                        match message {
                            Some(Ok(Message::Ping(payload))) => {
                                if let Err(error) = writer.send(Message::Pong(payload)).await {
                                    break socket_error(error);
                                }
                            }
                            Some(Ok(Message::Pong(_))) => {}
                            Some(Ok(message)) => {
                                let observed_at = pl_model_wire::provider_error::ErrorObservedAt::now();
                                let is_close = matches!(message, Message::Close(_));
                                let bytes = u32::try_from(message.len().saturating_add(64))
                                    .ok().filter(|bytes| *bytes <= MAX_QUEUED_BYTES);
                                let Some(bytes) = bytes else {
                                    break protocol_error("single response event exceeds the 64 MiB queue byte limit");
                                };
                                // next() can repeatedly return buffered frames without yielding.
                                // Wait for the original consumer instead of mistaking a full queue
                                // for a transport failure. Only this one pending frame is retained;
                                // close/retire still abort and join this owned pump while it waits.
                                let permit = match Arc::clone(&queued_bytes).acquire_many_owned(bytes).await {
                                    Ok(permit) => permit,
                                    Err(_) => break connection_error("connection owner closed"),
                                };
                                if message_tx.send(QueuedMessage { message, observed_at, _bytes: permit }).await.is_err() {
                                    break connection_error("connection owner closed");
                                }
                                if is_close {
                                    break connection_error("server closed the connection");
                                }
                            }
                            Some(Err(error)) => {
                                break socket_error(error);
                            }
                            None => break connection_error("connection ended without a terminal response"),
                        }
                    }
                }
            };
            let _ = terminal_tx.send(terminal);
        });
        Self {
            connected_at: tokio::time::Instant::now(),
            max_message_bytes: None,
            reasoning_included: false,
            command_tx,
            message_rx,
            terminal_rx: Some(terminal_rx),
            pump_task: Some(pump_task),
        }
    }

    pub(crate) fn with_headers(mut self, headers: &reqwest::header::HeaderMap) -> Self {
        self.max_message_bytes = headers
            .get("x-codex-websocket-max-message-bytes")
            .and_then(|s| s.to_str().ok())
            .and_then(|s| s.parse().ok());
        self.reasoning_included = headers.contains_key("x-reasoning-included");
        self
    }

    pub(crate) async fn close(&mut self) -> Result<(), PureError> {
        let Some(task) = self.pump_task.as_mut() else {
            return Ok(());
        };
        task.abort();
        let outcome = task.await;
        self.pump_task = None;
        match outcome {
            Ok(()) => Ok(()),
            Err(error) if error.is_cancelled() => Ok(()),
            Err(error) => Err(connection_error(format!(
                "Responses WebSocket pump failed while closing: {error}"
            ))),
        }
    }

    /// Only check between requests: never interrupt an active response.
    pub(in crate::runtime) fn can_reuse(&self) -> bool {
        self.connected_at.elapsed() < std::time::Duration::from_secs(3600)
            && !self.command_tx.is_closed()
            && self
                .pump_task
                .as_ref()
                .is_some_and(|task| !task.is_finished())
    }

    pub(crate) fn retire(&self) {
        if let Some(task) = &self.pump_task {
            task.abort();
        }
    }

    pub(in crate::runtime) async fn send(
        &self,
        message: Message,
        cancellation: tokio_util::sync::CancellationToken,
        admission: Option<super::super::ModelRequestAdmission>,
        submission: Arc<AttemptSubmission>,
    ) -> std::result::Result<(), PureError> {
        let (result_tx, result_rx) = oneshot::channel();
        self.command_tx
            .send(WebSocketCommand::Send {
                message,
                cancellation,
                admission,
                submission,
                result: result_tx,
            })
            .await
            .map_err(|_| connection_error("Responses WebSocket connection is closed"))?;
        result_rx
            .await
            .unwrap_or_else(|_| Err(connection_error("Responses WebSocket connection is closed")))
    }

    pub(crate) async fn next(
        &mut self,
    ) -> Option<
        std::result::Result<(Message, pl_model_wire::provider_error::ErrorObservedAt), PureError>,
    > {
        if let Some(message) = self.message_rx.recv().await {
            return Some(Ok((message.message, message.observed_at)));
        }
        let terminal = self.terminal_rx.as_mut()?;
        let error = terminal
            .await
            .unwrap_or_else(|_| connection_error("connection pump stopped"));
        self.terminal_rx = None;
        Some(Err(error))
    }
}

/// Bound the read-ahead while the consumer is waiting for the send receipt.
/// Polling the reader also drives automatic control replies during a large upload.
async fn send_message(
    writer: &mut (impl futures::Sink<Message, Error = responses_frames::Error> + Unpin),
    reader: &mut (impl futures::Stream<Item = Result<Message, responses_frames::Error>> + Unpin),
    message: Message,
    queue: &mpsc::Sender<QueuedMessage>,
    bytes: &Arc<Semaphore>,
) -> Result<(), PureError> {
    let mut ahead = 0;
    let upload = async {
        for frame in request_frames(message) {
            writer.send(frame).await.map_err(socket_error)?;
        }
        Ok(())
    };
    tokio::pin!(upload);
    loop {
        tokio::select! {
            result = &mut upload => return result,
            next = reader.next(), if ahead < FRAGMENT_SIZE && queue.capacity() > 0 => {
                let message = next.ok_or_else(|| connection_error("socket closed during upload"))?.map_err(socket_error)?;
                if matches!(message, Message::Ping(_) | Message::Pong(_)) { continue; }
                let size = message.len().saturating_add(64);
                let permit = bytes.clone().try_acquire_many_owned(u32::try_from(size).unwrap_or(u32::MAX))
                    .map_err(|_|protocol_error("upload read-ahead exceeded receive capacity"))?;
                let closed = matches!(message, Message::Close(_));
                queue.try_send(QueuedMessage {
                    message,
                    _bytes: permit,
                    observed_at: pl_model_wire::provider_error::ErrorObservedAt::now(),
                }).map_err(|_| connection_error("connection owner closed"))?;
                if closed { return Ok(()); }
                ahead += size;
            }
        }
    }
}

fn request_frames(message: Message) -> impl Iterator<Item = Message> {
    let (single, mut payload) = match message {
        Message::Text(text) if text.len() > FRAGMENT_SIZE => (None, bytes::Bytes::from(text)),
        other => (Some(other), bytes::Bytes::new()),
    };
    let mut opcode = Data::Text;
    single.into_iter().chain(std::iter::from_fn(move || {
        if payload.is_empty() {
            return None;
        }
        let part = payload.split_to(payload.len().min(FRAGMENT_SIZE));
        let end = if payload.is_empty() {
            Fragment::Final
        } else {
            Fragment::More
        };
        let frame = Frame::message_fragment(part, opcode, end);
        opcode = Data::Continue;
        Some(Message::Frame(frame))
    }))
}

impl Drop for ResponsesWebSocketConnection {
    fn drop(&mut self) {
        if let Some(task) = &self.pump_task {
            task.abort();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[tokio::test]
    async fn negotiated_deflate_reassembles_large_text_across_utf8_fragment_boundaries() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let mut config = responses_frames::protocol::WebSocketConfig::default();
        config.extensions.permessage_deflate = Some(Default::default());
        let server = tokio::spawn(async move {
            let (socket, _) = listener.accept().await.unwrap();
            let mut peer = codex_socket::accept_async_with_config(socket, Some(config))
                .await
                .unwrap();
            let large = peer.next().await.unwrap().unwrap();
            let small = peer.next().await.unwrap().unwrap();
            (large, small)
        });
        let (socket, handshake) =
            codex_socket::connect_async_with_config(format!("ws://{address}"), Some(config), false)
                .await
                .unwrap();
        assert!(
            handshake.headers()["sec-websocket-extensions"]
                .to_str()
                .unwrap()
                .contains("permessage-deflate")
        );
        let connection = ResponsesWebSocketConnection::new(socket);
        let large = Message::Text("测".repeat(FRAGMENT_SIZE).into());
        let small = Message::Text("next".into());
        tokio::time::timeout(Duration::from_secs(10), async {
            for message in [large.clone(), small.clone()] {
                connection
                    .send(
                        message,
                        Default::default(),
                        None,
                        crate::runtime::invocation::AttemptDispatch::new(None, 0, None, false)
                            .submission,
                    )
                    .await
                    .unwrap();
            }
            let (first, second) = server.await.unwrap();
            assert!(first == large);
            assert_eq!(second, small);
        })
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn closing_a_backpressured_pump_joins_it_and_releases_the_peer() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let (sent_tx, sent_rx) = oneshot::channel();
        let server = tokio::spawn(async move {
            let (socket, _) = listener.accept().await.unwrap();
            let mut socket = codex_socket::accept_async(socket).await.unwrap();
            for index in 0..96 {
                socket
                    .feed(Message::Text(format!("frame-{index}").into()))
                    .await
                    .unwrap();
            }
            socket.flush().await.unwrap();
            sent_tx.send(()).unwrap();
            // This peer must really observe the socket release, not only a local abort flag.
            assert!(!matches!(socket.next().await, Some(Ok(Message::Text(_)))));
        });
        let (socket, _) = codex_socket::connect_async(format!("ws://{address}"))
            .await
            .unwrap();
        let mut connection = ResponsesWebSocketConnection::new(socket);
        tokio::time::timeout(Duration::from_secs(10), async {
            sent_rx.await.unwrap();
            while connection.message_rx.len() != 32 {
                tokio::task::yield_now().await;
            }
            assert!(
                connection.can_reuse(),
                "full queue must keep its original owner"
            );
            connection.close().await.unwrap();
            assert!(connection.pump_task.is_none());
            assert!(connection.command_tx.is_closed());
            server.await.unwrap();
        })
        .await
        .expect("closing a full queue must interrupt capacity waiting and join");
    }

    #[tokio::test]
    async fn buffered_frames_do_not_disconnect_an_already_waiting_consumer() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let (release_tx, release_rx) = oneshot::channel();
        let server = tokio::spawn(async move {
            let (socket, _) = listener.accept().await.unwrap();
            let mut socket = codex_socket::accept_async(socket).await.unwrap();
            release_rx.await.unwrap();
            // A proxy/network read can deliver many small frames together. Feed then flush
            // exercises that normal wire condition without delaying the real consumer.
            for index in 0..96 {
                socket
                    .feed(Message::Text(format!("frame-{index}").into()))
                    .await
                    .unwrap();
            }
            socket.flush().await.unwrap();
            let _ = socket.next().await;
        });
        let (socket, _) = codex_socket::connect_async(format!("ws://{address}"))
            .await
            .unwrap();
        let mut connection = ResponsesWebSocketConnection::new(socket);
        let (waiting_tx, waiting_rx) = oneshot::channel();
        let consumer = tokio::spawn(async move {
            waiting_tx.send(()).unwrap();
            let mut frames = Vec::new();
            let mut error = None;
            for _ in 0..96 {
                match connection.next().await {
                    Some(Ok((Message::Text(text), _))) => frames.push(text.to_string()),
                    other => {
                        error = Some(format!("{other:?}"));
                        break;
                    }
                }
            }
            connection.close().await.unwrap();
            (frames, error)
        });
        // The consumer has polled next() on the empty queue before the peer is released.
        waiting_rx.await.unwrap();
        release_tx.send(()).unwrap();
        let (frames, error) = tokio::time::timeout(Duration::from_secs(10), consumer)
            .await
            .unwrap()
            .unwrap();
        tokio::time::timeout(Duration::from_secs(10), server)
            .await
            .unwrap()
            .unwrap();
        assert!(
            error.is_none(),
            "waiting consumer lost the stream after {} frames: {error:?}",
            frames.len()
        );
        pretty_assertions::assert_eq!(
            frames,
            (0..96).map(|i| format!("frame-{i}")).collect::<Vec<_>>()
        );
    }
}
