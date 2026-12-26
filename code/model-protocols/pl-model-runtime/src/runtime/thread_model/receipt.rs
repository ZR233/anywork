//! Immutable model-owned provenance and complete normalized responses for history consumers.
use crate::completion::{CompletionPresentationItemKind, CompletionPresentationPartKind};
use crate::{
    completion::CompletionResponse,
    protocol::{ProtocolId, WireApi},
    runtime::ModelRuntime,
};
use pl_model_types::model::{
    ModelError, ModelFailureKind, ModelProgress, ModelStepOutput, ObservedItemKind,
    ObservedPartKind,
};
use serde::{Deserialize, Serialize};

/// Current version of the persisted model failure receipt.
pub const FAILURE_RECEIPT_VERSION: u32 = 8;

/// Version of the prepared-request record owned by this crate.
pub const REQUEST_RECEIPT_VERSION: u32 = 4;

/// Non-secret binding facts selected before execution; diagnostic purpose is not a permission.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelCallBinding {
    pub account_id: String,
    pub model_id: String,
    pub protocol: ProtocolId,
    pub wire_api: WireApi,
    pub isolation: String,
    pub purpose: String,
    /// Context capacity frozen with the bound model before execution; `None` stays unknown.
    ///
    /// Receipts saved before this field existed decode as unknown rather than reading a
    /// current model catalog, and an absent value never falls back to output limits or usage.
    #[serde(default)]
    pub context_window: Option<u64>,
    /// Capacity the bound model itself declares; `None` stays unknown.
    ///
    /// An effective window narrowed by configuration says nothing about the model's own maximum, so
    /// this field is never filled from `context_window`.
    #[serde(default)]
    pub max_context_window: Option<u64>,
    /// Finally resolved automatic compaction threshold of the bound route; `None` stays unknown.
    ///
    /// Requests prepared before this field existed, and auxiliary calls without the owning Thread's
    /// compaction policy, decode as unknown instead of a threshold recomputed from today's settings.
    #[serde(default)]
    pub auto_compact_limit: Option<u64>,
}

impl ModelCallBinding {
    /// Stable provenance for the selected account, vendor protocol, wire API and model.
    pub fn route_identity(&self) -> String {
        let label = super::migration::historical_protocol_identity_label(&self.protocol)
            .map(str::to_owned)
            .unwrap_or_else(|| format!("protocol-id:{}", self.protocol));
        crate::runtime::cache_key::route_identity(
            &self.isolation,
            &format!("{}:{label}", self.account_id),
            &self.model_id,
            self.wire_api,
        )
    }

    /// Family, purpose and capacity describe a route; none authorize private replay.
    pub(super) fn same_replay_origin(&self, target: &Self) -> bool {
        self.account_id == target.account_id
            && self.isolation == target.isolation
            && self.protocol == target.protocol
            && self.wire_api == target.wire_api
            && self.model_id == target.model_id
    }

    pub(super) fn capture(runtime: &ModelRuntime, purpose: &str) -> Self {
        Self {
            account_id: runtime.account_id().to_owned(),
            model_id: runtime.model().spec.metadata.model_id.clone(),
            protocol: runtime.endpoint().protocol.clone(),
            wire_api: runtime.model().spec.binding.api(),
            isolation: crate::runtime::binding_cache_namespace(
                runtime.account_id(),
                runtime.endpoint(),
            ),
            purpose: purpose.to_owned(),
            context_window: runtime.context().context_window,
            max_context_window: runtime.context().context_window,
            auto_compact_limit: runtime.context().auto_compact_limit,
        }
    }
}

/// Preserves all normalized response fields, including identifiers, pricing, timing and retries.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelResponseReceipt {
    pub binding: ModelCallBinding,
    pub response: CompletionResponse,
}

