//! 模型家族预设，封装同 provider 模型共享的元数据。
//!
//! 参见 design/06-model.md 6.9 节。同 provider 的模型共享 capabilities、
//! truncation_policy、effort 参数声明和 base body。具体模型实例通过差异字段
//! （model_id、display_name、context_window 等）从 family 派生，避免在
//! `default_models` 中为每个模型重复构造完整 `CatalogModel`。

use crate::model::StandardTariff;
use crate::model::capabilities::ModelCapabilities;
use crate::model::info::{CatalogModel, ModelRequestProfile, ModelTransportProfile};
use crate::model::parameter::ModelParameter;
/// 同一 provider 内共享元数据的模型家族预设。
///
/// 封装同 provider 模型共享的 capabilities、truncation_policy、parameters、
/// request_profile 等。具体模型实例通过 [`instantiate`](Self::instantiate)
/// 用差异字段派生。
#[derive(Debug, Clone)]
pub struct ModelFamily {
    pub capabilities: ModelCapabilities,
    pub metadata: super::ModelMetadata,
    /// 共享的可调参数声明（如 effort）。
    pub parameters: Vec<ModelParameter>,
    pub transport: ModelTransportProfile,
    /// 共享的请求 profile（含 base body，如 DeepSeek 的 `thinking.type = enabled`）。
    pub request_profile: ModelRequestProfile,
}

/// 家族内单个具体模型的差异字段，[`ModelFamily::instantiate`] 的输入。
#[derive(Debug, Clone)]
pub struct ModelInstanceSpec {
    pub provider_id: &'static str,
    pub model_id: &'static str,
    pub display_name: &'static str,
    pub description: &'static str,
    pub context_window: u64,
    pub max_context_window: u64,
    pub max_output_tokens: Option<u64>,
    pub standard_tariffs: Vec<StandardTariff>,
}

impl ModelFamily {
    /// Add document input supported by this Responses endpoint. Codex's text/image
    /// modalities describe the model, while this profile describes its file service.
    pub fn with_responses_files(
        mut self,
        media_types: &[&str],
        order: super::MediaSendOrder,
    ) -> Self {
        let mut file = super::ModelInputCapability::media(
            super::ModelModality::File,
            vec![
                super::ModelInputSource::Local,
                super::ModelInputSource::RemoteUrl,
            ],
        );
        file.limits.media_types = media_types.iter().copied().map(str::to_owned).collect();
        self.capabilities.input.push(file);
        self.request_profile.media.push(super::media_profile(
            super::ModelModality::File,
            super::MediaWireFormat::ResponsesInputFile,
            order,
        ));
        self
    }

    /// 用差异字段实例化一个具体 `CatalogModel`。
    pub fn instantiate(&self, spec: ModelInstanceSpec) -> CatalogModel {
        let ModelInstanceSpec {
            provider_id,
            model_id,
            display_name,
            description,
            context_window,
            max_context_window,
            max_output_tokens,
            standard_tariffs,
        } = spec;
        let mut model = CatalogModel::compatible(model_id);
        model.spec.metadata = super::ModelMetadata {
            model_id: model_id.into(),
            display_name: display_name.into(),
            description: Some(description.into()),
            context_window: Some(context_window),
            max_context_window: Some(max_context_window),
            ..self.metadata.clone()
        };
        model.spec.max_output_tokens = max_output_tokens;
        model.spec.capabilities = self.capabilities.clone();
        model.spec.binding.request = self.request_profile.clone();
        model.spec.binding.set_transport(self.transport.clone());
        model.rates.identity =
            Some(super::CanonicalModelId::new(provider_id, model_id).expect("catalog identity"));
        model.rates.standard_tariffs = standard_tariffs;
        model.spec.parameters.clone_from(&self.parameters);
        model
    }
}
