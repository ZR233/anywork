//! A provider-owned call receipt and the lifetime of auxiliary model work.
use std::collections::{BTreeMap, btree_map::Entry};
use std::sync::atomic::{AtomicU64, Ordering};

use super::*;
use crate::model::{ApiCallEvent, ModelMemberError, ReceiptAdmissionError, ReceiptTicket};

pub use crate::model::{ApiCallEventSink, ModelCallPort};

pub(super) type CallEvents = Arc<std::sync::OnceLock<Arc<dyn ApiCallEventSink>>>;

#[derive(Debug, Default)]
pub(super) struct AuxiliarySettlements {
    pending: std::sync::Mutex<Vec<ApiCallEvent>>,
    pub(super) ready: tokio::sync::Notify,
    next_ticket: AtomicU64,
    rejected_receipts: AtomicU64,
}

impl AuxiliarySettlements {
    pub(super) fn take(&self) -> Arc<[ApiCallEvent]> {
        std::mem::take(
            &mut *self
                .pending
                .lock()
                .expect("auxiliary settlements are not poisoned"),
        )
        .into()
    }

    pub(super) fn next_local_ticket(&self) -> ReceiptTicket {
        ReceiptTicket(self.next_ticket.fetch_add(1, Ordering::Relaxed) + 1)
    }

    pub(super) fn record_rejection(&self) -> u64 {
        self.rejected_receipts.fetch_add(1, Ordering::Relaxed) + 1
    }

    #[cfg(test)]
    pub(super) fn rejected_count(&self) -> u64 {
        self.rejected_receipts.load(Ordering::Relaxed)
    }
}

#[derive(Debug)]
struct AuxiliaryCallSink {
    pending: Arc<AuxiliarySettlements>,
    host_sink: CallEvents,
    published: std::sync::Mutex<BTreeMap<u32, (OpaquePayload, ReceiptTicket)>>,
}

impl ApiCallEventSink for AuxiliaryCallSink {
    fn try_admit_receipt(
        &self,
        event: ApiCallEvent,
    ) -> Result<ReceiptTicket, ReceiptAdmissionError> {
        // The port stamps the outer identity. Validate the frozen body before claiming a generation.
        if let Err(error) = pl_model::runtime::model_sub_attempt_receipt(&event) {
            let rejected_count = self.pending.record_rejection();
            tracing::warn!(
                attempt_id = %event.attempt_id,
                generation = event.generation,
                rejected_count,
                %error,
                "rejected auxiliary settlement"
            );
            return Err(ReceiptAdmissionError::Rejected {
                reason: "invalid_auxiliary_receipt",
            });
        }
        let local_ticket = self.pending.next_local_ticket();
        let previous = {
            let mut published = self
                .published
                .lock()
                .expect("auxiliary call generations are not poisoned");
            match published.entry(event.generation) {
                Entry::Occupied(entry) => Some(entry.get().clone()),
                Entry::Vacant(entry) => {
                    entry.insert((event.payload.clone(), local_ticket));
                    None
                }
            }
        };
        if let Some((previous_payload, previous_ticket)) = previous {
            if previous_payload != event.payload {
                let rejected_count = self.pending.record_rejection();
                tracing::warn!(
                    attempt_id = %event.attempt_id,
                    generation = event.generation,
                    rejected_count,
                    "conflicting auxiliary settlement for a published generation"
                );
                return Err(ReceiptAdmissionError::Rejected {
                    reason: "conflicting_auxiliary_generation",
                });
            }
            return Ok(previous_ticket);
        }
        let result = if let Some(host) = self.host_sink.get() {
            match host.try_admit_receipt(event.clone()) {
                Ok(ticket) => Ok(ticket),
                Err(error) => {
                    let rejected_count = self.pending.record_rejection();
                    tracing::warn!(
                        attempt_id = %event.attempt_id,
                        generation = event.generation,
                        rejected_count,
                        ?error,
                        "host API call sink rejected auxiliary settlement receipt"
                    );
                    Err(error)
                }
            }
        } else {
            Ok(local_ticket)
        };
        // Reliable owner/history settlement proceeds even if the statistics sink rejected admission.
        self.pending
            .pending
            .lock()
            .expect("auxiliary settlements are not poisoned")
            .push(event);
        self.pending.ready.notify_one();
        result
    }
}

