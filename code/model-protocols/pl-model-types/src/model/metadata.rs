use super::{ModelCapabilities, ModelParameter};
use serde::{Deserialize, Serialize};

/// 可供目录、预算和能力筛选共用的事实，不包含供应商的报文结构。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ModelMetadata {
    pub model_id: String,
    pub display_name: String,
    pub description: Option<String>,
    pub context_window: Option<u64>,
    pub max_context_window: Option<u64>,
    pub auto_compact_token_limit: Option<u64>,
    pub truncation_policy: TruncationPolicy,
    pub supports_parallel_tool_calls: Option<bool>,
    pub instructions: String,
}

/// 仅开放跨协议查询需要的只读视图。绑定和价格由各自的所有者提供。
pub trait ModelInfo {
    fn metadata(&self) -> &ModelMetadata;
    fn capabilities(&self) -> &ModelCapabilities;
    fn parameters(&self) -> &[ModelParameter];
    fn max_output_tokens(&self) -> Option<u64>;
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TruncationPolicy {
    pub mode: TruncationMode,
    pub limit: u64,
}

impl Default for TruncationPolicy {
    fn default() -> Self {
        Self {
            mode: TruncationMode::Bytes,
            limit: 10_000,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TruncationMode {
    Bytes,
    Tokens,
}
