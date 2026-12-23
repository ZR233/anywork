//! Native remote compaction reuses the complete inference lifecycle and accounting.
use super::{ModelInvocationContext, ModelRuntime};
use crate::completion::ModelContextItem;
use crate::completion::{CompletionFailure, ModelCompactionRequest, ModelCompactionResponse};
use crate::protocol::WireApi;
use pl_protocol::{PureError, Result};
use serde_json::Value;

pub(super) async fn compact_context(
    provider: &ModelRuntime,
    request: ModelCompactionRequest,
    mut context: ModelInvocationContext,
    report: &mut super::invocation::InvocationReport,
) -> std::result::Result<ModelCompactionResponse, CompletionFailure> {
    if provider.endpoint().chatgpt_subscription().is_some()
        || provider.compaction_mode != crate::config::ResolvedCompactionMode::NativeRemoteV2
        || provider.model().extra.binding.transport.protocol != WireApi::Responses
    {
        return Err(PureError::ConfigError(
            "endpoint does not support native remote compaction".into(),
        )
        .into());
    }
    context.purpose = super::invocation_context::InvocationPurpose::RemoteCompaction;
    let response = provider
        .complete_with_report(request.prefix, context, report)
        .await?;
    finish_compaction(response)
}

fn finish_compaction(
    response: crate::completion::CompletionResponse,
) -> std::result::Result<ModelCompactionResponse, CompletionFailure> {
    let model_observation = response.model_observation.clone();
    let accounting = response.accounting;
    let mut checkpoints = response
        .responses_context_items
        .into_iter()
        .filter(|item| item.value.get("type").and_then(Value::as_str) == Some("compaction"));
    let replacement = (|| -> Result<_> {
        let checkpoint = checkpoints.next().ok_or_else(|| {
            PureError::Protocol("remote compaction returned no checkpoint".into())
        })?;
        if checkpoints.next().is_some() {
            return Err(PureError::Protocol(
                "remote compaction returned conflicting checkpoints".into(),
            ));
        }
        parse_output_item(checkpoint.value)?.ok_or_else(|| {
            PureError::Protocol("remote compaction returned an invalid checkpoint".into())
        })
    })()
    .map_err(|source| CompletionFailure {
        recovery_error: None,
        settlements: response.settlements,
        source: Box::new(source),
        accounting: Box::new(accounting.clone()),
        usage_is_terminal: response.usage_is_terminal,
        timing: response.timing.map(Box::new),
        model_observation: model_observation.clone().map(Box::new),
        presentation_items: response.presentation_items,
        partial_progress: Some(Box::new(response.observation.into())),
        cancelled: false,
    })?;
    Ok(ModelCompactionResponse {
        input: vec![replacement],
        accounting,
        timing: response.timing,
        model_observation,
    })
}

fn parse_output_item(item: Value) -> Result<Option<ModelContextItem>> {
    match item.get("type").and_then(Value::as_str) {
        Some("compaction") => {
            let encrypted_content = item
                .get("encrypted_content")
                .and_then(Value::as_str)
                .ok_or_else(|| {
                    PureError::HttpError(
                        "OpenAI compaction item is missing encrypted_content".to_string(),
                    )
                })?;
            if encrypted_content.trim().is_empty() {
                return Err(PureError::Protocol(
                    "remote compaction returned an empty checkpoint".into(),
                ));
            }
            Ok(Some(ModelContextItem::Compaction {
                encrypted_content: encrypted_content.to_string(),
            }))
        }
        _ => Ok(None),
    }
}
