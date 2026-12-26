use crate::transport::{SseEnd, sse_reply};
use axum::response::Response;
use serde::Deserialize;
use serde_json::{Map, Value, json};
use tokio_util::sync::CancellationToken;

use super::{
    ANSWER, Model, Provider, Rejection, TOOL_CALL_ID, TOOL_NAME, TOOL_RESULT,
    request::{Generation, ToolHistory, nonempty, parse},
};

const SIGNATURE: &str = "Zml4dHVyZS10aG91Z2h0LXNpZ25hdHVyZQ==";

pub(super) fn decode(model: &str, body: &[u8]) -> Result<Generation, Rejection> {
    let request: GenerateContent = parse(body)?;
    if !request.valid() {
        return Err(Rejection::InvalidRequest);
    }
    let use_tools = request
        .tools
        .iter()
        .flat_map(|tool| &tool.function_declarations)
        .any(|tool| tool.name == TOOL_NAME);
    let tool_result = request.fixture_result()?;
    Ok(Generation {
        model: model.to_owned(),
        stream: true,
        include_usage: true,
        use_tools,
        tool_result,
        compaction: false,
    })
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct GenerateContent {
    contents: Vec<Content>,
    system_instruction: Option<SystemInstruction>,
    #[serde(default)]
    tools: Vec<Tool>,
    tool_config: Option<ToolConfig>,
    generation_config: Option<GenerationConfig>,
}

impl GenerateContent {
    fn valid(&self) -> bool {
        !self.contents.is_empty()
            && self.contents.iter().all(Content::valid)
            && self
                .system_instruction
                .as_ref()
                .is_none_or(|system| !system.parts.is_empty())
            && self
                .tools
                .iter()
                .flat_map(|tool| &tool.function_declarations)
                .all(|tool| nonempty(&tool.name))
            && (self.tools.is_empty() == self.tool_config.is_none())
            && self.tool_config.as_ref().is_none_or(ToolConfig::valid)
            && self
                .generation_config
                .as_ref()
                .is_none_or(GenerationConfig::valid)
    }

    fn fixture_result(&self) -> Result<bool, Rejection> {
        let mut history = ToolHistory::default();
        for content in &self.contents {
            for part in &content.parts {
                match part {
                    Part::FunctionCall {
                        function_call,
                        thought_signature,
                    } => {
                        if function_call.name == TOOL_NAME
                            && thought_signature.as_deref() != Some(SIGNATURE)
                        {
                            return Err(Rejection::InvalidRequest);
                        }
                        history.call(function_call.id.as_deref(), &function_call.name)?;
                    }
                    Part::FunctionResponse { function_response } => {
                        let output = function_response
                            .response
                            .get("result")
                            .and_then(Value::as_str);
                        history.result(
                            function_response.id.as_deref(),
                            Some(&function_response.name),
                            output == Some(TOOL_RESULT),
                        )?;
                    }
                    _ => {}
                }
            }
        }
        history.completed()
    }
}

#[derive(Deserialize)]
struct SystemInstruction {
    parts: Vec<SystemText>,
}

#[derive(Deserialize)]
struct SystemText {
    #[serde(rename = "text")]
    _text: String,
}

#[derive(Deserialize)]
struct Content {
    role: Role,
    parts: Vec<Part>,
}

impl Content {
    fn valid(&self) -> bool {
        !self.parts.is_empty() && self.parts.iter().all(|part| part.valid(self.role))
    }
}

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Role {
    User,
    Model,
}

#[derive(Deserialize)]
#[serde(untagged, rename_all_fields = "camelCase", deny_unknown_fields)]
enum Part {
    Text {
        #[serde(rename = "text")]
        _text: String,
        thought: Option<bool>,
        thought_signature: Option<String>,
    },
    FunctionCall {
        function_call: FunctionCall,
        thought_signature: Option<String>,
    },
    FunctionResponse {
        function_response: FunctionResponse,
    },
    InlineData {
        inline_data: InlineData,
    },
    FileData {
        file_data: FileData,
    },
}

impl Part {
    fn valid(&self, role: Role) -> bool {
        match self {
            Self::Text {
                thought,
                thought_signature,
                ..
            } => {
                (thought.as_ref() != Some(&true) || matches!(role, Role::Model))
                    && thought_signature.as_deref().is_none_or(nonempty)
            }
            Self::FunctionCall { function_call, .. } => {
                matches!(role, Role::Model) && nonempty(&function_call.name)
            }
            Self::FunctionResponse { function_response } => {
                matches!(role, Role::User) && nonempty(&function_response.name)
            }
            Self::InlineData { inline_data } => {
                nonempty(&inline_data.mime_type) && nonempty(&inline_data.data)
            }
            Self::FileData { file_data } => {
                nonempty(&file_data.mime_type) && nonempty(&file_data.file_uri)
            }
        }
    }
}

#[derive(Deserialize)]
struct FunctionCall {
    name: String,
    id: Option<String>,
    #[serde(rename = "args")]
    _args: Map<String, Value>,
}

#[derive(Deserialize)]
struct FunctionResponse {
    name: String,
    id: Option<String>,
    response: Map<String, Value>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct InlineData {
    mime_type: String,
    data: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct FileData {
    mime_type: String,
    file_uri: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Tool {
    function_declarations: Vec<FunctionDeclaration>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct FunctionDeclaration {
    name: String,
    #[serde(rename = "description")]
    _description: String,
    #[serde(rename = "parametersJsonSchema")]
    _parameters: Map<String, Value>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ToolConfig {
    function_calling_config: FunctionCallingConfig,
}

impl ToolConfig {
    fn valid(&self) -> bool {
        matches!(
            self.function_calling_config.mode.as_str(),
            "VALIDATED" | "ANY" | "NONE"
        )
    }
}

#[derive(Deserialize)]
struct FunctionCallingConfig {
    mode: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct GenerationConfig {
    candidate_count: Option<u64>,
    max_output_tokens: Option<u64>,
    stream_function_call_arguments: Option<bool>,
    thinking_config: Option<ThinkingConfig>,
}

impl GenerationConfig {
    fn valid(&self) -> bool {
        self.candidate_count.is_none_or(|count| count == 1)
            && self
                .max_output_tokens
                .is_none_or(|count| count > 0 && count <= 65_536)
            && self.stream_function_call_arguments != Some(true)
            && self
                .thinking_config
                .as_ref()
                .is_none_or(ThinkingConfig::valid)
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ThinkingConfig {
    include_thoughts: Option<bool>,
    thinking_level: Option<String>,
    thinking_budget: Option<i64>,
}

impl ThinkingConfig {
    fn valid(&self) -> bool {
        self.thinking_level.as_deref().is_none_or(nonempty)
            && self.thinking_budget.is_none_or(|budget| budget >= -1)
            && (self.include_thoughts.is_some()
                || self.thinking_level.is_some()
                || self.thinking_budget.is_some())
    }
}

pub(super) fn reply(
    provider: &Provider,
    model: &Model,
    request: &Generation,
    stopping: CancellationToken,
) -> Result<Response, Rejection> {
    let tool_call = request.returns_tool_call(provider.behavior)?;
    let output = if tool_call {
        json!({
            "functionCall": {"name":TOOL_NAME, "id":TOOL_CALL_ID, "args":{"targets":["one","two"]}},
            "thoughtSignature":SIGNATURE
        })
    } else {
        json!({"text": ANSWER})
    };
    let mut parts = Vec::new();
    if model.reasoning {
        parts.push(json!({"text":"Fixture Gemini thought.", "thought":true}));
    }
    parts.push(output);
    let thoughts = if model.reasoning { 3 } else { 0 };
    Ok(sse_reply(
        vec![json!({
            "responseId":"fixture-gemini-response", "modelVersion":model.wire_name(),
            "candidates":[{"content":{"role":"model", "parts":parts}, "finishReason":"STOP"}],
            "usageMetadata":{
                "promptTokenCount":12, "candidatesTokenCount":8 - thoughts,
                "thoughtsTokenCount":thoughts, "totalTokenCount":20
            }
        })],
        SseEnd::Eof,
        stopping,
    ))
}
