use pl_model_wire::{
    adapter::Adapter,
    discovery::DiscoveryPolicy,
    model::{MediaSendOrder, ProtocolModel},
    protocol::{ApiKeyHeaderScheme, InstructionWireRole},
};

pub const CATALOG: DiscoveryPolicy = DiscoveryPolicy {
    media_send_order: MediaSendOrder::ProviderFileFirst,
    effort_path: |protocol| match protocol {
        ProtocolModel::Responses(_) => "reasoning_effort",
        other => other.effort_path(),
    },
    prepare: Some(|model| {
        model.binding.request.body.remove("thinking");
        if !matches!(
            model.binding.request.protocol,
            ProtocolModel::GeminiGenerateContent(_)
        ) && model
            .parameters
            .iter()
            .any(|p| p.name == "effort" && !p.candidates.is_empty())
        {
            model
                .binding
                .request
                .body
                .insert("thinking".into(), serde_json::json!({"type":"enabled"}));
        }
    }),
    ..DiscoveryPolicy::COMPATIBLE
};

pub static ADAPTER: Adapter = Adapter {
    id: crate::endpoint::ID,
    codec: &pl_model_openai_wire::OpenAiWireCodec::with_responses_body(project_responses),
    error_policy: &crate::error::DeepSeekErrorPolicy,
    api_key_header: ApiKeyHeaderScheme::AuthorizationBearer,
    responses_instruction_role: InstructionWireRole::System,
    discovery: CATALOG,
    discovery_query_params: &[],
    discovery_page_token_param: None,
    files: &pl_model_openai_wire::files::OpenAiFiles::with_upload(
        &crate::upload::FILE_UPLOAD,
        crate::upload::purpose,
    ),
    file_upload: Some(&crate::upload::FILE_UPLOAD),
    prepare_request: None,
    hosted_search_label: Some((crate::endpoint::HOSTED_SEARCH_DIALECT, "deepseek_responses")),
    on_base_url_override: Some(restrict_custom_base_url),
    parse_catalog_page: pl_model_openai_wire::catalog::page,
};

// DeepSeek Responses is stateless. Effort and thinking are selected by the
// model binding; OpenAI's summary request has no corresponding output.
fn project_responses(body: &mut serde_json::Map<String, serde_json::Value>) {
    for field in [
        "store",
        "include",
        "parallel_tool_calls",
        "previous_response_id",
        "conversation",
        "background",
        "metadata",
        "prompt",
        "prompt_cache_key",
        "prompt_cache_retention",
        "context_management",
        "safety_identifier",
        "stream_options",
        "max_tool_calls",
        "service_tier",
        "truncation",
    ] {
        body.remove(field);
    }
    for (field, ignored) in [("reasoning", "summary"), ("text", "verbosity")] {
        if let Some(options) = body
            .get_mut(field)
            .and_then(serde_json::Value::as_object_mut)
        {
            options.remove(ignored);
            if options.is_empty() {
                body.remove(field);
            }
        }
    }
}

fn restrict_custom_base_url(
    capabilities: &mut pl_model_wire::protocol::ProtocolServiceCapabilities,
) {
    if capabilities.web_search.standalone == Some(crate::endpoint::SEARCH_DIALECT) {
        capabilities.web_search.standalone = None;
    }
}

#[test]
fn stateless_responses_keeps_effort_and_format_without_openai_state_controls() {
    use serde_json::json;
    let mut body = json!({"reasoning":{"summary":"auto","effort":"high"},"text":{"verbosity":"low","format":{"type":"text"}},"store":false,"include":[],"parallel_tool_calls":true,"previous_response_id":"foreign","input":[]});
    project_responses(body.as_object_mut().unwrap());
    assert_eq!(
        body,
        json!({"reasoning":{"effort":"high"},"text":{"format":{"type":"text"}},"input":[]})
    );
}
