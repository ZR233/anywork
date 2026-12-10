use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, AtomicUsize, Ordering},
    },
    time::Duration,
};

use pl_agent_tool::{ToolData, ToolResult};
use pl_studio_mcp::{
    HostCall, HostCallOutcome, HostCallState, HostCatalog, HostContent, HostError, HostInvocation,
    HostResult, HostTool, HostTools,
};
use serde_json::{Value, json};
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;

pub const TIMEOUT: Duration = Duration::from_secs(15);
pub const INTERACTION_ID: &str = "fixture:opaque/+state=第二行";
pub const INTERACTION_CALL_ID: &str = "fixture-interaction-call";
pub const CALL_CREATED_AT: &str = "2026-11-30T10:00:00Z";
const CALL_UPDATED_AT: &str = "2026-11-30T10:00:01Z";

#[derive(Default)]
pub struct State {
    pub calls: AtomicUsize,
    pub active: AtomicUsize,
    pub started: Notify,
    pub ended: Notify,
    pub wait_token: Mutex<Option<CancellationToken>>,
    pub echoes: Mutex<BTreeSet<u64>>,
    pub delay_sequence: AtomicU64,
    records: Mutex<BTreeMap<String, HostCall>>,
}

#[derive(Clone, Default)]
pub struct Backend(pub Arc<State>);

impl Backend {
    fn accept(&self, call_id: String, state: HostCallState) -> HostCallOutcome {
        let call = HostCall {
            call_id: call_id.clone(),
            created_at: CALL_CREATED_AT.into(),
            updated_at: CALL_CREATED_AT.into(),
            ttl_ms: Some(60_000),
            poll_interval_ms: Some(100),
            state,
        };
        self.0.records.lock().unwrap().insert(call_id, call.clone());
        HostCallOutcome::Accepted(call)
    }

    // Only the stdio and IPC scenarios settle a tracked call directly.
    #[allow(dead_code)]
    pub fn settle(&self, call_id: &str, state: HostCallState) {
        let mut records = self.0.records.lock().unwrap();
        let call = records.get_mut(call_id).unwrap();
        call.updated_at = CALL_UPDATED_AT.into();
        call.state = state;
    }
}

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
    ) -> Result<HostCallOutcome, HostError> {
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
            return Ok(self.accept(
                INTERACTION_CALL_ID.into(),
                HostCallState::AwaitingInteraction(result),
            ));
        }
        if let Some(delay) = request.arguments.get("delayMs").and_then(Value::as_u64) {
            // A host call that outlives transport idle windows. The wait
            // ignores cancellation on purpose: once accepted, the call is
            // owned by the host and a lost response must not re-run or abort
            // it. The sequence is claimed up front so a replay would produce
            // a second, distinguishable execution.
            self.0.started.notify_one();
            let sequence = self.0.delay_sequence.fetch_add(1, Ordering::SeqCst);
            tokio::time::sleep(Duration::from_millis(delay)).await;
            return Ok(HostCallOutcome::Direct(HostResult::json(
                json!({"delayMs": delay, "sequence": sequence}),
                false,
            )));
        }
        if request.arguments.get("wait") == Some(&json!(true)) {
            *self.0.wait_token.lock().unwrap() = Some(cancellation.clone());
            self.0.started.notify_one();
            cancellation.cancelled().await;
            return Err(HostError::Closed);
        }
        if let Some(size) = request.arguments.get("generate").and_then(Value::as_u64) {
            return Ok(HostCallOutcome::Direct(HostResult::json(
                Value::String("x".repeat(size as usize)),
                false,
            )));
        }
        if let Some(id) = request.arguments.get("id").and_then(Value::as_u64) {
            assert!(self.0.echoes.lock().unwrap().insert(id), "replayed call");
            // Yield so streams overlap without artificial business timeouts.
            tokio::task::yield_now().await;
        }
        if request.arguments.get("track").and_then(Value::as_str) == Some("pending") {
            return Ok(self.accept(uuid::Uuid::new_v4().to_string(), HostCallState::Pending));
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
        let mut result = HostResult {
            is_error: request.arguments.get("error") == Some(&json!(true)),
            result: ToolResult::new(data, content),
            diagnostic: request
                .arguments
                .get("diagnostic")
                .and_then(|value| serde_json::from_value(value.clone()).ok()),
            interaction_id: None,
        };
        if let Some(details) = request.arguments.get("publicDetails") {
            result.result = result.result.with_details(details.clone());
        }
        if request.arguments.get("track").and_then(Value::as_str) == Some("quick") {
            return Ok(self.accept(
                uuid::Uuid::new_v4().to_string(),
                HostCallState::Complete(result),
            ));
        }
        Ok(HostCallOutcome::Direct(result))
    }

    async fn get_call(&self, call_id: String, _: CancellationToken) -> Result<HostCall, HostError> {
        if call_id.is_empty() {
            return Err(HostError::InvalidRequest);
        }
        self.0
            .records
            .lock()
            .unwrap()
            .get(&call_id)
            .cloned()
            .ok_or(HostError::CallUnavailable)
    }

    async fn cancel_call(&self, call_id: String, _: CancellationToken) -> Result<(), HostError> {
        let mut records = self.0.records.lock().unwrap();
        let call = records
            .get_mut(&call_id)
            .ok_or(HostError::CallUnavailable)?;
        if matches!(call.state, HostCallState::Pending) {
            call.updated_at = CALL_UPDATED_AT.into();
            let mut partial = HostResult::json(json!({"output":"partial"}), true);
            partial.result = partial
                .result
                .with_details(json!({"source":"original cancellation"}));
            call.state = HostCallState::Cancelled {
                partial_result: Some(partial),
            };
        }
        Ok(())
    }
}

// Only the stdio and IPC scenarios build protocol-typed invocations.
#[allow(dead_code)]
pub fn invocation(arguments: Value) -> HostInvocation {
    HostInvocation {
        tool_id: "anywork_fixture_echo".into(),
        arguments: arguments.as_object().unwrap().clone(),
        request_state: None,
    }
}
