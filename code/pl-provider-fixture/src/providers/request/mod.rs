mod chat;
mod responses;

use axum::{body::Bytes, extract::Request, http::header};
use serde::Deserialize;
use serde_json::{Map, Value};

use super::{Behavior, Dialect, Operation, Rejection, TOOL_CALL_ID, TOOL_NAME, TOOL_RESULT};

pub(super) const MAX_BODY: usize = 64 * 1024 * 1024;

pub(super) struct Generation {
    pub model: String,
    pub stream: bool,
    pub include_usage: bool,
    pub use_tools: bool,
    pub tool_result: bool,
    pub compaction: bool,
}

impl Generation {
    pub fn returns_tool_call(&self, behavior: Behavior) -> Result<bool, Rejection> {
        if !matches!(behavior, Behavior::ToolRoundTrip) {
            return Ok(false);
        }
        if !self.use_tools {
            return Err(Rejection::InvalidRequest);
        }
        Ok(!self.tool_result)
    }
}

pub(super) fn decode(
    operation: Operation,
    dialect: Dialect,
    path_model: Option<&str>,
    body: &[u8],
) -> Result<Generation, Rejection> {
    match operation {
        Operation::ChatCompletions => chat::decode(dialect, body),
        Operation::ResponsesHttp => responses::decode(operation, dialect, body, None),
        Operation::Gemini => {
            super::gemini::decode(path_model.ok_or(Rejection::InvalidRequest)?, body)
        }
        Operation::Images => parse::<Images>(body)?.validate(),
        _ => Err(Rejection::InvalidRequest),
    }
}

pub(super) struct Continuation<'a> {
    pub response_id: String,
    pub model: &'a str,
    pub awaiting_tool: bool,
}

pub(super) fn decode_websocket(
    dialect: Dialect,
    body: &[u8],
    previous: Option<&Continuation<'_>>,
) -> Result<Generation, Rejection> {
    responses::decode(Operation::ResponsesWebSocket, dialect, body, previous)
}

#[derive(Default)]
pub(super) struct ToolHistory {
    pending: bool,
    returned: bool,
}

impl ToolHistory {
    pub fn new(awaiting_tool: bool) -> Self {
        Self {
            pending: awaiting_tool,
            returned: false,
        }
    }

    pub fn call(&mut self, id: Option<&str>, name: &str) -> Result<(), Rejection> {
        if id != Some(TOOL_CALL_ID) && name != TOOL_NAME {
            return Ok(());
        }
        if self.pending || id != Some(TOOL_CALL_ID) || name != TOOL_NAME {
            return Err(Rejection::InvalidRequest);
        }
        self.pending = true;
        Ok(())
    }

    pub fn result(
        &mut self,
        id: Option<&str>,
        name: Option<&str>,
        matches_result: bool,
    ) -> Result<(), Rejection> {
        if id != Some(TOOL_CALL_ID) && name != Some(TOOL_NAME) && !matches_result {
            return Ok(());
        }
        if !self.pending
            || id != Some(TOOL_CALL_ID)
            || name.is_some_and(|name| name != TOOL_NAME)
            || !matches_result
        {
            return Err(Rejection::InvalidRequest);
        }
        self.pending = false;
        self.returned = true;
        Ok(())
    }

    pub fn completed(self) -> Result<bool, Rejection> {
        if self.pending {
            return Err(Rejection::InvalidRequest);
        }
        Ok(self.returned)
    }
}

pub(super) async fn json_body(request: Request) -> Result<Bytes, Rejection> {
    let json = request
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|header| header.to_str().ok())
        .and_then(|mime| mime.split(';').next())
        .is_some_and(|mime| mime.trim().eq_ignore_ascii_case("application/json"));
    if !json {
        return Err(Rejection::InvalidRequest);
    }
    axum::body::to_bytes(request.into_body(), MAX_BODY)
        .await
        .map_err(|_| Rejection::InvalidRequest)
}

pub(super) fn parse<T: serde::de::DeserializeOwned>(body: &[u8]) -> Result<T, Rejection> {
    // A serde diagnostic can contain an untrusted field name or value.
    serde_json::from_slice(body).map_err(|_| Rejection::InvalidRequest)
}

