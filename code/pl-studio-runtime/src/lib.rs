//! anywork 产品运行时。
//!
//! 本 crate 负责 Studio 配置、SQLite projection、project/thread 编排与 bridge DTO；
//! 对话时间线由本 crate 持有，通用模型循环由 `any-agent` 提供。

// Unit tests reuse the same isolated Runtime fixtures as the integration binaries.
#[cfg(test)]
extern crate self as pl_studio_runtime;

pub(crate) use any_agent::context::content_hash as canonical_content_hash;
pub(crate) use studio::thread_projection::{ExecutionItem, ExecutionShape, ItemStamp};
pub use studio::{
    AcpSessionCompletion, AcpSessionObservation, AcpSessionOpen, PreparedAcpComposer,
};
mod hash;
mod toml_schema;
mod tool_json;

mod account_usage;
pub mod agent;
mod agent_host;
pub(crate) mod approval;
pub(crate) mod channel_output;
#[doc(hidden)] // Shared with the crate's timeline integration tests.
pub mod chat;
pub mod composer;
pub mod config;
mod config_editor;
mod connectors;
mod context_preparation;
pub mod diagnostics;
mod error_mapping;
pub mod history;
mod instruction;
mod protocol;
mod resource_migration;
pub mod resource_store;
mod studio;
pub use studio::accounts;
#[cfg(feature = "benchmarks")]
#[doc(hidden)]
pub use studio::benchmark;
pub use studio::{ComposerAttachmentUpload, HostAttachmentAuthorization};
mod executable_assets;
mod host_mcp_assets;
pub(crate) mod session;
#[cfg(test)]
mod test_support;
pub(crate) mod thread_assembler;
mod worker_assets;

// Data types needed to call Studio's SSH API; transport consumers do not depend on tool runtimes.
pub use pl_tool::remote::{
    RemoteDirectoryListing, SshConfigFile, SshConnectionSnapshot, SshConnectionState,
    SshServerProfile,
};

pub use pl_tool::skill::{
    SkillActivation, SkillCatalog, SkillMetadata, SkillResourceBase, SkillSearchOptions,
    SkillSourceKind,
};
pub(crate) use pl_tool::skill::{SkillActivationCause, SkillActivationResourceBase};

#[cfg(test)]
pub(crate) use config::STUDIO_CONFIG_SCHEMA_VERSION;
pub use config::{
    AccountId, ConfigPaths, ConfigRuntimeError, ConfigRuntimeSnapshot, ConfigStore,
    DeepSeekWebSearchConfig, McpCatalogResource, McpDocumentError, McpFileSpecV1, McpFileV1,
    ResolvedThreadMcpServer, ScopedEffectiveMcpServer, StudioConfig, StudioUiConfig,
    UserAgentProfile, WebSearchContextSize, WebSearchMode,
};
pub(crate) use config::{ModelCatalogRuntimeSnapshot, WebSearchLocation};
pub use error_mapping::{studio_error_from_anyhow, studio_error_from_anyhow_ref};
pub use host_mcp_assets::HostMcpSource;
pub use protocol::*;

