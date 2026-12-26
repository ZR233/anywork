use crate::{Reply, context_replay_recovery};
use anyhow::{Context, Result, ensure};
use axum::http::StatusCode;
use serde_json::Value;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Protocol {
    ResponsesHttp,
    ResponsesWebSocket,
    Chat,
    Files,
    Models,
    Gemini(&'static str),
}

impl Protocol {
    pub(crate) fn path(self) -> String {
        match self {
            Self::ResponsesHttp | Self::ResponsesWebSocket => "/v1/responses".into(),
            Self::Chat => "/v1/chat/completions".into(),
            Self::Files => "/v1/files".into(),
            Self::Models => "/v1/models".into(),
            Self::Gemini(id) => format!("/v1/models/{id}:streamGenerateContent"),
        }
    }
}

/// An attachment caption and the exact PNG bytes expected in one user input.
#[derive(Debug, Clone)]
pub struct PromptImage {
    pub filename: String,
    pub png_sha256: String,
}

/// One image result's committed call identity and original PNG content.
#[derive(Debug, Clone)]
pub struct ToolImage {
    pub call_id: String,
    pub png_sha256: String,
}

/// An exact JSON body or a strict prompt plus ordinal step match.
#[derive(Debug, Clone)]
pub enum RequestMatch {
    /// Requires the admitted history and physical continuation identity before replying.
    Replay {
        request: Box<RequestMatch>,
        expected: context_replay_recovery::ReplayExpectation,
    },
    Exact(Value),
    /// A new Responses WebSocket step with no added input after an intermediate response.
    EmptyContinuation {
        previous_response_id: String,
        step: usize,
    },
    Prompt {
        text: String,
        step: usize,
    },
    /// Exact text around one runtime-allocated, nonempty identity. The scenario can compare the
    /// captured identity with its public receipt after execution without predicting its encoding.
    PromptIdentity {
        prefix: String,
        suffix: String,
        step: usize,
    },
    /// The latest user message contains an optional prompt and ordered caption/PNG pairs.
    PromptImages {
        text: Option<String>,
        images: Vec<PromptImage>,
        step: usize,
    },
    /// Exact answers plus the real client's opaque, nonempty decision identity.
    InteractionAnswers {
        call_id: String,
        text: String,
        step: usize,
    },
    /// A Plan decision returned by its successful Program after user resolution.
    PlanDecision {
        call_id: String,
        revise: bool,
        step: usize,
    },
    /// Native compaction is preparation of old context, before the next input.
    Compaction {
        marker: String,
        step: usize,
    },
    /// Matches a structured runtime completion envelope in the current input.
    Delivery {
        marker: String,
        step: usize,
    },
    /// Strict match on an incoming child-agent terminal report message (`TurnReport`).
    AgentReport {
        marker: String,
        step: usize,
    },
    /// Matches an incoming child report by exact runtime child and Turn identities.
    AgentReportIdentity {
        child_id: String,
        turn_id: String,
        step: usize,
    },
    /// Matches actual output from one exact tool call. A Program must have a
    /// successful completion associated with the call's accepted receipt.
    ToolOutput {
        call_id: String,
        marker: String,
        step: usize,
    },
    /// Every named result must be present in the same continuation.
    ToolOutputs {
        outputs: Vec<(String, String)>,
        step: usize,
    },
    /// Requires committed image calls, their ordered media deliveries, and text results.
    ToolImages {
        images: Vec<ToolImage>,
        outputs: Vec<(String, String)>,
        step: usize,
    },
    /// One synchronous result or acknowledged Program completion with actual output.
    ToolCompletion {
        call_id: String,
        tool_id: String,
        marker: String,
        step: usize,
    },
    /// Tool-scroll commands must all reach their actual terminal results before the answer.
    ToolScrollCompletion {
        call_ids: Vec<String>,
        step: usize,
    },
}

#[derive(Debug, Clone)]
pub struct Step {
    pub protocol: Protocol,
    pub request: RequestMatch,
    pub reply: Reply,
    pub optional: bool,
}

impl Step {
    pub(crate) fn method(&self) -> &'static str {
        match self.protocol {
            Protocol::Models => "GET",
            Protocol::ResponsesWebSocket
                if matches!(self.reply, Reply::WebSocketHandshake { .. }) =>
            {
                "GET"
            }
            Protocol::ResponsesWebSocket => "WS",
            _ => "POST",
        }
    }

    /// Match one catalog GET in order with the subsequent inference requests.
    pub fn models(reply: Reply) -> Self {
        Self::exact(Protocol::Models, Value::Null, reply)
    }

    pub fn exact(protocol: Protocol, body: Value, reply: Reply) -> Self {
        Self {
            protocol,
            request: RequestMatch::Exact(body),
            reply,
            optional: false,
        }
    }

    pub fn prompt(protocol: Protocol, text: impl Into<String>, step: usize, reply: Reply) -> Self {
        Self {
            protocol,
            request: RequestMatch::Prompt {
                text: text.into(),
                step,
            },
            reply,
            optional: false,
        }
    }

    pub fn delivery(
        protocol: Protocol,
        marker: impl Into<String>,
        step: usize,
        reply: Reply,
    ) -> Self {
        Self {
            protocol,
            request: RequestMatch::Delivery {
                marker: marker.into(),
                step,
            },
            reply,
            optional: false,
        }
    }

    pub fn agent_report(
        protocol: Protocol,
        marker: impl Into<String>,
        step: usize,
        reply: Reply,
    ) -> Self {
        Self {
            protocol,
            request: RequestMatch::AgentReport {
                marker: marker.into(),
                step,
            },
            reply,
            optional: false,
        }
    }

    pub fn agent_report_identity(
        protocol: Protocol,
        child_id: impl Into<String>,
        turn_id: impl Into<String>,
        step: usize,
        reply: Reply,
    ) -> Self {
        Self {
            protocol,
            request: RequestMatch::AgentReportIdentity {
                child_id: child_id.into(),
                turn_id: turn_id.into(),
                step,
            },
            reply,
            optional: false,
        }
    }

    pub fn tool_output(
        protocol: Protocol,
        call_id: impl Into<String>,
        marker: impl Into<String>,
        step: usize,
        reply: Reply,
    ) -> Self {
        Self {
            protocol,
            request: RequestMatch::ToolOutput {
                call_id: call_id.into(),
                marker: marker.into(),
                step,
            },
            reply,
            optional: false,
        }
    }

    pub fn optional(mut self) -> Self {
        self.optional = true;
        self
    }
}

