//! Provider response contracts shared by fixture scenarios and tests.

pub mod chat;
pub mod responses;

mod response_scripts;

pub use response_scripts::*;

fn value(payload: impl serde::Serialize) -> serde_json::Value {
    serde_json::to_value(payload).expect("fixture protocol payload serializes")
}

/// Chat and Responses share the same HTTP error envelope.
pub(crate) fn error_body(code: &str, message: &str) -> serde_json::Value {
    #[derive(serde::Serialize)]
    struct Failure<'a> {
        error: responses::Error<'a>,
    }
    value(Failure {
        error: responses::Error { code, message },
    })
}

/// One assistant tool call used by [`responses_tool_calls`].
pub struct RealtimeToolCall<'a> {
    pub item_id: &'a str,
    pub call_id: &'a str,
    pub name: &'a str,
    pub arguments: String,
}
