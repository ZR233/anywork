//! Provider 远程上下文压缩请求与响应。

use crate::completion::ModelContextItem;
use crate::model::InferenceAccounting;

/// 统一的 provider 压缩请求。
#[derive(Debug, Clone)]
pub struct ModelCompactionRequest {
    pub prefix: super::CompletionRequest,
}

/// Provider 完成远程压缩后返回的替换历史。
#[derive(Debug, Clone)]
pub struct ModelCompactionResponse {
    pub input: Vec<ModelContextItem>,
    pub accounting: InferenceAccounting,
    pub model_observation: Option<crate::completion::InferenceModelObservation>,
    pub timing: Option<crate::completion::InferenceTiming>,
}

/// Extracts the single native checkpoint returned by a remote v2 compaction adapter.
///
/// # Errors
/// Rejects missing or ambiguous checkpoints instead of silently continuing with empty context.
pub fn remote_compaction_checkpoint(
    output: Vec<crate::completion::ModelContextItem>,
) -> Result<crate::completion::ModelContextItem, pl_protocol::PureError> {
    let mut checkpoints = output
        .into_iter()
        .filter(crate::completion::ModelContextItem::is_compaction);
    let first = checkpoints.next().ok_or_else(|| {
        crate::provider_error::protocol_failure(
            pl_protocol::ProviderFailureStage::Stream,
            "remote compaction returned no checkpoint",
        )
    })?;
    if checkpoints.next().is_some() {
        return Err(crate::provider_error::protocol_failure(
            pl_protocol::ProviderFailureStage::Stream,
            "remote compaction returned multiple checkpoints",
        )
        .into());
    }
    Ok(first)
}
