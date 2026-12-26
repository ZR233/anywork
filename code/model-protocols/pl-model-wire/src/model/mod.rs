//! 模型元数据、能力、参数与内置数据目录。

mod catalog;
mod definition;
pub mod family;
pub mod info;
pub mod observation;
mod profile_error;

pub use catalog::{
    MediaSendOrder, effort_parameter, image_media_profiles, media_profile, wire_set_one,
};
pub use definition::validate_inventory;
pub use definition::{BundledModelDefinition, ModelDefinitionError};
pub use family::ModelFamily;
pub use info::{
    AutoCompactDefaultPolicy, CatalogFormat, CatalogModel, ChatRequestOptions,
    DEFAULT_FALLBACK_AUTO_COMPACT_LIMIT, GeminiRequestOptions, MaxTokensField, MediaMixPolicy,
    MediaRepresentation, MediaWireFormat, ModelBinding, ModelMediaInputProfile, ModelRates,
    ModelRequestProfile, ModelSpec, ModelTransportProfile, NativeDeclaration, ProtocolModel,
    ResponsesMaxTokensField, ResponsesRequestOptions, SessionAffinityFormat, TruncationMode,
    TruncationPolicy,
};
pub use observation::{ModelMetadataField, ModelObservation, ModelParameterDefaultObservation};
pub use profile_error::ModelProfileError;

pub use pl_model_types::model::{
    AgentTaskCategory, BundledSelectionGuide, DailyPriceWindow, InferenceAccounting,
    MissingCandidatePolicy, ModelCapabilities, ModelContextAdjustment, ModelContextResolution,
    ModelContextUnavailable, ModelInfo, ModelInputCapability, ModelInputLimits, ModelInputSource,
    ModelMetadata, ModelModality, ModelParameter, ModelParameterCandidateError,
    ModelParameterCandidateRequest, ModelPriceTierDto, ModelPricing, ModelPricingDto,
    ModelSelectionGuide, ModelSelectionGuideError, ModelSelectionMeasurement, ModelSelectionSource,
    ModelSelectionSourceKind, ModelType, ModelTypeExclusion, ModelTypeSupport, ParameterWire,
    PricingError, PromptCacheModelCapabilities, ReasoningInterleaved, ReasoningInterleavedField,
    SELECTION_SOURCE_MAX, SELECTION_SUMMARY_MAX_CHARS, TokenPriceTier, ToolCapabilities,
    UsageReport, WeeklyPriceAdjustment, WireAssignment, wire_assignments_from_value,
};

pub use pl_model_types::model::{capabilities, official_usd_quote, parameter, pricing, usage};

pub mod reasoning_fields;

pub use pl_model_types::model::{
    AccountTariff, AccountTariffDefinition, BillingContext, BillingPolicy, CanonicalModelId,
    ChargeEvidence, CostAssessment, CostBreakdown, CostEvidence, CostKind, CostUnknownReason,
    CostValue, Currency, Decimal, Money, OveragePolicy, StandardTariff, TariffSnapshot,
    TariffSource, TariffSourceKind, UsageCosts, ZeroCostReason, account_usage, checked_add_decimal,
    decimal_string, parse_decimal,
};
