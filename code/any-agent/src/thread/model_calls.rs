//! A provider-owned call receipt and the lifetime of auxiliary model work.
use std::collections::{BTreeMap, btree_map::Entry};

use super::*;
use crate::model::{ApiCallEvent, ModelMemberError};

pub use crate::model::{ApiCallEventSink, ModelCallPort};

pub(super) type CallEvents = Arc<std::sync::OnceLock<Arc<dyn ApiCallEventSink>>>;

#[derive(Debug, Default)]
pub(super) struct AuxiliarySettlements {
    pending: std::sync::Mutex<Vec<ApiCallEvent>>,
    pub(super) ready: tokio::sync::Notify,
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
}

#[derive(Debug)]
struct AuxiliaryCallSink {
    pending: Arc<AuxiliarySettlements>,
    host_sink: CallEvents,
    published: std::sync::Mutex<BTreeMap<u32, OpaquePayload>>,
}

impl ApiCallEventSink for AuxiliaryCallSink {
    fn publish(&self, event: ApiCallEvent) {
        // The port stamps the outer identity. Validate the frozen body before claiming a generation.
        if let Err(error) = pl_model::runtime::model_sub_attempt_receipt(&event) {
            tracing::warn!(
                attempt_id = %event.attempt_id,
                generation = event.generation,
                %error,
                "rejected auxiliary settlement"
            );
            return;
        }
        let previous = {
            let mut published = self
                .published
                .lock()
                .expect("auxiliary call generations are not poisoned");
            match published.entry(event.generation) {
                Entry::Occupied(entry) => Some(entry.get().clone()),
                Entry::Vacant(entry) => {
                    entry.insert(event.payload.clone());
                    None
                }
            }
        };
        if let Some(previous) = previous {
            if previous != event.payload {
                tracing::warn!(
                    attempt_id = %event.attempt_id,
                    generation = event.generation,
                    "conflicting auxiliary settlement for a published generation"
                );
            }
            return;
        }
        if let Some(host) = self.host_sink.get() {
            host.publish(event.clone());
        }
        self.pending
            .pending
            .lock()
            .expect("auxiliary settlements are not poisoned")
            .push(event);
        self.pending.ready.notify_one();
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
        self.maintenance.push(Box::pin(async move {
            wait.cancelled().await;
            execution::MaintenanceCompletion::RetireAuxiliaryModel(attempt)
        }));
        Ok(port.with_cancellation(stop, retired))
    }

    pub(super) fn cancel_auxiliary_model_calls(&self) {
        for stop in self.auxiliary_model_calls.values() {
            stop.cancel();
        }
    }
}