/// Complete accounting already observed by the adapter before an invocation failed.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelFailureReceipt {
    /// Preserved v1 single-dimensional facts, never assigned to either current dimension.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub legacy_accounting: Option<crate::completion::legacy_billing::LegacyInferenceAccountingV1>,

    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub settlements: Vec<pl_model_types::context::OpaquePayload>,

    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recovery_stop: Option<crate::runtime::ModelRecoveryStopReason>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recovery_error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retry_count: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_retries: Option<u32>,
    pub timing: Option<crate::completion::InferenceTiming>,
    #[serde(default)]
    pub provider_failure: Option<pl_protocol::ProviderFailure>,
    #[serde(default)]
    pub message: String,
    pub binding: ModelCallBinding,
    pub accounting: crate::model::InferenceAccounting,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_observation: Option<crate::completion::InferenceModelObservation>,
    /// Full provider output retained independently of the bounded live preview.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub presentation_items: Vec<crate::completion::CompletionPresentationItem>,
    /// Live observation observed before the failure, with its text materialized for this encoding.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub partial_progress: Option<ModelProgress>,
}

/// Reads only the current producer-owned failure receipt, without repricing history.
///
/// # Errors
/// Rejects unsupported receipt encodings; original error details remain available to raw history views.
pub fn model_failure_receipt(
    error: &ModelError,
) -> Result<Option<ModelFailureReceipt>, ModelError> {
    let Some(payload) = &error.details else {
        return Ok(None);
    };
    if payload.format() != "pl.model.failure" {
        return Err(super::failure(
            ModelFailureKind::UnsupportedContent,
            std::io::Error::other("unsupported model failure receipt"),
        ));
    }
    if payload.version() != FAILURE_RECEIPT_VERSION {
        return Err(super::failure(
            ModelFailureKind::UnsupportedContent,
            std::io::Error::other("unsupported model failure receipt"),
        ));
    }
    let receipt = serde_json::from_str(payload.content())
        .map_err(|source| super::failure(ModelFailureKind::UnsupportedContent, source))?;
    Ok(Some(receipt))
}

pub(super) fn presentation_item_kind(kind: CompletionPresentationItemKind) -> ObservedItemKind {
    match kind {
        CompletionPresentationItemKind::Text(channel) => ObservedItemKind::Text(channel),
        CompletionPresentationItemKind::Reasoning => ObservedItemKind::Reasoning,
    }
}

pub(super) fn presentation_part_kind(kind: CompletionPresentationPartKind) -> ObservedPartKind {
    match kind {
        CompletionPresentationPartKind::OutputText => ObservedPartKind::OutputText,
        CompletionPresentationPartKind::ReasoningText => ObservedPartKind::ReasoningText,
        CompletionPresentationPartKind::SummaryText => ObservedPartKind::SummaryText,
    }
}

