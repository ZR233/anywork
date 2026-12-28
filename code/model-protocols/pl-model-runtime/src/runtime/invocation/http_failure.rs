//! Failure-only projection at the attempt boundary, before recovery can replace it.
mod storage;
#[cfg(test)]
mod tests;

use crate::completion::CompletionFailure;
use crate::protocol::WireApi;
use crate::runtime::{ModelInvocationContext, transport_policy::MODEL_MAX_RETRIES};
use pl_model_wire::provider_error::is_timeout_failure;
use pl_model_wire::transport::{HttpBodies, HttpFacts, RequestDiagnostics, SseAttempt};
use pl_protocol::PureError;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::path::PathBuf;
use std::sync::Arc;
use tokio::sync::{Semaphore, SemaphorePermit};

const MAX_RECORD: usize = 64 * 1024 * 1024;
// Bound retained bytes across concurrent calls, including queued or stalled writers.
static CAPTURES: Semaphore = Semaphore::const_new(4);

struct Capture {
    directory: PathBuf,
    _permit: SemaphorePermit<'static>,
}

impl Capture {
    fn acquire() -> Option<Self> {
        let directory = PathBuf::from(std::env::var_os("ANYWORK_HTTP_FAILURE_DIR")?);
        if !directory.is_absolute() {
            tracing::warn!("HTTP failure capture disabled: expected an absolute private directory");
            return None;
        }
        let Ok(permit) = CAPTURES.try_acquire() else {
            tracing::warn!("HTTP failure capture unavailable: concurrent capture limit reached");
            return None;
        };
        Some(Self {
            directory,
            _permit: permit,
        })
    }
}

pub(super) struct HttpAttempt {
    pub(super) exchange: Arc<SseAttempt>,
    api: WireApi,
    capture: Option<Capture>,
    client_request_id_sha256: Option<String>,
}

impl HttpAttempt {
    pub(super) fn new(request: &reqwest::Request, api: WireApi) -> Self {
        let capture = Capture::acquire();
        let exchange = SseAttempt::new(request, if capture.is_some() { MAX_RECORD } else { 0 });
        // Affinity headers are sensitive and may be a reusable prompt-cache key.
        // Only fingerprint UUID request identifiers; never publish the header itself.
        let client_request_id_sha256 = request
            .headers()
            .get("x-client-request-id")
            .and_then(|id| id.to_str().ok())
            .filter(|id| uuid::Uuid::try_parse(id).is_ok_and(|uuid| uuid.get_version_num() == 4))
            .map(|id| hex::encode(Sha256::digest(id.as_bytes())));
        Self {
            exchange,
            api,
            capture,
            client_request_id_sha256,
        }
    }

    pub(super) fn failed(
        self,
        error: &mut CompletionFailure,
        context: &ModelInvocationContext,
        logical_id: &str,
        generation: u32,
        retry: u32,
        replay_safe: bool,
    ) {
        let (facts, bodies) = self.exchange.finish();
        let diagnostics = self.exchange.diagnostics.clone();
        let safe_id = |value: &str| diagnostics.safe_identifier(value);
        let trace = context.trace.as_ref();
        let failure = error.source.provider_failure_ref();
        let summary = json!({
            "operation": "model.http.sse",
            "clientRequestIdSha256": self.client_request_id_sha256,
            "protocol": self.api.label(),
            "logicalRequestId": safe_id(logical_id),
            "sessionId": trace.and_then(|t| safe_id(&t.session_id)),
            "turnId": trace.and_then(|t| safe_id(&t.turn_id)),
            "attemptId": trace.and_then(|t| safe_id(&t.inference_id)),
            "generation": generation,
            "retry": retry,
            "maxRetries": MODEL_MAX_RETRIES,
            "model": error.model_observation().and_then(|o| safe_id(&o.sent_model)),
            "reportedModel": error.model_observation().and_then(|o| o.reported_model.as_deref()).and_then(safe_id),
            "replaySafe": replay_safe,
            "stage": failure.map(|f| f.context.stage),
            "kind": failure.map(|f| f.kind),
            "timeout": failure.is_some_and(is_timeout_failure),
            "retryDisposition": failure.map(|f| &f.retry),
            "recovery": failure.map(|f| f.context.recovery),
            "reportedWaitMs": failure.and_then(|f| f.reported_wait_ms),
            "http": facts,
        });
        // No provider message, URL, body, arbitrary header or source chain in logs.
        tracing::warn!(http_attempt = %summary, "model HTTP SSE attempt failed");
        if let (Some(capture), Some(bodies)) = (self.capture, bodies) {
            let mut record = summary.clone();
            record["error"] = safe_error(&error.source, &diagnostics);
            let correlation_id = summary["logicalRequestId"].clone();
            // The permit follows the bytes until the write finishes, even on runtime shutdown.
            tokio::task::spawn_blocking(move || {
                let _permit = capture._permit;
                let record = encode(record, facts, bodies, &diagnostics);
                if let Err(error) = storage::save(&capture.directory, &record) {
                    tracing::warn!(%correlation_id, generation, kind = ?error.kind(), "failed to save model HTTP failure capture");
                }
            });
        }
        if let PureError::Provider(failure) = error.source.as_mut() {
            let details = failure.details.get_or_insert_with(|| Box::new(json!({})));
            if let Some(fields) = details.as_object_mut() {
                fields.entry("httpAttempt").or_insert(summary);
            }
        }
    }
}

