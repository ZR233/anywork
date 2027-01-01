//! One HTTP exchange. The stream and its invocation share the same receive clock.
//! Raw bytes live only in the optional bounded buffer, never in serialized observations.
use super::{ErrorObservedAt, RequestDiagnostics, request_id};
use reqwest::{Request, Response};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Instant, UNIX_EPOCH};

pub struct SseAttempt {
    pub diagnostics: Arc<RequestDiagnostics>,
    started: ErrorObservedAt,
    state: Mutex<Observation>,
}

struct Observation {
    last_chunk: Option<ErrorObservedAt>,
    facts: HttpFacts,
    bodies: Option<HttpBodies>,
}

#[derive(Default, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HttpFacts {
    #[serde(skip)]
    reasoning_included: bool,
    sent_at_unix_ms: Option<u128>,
    last_boundary: &'static str,
    pub request_bytes: Option<usize>,
    pub received_bytes: u64,
    request_id: Option<String>,
    version: Option<String>,
    status: Option<u16>,
    content_type: Option<String>,
    content_length: Option<u64>,
    headers_ms: Option<u128>,
    first_byte_ms: Option<u128>,
    last_byte_ms: Option<u128>,
    first_content_ms: Option<u128>,
    last_event_ms: Option<u128>,
    events: u64,
    pub eof: bool,
    elapsed_ms: u128,
}

pub struct HttpBodies {
    pub request: Option<Vec<u8>>,
    pub response: Vec<u8>,
    remaining: usize,
}

impl SseAttempt {
    /// Inspect the already built request; zero disables all body buffering.
    pub fn new(request: &Request, byte_limit: usize) -> Arc<Self> {
        let bytes = request.body().and_then(reqwest::Body::as_bytes);
        let bodies = (byte_limit > 0).then(|| {
            let request = bytes.map(|body| body[..byte_limit.min(body.len())].to_vec());
            HttpBodies {
                remaining: byte_limit - request.as_ref().map_or(0, Vec::len),
                request,
                response: Vec::new(),
            }
        });
        let diagnostics = Arc::new(RequestDiagnostics::from_headers(request.headers()));
        let started = ErrorObservedAt::now();
        Arc::new(Self {
            diagnostics,
            started,
            state: Mutex::new(Observation {
                last_chunk: None,
                facts: HttpFacts {
                    last_boundary: "send",
                    sent_at_unix_ms: started
                        .wall
                        .duration_since(UNIX_EPOCH)
                        .ok()
                        .map(|d| d.as_millis()),
                    request_bytes: bytes.map(<[u8]>::len),
                    ..Default::default()
                },
                bodies,
            }),
        })
    }