pub(super) fn failure_error_with_report(
    binding: ModelCallBinding,
    failure: crate::completion::CompletionFailure,
    partial_progress: Option<ModelProgress>,
    report: crate::runtime::invocation::InvocationReport,
) -> ModelError {
    let kind = if failure.is_cancelled() {
        pl_model_types::model::ModelFailureKind::Cancelled
    } else if let Some(provider_failure) = failure.source.provider_failure_ref() {
        match provider_failure.kind {
            pl_protocol::ProviderFailureKind::ContextLimit => {
                pl_model_types::model::ModelFailureKind::ContextLimit
            }
            pl_protocol::ProviderFailureKind::OutputLimit => {
                pl_model_types::model::ModelFailureKind::OutputLimit
            }
            _ => pl_model_types::model::ModelFailureKind::Unavailable,
        }
    } else {
        pl_model_types::model::ModelFailureKind::Unavailable
    };
    let usage = super::usage(&failure.accounting.usage);
    let model_observation = failure.model_observation().cloned();
    let mut failure = failure;
    let receipt = ModelFailureReceipt {
        legacy_accounting: None,
        settlements: std::mem::take(&mut failure.settlements),
        recovery_stop: report.stop,
        recovery_error: failure
            .recovery_error
            .as_ref()
            .map(|error| match report.stop {
                Some(crate::runtime::ModelRecoveryStopReason::SaveFailed) => {
                    "model sub-attempt settlement could not be saved".into()
                }
                _ => pl_model_wire::provider_error::redact_secret_like_values(&error.to_string()),
            }),
        retry_count: report.retry,
        max_retries: report
            .retry
            .map(|_| crate::runtime::transport_policy::MODEL_MAX_RETRIES),
        timing: failure.timing.as_deref().copied(),
        provider_failure: failure.source.provider_failure_ref().cloned(),
        message: failure.source.to_string(),
        binding,
        accounting: (*failure.accounting).clone(),
        model_observation,
        presentation_items: std::mem::take(&mut failure.presentation_items),
        partial_progress: failure
            .partial_progress
            .take()
            .map(|progress| *progress)
            .or(partial_progress),
    };
    let details = failure_details(&receipt);
    ModelError {
        context_recovery: report.recovery.map(Box::new),
        kind,
        details: Some(Box::new(details)),
        usage: Box::new(usage),
        source: Some(Box::new(failure)),
    }
}

pub(super) fn postprocess_failure_error(
    binding: ModelCallBinding,
    accounting: crate::model::InferenceAccounting,
    model_observation: Option<crate::completion::InferenceModelObservation>,
    timing: Option<crate::completion::InferenceTiming>,
    partial_progress: Option<ModelProgress>,
    settlements: Vec<pl_model_types::context::OpaquePayload>,
    error: ModelError,
) -> ModelError {
    let receipt = ModelFailureReceipt {
        legacy_accounting: None,
        settlements,
        recovery_stop: None,
        recovery_error: None,
        retry_count: None,
        max_retries: None,
        timing,
        provider_failure: None,
        message: error.to_string(),
        binding,
        accounting,
        model_observation,
        presentation_items: Vec::new(),
        partial_progress,
    };
    let details = failure_details(&receipt);
    ModelError {
        context_recovery: None,
        kind: error.kind,
        details: Some(Box::new(details)),
        usage: error.usage.clone(),
        source: Some(Box::new(error)),
    }
}

fn failure_details(receipt: &ModelFailureReceipt) -> pl_model_types::context::OpaquePayload {
    match serde_json::to_string(receipt) {
        Ok(content) => pl_model_types::context::OpaquePayload::new(
            "pl.model.failure",
            FAILURE_RECEIPT_VERSION,
            content,
        )
        .expect("static format and version are valid"),
        Err(encoding) => pl_model_types::context::OpaquePayload::new(
            "pl.model.failure-diagnostic",
            1,
            format!(
                "Failure receipt could not be encoded: {encoding}\nObserved receipt: {receipt:?}"
            ),
        )
        .expect("static format and version are valid"),
    }
}

/// Frozen normalized request metadata, including provider-hosted declarations absent from core's registry.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelRequestReceipt {
    #[serde(default)]
    pub billing_policy: Option<crate::model::BillingPolicy>,
    #[serde(
        default,
        alias = "standardTariff",
        deserialize_with = "pl_model_types::model::deserialize_standard_tariffs"
    )]
    pub standard_tariffs: Vec<crate::model::StandardTariff>,
    pub binding: ModelCallBinding,
    pub tools: Vec<crate::completion::ToolSpec>,
    pub tool_choice: String,
    pub parallel_tool_calls: bool,
    pub reasoning: Option<crate::completion::ReasoningConfig>,
    pub temperature: Option<f32>,
    pub max_tokens: Option<u64>,
    /// Frozen request grouping key; absent in historical receipts.
    #[serde(default)]
    pub requested_service_tier: Option<String>,
    /// Hashes of the normalized request; independent of the stable account cache hint.
    #[serde(default)]
    pub prompt: Option<crate::runtime::ThreadPromptSnapshot>,
}

