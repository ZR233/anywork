//! Shared model capabilities, metadata and accounting.
mod accounting;
mod billing;
pub mod capabilities;
mod descriptor;
mod money;
pub mod parameter;
pub mod pricing;
mod selection;
pub mod usage;

pub use accounting::{
    CostAssessment, CostBreakdown, CostEvidence, CostKind, CostUnknownReason, CostValue,
    InferenceAccounting, UsageCosts, UsageReport, ZeroCostReason,
};
pub use billing::{
    AccountTariff, AccountTariffDefinition, BillingContext, BillingPolicy, CanonicalModelId,
    CanonicalModelIdError, ChargeEvidence, OveragePolicy, StandardTariff, TariffSnapshot,
    TariffSource, TariffSourceKind, account_usage, deserialize_standard_tariffs,
    official_usd_quote,
};
pub use capabilities::{
    ModelCapabilities, ModelInputCapability, ModelInputLimits, ModelInputSource, ModelModality,
    PromptCacheModelCapabilities, ReasoningInterleaved, ReasoningInterleavedField,
    ToolCapabilities,
};
pub use descriptor::{
    ModelContextAdjustment, ModelContextResolution, ModelContextUnavailable, ModelType,
    ModelTypeExclusion, ModelTypeSupport,
};
pub use money::{
    Currency, CurrencyError, Decimal, Money, checked_add_decimal, decimal_string, format_decimal,
    parse_decimal, round_cost,
};
pub use parameter::{
    MissingCandidatePolicy, ModelParameter, ModelParameterCandidateError,
    ModelParameterCandidateRequest, ParameterWire, WireAssignment, wire_assignments_from_value,
};
pub use pricing::{
    DailyPriceWindow, ModelPriceTierDto, ModelPricing, ModelPricingDto, PricingError,
    TokenPriceTier, WeeklyPriceAdjustment,
};
pub use selection::{
    AgentTaskCategory, BundledSelectionGuide, ModelSelectionGuide, ModelSelectionGuideError,
    ModelSelectionMeasurement, ModelSelectionSource, ModelSelectionSourceKind,
    SELECTION_SOURCE_MAX, SELECTION_SUMMARY_MAX_CHARS,
};

mod metadata;
mod observation;
pub use metadata::{CodexModel, ModelMessages, ReasoningLevel, TruncationMode, TruncationPolicy};
pub use observation::{ModelMetadataField, ModelObservation, ModelParameterDefaultObservation};

pub mod session;
pub use session::*;