    fn state(&self) -> MutexGuard<'_, Observation> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn elapsed_ms(&self, now: Instant) -> u128 {
        now.saturating_duration_since(self.started.monotonic)
            .as_millis()
    }

    pub(super) fn headers(&self, response: &Response, at: ErrorObservedAt) {
        self.diagnostics.response_headers(response.headers());
        let facts = &mut self.state().facts;
        facts.reasoning_included = response.headers().contains_key("x-reasoning-included");
        facts.last_boundary = "headers";
        facts.headers_ms = Some(self.elapsed_ms(at.monotonic));
        facts.status = Some(response.status().as_u16());
        facts.version = Some(format!("{:?}", response.version()));
        facts.request_id =
            request_id(response.headers()).and_then(|id| self.diagnostics.safe_identifier(id));
        facts.content_length = response.content_length();
        facts.content_type = response
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|value| value.to_str().ok()?.split(';').next())
            .filter(|mime| {
                mime.len() <= 96
                    && mime
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"-+./".contains(&b))
            })
            .and_then(|mime| self.diagnostics.safe_identifier(mime));
    }

    pub(super) fn chunk(&self, bytes: &[u8], at: ErrorObservedAt) {
        if bytes.is_empty() {
            return;
        }
        let mut state = self.state();
        state.last_chunk = Some(at);
        state.facts.last_boundary = "body";
        let ms = self.elapsed_ms(at.monotonic);
        state.facts.first_byte_ms.get_or_insert(ms);
        state.facts.last_byte_ms = Some(ms);
        state.facts.received_bytes = state
            .facts
            .received_bytes
            .saturating_add(bytes.len() as u64);
        if let Some(body) = &mut state.bodies {
            let size = body.remaining.min(bytes.len());
            body.response.extend_from_slice(&bytes[..size]);
            body.remaining -= size;
        }
    }

    pub(super) fn last_chunk(&self) -> Option<ErrorObservedAt> {
        self.state().last_chunk
    }

    pub(super) fn capturing(&self) -> bool {
        self.state()
            .bodies
            .as_ref()
            .is_some_and(|b| b.remaining > 0)
    }

    pub(super) fn eof(&self) {
        let facts = &mut self.state().facts;
        facts.eof = true;
        facts.last_boundary = "eof";
    }

    pub(super) fn boundary(&self, boundary: &'static str) {
        self.state().facts.last_boundary = boundary;
    }

    /// Sanitized identifier from the response headers, available before the first SSE event.
    pub fn reasoning_included(&self) -> bool {
        self.state().facts.reasoning_included
    }

    pub fn request_id(&self) -> Option<String> {
        self.state().facts.request_id.clone()
    }

    pub(super) fn received_bytes(&self) -> u64 {
        self.state().facts.received_bytes
    }

    /// Called for normalized events, not transport chunks, comments or partial frames.
    pub fn event(&self, content: bool) {
        let now = self.elapsed_ms(tokio::time::Instant::now().into_std());
        let facts = &mut self.state().facts;
        facts.events = facts.events.saturating_add(1);
        facts.last_event_ms = Some(now);
        if content {
            facts.first_content_ms.get_or_insert(now);
        }
    }

    /// Take the failed exchange after the consumer has dropped its stream.
    pub fn finish(&self) -> (HttpFacts, Option<HttpBodies>) {
        let mut state = self.state();
        state.facts.elapsed_ms = self.elapsed_ms(tokio::time::Instant::now().into_std());
        (std::mem::take(&mut state.facts), state.bodies.take())
    }
}

#[cfg(test)]
mod tests {
    use super::{ErrorObservedAt, SseAttempt};
    use reqwest::{Method, Request};

    #[test]
    fn capture_uses_wire_bytes_and_filters_joined_or_cut_off_credentials() {
        let mut request = Request::new(Method::POST, "https://example.invalid".parse().unwrap());
        request
            .headers_mut()
            .insert("authorization", "Bearer fixture-private".parse().unwrap());
        request
            .headers_mut()
            .insert("cookie", "sid=test-session".parse().unwrap());
        let body = b"{ \"a\":  1,\r\n \"b\": 2 }";
        *request.body_mut() = Some(body.to_vec().into());
        for limit in [0, body.len() + 11, 1024] {
            let attempt = SseAttempt::new(&request, limit);
            for bytes in [
                b"data: fixt".as_slice(),
                b"ure-private test-session\r\n\r\n",
            ] {
                attempt.chunk(bytes, ErrorObservedAt::now());
            }
            let (facts, bodies) = attempt.finish();
            assert_eq!(facts.request_bytes, Some(body.len()));
            assert_eq!(
                facts.received_bytes,
                b"data: fixture-private test-session\r\n\r\n".len() as u64
            );
            if limit == 0 {
                assert!(bodies.is_none());
                continue;
            }
            let bodies = bodies.unwrap();
            assert_eq!(bodies.request.as_deref(), Some(body.as_slice()));
            let captured = attempt
                .diagnostics
                .capture_text(String::from_utf8(bodies.response).unwrap(), true);
            if limit == 1024 {
                assert_eq!(
                    captured.as_deref(),
                    Some("data: *************** ************\r\n\r\n")
                );
            } else {
                assert!(captured.is_none());
            }
            for raw in [
                r#""fixt\u0075re-private""#,
                "Cookie: sid=unknown",
                "sk-example-value",
                r#"{"access_token":"unknown"}"#,
            ] {
                assert!(
                    attempt
                        .diagnostics
                        .capture_text(raw.to_owned(), false)
                        .is_none()
                );
            }
        }
    }
}
