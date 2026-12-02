use std::{
    collections::BTreeSet,
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};

use pl_agent_tool::{ToolData, ToolResult};
use pl_studio_mcp::{
    HostCatalog, HostContent, HostError, HostInvocation, HostResult, HostTool, HostTools,
};
use serde_json::{Value, json};
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;

pub const TIMEOUT: Duration = Duration::from_secs(15);
pub const INTERACTION_ID: &str = "fixture:opaque/+state=第二行";

#[derive(Default)]
pub struct State {
    pub calls: AtomicUsize,
    pub active: AtomicUsize,
    pub started: Notify,
    pub ended: Notify,
    pub wait_token: Mutex<Option<CancellationToken>>,
    pub echoes: Mutex<BTreeSet<u64>>,
}

#[derive(Clone, Default)]
pub struct Backend(pub Arc<State>);

struct Active(Arc<State>);

impl Drop for Active {
    fn drop(&mut self) {
        self.0.active.fetch_sub(1, Ordering::SeqCst);
        self.0.ended.notify_one();
    }
}

impl HostTools for Backend {
    async fn catalog(&self) -> Result<HostCatalog, HostError> {
        Ok(vec![HostTool {
            tool_id: "anywork_fixture_echo".into(),
            description: "fixture host port".into(),
            input_schema: json!({"type":"object"}).as_object().unwrap().clone(),
            output_schema: None,
        }])
    }

    async fn invoke(
        &self,
        request: HostInvocation,
        cancellation: CancellationToken,
    ) -> Result<HostResult, HostError> {
        if request.tool_id != "anywork_fixture_echo" {
            return Err(HostError::InvalidRequest);
        }
        self.0.calls.fetch_add(1, Ordering::SeqCst);
        self.0.active.fetch_add(1, Ordering::SeqCst);
        let _active = Active(self.0.clone());
        if request.arguments.get("registerInteraction") == Some(&Value::Bool(true)) {
            let phase = match request.request_state.as_deref() {
                None => "registered",
                Some(INTERACTION_ID) => "pending",
                Some(_) => return Err(HostError::InvalidRequest),
            };
            let mut result =
                HostResult::json(json!({"phase":phase,"interactionId":INTERACTION_ID}), false);
            // Keep the marker on a retry to exercise the transport's one-round limit.
            result.interaction_id = Some(INTERACTION_ID.into());
            return Ok(result);
        }
        if request.arguments.get("wait") == Some(&json!(true)) {
            *self.0.wait_token.lock().unwrap() = Some(cancellation.clone());
            self.0.started.notify_one();
            cancellation.cancelled().await;
            return Err(HostError::Closed);
        }
        if let Some(size) = request.arguments.get("generate").and_then(Value::as_u64) {
            return Ok(HostResult::json(
                Value::String("x".repeat(size as usize)),
                false,
            ));
        }
        if let Some(id) = request.arguments.get("id").and_then(Value::as_u64) {
            assert!(self.0.echoes.lock().unwrap().insert(id), "replayed call");
            // Yield so streams overlap without artificial business timeouts.
            tokio::task::yield_now().await;
        }
        let content = match request.arguments.get("content").and_then(Value::as_str) {
            Some("text") => vec![HostContent::Text("first line\n第二行".into())],
            Some("image") => vec![HostContent::Image {
                data: "R0lGODlhAQABAIAAAAAAAP///yH5BAEAAAAALAAAAAABAAEAAAIBRAA7".into(),
                mime_type: "image/gif".into(),
            }],
            _ => vec![HostContent::Text(
                Value::Object(request.arguments.clone()).to_string(),
            )],
        };
        let data = if request.arguments.get("noData") == Some(&Value::Bool(true)) {
            ToolData::Absent
        } else {
            ToolData::Value(
                request
                    .arguments
                    .get("returnValue")
                    .cloned()
                    .unwrap_or_else(|| Value::Object(request.arguments.clone())),
            )
        };
        Ok(HostResult {
            is_error: request.arguments.get("error") == Some(&json!(true)),
            result: ToolResult::new(data, content),
            interaction_id: None,
        })
    }
}

pub fn invocation(arguments: Value) -> HostInvocation {
    HostInvocation {
        tool_id: "anywork_fixture_echo".into(),
        arguments: arguments.as_object().unwrap().clone(),
        request_state: None,
    }
}
