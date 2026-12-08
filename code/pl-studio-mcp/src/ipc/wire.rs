use bytes::{Bytes, BytesMut};
use futures::future::poll_fn;
use h2::{RecvStream, SendStream};
use prost::Message;
use serde::{Serialize, de::DeserializeOwned};

use crate::{HostError, MAX_MESSAGE_BYTES};

pub(super) const CAPABILITY_HEADER: &str = "x-anywork-host-capability";

// Private protobuf envelope; JSON remains the original typed domain payload.
#[derive(Clone, PartialEq, Message)]
pub(super) struct Envelope {
    #[prost(bytes = "vec", tag = "1")]
    pub payload: Vec<u8>,
    #[prost(bool, tag = "2")]
    pub failed: bool,
}

impl Envelope {
    pub fn json(value: &impl Serialize) -> Result<Self, HostError> {
        let envelope = Self {
            payload: serde_json::to_vec(value).map_err(|_| HostError::InvalidRequest)?,
            failed: false,
        };
        if envelope.encoded_len() > MAX_MESSAGE_BYTES {
            return Err(HostError::TooLarge);
        }
        Ok(envelope)
    }

    pub fn failure(error: HostError) -> Self {
        Self {
            payload: serde_json::to_vec(&error).expect("HostError is JSON-serializable"),
            failed: true,
        }
    }

    pub fn value<T: DeserializeOwned>(self) -> Result<T, HostError> {
        if self.failed {
            return Err(serde_json::from_slice(&self.payload).unwrap_or(HostError::InvalidRequest));
        }
        serde_json::from_slice(&self.payload).map_err(|_| HostError::InvalidRequest)
    }
}

pub(super) async fn receive(body: &mut RecvStream) -> Result<Envelope, HostError> {
    let mut bytes = BytesMut::new();
    while let Some(chunk) = body.data().await {
        let chunk = chunk.map_err(|_| HostError::Transport)?;
        let len = chunk.len();
        // Return capacity even for the chunk which exceeds the aggregate limit.
        body.flow_control()
            .release_capacity(len)
            .map_err(|_| HostError::Transport)?;
        if len > MAX_MESSAGE_BYTES.saturating_sub(bytes.len()) {
            return Err(HostError::TooLarge);
        }
        bytes.extend_from_slice(&chunk);
    }
    Envelope::decode(bytes).map_err(|_| HostError::InvalidRequest)
}

pub(super) async fn send(
    stream: &mut SendStream<Bytes>,
    envelope: Envelope,
) -> Result<(), HostError> {
    if envelope.encoded_len() > MAX_MESSAGE_BYTES {
        return Err(HostError::TooLarge);
    }
    let mut bytes = Bytes::from(envelope.encode_to_vec());
    while !bytes.is_empty() {
        stream.reserve_capacity(bytes.len().min(16 * 1024));
        let capacity = poll_fn(|cx| stream.poll_capacity(cx))
            .await
            .ok_or(HostError::Transport)?
            .map_err(|_| HostError::Transport)?;
        if capacity == 0 {
            continue;
        }
        let chunk = bytes.split_to(capacity.min(bytes.len()).min(16 * 1024));
        stream
            .send_data(chunk, bytes.is_empty())
            .map_err(|_| HostError::Transport)?;
    }
    if envelope.encoded_len() == 0 {
        stream
            .send_data(Bytes::new(), true)
            .map_err(|_| HostError::Transport)?;
    }
    Ok(())
}

// A dropped invocation future must reset its stream, including while receiving a response.
pub(super) struct ResetOnDrop(pub SendStream<Bytes>);