/// Reads the model-owned record saved at admission, including attempts that failed before any response.
///
/// # Errors
/// Rejects unsupported record formats and malformed payloads without consulting current configuration.
pub fn model_request_receipt(
    payload: &pl_model_types::context::OpaquePayload,
) -> Result<ModelRequestReceipt, ModelError> {
    if payload.format() != "pl.model.prepared-request" {
        return Err(super::failure(
            pl_model_types::model::ModelFailureKind::UnsupportedContent,
            std::io::Error::other("unsupported prepared model request record"),
        ));
    }
    match payload.version() {
        REQUEST_RECEIPT_VERSION => serde_json::from_str(payload.content()).map_err(|source| {
            super::failure(
                pl_model_types::model::ModelFailureKind::UnsupportedContent,
                source,
            )
        }),
        _ => Err(super::failure(
            pl_model_types::model::ModelFailureKind::UnsupportedContent,
            std::io::Error::other("unsupported prepared model request record"),
        )),
    }
}

/// Decodes model output provenance without constructing a provider, tool or physical session.
/// Returns None for outputs from another model implementation with no recognized receipt.
///
/// # Errors
/// Rejects unsupported receipt versions, duplicate frames and inconsistent call associations.
pub fn model_response_receipt(
    output: &ModelStepOutput,
) -> Result<Option<ModelResponseReceipt>, ModelError> {
    super::codec::receipt(output)
}

pub(super) fn request_metadata(
    runtime: &ModelRuntime,
    binding: &ModelCallBinding,
    request: &crate::completion::CompletionRequest,
    prompt: Option<&crate::runtime::ThreadPromptSnapshot>,
) -> Result<pl_model_types::context::OpaquePayload, ModelError> {
    #[derive(Serialize)]
    #[serde(rename_all = "camelCase")]
    struct RequestMetadata<'a> {
        billing_policy: &'a crate::model::BillingPolicy,
        standard_tariffs: &'a Vec<crate::model::StandardTariff>,
        binding: &'a ModelCallBinding,
        tools: &'a [crate::completion::ToolSpec],
        tool_choice: &'a str,
        parallel_tool_calls: bool,
        reasoning: &'a Option<crate::completion::ReasoningConfig>,
        temperature: Option<f32>,
        max_tokens: Option<u64>,
        requested_service_tier: String,
        prompt: Option<&'a crate::runtime::ThreadPromptSnapshot>,
    }
    let content = serde_json::to_string(&RequestMetadata {
        billing_policy: &runtime.billing_context.billing_policy,
        standard_tariffs: &runtime.billing_context.standard_tariffs,
        binding,
        tools: &request.tools,
        tool_choice: &request.tool_choice,
        parallel_tool_calls: request.parallel_tool_calls,
        reasoning: &request.reasoning,
        temperature: request.temperature,
        max_tokens: request.max_tokens,
        requested_service_tier: requested_service_tier(runtime, request),
        prompt,
    })
    .map_err(|source| {
        super::failure(
            pl_model_types::model::ModelFailureKind::UnsupportedContent,
            source,
        )
    })?;
    pl_model_types::context::OpaquePayload::new(
        "pl.model.prepared-request",
        REQUEST_RECEIPT_VERSION,
        content,
    )
    .map_err(|source| {
        super::failure(
            pl_model_types::model::ModelFailureKind::UnsupportedContent,
            source,
        )
    })
}

pub(in crate::runtime) fn requested_service_tier(
    runtime: &ModelRuntime,
    request: &crate::completion::CompletionRequest,
) -> String {
    match request.service_tier.as_deref() {
        Some(id) => format!("tier:{id}"),
        None if pl_model_wire::service_tiers::has_selectable_tier(&runtime.model().spec) => {
            "standard".into()
        }
        None => "notApplicable".into(),
    }
}
