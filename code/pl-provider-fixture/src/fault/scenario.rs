use anyhow::{Context, Result, ensure};
use axum::http::StatusCode;
use serde::Deserialize;
use serde_json::Value;
use tokio_util::sync::CancellationToken;
use tungstenite::protocol::frame::coding::CloseCode;

use super::http::HttpReplySpec;
use crate::{Protocol, Reply, Step, WebSocketAction};

/// A sequence of strictly matched replies, ready to run on the fixture server.
#[derive(Debug)]
pub struct Scenario {
    steps: Vec<Step>,
}

impl Scenario {
    /// Parses and validates every step before the fixture listens.
    ///
    /// # Errors
    ///
    /// Returns a parse or validation error identifying the invalid declaration.
    pub fn from_json(json: &[u8]) -> Result<Self> {
        let spec: ScenarioSpec = serde_json::from_slice(json).context("parse fault scenario")?;
        ensure!(!spec.steps.is_empty(), "fault scenario requires a step");
        let steps = spec
            .steps
            .into_iter()
            .enumerate()
            .map(|(index, step)| {
                step.compile(index)
                    .with_context(|| format!("invalid fault scenario step {}", index + 1))
            })
            .collect::<Result<_>>()?;
        Ok(Self { steps })
    }

    /// Returns the steps for the ordinary fixture server and its request report.
    pub fn into_steps(self) -> Vec<Step> {
        self.steps
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ScenarioSpec {
    steps: Vec<StepSpec>,
}

#[derive(Deserialize)]
#[serde(tag = "transport", rename_all = "snake_case", deny_unknown_fields)]
enum StepSpec {
    ResponsesHttp {
        request: RequestSpec,
        reply: HttpReplySpec,
    },
    Chat {
        request: RequestSpec,
        reply: HttpReplySpec,
    },
    #[serde(rename = "responses_websocket")]
    ResponsesWebSocket {
        request: RequestSpec,
        frames: Vec<FrameSpec>,
    },
    #[serde(rename = "websocket_handshake")]
    WebSocketHandshake { status: u16 },
}

impl StepSpec {
    fn compile(self, index: usize) -> Result<Step> {
        Ok(match self {
            Self::ResponsesHttp { request, reply } => request.step(
                Protocol::ResponsesHttp,
                index,
                Reply::RawHttp(reply.compile()?),
            ),
            Self::Chat { request, reply } => {
                request.step(Protocol::Chat, index, Reply::RawHttp(reply.compile()?))
            }
            Self::ResponsesWebSocket { request, frames } => {
                let actions = compile_actions(frames)?;
                request.step(
                    Protocol::ResponsesWebSocket,
                    index,
                    Reply::WebSocketScript(actions),
                )
            }
            Self::WebSocketHandshake { status } => {
                let code = StatusCode::from_u16(status)?;
                ensure!(
                    code.is_client_error() || code.is_server_error(),
                    "handshake rejection requires a 4xx or 5xx HTTP status"
                );
                Step::exact(
                    Protocol::ResponsesWebSocket,
                    Value::Null,
                    Reply::WebSocketHandshake { status },
                )
            }
        })
    }
}

fn compile_actions(frames: Vec<FrameSpec>) -> Result<Vec<WebSocketAction>> {
    let Some((_, prefix)) = frames.split_last() else {
        anyhow::bail!("WebSocket script requires a frame or a fault");
    };
    ensure!(
        prefix
            .iter()
            .all(|frame| matches!(frame, FrameSpec::Text { .. })),
        "WebSocket close, disconnect and hang must be the final action"
    );
    frames.into_iter().map(FrameSpec::compile).collect()
}

#[derive(Deserialize)]
#[serde(tag = "match", rename_all = "snake_case", deny_unknown_fields)]
enum RequestSpec {
    Prompt { text: String },
    Exact { body: Value },
}

impl RequestSpec {
    fn step(self, protocol: Protocol, index: usize, reply: Reply) -> Step {
        match self {
            Self::Prompt { text } => Step::prompt(protocol, text, index, reply),
            Self::Exact { body } => Step::exact(protocol, body, reply),
        }
    }
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
enum FrameSpec {
    Text { text: String },
    Close { code: u16, reason: String },
    Disconnect,
    Hang,
}

impl FrameSpec {
    fn compile(self) -> Result<WebSocketAction> {
        Ok(match self {
            Self::Text { text } => WebSocketAction::RawText(text),
            Self::Close { code, reason } => {
                let kind = CloseCode::from(code);
                ensure!(
                    kind.is_allowed() && kind != CloseCode::Extension,
                    "invalid WebSocket server close code {code}"
                );
                ensure!(
                    reason.len() <= 123,
                    "WebSocket close reason exceeds 123 bytes"
                );
                WebSocketAction::Close { code, reason }
            }
            Self::Disconnect => WebSocketAction::Disconnect,
            Self::Hang => WebSocketAction::Barrier {
                reached: CancellationToken::new(),
                release: CancellationToken::new(),
            },
        })
    }
}