impl Drop for ResetOnDrop {
    fn drop(&mut self) {
        self.0.send_reset(h2::Reason::CANCEL);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{HostCall, HostCallState, HostInvocation, HostResult};
    use serde_json::json;

    #[test]
    fn typed_ipc_failure_round_trips_without_error_code_mapping() {
        let mut diagnostic =
            pl_agent_tool::ToolDiagnostic::new("invalid_argument", "Expected a string.");
        diagnostic.path = Some("input".into());
        diagnostic.suggestion = Some("Pass the program as text.".into());
        for error in [
            HostError::Closed,
            HostError::Transport,
            HostError::Unauthorized,
            HostError::InvalidRequest,
            HostError::InvalidToolInput(diagnostic),
            HostError::TooLarge,
            HostError::ResultUnavailable,
            HostError::CallUnavailable,
        ] {
            let wire = Envelope::failure(error.clone()).encode_to_vec();
            let decoded = Envelope::decode(wire.as_slice()).unwrap();
            assert_eq!(decoded.value::<()>().unwrap_err(), error);
        }
    }

    #[test]
    fn protobuf_overhead_counts_toward_the_message_limit() {
        // For this size, the bytes field uses one key byte + four length bytes.
        let value = "x".repeat(MAX_MESSAGE_BYTES - 7);
        let envelope = Envelope::json(&value).unwrap();
        assert_eq!(envelope.encoded_len(), MAX_MESSAGE_BYTES);
        assert_eq!(envelope.value::<String>().unwrap(), value);
        assert!(matches!(
            Envelope::json(&format!("{value}x")),
            Err(HostError::TooLarge)
        ));
    }

    #[test]
    fn domain_decode_rejects_authority_fields_without_an_operation_whitelist() {
        for request in [
            json!({"tool_id":"anywork_fixture_echo","arguments":{},"caller":"forged"}),
            json!({"tool_id":"anywork_fixture_echo","arguments":{},"call_id":"forged"}),
            json!({"tool_id":"anywork_fixture_echo","arguments":{},"input_responses":{"decision":"approve"}}),
            json!({"operation":"fixture_echo","arguments":{}}),
        ] {
            assert!(matches!(
                Envelope::json(&request).unwrap().value::<HostInvocation>(),
                Err(HostError::InvalidRequest),
            ));
        }
        let payload = json!({
            "tool_id":"anywork_fixture_echo","arguments":{"nested":{"value":42}}
        });
        let request = Envelope::json(&payload)
            .unwrap()
            .value::<HostInvocation>()
            .unwrap();
        assert_eq!(request.tool_id, "anywork_fixture_echo");
        assert_eq!(request.arguments["nested"]["value"], 42);
        assert!(request.request_state.is_none());
        assert_eq!(serde_json::to_value(request).unwrap(), payload);
    }

    #[test]
    fn original_domain_receipt_without_interaction_id_keeps_its_wire_shape() {
        let payload = json!({
            "is_error":false,
            "result":{"data":{"value":{"answer":42}},"content":[{"text":"{\"answer\":42}"}]}
        });
        let result = Envelope::json(&payload)
            .unwrap()
            .value::<HostResult>()
            .unwrap();
        assert!(result.interaction_id.is_none());
        assert_eq!(result.result.data(), Some(&json!({"answer":42})));
        assert_eq!(serde_json::to_value(result).unwrap(), payload);
    }

    #[test]
    fn diagnostics_hide_arguments_call_identity_and_original_result() {
        let request: HostInvocation = serde_json::from_value(json!({
            "tool_id":"anywork_fixture_echo",
            "arguments":{"input":"private argument"},
            "request_state":"private request state"
        }))
        .unwrap();
        let mut result = HostResult::json(json!({"value":"private result"}), true);
        result.interaction_id = Some("private interaction identity".into());
        result.result = result.result.with_details(json!("private details"));
        let call = HostCall {
            call_id: "private call identity".into(),
            created_at: "2026-11-30T10:00:00Z".into(),
            updated_at: "2026-11-30T10:00:00Z".into(),
            ttl_ms: None,
            poll_interval_ms: None,
            state: HostCallState::AwaitingInteraction(result),
        };
        let diagnostic = format!("{request:?} {call:?}");
        assert!(diagnostic.contains("anywork_fixture_echo"));
        assert!(diagnostic.contains("AwaitingInteraction"));
        assert!(!diagnostic.contains("private "));
    }
}
