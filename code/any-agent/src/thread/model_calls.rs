//! A provider-owned call receipt and the lifetime of auxiliary model work.
use super::*;
use crate::model::ModelMemberError;

pub use crate::model::{ApiCallEventSink, ModelCallPort};

pub(super) type CallEvents = Arc<std::sync::OnceLock<Arc<dyn ApiCallEventSink>>>;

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
        let port = self.model_call_port(turn_id, attempt.clone());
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
