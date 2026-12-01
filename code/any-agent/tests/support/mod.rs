use std::sync::{Arc, Mutex};

use any_agent::context::{ContextContent, ContextSnapshot, ContextSource, OpaquePayload};
use any_agent::model::{
    ModelError, ModelRequest, ModelSession, ModelStepOutput, ModelToolCall, ModelUsage,
    ModelUsageBinding, PreparedModelCall,
};
use any_agent::thread::{ModelStepLimit, TurnInput};
use tokio_util::sync::CancellationToken;

pub fn text(value: &str) -> ContextContent {
    ContextContent::Text {
        text: Arc::from(value),
    }
}

pub fn turn(id: &str) -> TurnInput {
    TurnInput {
        turn_id: id.into(),
        attempt_prefix: format!("attempt-{id}"),
        content: vec![text("Please handle this request")],
        max_model_steps: ModelStepLimit::Limited(3.try_into().expect("nonzero limit")),
        cancellation: CancellationToken::new(),
    }
}

pub fn response(request: &ModelRequest, tool_calls: Vec<ModelToolCall>) -> ModelStepOutput {
    ModelStepOutput {
        turn_action: Default::default(),
        attempt_id: request.attempt_id.clone(),
        base_context_revision: request.context.revision,
        content: vec![text(if tool_calls.is_empty() {
            "Answer completed"
        } else {
            "Calling tools"
        })],
        tool_calls,
        private_context: None,
        usage: Default::default(),
    }
}

pub struct ScriptedModel {
    pub tool_ids: Vec<String>,
    pub requests: Arc<Mutex<Vec<ContextSnapshot>>>,
    pub usage: ModelUsage,
    pub usage_binding: Option<ModelUsageBinding>,
}

impl ScriptedModel {
    pub fn new(tool_ids: &[&str]) -> (Self, Arc<Mutex<Vec<ContextSnapshot>>>) {
        let requests = Arc::new(Mutex::new(Vec::new()));
        (
            Self {
                tool_ids: tool_ids.iter().map(|id| (*id).into()).collect(),
                requests: requests.clone(),
                usage: ModelUsage::default(),
                usage_binding: None,
            },
            requests,
        )
    }
}

impl ModelSession for ScriptedModel {
    async fn prepare(&mut self, request: ModelRequest) -> Result<PreparedModelCall, ModelError> {
        self.requests
            .lock()
            .expect("request log")
            .push(request.context.clone());
        let has_result = request.context.records.iter().any(|record| {
            matches!(&record.source, ContextSource::ToolResult { .. })
                && record.turn_id.as_deref() == Some(request.turn_id.as_str())
        });
        let calls = if has_result {
            Vec::new()
        } else {
            self.tool_ids
                .iter()
                .map(|tool_id| ModelToolCall {
                    presentation_contract: None,
                    rejection: None,
                    call_id: format!("{}-{tool_id}", request.turn_id),
                    tool_id: tool_id.clone(),
                    arguments: OpaquePayload::text(format!("  raw {tool_id}\n")),
                })
                .collect()
        };
        let usage = self.usage.clone();
        let call = PreparedModelCall::new(async move {
            let mut output = response(&request, calls);
            output.usage = usage;
            Ok(output)
        });
        Ok(match &self.usage_binding {
            Some(binding) => call.with_usage_binding(binding.clone()),
            None => call,
        })
    }

    async fn close(&mut self) -> Result<(), ModelError> {
        Ok(())
    }
}

pub fn drain_loop_events(
    subscription: &mut any_agent::thread::LoopEventSubscription,
) -> Vec<any_agent::thread::CoreEvent> {
    use tokio::sync::broadcast::error::TryRecvError;
    let mut events = Vec::new();
    loop {
        match subscription.receiver.try_recv() {
            Ok(batch) => {
                assert_eq!(batch.runtime_epoch, subscription.runtime_epoch);
                assert_eq!(batch.event_seq, subscription.last_event_seq + 1);
                subscription.last_event_seq = batch.event_seq;
                events.extend(batch.events.iter().cloned());
            }
            Err(TryRecvError::Empty | TryRecvError::Closed) => return events,
            Err(error @ TryRecvError::Lagged(_)) => panic!("{error}"),
        }
    }
}
