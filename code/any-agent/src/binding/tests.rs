use super::*;
use pl_agent_tool::Tool;
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

pub(crate) fn context() -> CallContext {
    CallContext {
        thread_id: "binding".into(),
        turn_id: "turn".into(),
        call_id: "call".into(),
        cancellation: Default::default(),
        extensions: Default::default(),
        catalog: Arc::from([]),
        extension_sequence: 0,
        grant: Default::default(),
        context: Default::default(),
        history_fence: 0,
        model_projection: None,
        tasks: None,
    }
}

#[pl_agent_tool::tool_args]
#[serde(deny_unknown_fields)]
struct Args {
    value: u64,
}

struct Encoder {
    calls: Arc<AtomicUsize>,
    encodes: Arc<AtomicUsize>,
    fail: bool,
}

struct Encoded {
    encodes: Arc<AtomicUsize>,
    fail: bool,
    value: u64,
}
impl serde::Serialize for Encoded {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.encodes.fetch_add(1, Ordering::SeqCst);
        if self.fail {
            return Err(serde::ser::Error::custom("observed encoding failure"));
        }
        serializer.serialize_u64(self.value)
    }
}

#[pl_agent_tool::tool(name = "encode")]
impl Encoder {
    async fn execute(&self, args: Args) -> Result<Encoded, std::io::Error> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        Ok(Encoded {
            encodes: self.encodes.clone(),
            fail: self.fail,
            value: args.value,
        })
    }
}

#[tokio::test]
async fn arguments_fail_before_effects_and_output_encoding_does_not_retry() {
    for fail in [false, true] {
        let calls = Arc::new(AtomicUsize::new(0));
        let encodes = Arc::new(AtomicUsize::new(0));
        let tool = prepare_tool::<Encoder>().unwrap().attach(Encoder {
            calls: calls.clone(),
            encodes: encodes.clone(),
            fail,
        });
        let error = tool
            .execute(
                OpaquePayload::new("application/json", 1, r#"{"value":"wrong"}"#).unwrap(),
                context(),
            )
            .await
            .unwrap_err();
        assert!(matches!(
            error.source.downcast_ref::<ArgumentError>(),
            Some(ArgumentError::Decode { path, .. }) if path == "value"
        ));
        assert_eq!(calls.load(Ordering::SeqCst), 0);
        assert_eq!(encodes.load(Ordering::SeqCst), 0);
        let output = tool
            .execute(
                OpaquePayload::new("application/json", 1, r#"{"value":42}"#).unwrap(),
                context(),
            )
            .await;
        if fail {
            let error = output.unwrap_err();
            assert_eq!(error.control_error_code(), "execution_failed");
            let error = error.source.downcast_ref::<JsonOutputError>().unwrap();
            assert_eq!(error.tool, "encode");
            assert_eq!(error.source.to_string(), "observed encoding failure");
        } else {
            assert_eq!(output.unwrap().data(), Some(&serde_json::json!(42)));
        }
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        assert_eq!(encodes.load(Ordering::SeqCst), 1);
        tool.close().await.unwrap();
    }
}

#[test]
fn wrapped_argument_diagnostic_survives_receipt_serialization() {
    #[derive(Debug, thiserror::Error)]
    #[error("adapter rejected the input: {0}")]
    struct Wrapped(#[source] ArgumentError);

    let wrapped = Wrapped(
        typed::decode_json::<Args>(r#"{"value":false}"#)
            .err()
            .unwrap(),
    );
    let error = ToolError::new(wrapped);
    assert!(error.source.is::<Wrapped>());
    let diagnostic = error.diagnostic();
    assert_eq!(diagnostic.code, "invalid_argument");
    assert_eq!(diagnostic.path.as_deref(), Some("value"));
    assert!(diagnostic.message.contains("invalid type"));
    assert!(diagnostic.suggestion.is_some());

    let saved = serde_json::to_value(error).unwrap();
    let recovered: ToolError = serde_json::from_value(saved).unwrap();
    assert_eq!(recovered.diagnostic(), diagnostic);
}

#[derive(Debug, thiserror::Error)]
#[error("original native failure")]
struct OriginalError;

struct Native;
#[pl_agent_tool::tool(name = "native")]
impl Native {
    async fn execute(&self, _: Args, context: CallContext) -> Result<ToolOutput, ToolError> {
        assert_eq!(context.call_id, "call");
        Err(ToolError::operation(
            OriginalError,
            ToolOutput::text("observed".into()),
        ))
    }

    async fn close(&self) -> Result<(), ToolError> {
        Err(ToolError::new(OriginalError))
    }
}

#[tokio::test]
async fn native_binding_preserves_typed_failure_observation_and_close_error() {
    let tool = prepare_native_tool::<Native>().unwrap().attach(Native);
    let error = tool
        .execute(
            OpaquePayload::new("application/json", 1, r#"{"value":42}"#).unwrap(),
            context(),
        )
        .await
        .unwrap_err();
    assert!(error.source.is::<OriginalError>());
    assert_eq!(
        error.observed_output().unwrap().data(),
        Some(&serde_json::json!("observed"))
    );
    assert!(tool.close().await.unwrap_err().source.is::<OriginalError>());
}

struct ContextAuthor;

#[pl_agent_tool::tool(name = "context_author")]
impl ContextAuthor {
    async fn execute(&self, args: Args, context: ToolContext) -> Result<u64, ToolError> {
        assert_eq!(context.thread_id(), "binding");
        assert_eq!(context.call_id(), "call");
        assert!(context.extensions().is_empty());
        assert!(!context.cancellation().is_cancelled());
        Err(ToolError::operation(
            OriginalError,
            ToolOutput::json(serde_json::json!(args.value)),
        ))
    }
}

#[tokio::test]
async fn sdk_context_mapping_preserves_native_error_classification() {
    let tool = prepare_tool::<ContextAuthor>()
        .unwrap()
        .attach(ContextAuthor);
    let error = tool
        .execute(
            OpaquePayload::new("application/json", 1, r#"{"value":42}"#).unwrap(),
            context(),
        )
        .await
        .unwrap_err();
    assert_eq!(
        error.kind(),
        crate::tool::opaque::ToolFailureKind::Operation
    );
    assert!(error.source.is::<OriginalError>());
    assert_eq!(
        error.observed_output().unwrap().data(),
        Some(&serde_json::json!(42))
    );
}
