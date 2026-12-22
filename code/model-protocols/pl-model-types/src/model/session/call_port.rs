//! Call-scoped settlement and cancellation capabilities supplied by the execution owner.
use std::sync::Arc;

use super::{ApiCallEvent, CancellationToken};
use crate::context::OpaquePayload;

/// Ticket returned synchronously when a receipt is admitted by an execution owner's sink.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ReceiptTicket(pub u64);

/// Explicit synchronous rejection when a receipt sink cannot admit a terminal API call receipt.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum ReceiptAdmissionError {
    #[error("receipt admission queue is full")]
    QueueFull,
    #[error("receipt admission sink is closed")]
    Closed,
    #[error("receipt rejected: {reason}")]
    Rejected { reason: &'static str },
}

/// Accepts a terminal API call receipt without waiting on storage or a consumer.
pub trait ApiCallEventSink: std::fmt::Debug + Send + Sync {
    fn try_admit_receipt(
        &self,
        receipt: ApiCallEvent,
    ) -> Result<ReceiptTicket, ReceiptAdmissionError>;
}

type CallEvents = Arc<std::sync::OnceLock<Arc<dyn ApiCallEventSink>>>;

#[derive(Debug, Clone)]
pub struct ModelCallPort {
    thread_id: String,
    turn_id: Option<String>,
    attempt_id: String,
    events: CallEvents,
    stop: Option<CancellationToken>,
    _lifetime: Option<Arc<CallLifetime>>,
}

#[derive(Debug)]
struct CallLifetime(CancellationToken);

impl Drop for CallLifetime {
    fn drop(&mut self) {
        self.0.cancel();
    }
}

impl ModelCallPort {
    /// Freezes call identity and the owner's settlement endpoint before dispatch.
    pub fn new(
        thread_id: String,
        turn_id: Option<String>,
        attempt_id: String,
        events: CallEvents,
    ) -> Self {
        Self {
            thread_id,
            turn_id,
            attempt_id,
            events,
            stop: None,
            _lifetime: None,
        }
    }

    /// The owner cancels `stop` on close. Dropping the last port signals `retired` to the owner.
    pub fn with_cancellation(
        mut self,
        stop: CancellationToken,
        retired: CancellationToken,
    ) -> Self {
        self.stop = Some(stop);
        self._lifetime = Some(Arc::new(CallLifetime(retired)));
        self
    }

    pub fn thread_id(&self) -> &str {
        &self.thread_id
    }

    pub fn turn_id(&self) -> Option<&str> {
        self.turn_id.as_deref()
    }

    pub fn attempt_id(&self) -> &str {
        &self.attempt_id
    }

    pub fn cancellation(&self) -> Option<&CancellationToken> {
        self.stop.as_ref()
    }

    pub fn publish(
        &self,
        generation: u32,
        payload: OpaquePayload,
    ) -> Result<Option<ReceiptTicket>, ReceiptAdmissionError> {
        let Some(events) = self.events.get() else {
            return Ok(None);
        };
        events
            .try_admit_receipt(ApiCallEvent {
                turn_id: self.turn_id.clone(),
                attempt_id: self.attempt_id.clone(),
                generation,
                payload,
            })
            .map(Some)
    }
}