fn safe_error(error: &PureError, diagnostics: &RequestDiagnostics) -> Value {
    // Serialize only typed public facts (never source chains), with a bounded budget
    // even for a provider that sends a very large message inside an SSE event.
    let mut buffer = vec![0; 256 * 1024];
    let mut remaining = buffer.as_mut_slice();
    let ok = match error.provider_failure_ref() {
        Some(failure) => serde_json::to_writer(&mut remaining, failure).is_ok(),
        None => {
            use std::io::Write;
            write!(&mut remaining, "{error}").is_ok()
        }
    };
    if !ok {
        return json!({"omitted":"sizeLimit"});
    }
    let unused = remaining.len();
    buffer.truncate(buffer.len() - unused);
    let Some(text) = String::from_utf8(buffer)
        .ok()
        .and_then(|s| diagnostics.capture_text(s, false))
    else {
        return json!({"omitted":"sensitive"});
    };
    serde_json::from_str(&text).unwrap_or(Value::String(text))
}

fn encode(
    mut record: Value,
    facts: HttpFacts,
    bodies: HttpBodies,
    diagnostics: &RequestDiagnostics,
) -> Vec<u8> {
    // Reserve metadata plus the JSON field names and escaping overhead. The
    // recorded sizes refer to the original bytes, not JSON string lengths.
    let mut remaining = MAX_RECORD.saturating_sub(record.to_string().len() + 1024);
    let mut body = |bytes: Option<Vec<u8>>, expected: Option<usize>, eof: bool| {
        let Some(bytes) = bytes else {
            return json!({"status":"unavailable"});
        };
        if expected == Some(0) && !eof {
            return json!({"status":"notReceived"});
        }
        let truncated = expected.is_some_and(|size| size > bytes.len());
        let Some(mut text) = String::from_utf8(bytes)
            .ok()
            .and_then(|s| diagnostics.capture_text(s, truncated || !eof))
        else {
            return json!({"status":"omittedUnsafe", "truncated":truncated});
        };
        // Bound the JSON representation too, without splitting a Unicode scalar.
        let full = text.len();
        for (offset, ch) in text.char_indices() {
            let cost = match ch {
                '"' | '\\' => 2,
                '\0'..='\x1f' => 6,
                _ => ch.len_utf8(),
            };
            if cost > remaining {
                text.truncate(offset);
                break;
            }
            remaining -= cost;
        }
        let status = if truncated || text.len() < full {
            "truncated"
        } else if eof {
            "complete"
        } else {
            "incomplete"
        };
        let mut captured = json!({"status":status});
        captured["body"] = Value::String(text);
        captured
    };
    record["request"] = body(bodies.request, facts.request_bytes, true);
    record["response"] = body(
        Some(bodies.response),
        usize::try_from(facts.received_bytes).ok(),
        facts.eof,
    );
    record.to_string().into_bytes()
}
