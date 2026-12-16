use std::io::{BufReader, Write};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use lsp_server::Message;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::runtime::Handle;
use tokio::sync::mpsc;
use tokio_util::io::SyncIoBridge;

use crate::runtime::{LspResult, LspRuntimeError};

const MESSAGE_CHANNEL_CAPACITY: usize = 256;
/// Bounds how long close waits for the reader and writer threads. A language server
/// that leaked its stdio to a grandchild can keep those threads alive indefinitely;
/// close must report that instead of blocking reclamation forever.
const CLOSE_TIMEOUT: Duration = Duration::from_secs(2);
const CLOSE_POLL_INTERVAL: Duration = Duration::from_millis(5);

/// A transport thread that was still running when the bounded close expired.
#[derive(Debug, thiserror::Error)]
#[error("LSP transport {thread} thread did not exit within the close timeout")]
pub(crate) struct TransportThreadTimeout {
    pub(crate) thread: &'static str,
}

pub(super) enum OutboundMessage {
    Message(Message),
    Close,
}

#[derive(Clone)]
pub(crate) struct TransportSender {
    pub(super) outbound: mpsc::Sender<OutboundMessage>,
}

pub(crate) struct LspTransport {
    outbound: Option<mpsc::Sender<OutboundMessage>>,
    reader: Option<JoinHandle<()>>,
    writer: Option<JoinHandle<()>>,
}

impl LspTransport {
    pub(crate) fn spawn<W, R>(
        stdin: W,
        stdout: R,
    ) -> LspResult<(Self, mpsc::Receiver<LspResult<Message>>)>
    where
        W: AsyncWrite + Unpin + Send + 'static,
        R: AsyncRead + Unpin + Send + 'static,
    {
        Self::spawn_io(stdin, stdout, Handle::current())
    }

    fn spawn_io<W, R>(
        stdin: W,
        stdout: R,
        runtime: Handle,
    ) -> LspResult<(Self, mpsc::Receiver<LspResult<Message>>)>
    where
        W: AsyncWrite + Unpin + Send + 'static,
        R: AsyncRead + Unpin + Send + 'static,
    {
        let (outbound, mut outbound_rx) =
            mpsc::channel::<OutboundMessage>(MESSAGE_CHANNEL_CAPACITY);
        let (inbound_tx, inbound) = mpsc::channel(MESSAGE_CHANNEL_CAPACITY);
        let writer_inbound = inbound_tx.clone();
        let writer_runtime = runtime.clone();
        let writer = thread::Builder::new()
            .name("pl-lsp-writer".to_string())
            .spawn(move || {
                let mut writer = SyncIoBridge::new_with_handle(stdin, writer_runtime);
                while let Some(outbound) = outbound_rx.blocking_recv() {
                    match outbound {
                        OutboundMessage::Message(message) => {
                            if let Err(error) =
                                message.write(&mut writer).and_then(|()| writer.flush())
                            {
                                // Reject new sends before reporting the actual transport fault,
                                // so a dispatcher writing a response cannot block this event.
                                outbound_rx.close();
                                let _ =
                                    writer_inbound.blocking_send(Err(LspRuntimeError::Io(error)));
                                break;
                            }
                        }
                        OutboundMessage::Close => break,
                    }
                }
            })
            .map_err(|error| {
                LspRuntimeError::Unavailable(format!("failed to start LSP writer thread: {error}"))
            })?;
        let reader = thread::Builder::new()
            .name("pl-lsp-reader".to_string())
            .spawn(move || {
                let mut reader = BufReader::new(SyncIoBridge::new_with_handle(stdout, runtime));
                loop {
                    let message = match Message::read(&mut reader) {
                        Ok(Some(message)) => Ok(message),
                        // The writer also owns an inbound sender to report write faults,
                        // so EOF must be explicit rather than relying on channel closure.
                        Ok(None) => Err(LspRuntimeError::Unavailable("LSP stdout closed".into())),
                        Err(error) => Err(LspRuntimeError::Io(error)),
                    };
                    let terminal = message.is_err();
                    if inbound_tx.blocking_send(message).is_err() || terminal {
                        break;
                    }
                }
            });
        let reader = match reader {
            Ok(reader) => reader,
            Err(error) => {
                drop(outbound);
                let _ = writer.join();
                return Err(LspRuntimeError::Unavailable(format!(
                    "failed to start LSP reader thread: {error}"
                )));
            }
        };
        Ok((
            Self {
                outbound: Some(outbound),
                reader: Some(reader),
                writer: Some(writer),
            },
            inbound,
        ))
    }

