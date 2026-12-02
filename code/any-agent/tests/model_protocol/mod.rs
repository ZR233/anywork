mod auxiliary_identity;
mod http_lifecycle;
mod model_content_available;
mod model_live_progress;
mod protocol_wire;
mod websocket_recovery;

use pl_provider_fixture::{Protocol, Reply, RequestMatch, Step};

/// A Responses continuation may omit the preceding function call from this request.
/// Match the new completion envelope, then inspect receipt and replay identity in the trace.
fn program_completion_step(protocol: Protocol, call_id: &str, step: usize, reply: Reply) -> Step {
    Step {
        protocol,
        request: RequestMatch::PromptIdentity {
            prefix: r#"{"event":"task_completed","id":"task:"#.into(),
            suffix: format!(r#":{call_id}","status":"succeeded"}}"#),
            step,
        },
        reply,
        optional: false,
    }
}
