use crate::{
    Protocol,
    protocol::{chat, responses},
};
use serde_json::Value;
use tokio_util::sync::CancellationToken;

#[derive(Debug, Clone)]
pub enum Reply {
    /// Exact HTTP body bytes, including deliberately malformed protocol payloads.
    RawHttp(crate::fault::RawHttpReply),
    /// Data payloads are serialized as SSE frames, followed by `[DONE]`.
    Sse(Vec<Value>),
    /// Emits one SSE frame per event, paced by `step_millis`, after `initial_delay_ms`.
    PacedEvents {
        initial_delay_ms: u64,
        step_millis: u64,
        events: Vec<Value>,
    },
    /// One independently identified output item per paced token, with three SSE frames each.
    PacedSse {
        events: usize,
        tokens_per_second: u64,
    },
    /// One stable item/part whose text is appended by `events` paced deltas.
    ///
    /// Unlike [`Reply::PacedSse`], which opens a new item per token, every
    /// increment lands on the same identity so the projection only ever
    /// extends one part. The stream keeps the same nominal `tokens_per_second`
    /// so the two long-body loads stay comparable. Each increment is
    /// `body-{ordinal:05} ` when `pad == 0`, or `body-{ordinal:05} {W*pad} `
    /// when padded, so the large-body load can exceed the native timeline body
    /// window without changing the event count or rate.
    PacedBody {
        events: usize,
        tokens_per_second: u64,
        /// Delay before the first output delta; subsequent deltas use the
        /// nominal absolute token cadence.
        initial_delay_ms: u64,
        /// Extra `W` marker characters per increment; `0` keeps the original
        /// `body-%05d ` shape byte-for-byte.
        pad: usize,
    },
    /// Sends initial events then waits for shutdown or client cancellation.
    HangingSse(Vec<Value>),
    /// Sends `before` frames, signals `reached`, then waits for `release` (or
    /// shutdown) before sending `after` and `[DONE]`.
    ///
    /// This is an explicit stage handshake, not a timer: an observer that sees
    /// `reached` knows the wire prefix was written, and the response cannot
    /// complete until the observer cancels `release`. A scenario can therefore
    /// prove that an intermediate product fact happened *inside* one model
    /// attempt rather than after it.
    GatedSse {
        before: Vec<Value>,
        reached: CancellationToken,
        release: CancellationToken,
        after: Vec<Value>,
    },
    /// Ordered segments between explicit stage gates.
    ///
    /// Segment `i` is written, then gate `i` publishes `reached` and waits for
    /// `release` before segment `i+1`. This is the multi-stage form of
    /// [`Reply::GatedSse`]: a scenario can hold the model before its terminal
    /// events, not only before its first delta.
    SegmentedSse {
        segments: Vec<Vec<Value>>,
        gates: Vec<(CancellationToken, CancellationToken)>,
    },
    WebSocket(Vec<Value>),
    /// Ordered wire faults and synchronization points, without implementing retry policy.
    WebSocketScript(Vec<WebSocketAction>),
    /// Rejects an upgrade before a response.create can be sent.
    WebSocketHandshake {
        status: u16,
    },
    Json(Value),
    /// A supplier-specific JSON envelope with an explicit HTTP status.
    JsonStatus {
        status: u16,
        body: Value,
    },
    HttpError {
        status: u16,
        code: String,
        message: String,
    },
    HttpErrorWithRetryAfter {
        status: u16,
        code: String,
        message: String,
        retry_after_ms: u64,
    },
}

#[derive(Debug, Clone)]
pub enum WebSocketAction {
    Event(Value),
    RawText(String),
    Ping,
    Close {
        code: u16,
        reason: String,
    },
    Disconnect,
    /// Signals that preceding frames were sent, then waits for release, shutdown or peer close.
    Barrier {
        reached: CancellationToken,
        release: CancellationToken,
    },
}

/// Explicit stage handshake owned by the observer, not by a timer.
///
/// A [`Reply::GatedSse`] built from this stage writes its prefix, publishes
/// [`Self::wait_reached`], and then waits for [`Self::release`]. The observer can
/// therefore act strictly inside one model attempt: it cannot observe the
/// prefix before it was written, and the attempt cannot finish before the
/// observer releases it.
#[derive(Debug, Clone)]
pub struct ReplyStage {
    pub(crate) reached: CancellationToken,
    release: CancellationToken,
}

impl Default for ReplyStage {
    fn default() -> Self {
        Self::new()
    }
}

impl ReplyStage {
    pub fn new() -> Self {
        Self {
            reached: CancellationToken::new(),
            release: CancellationToken::new(),
        }
    }

    /// Resolves once the gated reply wrote every prefix frame.
    pub async fn wait_reached(&self) {
        self.reached.cancelled().await;
    }

    /// Lets the gated reply continue with its suffix frames.
    pub fn release(&self) {
        self.release.cancel();
    }

    /// Checks (without waiting) whether the suffix was already released.
    pub fn is_released(&self) -> bool {
        self.release.is_cancelled()
    }

    /// Builds one gated reply for this stage.
    pub fn gated(&self, before: Vec<Value>, after: Vec<Value>) -> Reply {
        Reply::GatedSse {
            before,
            reached: self.reached.clone(),
            release: self.release.clone(),
            after,
        }
    }

    /// Builds an ordered multi-stage reply: `segments.len() == stages.len() + 1`.
    ///
    /// A wrong shape is a hard failure here (release-active assert) instead of a
    /// silently different staging that would make an observation vacuous.
    pub fn staged(segments: Vec<Vec<Value>>, stages: &[&ReplyStage]) -> Reply {
        assert_eq!(
            segments.len(),
            stages.len() + 1,
            "staged reply needs segments == gates + 1, got {} segments and {} gates",
            segments.len(),
            stages.len()
        );
        Reply::SegmentedSse {
            segments,
            gates: stages
                .iter()
                .map(|stage| (stage.reached.clone(), stage.release.clone()))
                .collect(),
        }
    }
}

pub(crate) fn empty_model_events(id: &str, model: &str) -> Vec<Value> {
    vec![
        responses::created(id, Some(model)),
        responses::completed(
            id,
            Some(model),
            Some(&[]),
            Some(responses::Usage::new(11, 0)),
        ),
    ]
}

pub(crate) fn empty_model_reply(protocol: Protocol, id: &str, model: &str) -> Reply {
    match protocol {
        Protocol::Chat => Reply::Sse(vec![
            chat::finish(id, Some(model), Some(0), chat::Finish::Stop),
            chat::usage_chunk(id, Some(model), chat::Usage::new(11, 0)),
        ]),
        Protocol::ResponsesWebSocket => Reply::WebSocket(empty_model_events(id, model)),
        _ => Reply::Sse(empty_model_events(id, model)),
    }
}