    pub(crate) fn sender(&self) -> LspResult<TransportSender> {
        self.outbound
            .clone()
            .map(|outbound| TransportSender { outbound })
            .ok_or_else(|| LspRuntimeError::Unavailable("LSP transport is closed".to_string()))
    }

    pub(crate) fn close(&mut self) -> Vec<TransportThreadTimeout> {
        self.close_within(CLOSE_TIMEOUT)
    }

    /// Closes the transport within `timeout`. Threads that did not exit in time stay
    /// owned by this transport so a later close can retry, and are reported instead of
    /// being treated as exited.
    pub(crate) fn close_within(&mut self, timeout: Duration) -> Vec<TransportThreadTimeout> {
        if let Some(outbound) = self.outbound.take() {
            // Never block reclamation on a stalled writer: a full queue means the
            // writer thread is stuck, and the bounded joins below report that.
            let _ = outbound.try_send(OutboundMessage::Close);
        }
        let deadline = Instant::now() + timeout;
        let mut unconfirmed = Vec::new();
        for (thread, slot) in [("writer", &mut self.writer), ("reader", &mut self.reader)] {
            if !join_until(slot, deadline) {
                unconfirmed.push(TransportThreadTimeout { thread });
            }
        }
        unconfirmed
    }
}

fn join_until(slot: &mut Option<JoinHandle<()>>, deadline: Instant) -> bool {
    loop {
        let Some(handle) = slot.as_ref() else {
            return true;
        };
        if handle.is_finished() {
            let handle = slot.take().expect("checked above");
            let _ = handle.join();
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        thread::sleep(CLOSE_POLL_INTERVAL);
    }
}

impl TransportSender {
    pub(crate) async fn send(&self, message: Message) -> LspResult<()> {
        self.outbound
            .send(OutboundMessage::Message(message))
            .await
            .map_err(|_| LspRuntimeError::Unavailable("LSP writer channel closed".to_string()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn close_reports_a_thread_that_did_not_exit_and_keeps_its_owner() {
        let (stdin, _server_stdin) = tokio::io::duplex(64);
        let (server_stdout, stdout) = tokio::io::duplex(64);
        let (mut transport, _inbound) =
            LspTransport::spawn_io(stdin, stdout, Handle::current()).expect("transport starts");

        let unconfirmed = transport.close_within(Duration::from_millis(50));
        assert_eq!(unconfirmed.len(), 1, "the blocked reader must be reported");
        assert_eq!(unconfirmed[0].thread, "reader");
        assert!(
            transport.reader.is_some(),
            "a timed-out thread is not an exited thread and keeps its owner"
        );
        assert!(transport.writer.is_none(), "the writer exited on close");

        drop(server_stdout);
        assert!(
            transport.close_within(Duration::from_secs(5)).is_empty(),
            "a later close confirms the thread that finally exited"
        );
    }

    #[tokio::test]
    async fn close_confirms_threads_that_exit() {
        let (stdin, server_stdin) = tokio::io::duplex(64);
        let (server_stdout, stdout) = tokio::io::duplex(64);
        let (mut transport, _inbound) =
            LspTransport::spawn_io(stdin, stdout, Handle::current()).expect("transport starts");
        drop(server_stdin);
        drop(server_stdout);
        assert!(transport.close_within(Duration::from_secs(5)).is_empty());
    }
}
