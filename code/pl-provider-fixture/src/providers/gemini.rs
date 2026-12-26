use crate::transport::{SseEnd, sse_reply};
use axum::response::Response;
use pl_model_gemini_schema::{
    content::{Content, FunctionCall, Part, Role},
    request::{FunctionCallingMode, GenerateContent, GenerationConfig, ThinkingConfig},
    response::{Candidate, GenerateResponse, UsageMetadata},
};
use serde_json::{Map, Value, json};
use tokio_util::sync::CancellationToken;

use super::{
    ANSWER, Model, Provider, Rejection, TOOL_CALL_ID, TOOL_NAME, TOOL_RESULT,
    request::{Generation, ToolHistory, nonempty, parse},
};

const SIGNATURE: &str = "Zml4dHVyZS10aG91Z2h0LXNpZ25hdHVyZQ==";

pub(super) fn decode(model: &str, body: &[u8]) -> Result<Generation, Rejection> {
    let request: GenerateContent = parse(body)?;
    if !request_valid(&request) {
        return Err(Rejection::InvalidRequest);
    }
    let use_tools = request
        .tools
        .iter()
        .flat_map(|tool| &tool.function_declarations)
        .any(|tool| tool.name == TOOL_NAME);
    let tool_result = fixture_result(&request)?;
    Ok(Generation {
        model: model.to_owned(),
        stream: true,
        include_usage: true,
        use_tools,
        tool_result,
        compaction: false,
    })
}

fn request_valid(request: &GenerateContent) -> bool {
    !request.contents.is_empty()
        && request.contents.iter().all(content_valid)
        && request
            .system_instruction
            .as_ref()
            .is_none_or(|system| !system.parts.is_empty())
        && request
            .tools
            .iter()
            .flat_map(|tool| &tool.function_declarations)
            .all(|tool| nonempty(&tool.name))
        && (request.tools.is_empty() == request.tool_config.is_none())
        && request.tool_config.as_ref().is_none_or(|tool| {
            let config = &tool.function_calling_config;
            config.mode != FunctionCallingMode::Auto
                && config.stream_function_call_arguments != Some(true)
        })
        && request
            .generation_config
            .as_ref()
            .is_none_or(generation_config_valid)
}

fn content_valid(content: &Content) -> bool {
    !content.parts.is_empty()
        && content
            .parts
            .iter()
            .all(|part| part_valid(part, content.role))
}

fn part_valid(part: &Part, role: Role) -> bool {
    match part {
        Part::Text {
            thought,
            thought_signature,
            ..
        } => {
            (thought.as_ref() != Some(&true) || role == Role::Model)
                && thought_signature.as_deref().is_none_or(nonempty)
        }
        Part::FunctionCall { function_call, .. } => {
            role == Role::Model && nonempty(&function_call.name)
        }
        Part::FunctionResponse { function_response } => {
            role == Role::User && nonempty(&function_response.name)
        }
        Part::InlineData { inline_data } => {
            nonempty(&inline_data.mime_type) && nonempty(&inline_data.data)
        }
        Part::FileData { file_data } => {
            nonempty(&file_data.mime_type) && nonempty(&file_data.file_uri)
        }
    }
}

fn generation_config_valid(config: &GenerationConfig) -> bool {
    config.candidate_count.is_none_or(|count| count == 1)
        && config
            .max_output_tokens
            .is_none_or(|count| count > 0 && count <= 65_536)
        && config.stream_function_call_arguments != Some(true)
        && config
            .thinking_config
            .as_ref()
            .is_none_or(thinking_config_valid)
}

fn thinking_config_valid(config: &ThinkingConfig) -> bool {
    config.thinking_level.as_deref().is_none_or(nonempty)
        && config.thinking_budget.is_none_or(|budget| budget >= -1)
        && (config.include_thoughts.is_some()
            || config.thinking_level.is_some()
            || config.thinking_budget.is_some())
}

fn fixture_result(request: &GenerateContent) -> Result<bool, Rejection> {
    let mut history = ToolHistory::default();
    for part in request.contents.iter().flat_map(|content| &content.parts) {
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
    history.completed()
}

pub(super) fn reply(
    provider: &Provider,
    model: &Model,
    request: &Generation,
    stopping: CancellationToken,
) -> Result<Response, Rejection> {
    let output = if request.returns_tool_call(provider.behavior)? {
        Part::FunctionCall {
            function_call: FunctionCall {
                name: TOOL_NAME.into(),
                id: Some(TOOL_CALL_ID.into()),
                args: Map::from_iter([("targets".into(), json!(["one", "two"]))]),
            },
            thought_signature: Some(SIGNATURE.into()),
        }
    } else {
        Part::text(ANSWER)
    };
    let mut parts = Vec::new();
    if model.reasoning {
        parts.push(Part::Text {
            text: "Fixture Gemini thought.".into(),
            thought: Some(true),
            thought_signature: None,
        });
    }
    parts.push(output);
    let thoughts = if model.reasoning { 3 } else { 0 };
    let response: GenerateResponse = GenerateResponse {
        response_id: Some("fixture-gemini-response".into()),
        model_version: Some(model.wire_name().into()),
        candidates: Some(vec![Candidate {
            content: Some(Content {
                role: Role::Model,
                parts,
            }),
            finish_reason: Some("STOP".into()),
            finish_message: None,
            index: None,
        }]),
        prompt_feedback: None,
        usage_metadata: Some(UsageMetadata {
            prompt_token_count: Some(12),
            candidates_token_count: Some(8 - thoughts),
            thoughts_token_count: Some(thoughts),
            total_token_count: Some(20),
            ..UsageMetadata::default()
        }),
    };
    Ok(sse_reply(
        vec![serde_json::to_value(response).expect("fixture Gemini event serializes")],
        SseEnd::Eof,
        stopping,
    ))
}