pub use resource_store::{ResourceReference, ResourceWindow};
pub use studio::LocationPreviewSnapshot;
pub(crate) use studio::StudioDatabaseError;
pub use studio::{AgentProfilesFrame, AgentProfilesObservation};
pub use studio::{
    AgentStatisticsEvent, AgentStatisticsFeed, AttachmentRecord, AttachmentStorage,
    DisplayDownloadOutcome, DisplayDownloadRequest, DraftAcpSelection, DraftAttachment,
    DraftBackend, PersistenceState, PersistenceStateSnapshot, ProductEventBus,
    ProductTopicReceiver, ProductTopicRecvError, ProductTopicTryRecvError, SessionDraft,
    SessionDraftContent, SkillSearchResult, SkillsStateSnapshot, SshPasswordUpdate,
    SshServerRuntimeEntry, StudioConfigurationSource, StudioHostKind, StudioInstance,
    StudioInstanceLease, StudioProductTopicSubscription, StudioReadyUpdate, StudioRecoveryImpact,
    StudioRecoveryIssue, StudioRecoveryIssueAction, StudioRecoveryIssueCategory,
    StudioRecoveryIssueScope, StudioRecoveryWorktreeOwner, StudioRuntime,
    StudioRuntimeLifecycleState, StudioRuntimeOptions, StudioRuntimeSnapshot,
    StudioRuntimeStateKind, StudioStartAcpThreadRequest, StudioStartNewThreadRequest,
    StudioStartNewThreadResponse, StudioStartupError, StudioStartupErrorKind, StudioStartupPolicy,
    StudioStartupRecovery, StudioStore, StudioSubmitPromptOptions, StudioSubmitPromptRequest,
    StudioSubmitPromptResponse, StudioUpdateActivity, StudioUpdatePreparationResult,
    StudioUpdateStateSnapshot, StudioWorktreeInspection, StudioWorktreeRecoveryPreview,
    ThreadMetadataObservation, ThreadPreparationObserver, ThreadRecord, ThreadsObservation,
    WorkspaceRecord,
};
pub use studio::{
    BuildInfoV4, ChatItemHeaderExportV4, CompletionCursorV4, ConfigInputEntryV4, EventBodyV4,
    EventSourceV4, EventV4, ExecutionErrorStage, ExecutionErrorV4, ExecutionLifecycleExportV4,
    ExecutionOutcome, ExportSchemaV4, ExportedBlobV4, ExportedContentV4,
    ExportedHistoryEventHeaderV4, ModelUsageExportV4, RESULT_SCHEMA_VERSION, ResultOutcome,
    ResultV4, RunExportOptions, RunExportReport, RunExporter, RunInvocationV4, RunManifestV4,
    SealedMemberCutV4, SkillSearchManifestV4, ThreadUsageExportV4, TimingReportV4, TraceSummaryV4,
    UsageCoverage, UsageExportV4, UsageKnownTotalsV4, UsageMetricKey, UsageTotalsV4,
    export_sha256_hex, format_export_utc_rfc3339, validate_export_output_dir_preflight,
};
pub use studio::{
    CommittedSessionCosts, SessionCostsFrame, SessionCostsSnapshot, TypedSessionCostsObservation,
};
pub use studio::{DraftStartRequest, DraftStartState};
pub use studio::{McpCatalogFrame, McpCatalogObservation};
pub use studio::{ModelCatalogFrame, ModelCatalogObservation};
pub use studio::{
    RecoveryStateFrame, RecoveryStateObservation, SettingsConfigFrame, SettingsConfigObservation,
    TokenSpeed, TokenSpeedFrame, TokenSpeedObservation, TokenSpeedSource, TokenSpeedStamp,
};
pub use studio::{SkillsFrame, SkillsObservation};
pub use studio::{UpdaterFrame, UpdaterObservation};
pub use timeline::{
    ConversationEvent, ConversationFeed, LiveStatusPhase, LiveStatusSnapshot, MemberHeadKind,
    SessionDetailKind, SessionDetailWindow, SessionMetaSnapshot, TimelineItem, TimelinePatch,
    WorkGroupMember, WorkGroupMemberPage, WorkGroupStatus, WorkMemberDetail, WorkMemberHead,
    WorkMemberRef, WorkMemberStage,
};
pub use worker_assets::RemoteHelperSource;

// 公开签名或外部 crate 直接命名的下层类型在此精确重导出。
// 只被 crate 根路径内部使用、且不出现在公开签名中的别名收为 pub(crate)。
pub use any_agent::model::ModelRecoveryPhase;
pub(crate) use pl_model::completion::{
    AttachmentModality, InferenceModelObservation, InferenceTiming, MessageContent, MessageRole,
};
pub use pl_model::completion::{
    InferenceBillingRecord, Message, MessagePresentation, ModelContextItem, ToolResultRecord,
};
pub(crate) use pl_model::config::AgentRoleId;
pub use pl_model::config::{
    AccountAuthenticationMethod, AccountCatalogSnapshot, BillingKind, ModelCapabilitiesDto,
    ModelDescriptor, ModelInputCapabilityDto, ModelInputSourceDto, ModelModalityDto,
    ModelOriginDto, ModelSelectionGuideDto, ModelSelectionSourceKindDto,
};
pub use pl_model::model::{
    AccountTariff, AccountTariffDefinition, AgentTaskCategory, BillingPolicy, InferenceAccounting,
    ModelContextAdjustment, ModelContextUnavailable, ModelPricingDto, ModelType,
    ModelTypeExclusion, OveragePolicy, UsageReport,
};
/// A historic SQLite/JSONL amount, never used as a current billing dimension.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize, utoipa::ToSchema)]
pub struct LegacyCostAmount {
    pub currency: String,
    #[serde(deserialize_with = "legacy_finite_number")]
    pub amount: f64,
}

