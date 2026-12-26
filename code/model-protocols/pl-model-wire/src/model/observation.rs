//! Explicit online fields and their durable acquisition order. Inherited defaults are not observations.
use super::CatalogModel;

pub use pl_model_types::model::{
    ModelMetadataField, ModelObservation, ModelParameterDefaultObservation,
};

/// 从同一账号的本地条目补齐在线目录没有声明的字段。
pub fn apply_field(target: &mut CatalogModel, source: &CatalogModel, field: ModelMetadataField) {
    use ModelMetadataField::*;
    match field {
        DisplayName => {
            target.spec.metadata.display_name = resolve_display_name(source, Some(target))
        }
        Description => target
            .spec
            .metadata
            .description
            .clone_from(&source.spec.metadata.description),
        ContextWindow => target.spec.metadata.context_window = source.spec.metadata.context_window,
        MaxContextWindow => {
            target.spec.metadata.max_context_window = source.spec.metadata.max_context_window
        }
        AutoCompactTokenLimit => {
            target.spec.metadata.auto_compact_token_limit =
                source.spec.metadata.auto_compact_token_limit
        }
        MaxOutputTokens => target.spec.max_output_tokens = source.spec.max_output_tokens,
        DefaultTemperature => target.spec.default_temperature = source.spec.default_temperature,
        Input => target
            .spec
            .capabilities
            .input
            .clone_from(&source.spec.capabilities.input),
        Output => target
            .spec
            .capabilities
            .output
            .clone_from(&source.spec.capabilities.output),
        Streaming => target.spec.capabilities.streaming = source.spec.capabilities.streaming,
        Temperature => target.spec.capabilities.temperature = source.spec.capabilities.temperature,
        Reasoning => target.spec.capabilities.reasoning = source.spec.capabilities.reasoning,
        WebSearch => target.spec.capabilities.web_search = source.spec.capabilities.web_search,
        FunctionCalling => {
            target.spec.capabilities.tools.function_calling =
                source.spec.capabilities.tools.function_calling
        }
        ParallelToolCalls => {
            target.spec.metadata.supports_parallel_tool_calls =
                source.spec.metadata.supports_parallel_tool_calls
        }
        CustomTools => {
            target.spec.capabilities.tools.custom_tools =
                source.spec.capabilities.tools.custom_tools
        }
        FreeformTools => {
            target.spec.capabilities.tools.freeform_tools =
                source.spec.capabilities.tools.freeform_tools
        }
        ProgrammaticToolCalling => {
            target.spec.capabilities.tools.programmatic_tool_calling =
                source.spec.capabilities.tools.programmatic_tool_calling
        }
        PromptCache => target
            .spec
            .capabilities
            .prompt_cache
            .clone_from(&source.spec.capabilities.prompt_cache),
        InstructionSnapshotOverrides => {
            target.spec.capabilities.instruction_snapshot_overrides =
                source.spec.capabilities.instruction_snapshot_overrides
        }
        NativeContextFamily => target
            .spec
            .capabilities
            .native_context_family
            .clone_from(&source.spec.capabilities.native_context_family),
        TruncationPolicy => target
            .spec
            .metadata
            .truncation_policy
            .clone_from(&source.spec.metadata.truncation_policy),
        Parameters => {
            // 参数和专用编码都来自同一账号的精确目录条目。档位独立更新。
            target.spec.parameters.retain(|p| p.name == "service_tier");
            target.spec.parameters.extend(
                source
                    .spec
                    .parameters
                    .iter()
                    .filter(|p| p.name != "service_tier")
                    .cloned(),
            );
        }
        ServiceTiers => {
            target
                .spec
                .parameters
                .retain(|parameter| parameter.name != "service_tier");
            target.spec.parameters.extend(
                source
                    .spec
                    .parameters
                    .iter()
                    .filter(|parameter| parameter.name == "service_tier")
                    .cloned(),
            );
        }
    }
}

/// Resolve a presentation name while distinguishing explicit online names from inherited defaults.
pub fn resolve_display_name(online: &CatalogModel, local: Option<&CatalogModel>) -> String {
    observed_display_name(online)
        .or_else(|| local.and_then(readable_display_name))
        .unwrap_or(&online.spec.metadata.model_id)
        .to_owned()
}

fn observed_display_name(model: &CatalogModel) -> Option<&str> {
    let explicit = model.observation.as_ref().map(|observation| {
        observation
            .fields
            .contains_key(&ModelMetadataField::DisplayName)
    });
    match explicit {
        Some(true) => readable_name(&model.spec.metadata.display_name),
        Some(false) => None,
        // Observation-less models are legacy or caller-constructed values. Preserve their
        // previous non-ID alias behavior; their default ID cannot prove explicit presence.
        None => (!model.spec.metadata.display_name.trim().is_empty()
            && model.spec.metadata.display_name != model.spec.metadata.model_id)
            .then_some(model.spec.metadata.display_name.as_str()),
    }
}

fn readable_display_name(model: &CatalogModel) -> Option<&str> {
    readable_name(&model.spec.metadata.display_name)
}

fn readable_name(name: &str) -> Option<&str> {
    (!name.trim().is_empty()).then_some(name)
}

pub const SHARED_FIELDS: &[ModelMetadataField] = &[
    ModelMetadataField::DisplayName,
    ModelMetadataField::Description,
    ModelMetadataField::ContextWindow,
    ModelMetadataField::MaxContextWindow,
    ModelMetadataField::AutoCompactTokenLimit,
    ModelMetadataField::MaxOutputTokens,
    ModelMetadataField::DefaultTemperature,
    ModelMetadataField::Input,
    ModelMetadataField::Output,
    ModelMetadataField::Streaming,
    ModelMetadataField::Temperature,
    ModelMetadataField::Reasoning,
    ModelMetadataField::WebSearch,
    ModelMetadataField::FunctionCalling,
    ModelMetadataField::ParallelToolCalls,
    ModelMetadataField::CustomTools,
    ModelMetadataField::FreeformTools,
    ModelMetadataField::ProgrammaticToolCalling,
    ModelMetadataField::Parameters,
    ModelMetadataField::ServiceTiers,
    ModelMetadataField::PromptCache,
    ModelMetadataField::InstructionSnapshotOverrides,
    ModelMetadataField::NativeContextFamily,
    ModelMetadataField::TruncationPolicy,
];
