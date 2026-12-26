use pl_model_wire::{
    files::json_fits, provider_error::invalid_request, wire_codec::EncodeHttpRequestInput,
};
use pl_protocol::Result;
use serde_json::{Map, Value};

use crate::{models, upload};

pub(crate) fn body_policy(
    input: &EncodeHttpRequestInput<'_>,
    body: &mut Map<String, Value>,
) -> Result<()> {
    let invalid = |message| invalid_request(message).into();
    let sent_model = body.get("model").and_then(Value::as_str);
    let adaptive_only = [Some(input.model.metadata.model_id.as_str()), sent_model]
        .into_iter()
        .flatten()
        .any(|id| models::MODEL_IDS.contains(&id));
    if adaptive_only {
        if input
            .request
            .reasoning
            .as_ref()
            .and_then(|reasoning| reasoning.effort.as_deref())
            .is_some_and(|effort| !models::EFFORTS.contains(&effort))
            || body.get("reasoning_effort").is_some_and(|effort| {
                !effort
                    .as_str()
                    .is_some_and(|value| models::EFFORTS.contains(&value))
            })
            || body.get("thinking").is_some_and(|thinking| {
                thinking.get("type").and_then(Value::as_str) != Some("adaptive")
            })
            || body
                .get("reasoning_split")
                .is_some_and(|split| split.as_bool() != Some(true))
        {
            return Err(invalid(
                "MiniMax M4 and M3.1 Flash require adaptive thinking and a supported reasoning effort",
            ));
        }
        body.entry("reasoning_effort")
            .or_insert_with(|| Value::from("max"));
    }
    let tool_choice = body.get("tool_choice").and_then(Value::as_str);
    let disable_tools = input.request.tool_choice == "none" || tool_choice == Some("none");
    if matches!(tool_choice, Some("auto" | "none")) {
        // MiniMax documents function tools, but not the separate selection control.
        body.remove("tool_choice");
    }
    if disable_tools {
        // Omit available tools, not the tool calls and results recorded in messages.
        body.remove("tools");
    }
    if [
        "tool_choice",
        "parallel_tool_calls",
        "tool_stream",
        "max_tokens",
    ]
    .into_iter()
    .any(|key| body.contains_key(key))
    {
        return Err(invalid("unsupported MiniMax Chat request control"));
    }
    if body.get("stream").and_then(Value::as_bool) != Some(true)
        || body
            .get("stream_options")
            .and_then(|options| options.get("include_usage"))
            .and_then(Value::as_bool)
            != Some(true)
    {
        return Err(invalid("MiniMax Chat requires streaming with usage"));
    }
    let urls = body
        .get("messages")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|message| message.get("content").and_then(Value::as_array))
        .flatten()
        .filter_map(|part| part.pointer("/video_url/url").and_then(Value::as_str));
    for (scheme, reference) in urls.filter_map(|url| url.split_once(':')) {
        if !scheme.eq_ignore_ascii_case("mm_file") {
            continue;
        }
        if !upload::is_official(input.endpoint)
            || input.endpoint.service_capabilities.files != upload::FILE_UPLOAD.id
        {
            return Err(invalid(
                "MiniMax file references require an official MiniMax endpoint",
            ));
        }
        if !reference.strip_prefix("//").is_some_and(|id| {
            id.parse::<i64>().is_ok_and(|number| number > 0)
                && input.request.wire_parts.values().any(|part| {
                    part.provider_file_id() == Some(id)
                        && part
                            .value(pl_model_wire::protocol::WireApi::ChatCompletions)
                            .is_ok_and(|value| {
                                value
                                    .get("video_url")
                                    .and_then(|part| part.get("url"))
                                    .and_then(Value::as_str)
                                    .and_then(|url| url.strip_prefix("mm_file://"))
                                    == Some(id)
                            })
                })
        }) {
            return Err(invalid(
                "MiniMax file references must come from this request's prepared video",
            ));
        }
    }
    if !json_fits(body, models::REQUEST_BYTES) {
        return Err(invalid(
            "MiniMax Chat request exceeds 128 MB after JSON encoding",
        ));
    }
    Ok(())
}