impl Owner {
    pub(super) fn model_call_port(
        &self,
        turn_id: Option<String>,
        attempt_id: String,
    ) -> ModelCallPort {
        ModelCallPort::new(
            self.id.clone(),
            turn_id,
            attempt_id,
            self.call_events.clone(),
        )
    }

    pub(super) fn auxiliary_call_port(
        &self,
        turn_id: Option<String>,
        attempt_id: String,
    ) -> ModelCallPort {
        let sink: Arc<dyn ApiCallEventSink> = Arc::new(AuxiliaryCallSink {
            pending: Arc::clone(&self.auxiliary_settlements),
            host_sink: Arc::clone(&self.call_events),
            published: Default::default(),
        });
        ModelCallPort::new(self.id.clone(), turn_id, attempt_id, Arc::new(sink.into()))
    }

    pub(super) fn open_auxiliary_model_call(
        &mut self,
        caller: Option<String>,
        turn_id: Option<String>,
    ) -> Result<ModelCallPort, ModelMemberError> {
        if self.state.lifecycle != ThreadLifecycle::Open || self.interrupt.is_closing() {
            return Err(ModelMemberError::Closed);
        }
        let turn_id = if let Some(caller) = caller {
            Some(
                self.state
                    .tasks
                    .get(&caller)
                    .filter(|task| {
                        task.status == task::TaskStatus::Running && !task.cancel_requested
                    })
                    .ok_or_else(|| {
                        ModelMemberError::Rejected(Arc::new(ThreadError::TaskAccessExpired))
                    })?
                    .turn_id
                    .clone(),
            )
        } else {
            if turn_id
                .as_ref()
                .is_some_and(|id| !self.state.turns.iter().any(|turn| &turn.turn_id == id))
            {
                return Err(ModelMemberError::InvalidIdentity);
            }
            turn_id
        };
        let attempt = format!("auxiliary:{}", uuid::Uuid::new_v4());
        let port = self.auxiliary_call_port(turn_id, attempt.clone());
        let stop = CancellationToken::new();
        self.auxiliary_model_calls
            .insert(attempt.clone(), stop.clone());
        let retired = CancellationToken::new();
        let wait = retired.clone();
        self.auxiliary_maintenance.push(Box::pin(async move {
            wait.cancelled().await;
            attempt
        }));
        Ok(port.with_cancellation(stop, retired))
    }

    pub(super) fn cancel_auxiliary_model_calls(&self) {
        for stop in self.auxiliary_model_calls.values() {
            stop.cancel();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Debug)]
    struct RejectingSink;

    impl ApiCallEventSink for RejectingSink {
        fn try_admit_receipt(
            &self,
            _event: ApiCallEvent,
        ) -> Result<ReceiptTicket, ReceiptAdmissionError> {
            Err(ReceiptAdmissionError::QueueFull)
        }
    }

    #[test]
    fn auxiliary_sink_records_invalid_receipt_rejection_without_panicking() {
        let pending = Arc::new(AuxiliarySettlements::default());
        let host_sink: CallEvents = Arc::new(std::sync::OnceLock::new());
        let _ = host_sink.set(Arc::new(RejectingSink));
        let sink = AuxiliaryCallSink {
            pending: Arc::clone(&pending),
            host_sink,
            published: Default::default(),
        };
        let invalid = ApiCallEvent {
            turn_id: None,
            attempt_id: "aux-1".into(),
            generation: 0,
            payload: OpaquePayload::text("not-a-receipt"),
        };
        assert_eq!(
            sink.try_admit_receipt(invalid),
            Err(ReceiptAdmissionError::Rejected {
                reason: "invalid_auxiliary_receipt"
            })
        );
        assert_eq!(pending.rejected_count(), 1);
        assert!(pending.take().is_empty());
    }
}