#[derive(Deserialize)]
struct Images {
    model: String,
    prompt: String,
    n: Option<u64>,
    #[serde(default)]
    stream: bool,
}

impl Images {
    fn validate(self) -> Result<Generation, Rejection> {
        if !nonempty(&self.model)
            || !nonempty(&self.prompt)
            || self.n.is_some_and(|n| n != 1)
            || self.stream
        {
            return Err(Rejection::InvalidRequest);
        }
        Ok(Generation {
            model: self.model,
            stream: false,
            include_usage: false,
            use_tools: false,
            tool_result: false,
            compaction: false,
        })
    }
}

fn sampling_valid(temperature: Option<f64>, top_p: Option<f64>) -> bool {
    temperature.is_none_or(|value| (0.0..=2.0).contains(&value))
        && top_p.is_none_or(|value| (0.0..=1.0).contains(&value))
}

fn tool_choice_valid(choice: Option<&Value>) -> bool {
    choice.is_none_or(|choice| {
        matches!(choice.as_str(), Some("auto" | "none" | "required"))
            || choice.as_object().is_some_and(|choice| {
                choice
                    .get("type")
                    .and_then(Value::as_str)
                    .is_some_and(nonempty)
            })
    })
}

pub(super) fn nonempty(text: &str) -> bool {
    !text.trim().is_empty()
}

fn object_arguments(text: &str) -> bool {
    serde_json::from_str::<Map<String, Value>>(text).is_ok()
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Thinking {
    #[serde(rename = "type")]
    kind: String,
    #[serde(rename = "clear_thinking")]
    _clear_thinking: Option<bool>,
}

impl Thinking {
    fn valid(&self) -> bool {
        matches!(self.kind.as_str(), "enabled" | "disabled" | "adaptive")
    }
}

#[derive(Deserialize)]
struct FunctionTool {
    name: String,
    #[serde(rename = "parameters")]
    _parameters: Map<String, Value>,
}

#[derive(Deserialize)]
struct CustomTool {
    name: String,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Content {
    Text(String),
    Parts(Vec<Part>),
}

impl Content {
    fn valid(&self) -> bool {
        match self {
            Self::Text(_) => true,
            Self::Parts(parts) => !parts.is_empty() && parts.iter().all(Part::valid),
        }
    }

    fn fixture_result(&self) -> bool {
        match self {
            Self::Text(text) => text == TOOL_RESULT,
            Self::Parts(parts) => parts.iter().any(|part| matches!(
                part,
                Part::Text { text } | Part::InputText { text } | Part::OutputText { text } if text == TOOL_RESULT
            )),
        }
    }
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum Part {
    Text {
        text: String,
    },
    InputText {
        text: String,
    },
    OutputText {
        text: String,
    },
    ImageUrl {
        image_url: UrlPart,
    },
    VideoUrl {
        video_url: UrlPart,
    },
    InputImage {
        image_url: Option<String>,
        file_id: Option<String>,
    },
    InputAudio {
        input_audio: AudioPart,
    },
    InputFile {
        file_id: Option<String>,
        file_data: Option<String>,
        file_url: Option<String>,
    },
}

impl Part {
    fn valid(&self) -> bool {
        match self {
            Self::Text { .. } | Self::InputText { .. } | Self::OutputText { .. } => true,
            Self::ImageUrl { image_url } => nonempty(&image_url.url),
            Self::VideoUrl { video_url } => nonempty(&video_url.url),
            Self::InputImage { image_url, file_id } => one_reference(&[image_url, file_id]),
            Self::InputAudio { input_audio } => {
                nonempty(&input_audio.data) && matches!(input_audio.format.as_str(), "wav" | "mp3")
            }
            Self::InputFile {
                file_id,
                file_data,
                file_url,
            } => one_reference(&[file_id, file_data, file_url]),
        }
    }
}

fn one_reference(values: &[&Option<String>]) -> bool {
    values
        .iter()
        .filter(|value| value.as_deref().is_some_and(nonempty))
        .count()
        == 1
}

#[derive(Deserialize)]
struct UrlPart {
    url: String,
}

#[derive(Deserialize)]
struct AudioPart {
    data: String,
    format: String,
}