impl Step {
    pub(crate) fn validate(&self) -> Result<()> {
        ensure!(
            self.compatible_reply(),
            "reply incompatible with {:?}",
            self.protocol
        );
        match &self.reply {
            Reply::SegmentedSse { segments, gates } => ensure!(
                segments.len() == gates.len() + 1,
                "segmented reply needs one more segment than gates"
            ),
            Reply::HttpError { status, .. }
            | Reply::HttpErrorWithRetryAfter { status, .. }
            | Reply::JsonStatus { status, .. }
            | Reply::WebSocketHandshake { status } => {
                StatusCode::from_u16(*status).context("invalid fixture HTTP status")?;
            }
            Reply::PacedSse {
                tokens_per_second, ..
            }
            | Reply::PacedBody {
                tokens_per_second, ..
            } => ensure!(
                *tokens_per_second > 0,
                "fixture throughput must be positive"
            ),
            _ => {}
        }
        Ok(())
    }

    fn compatible_reply(&self) -> bool {
        matches!(
            (self.protocol, &self.reply),
            (
                Protocol::ResponsesHttp
                    | Protocol::Chat
                    | Protocol::Gemini(_)
                    | Protocol::Models
                    | Protocol::Files,
                Reply::RawHttp(_)
            ) | (
                Protocol::ResponsesWebSocket,
                Reply::WebSocket(_) | Reply::WebSocketScript(_) | Reply::WebSocketHandshake { .. }
            ) | (
                Protocol::ResponsesHttp | Protocol::Chat,
                Reply::Sse(_)
                    | Reply::PacedEvents { .. }
                    | Reply::PacedSse { .. }
                    | Reply::PacedBody { .. }
                    | Reply::HangingSse(_)
                    | Reply::GatedSse { .. }
                    | Reply::SegmentedSse { .. }
                    | Reply::Json(_)
                    | Reply::JsonStatus { .. }
                    | Reply::HttpError { .. }
                    | Reply::HttpErrorWithRetryAfter { .. }
            ) | (
                Protocol::Gemini(_),
                Reply::Sse(_) | Reply::JsonStatus { .. }
            ) | (Protocol::Models, Reply::Json(_) | Reply::JsonStatus { .. })
                | (
                    Protocol::Files,
                    Reply::Json(_)
                        | Reply::HttpError { .. }
                        | Reply::HttpErrorWithRetryAfter { .. }
                )
        )
    }
}
