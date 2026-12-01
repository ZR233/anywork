//! A provider-owned call receipt and the lifetime of auxiliary model work.
use super::*;
use crate::model::{ApiCallEvent, ModelMemberError};

/// Accepts a terminal API call receipt without waiting on storage or a consumer.
pub trait ApiCallEventSink: std::fmt::Debug + Send + Sync {
    fn publish(&self, event: ApiCallEvent);
}

pub(super) type CallEvents = Arc<std::sync::OnceLock<Arc<dyn ApiCallEventSink>>>;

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

    pub fn publish(&self, generation: u32, payload: OpaquePayload) {
        if let Some(events) = self.events.get() {
            events.publish(ApiCallEvent {
                turn_id: self.turn_id.clone(),
                attempt_id: self.attempt_id.clone(),
                generation,
                payload,
            });
        }
    }
}

impl Owner {
    pub(super) fn model_call_port(
        &self,
        turn_id: Option<String>,
        attempt_id: String,
    ) -> ModelCallPort {
        ModelCallPort {
            thread_id: self.id.clone(),
            turn_id,
            attempt_id,
            events: self.call_events.clone(),
            stop: None,
            _lifetime: None,
        }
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
            self.check_execution_hold(None)
                .map_err(|error| ModelMemberError::Rejected(Arc::new(error)))?;
            if turn_id
                .as_ref()
                .is_some_and(|id| !self.state.turns.iter().any(|turn| &turn.turn_id == id))
            {
                return Err(ModelMemberError::InvalidIdentity);
            }
            turn_id
        };
        let attempt = format!("auxiliary:{}", uuid::Uuid::new_v4());
        let mut port = self.model_call_port(turn_id, attempt.clone());
        let stop = CancellationToken::new();
        self.auxiliary_model_calls
            .insert(attempt.clone(), stop.clone());
        let retired = CancellationToken::new();
        let wait = retired.clone();
        self.maintenance.push(Box::pin(async move {
            wait.cancelled().await;
            execution::MaintenanceCompletion::RetireAuxiliaryModel(attempt)
        }));
        port.stop = Some(stop);
        port._lifetime = Some(Arc::new(CallLifetime(retired)));
        Ok(port)
    }

    pub(super) fn cancel_auxiliary_model_calls(&self) {
        for stop in self.auxiliary_model_calls.values() {
            stop.cancel();
        }
    }
}
