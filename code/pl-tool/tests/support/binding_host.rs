use any_agent::{
    context::{ContextContent, OpaquePayload},
    model::{
        ModelError, ModelRequest, ModelSession, ModelStepOutput, ModelToolCall, PreparedModelCall,
    },
    thread::{ModelStepLimit, TurnInput},
};
use std::{
    collections::VecDeque,
    sync::{Arc, Mutex},
};

pub struct Calls {
    pub calls: VecDeque<(String, String)>,
    pub requests: Arc<Mutex<Vec<ModelRequest>>>,
}

impl ModelSession for Calls {
    async fn prepare(&mut self, request: ModelRequest) -> Result<PreparedModelCall, ModelError> {
        self.requests.lock().unwrap().push(request.clone());
        let calls = self
            .calls
            .pop_front()
            .map(|(tool_id, raw)| {
                let format = if tool_id == pl_tool::lua::TOOL_RUN_CODE {
                    "text/plain"
                } else {
                    "application/json"
                };
                ModelToolCall {
                    call_id: request.attempt_id.clone(),
                    tool_id,
                    arguments: OpaquePayload::new(format, 1, raw).unwrap(),
                    rejection: None,
                    presentation_contract: None,
                }
            })
            .into_iter()
            .collect();
        Ok(PreparedModelCall::new(async move {
            Ok(ModelStepOutput {
                turn_action: Default::default(),
                attempt_id: request.attempt_id,
                base_context_revision: request.context.revision,
                content: Vec::new(),
                tool_calls: calls,
                private_context: None,
                usage: Default::default(),
            })
        }))
    }

    async fn close(&mut self) -> Result<(), ModelError> {
        Ok(())
    }
}

pub fn turn(id: &str) -> TurnInput {
    TurnInput {
        turn_id: id.into(),
        attempt_prefix: format!("attempt-{id}"),
        content: vec![ContextContent::Text {
            text: "Run the registered tool".into(),
        }],
        max_model_steps: ModelStepLimit::Limited(4.try_into().unwrap()),
        cancellation: tokio_util::sync::CancellationToken::new(),
    }
}

/// The real Native catalog requires all five control authors on every request.
pub fn native_tools(
    lua: pl_tool::lua::LuaTool,
    business_tools: impl IntoIterator<Item = any_agent::tool::opaque::Registration>,
) -> Vec<any_agent::tool::opaque::Registration> {
    [
        lua.registration().unwrap(),
        any_agent::control::discover_tools::register().unwrap(),
        any_agent::control::task_control::register().unwrap(),
        any_agent::control::return_control_now::register().unwrap(),
        any_agent::control::wait::register().unwrap(),
    ]
    .into_iter()
    .chain(business_tools)
    .collect()
}