pub(crate) fn legacy_finite_number<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> std::result::Result<f64, D::Error> {
    use serde::Deserialize;
    // A tagged legacy enum buffers arbitrary-precision JSON numbers.
    // Number understands that representation; direct f64 deserialization does not.
    serde_json::Number::deserialize(deserializer)?
        .as_f64()
        .filter(|value| value.is_finite())
        .ok_or_else(|| serde::de::Error::custom("legacy number must be finite"))
}
pub use pl_model::runtime::{ModelRecoveryStopReason, PromptPrefixChangedReason};
pub use pl_model_auth::chatgpt::ChatGptAccountInfo;
#[cfg(test)]
pub(crate) use pl_model_auth::chatgpt::CodexAccountInfo;
pub use pl_protocol::{
    AgentBackendKind, AgentId, AgentThreadIdentity, AgentWorkspaceAssignmentSnapshot,
    AgentWorkspaceMode, DelegationMode, DelegationPreference, DelegationSettings,
    FirstOutputSource, NewThreadModelRoute, ProviderFailureKind, ProviderFailureStage,
    ProviderRecovery, PureError, Result, RetryDisposition, SessionId, StateError, ThreadId,
    UnknownLabelError,
};
pub(crate) use pl_protocol::{
    AgentReviewBaseline, AgentReviewFeedback, AgentReviewTargetSnapshot, AgentWorktreeSnapshot,
    LabeledEnum,
};
pub use pl_studio_statistics::{
    AgentKey, AgentStatisticsPage, AgentStatisticsSnapshot, CostGroup, CostGroupBy, CostGroupKey,
    CostProjection, CostQuery, CostScope, CostSummary, DEFAULT_HISTORY_LIMIT, Evidence,
    HistoryCursor, HistoryQuery, MetricAvailability, ModelMatchState, ObservationUnit, Source,
    StatisticsRecordKind, UsageReportStatus,
};
/// Half-open interval in UTC Unix seconds for a committed cost query.
pub type CostTimeRange = std::ops::Range<i64>;

pub use pl_tool::mcp::{McpAvailabilityDescriptor, McpHealthSnapshot, McpServerDescriptor};
pub(crate) use pl_tool::request_user_input::UserQuestionOption;
pub use pl_tool::request_user_input::{AGENT_SESSION_PLAN_CONFIRMATION_QUESTION_ID, UserQuestion};
pub use pl_tool::todo::{TodoItem, TodoListSnapshot, TodoStatus};

pub mod plan_tool;

pub mod timeline;

pub mod workflow_tool;

pub mod mode;
mod thread_mode_id;

mod tool_review;

mod startup_timing;

/// Physical execution target confirmed by the original tool invocation.
pub use any_agent::model::ToolExecutionMetadata;

#[cfg(all(test, target_os = "linux"))]
#[path = "../tests/support/acp_transport_fixture.rs"]
mod acp_transport_fixture;

#[cfg(test)]
#[expect(
    dead_code,
    reason = "the shared fixture also serves standalone integration test binaries"
)]
#[path = "../tests/support/mod.rs"]
pub(crate) mod runtime_test_support;

#[cfg(test)]
#[path = "../../pl-tool/tests/support/binding_host.rs"]
mod test_fixture_binding_host;

#[cfg(all(test, target_os = "linux"))]
#[path = "../../pl-tool/tests/support/program_evidence.rs"]
mod test_fixture_program_evidence;

#[cfg(test)]
#[expect(dead_code, reason = "shared real stdio protocol fixture")]
#[path = "../../pl-tool/tests/support/mcp_stdio.rs"]
mod test_fixture_mcp_stdio;

#[cfg(test)]
mod product_topic_facade {
    use crate::{
        ProductEventBus, ProductTopicReceiver, ProductTopicRecvError, ProductTopicTryRecvError,
        StudioProductEventEnvelope, StudioProductTopic,
    };

    #[test]
    fn public_topic_receiver_and_errors_are_available_from_the_crate_facade() {
        let _: fn(&ProductEventBus, &StudioProductTopic) -> ProductTopicReceiver =
            ProductEventBus::subscribe_topic;
        let _ = ProductTopicReceiver::recv;
        let _: fn(
            &mut ProductTopicReceiver,
        ) -> Result<StudioProductEventEnvelope, ProductTopicTryRecvError> =
            ProductTopicReceiver::try_recv;

        let original_recv: tokio::sync::broadcast::error::RecvError =
            ProductTopicRecvError::Lagged(7);
        let exposed_recv: ProductTopicRecvError = tokio::sync::broadcast::error::RecvError::Closed;
        assert_eq!(
            original_recv,
            tokio::sync::broadcast::error::RecvError::Lagged(7)
        );
        assert_eq!(exposed_recv, ProductTopicRecvError::Closed);
        let original_try: tokio::sync::broadcast::error::TryRecvError =
            ProductTopicTryRecvError::Empty;
        let exposed_try: ProductTopicTryRecvError =
            tokio::sync::broadcast::error::TryRecvError::Lagged(5);
        assert_eq!(
            original_try,
            tokio::sync::broadcast::error::TryRecvError::Empty
        );
        assert_eq!(exposed_try, ProductTopicTryRecvError::Lagged(5));
    }
}
