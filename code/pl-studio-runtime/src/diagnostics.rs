use tracing::{Level, Metadata};

#[cfg(test)]
pub(crate) mod tests;

/// Apply alongside the configured level filter before sending events to a Studio log sink.
/// Protocol transports can carry private values even when application diagnostics are redacted.
pub fn allow_studio_diagnostic(metadata: &Metadata<'_>) -> bool {
    let level = *metadata.level();
    let target = metadata.target();
    match target {
        // ACP 5.3 redacts env and headers in wire dumps, but leaves tool bodies intact.
        "agent_client_protocol::jsonrpc::transport_actor" => level != Level::TRACE,
        // The SDK also traces the typed/raw dispatch returned by its parser.
        "agent_client_protocol::jsonrpc" => metadata.fields().field("return").is_none(),
        // rmcp 3.10 logs complete requests, responses, notifications and service events.
        "rmcp::service" => !["evt", "request", "result", "notification", "error"]
            .iter()
            .any(|field| metadata.fields().field(field).is_some()),
        // rmcp's SSE encoders and stdio codec log complete payloads or unparsable input.
        "rmcp::transport::streamable_http_server::tower" => level != Level::TRACE,
        "rmcp::transport::async_rw" => level < Level::DEBUG,
        _ => true,
    }
}
