//! Provider response contracts shared by fixture scenarios and tests.

pub mod chat;
pub mod responses;

mod response_scripts;
mod usage;

pub use response_scripts::*;

fn value(payload: impl serde::Serialize) -> serde_json::Value {
    serde_json::to_value(payload).expect("fixture protocol payload serializes")
}

/// Chat and Responses share the same HTTP error envelope.
pub(crate) fn error_body(code: &str, message: &str) -> serde_json::Value {
    value(pl_model_openai_schema::error::ErrorEnvelope {
        error: error_fields(code, message),
    })
}

fn error_fields(code: &str, message: &str) -> pl_model_openai_schema::error::ErrorFields {
    use pl_model_openai_schema::error::{ErrorFields, StringOrNumber};
    ErrorFields {
        code: Some(StringOrNumber::Text(code.to_owned())),
        message: Some(message.to_owned()),
        ..Default::default()
    }
}

/// One assistant tool call used by [`responses_tool_calls`].
pub struct RealtimeToolCall<'a> {
    pub item_id: &'a str,
    pub call_id: &'a str,
    pub name: &'a str,
    pub arguments: String,
}
