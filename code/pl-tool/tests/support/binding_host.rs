use any_agent::{
    context::{AgentMessageKind, ContextContent, ContextSnapshot, ContextSource, OpaquePayload},
    model::{
        ModelError, ModelRequest, ModelSession, ModelStepOutput, ModelToolCall, PreparedModelCall,
    },
    thread::{ModelStepLimit, TurnInput},
};
use serde_json::Value;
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
            .map(|(tool_id, raw)| ModelToolCall {
                call_id: request.attempt_id.clone(),
                tool_id,
                arguments: OpaquePayload::new("application/json", 1, raw).unwrap(),
                rejection: None,
                presentation_contract: None,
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

pub fn program_receipts(context: &ContextSnapshot) -> Vec<(&str, Value)> {
    context
        .records
        .iter()
        .filter_map(|record| match &record.source {
            ContextSource::ToolResult { call_id, tool_id } if tool_id == "run_code" => {
                let [ContextContent::Text { text }] = record.content.as_slice() else {
                    panic!("expected one submission receipt: {record:?}");
                };
                let receipt: Value = serde_json::from_str(text).unwrap();
                if receipt.get("id").is_some() {
                    assert!(record.tool_data.is_absent());
                }
                Some((call_id.as_str(), receipt))
            }
            _ => None,
        })
        .collect()
}

#[derive(Debug)]
pub struct ProgramReport<'a> {
    pub source_id: &'a str,
    pub event: Value,
    pub content: &'a [ContextContent],
}

pub fn program_reports(context: &ContextSnapshot) -> Vec<ProgramReport<'_>> {
    context
        .records
        .iter()
        .filter_map(|record| {
            let ContextSource::AgentMessage {
                source_id,
                purpose: AgentMessageKind::Report,
            } = &record.source
            else {
                return None;
            };
            let Some((ContextContent::Text { text }, content)) = record.content.split_first()
            else {
                return None;
            };
            let event: Value = serde_json::from_str(text).ok()?;
            (event["event"] == "task_completed" && event["kind"] == "program").then_some(
                ProgramReport {
                    source_id,
                    event,
                    content,
                },
            )
        })
        .collect()
}

/// The real Native catalog requires all three control authors on every request.
pub fn native_tools(
    lua: pl_tool::lua::LuaTool,
    business_tools: impl IntoIterator<Item = any_agent::tool::opaque::Registration>,
) -> Vec<any_agent::tool::opaque::Registration> {
    [
        lua.registration().unwrap(),
        any_agent::control::discover_tools::register().unwrap(),
        any_agent::control::task_control::register().unwrap(),
    ]
    .into_iter()
    .chain(business_tools)
    .collect()
}
