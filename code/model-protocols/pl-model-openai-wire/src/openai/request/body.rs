use pl_model_openai_schema::request::ToolFormat as WireToolFormat;
use pl_model_wire::completion::{CompletionRequest, ToolFormat};
use pl_model_wire::model::info::ModelSpec;
use serde_json::{Map, Value};

pub(super) fn project_tool_format(format: &ToolFormat) -> WireToolFormat {
    match format {
        ToolFormat::Text => WireToolFormat::Text,
        ToolFormat::Grammar { syntax, definition } => WireToolFormat::Grammar {
            syntax: syntax.clone(),
            definition: definition.clone(),
        },
    }
}

/// 注入 base body 后应用 parameter wire 与 service_tier，完成 OpenAI 请求体动态字段组装。
pub(super) fn finalize_body(
    body: &mut Map<String, Value>,
    model: &ModelSpec,
    request: &CompletionRequest,
) {
    pl_model_wire::completion::request_support::finalize_body(body, model, &request.reasoning);
    if let Some(tier) = &request.service_tier {
        body.insert("service_tier".into(), Value::String(tier.clone()));
    }
}
