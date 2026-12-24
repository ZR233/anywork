//! Versioned DTOs and shared formatting/path validation for `run_export`.

use std::path::PathBuf;

use any_agent::thread::{UsagePricingSummary, UsageSummary};
use anyhow::{Result, ensure};
use pl_model::completion::InferenceBillingRecord;
use pl_studio_protocol::prelude::{
    ChatContentRole, ShutdownResourceId, StudioShutdownReport, TurnFailure,
};
use pl_studio_protocol::run_capture::LifecycleFact;
pub use pl_studio_protocol::run_capture::MissingObligation;
use pl_tool::skill::{SkillDiscoverySourceSummary, SkillWinnerSummary};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use pl_studio_protocol::history::{
    HistoryBusinessRowScope, HistoryCut, HistoryEventKind, HistoryEventMeta, HistoryEventRecord,
    HistoryOriginalInfo, HistorySource, HistoryTimelineRole,
};

/// Schema version for `run.json`.
pub const RUN_MANIFEST_SCHEMA_VERSION: u32 = 4;
/// Schema version for `events.jsonl`.
pub const EVENTS_SCHEMA_VERSION: u32 = 4;
/// Schema version for `result.json`.
pub const RESULT_SCHEMA_VERSION: u32 = 5;

/// Bound constants for the exporter bounded admission queue and content streaming.
pub const MAX_QUEUED_BATCHES: usize = 256;
pub const MAX_QUEUED_METADATA_BYTES: usize = 16 * 1024 * 1024;
pub const CONTENT_EXPORT_CHUNK_BYTES: u32 = 64 * 1024;

/// Host configuration enabling atomic run artifact export.
#[derive(Clone)]
pub struct RunExportOptions {
    pub output_dir: PathBuf,
    pub run_id: String,
    pub cwd: PathBuf,
    pub studio_home: PathBuf,
    pub account_id: Option<String>,
    pub model_id: Option<String>,
    pub reasoning_effort: Option<String>,
    pub mode: Option<String>,
    pub max_model_steps: Option<u32>,
    pub prompt_sha256: String,
    pub skill_search: pl_tool::skill::SkillSearchOptions,
    pub configuration: ManifestConfiguration,
}

impl std::fmt::Debug for RunExportOptions {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RunExportOptions")
            .field("run_id", &self.run_id)
            .field("output_dir", &self.output_dir)
            .finish_non_exhaustive()
    }
}

/// Only read-only paths or the non-secret, effective transient skill settings.
#[derive(Clone)]
pub enum ManifestConfiguration {
    User {
        config_file: PathBuf,
        agents_dir: PathBuf,
        acp_dir: PathBuf,
        modes_dir: PathBuf,
        mcp_host_dir: PathBuf,
    },
    Transient {
        external_dirs: Vec<String>,
        system_enabled: bool,
        skills_enabled: bool,
    },
}

/// Exporter build metadata recorded in `run.json`, `runStarted`, and `result.json`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BuildInfoV4 {
    pub version: String,
    pub git_commit: Option<String>,
    pub target: String,
}

impl BuildInfoV4 {
    /// Captures the compile-time build identity without running `git` at runtime.
    pub fn current() -> Self {
        let version = pl_studio_update::STUDIO_VERSION.trim().to_string();
        let git_commit = option_env!("PL_GIT_COMMIT")
            .map(str::trim)
            .filter(|commit| !commit.is_empty())
            .map(str::to_owned);
        let target = option_env!("PL_BUILD_TARGET")
            .filter(|target| !target.is_empty())
            .unwrap_or("unknown")
            .to_string();
        Self {
            version,
            git_commit,
            target,
        }
    }
}

/// Validates that an artifact-relative path stays strictly within `<output-dir>`.
pub fn validate_export_relative_path(path: &str) -> Result<()> {
    ensure!(!path.is_empty(), "export relative path must not be empty");
    ensure!(
        !path.starts_with('/') && !path.starts_with('\\'),
        "export relative path must not be absolute: {path}"
    );
    ensure!(
        !path.contains('\\'),
        "export relative path must use forward slashes: {path}"
    );
    ensure!(
        path.split('/')
            .all(|segment| !segment.is_empty() && segment != "." && segment != ".."),
        "export relative path contains traversal or empty segment: {path}"
    );
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ExportSchemaV4 {
    pub manifest: u32,
    pub events: u32,
    pub result: u32,
    pub content_addressing: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RunInvocationV4 {
    pub cwd: String,
    pub studio_home: String,
    pub account_id: Option<String>,
    pub model_id: Option<String>,
    pub reasoning_effort: Option<String>,
    pub mode: Option<String>,
    pub max_model_steps: Option<u32>,
    pub prompt_sha256: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SkillSearchManifestV4 {
    pub include_default_user_dir: bool,
    pub additional_dirs: Vec<String>,
    pub external_dirs: Vec<String>,
    pub system_enabled: bool,
    pub skills_enabled: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ConfigInputEntryV4 {
    pub logical_name: String,
    pub present: bool,
    pub sha256: Option<String>,
    pub redacted_summary: Option<serde_json::Value>,
}

/// Immutable startup manifest written atomically to `<output-dir>/run.json` before runtime init.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RunManifestV4 {
    pub schema_version: u32,
    pub run_id: String,
    pub started_at: String,
    pub build: BuildInfoV4,
    pub invocation: RunInvocationV4,
    pub skill_search: SkillSearchManifestV4,
    pub config_inputs: Vec<ConfigInputEntryV4>,
    pub export_schema: ExportSchemaV4,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ExecutionOutcome {
    Completed,
    BlockedOnInput,
    BudgetExceeded,
    Failed,
    Cancelled,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ExecutionErrorStage {
    Preflight,
    Startup,
    Turn,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ExecutionErrorV5 {
    pub stage: ExecutionErrorStage,
    pub code: String,
    pub message: String,
    pub turn_failure: Option<TurnFailure>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CaptureError {
    pub code: String,
    pub message: String,
}

impl CaptureError {
    pub fn new(code: &str, message: impl Into<String>) -> Self {
        Self {
            code: code.to_owned(),
            message: message.into(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum CoverageStatus {
    NotApplicable,
    Complete,
    Partial,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum MemberSettlementStatus {
    Settled,
    SpawnAborted,
    Missing,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct MemberSettlement {
    pub thread_id: String,
    pub status: MemberSettlementStatus,
    pub missing_obligations: Vec<MissingObligation>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SettlementReport {
    pub status: CoverageStatus,
    pub members: Vec<MemberSettlement>,
}

impl SettlementReport {
    pub fn not_applicable() -> Self {
        Self {
            status: CoverageStatus::NotApplicable,
            members: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum PersistenceReceiptStatus {
    Committed,
    Unconfirmed,
    Failed,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RequiredPersistence {
    pub resource: ShutdownResourceId,
    pub status: PersistenceReceiptStatus,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum CoverageReasonCode {
    MemberRegistration,
    MemberSettlement,
    RequiredPersistence,
    History,
    InferenceReceipts,
    AcceptedEvents,
    TraceSeal,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CoverageReason {
    pub code: CoverageReasonCode,
    pub thread_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ArtifactReport {
    pub status: CoverageStatus,
    pub required_persistence: Vec<RequiredPersistence>,
    pub capture_error: Option<CaptureError>,
    pub coverage_reasons: Vec<CoverageReason>,
}

impl ArtifactReport {
    pub fn not_applicable() -> Self {
        Self {
            status: CoverageStatus::NotApplicable,
            required_persistence: Vec::new(),
            capture_error: None,
            coverage_reasons: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TimingReportV4 {
    pub total_wall_ms: u64,
    pub initialize_wall_ms: Option<u64>,
    pub agent_wall_ms: Option<u64>,
    pub shutdown_wall_ms: Option<u64>,
    pub export_finalize_ms: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TraceSummaryV4 {
    pub events_path: String,
    pub events_sha256: Option<String>,
    pub event_count: u64,
    pub last_event_seq: Option<u64>,
    pub sealed: bool,
    pub reason: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum UsageCoverage {
    /// The committed receipts reconcile with the available evidence. Collection
    /// is best effort: this does not certify that every provider call was captured.
    Complete,
    Partial,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum UsageMetricKey {
    InferenceCount,
    InputTokens,
    OutputTokens,
    CacheReadTokens,
    CacheWriteTokens,
    ReasoningTokens,
    TotalTokens,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct UsageTotalsV4 {
    pub inference_count: Option<u64>,
    pub input_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
    pub cache_read_tokens: Option<u64>,
    pub cache_write_tokens: Option<u64>,
    pub reasoning_tokens: Option<u64>,
    pub total_tokens: Option<u64>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct UsageKnownTotalsV4 {
    pub inference_count: u64,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cache_read_tokens: u64,
    pub cache_write_tokens: u64,
    pub reasoning_tokens: u64,
    pub total_tokens: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ModelUsageExportV4 {
    /// Known amounts remain available even if the receipt set is partial.
    pub costs: UsagePricingSummary,
    pub account_id: Option<String>,
    pub model_id: Option<String>,
    pub coverage: UsageCoverage,
    pub has_unknown_values: bool,
    pub totals: UsageTotalsV4,
    pub known_totals: UsageKnownTotalsV4,
    pub unknown_fields: Vec<UsageMetricKey>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ThreadUsageExportV4 {
    pub thread_id: String,
    pub through_effect_seq: u64,
    pub summary: UsageSummary,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct UsageExportV4 {
    /// Known amounts remain available even if the receipt set is partial.
    pub costs: UsagePricingSummary,
    pub coverage: UsageCoverage,
    pub has_unknown_values: bool,
    pub totals: UsageTotalsV4,
    pub known_totals: UsageKnownTotalsV4,
    pub by_model: Vec<ModelUsageExportV4>,
    pub by_thread: Vec<ThreadUsageExportV4>,
}

/// Terminal result file written atomically to `<output-dir>/result.json`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ResultV5 {
    pub schema_version: u32,
    pub run_id: String,
    pub root_thread_id: Option<String>,
    pub execution_outcome: Option<ExecutionOutcome>,
    pub exit_code: i32,
    pub started_at: String,
    pub finished_at: String,
    pub build: BuildInfoV4,
    pub timing: TimingReportV4,
    pub final_text: Option<String>,
    pub trace_complete: bool,
    pub usage_complete: bool,
    pub cost_complete: bool,
    pub trace: TraceSummaryV4,
    pub usage: Option<UsageExportV4>,
    pub settlement: SettlementReport,
    pub artifacts: ArtifactReport,
    pub shutdown: StudioShutdownReport,
    pub execution_error: Option<ExecutionErrorV5>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct EventSourceV4 {
    pub history_event_id: Option<String>,
    pub history_event_seq: Option<u64>,
    pub effect_seq: Option<u64>,
    pub turn_id: Option<String>,
    pub attempt_id: Option<String>,
    pub tool_call_id: Option<String>,
    pub current_owner_id: Option<String>,
    pub current_revision: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CompletionCursorV4 {
    pub cut: HistoryCut,
    pub history_seq: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ExportedHistoryEventHeaderV4 {
    pub seq: u64,
    pub event_id: String,
    pub kind: HistoryEventKind,
    pub timeline_role: HistoryTimelineRole,
    pub occurred_at: Option<i64>,
    pub recorded_at: i64,
    pub run_id: Option<String>,
    pub turn_id: Option<String>,
    pub attempt_id: Option<String>,
    pub call_id: Option<String>,
    pub entity_id: Option<String>,
    pub message_id: Option<String>,
    pub tool_name: Option<String>,
    pub source: Option<HistorySource>,
    pub original: Option<HistoryOriginalInfo>,
    pub row_scope: Option<HistoryBusinessRowScope>,
    pub row_key: Option<String>,
    pub payload_schema: String,
}

impl ExportedHistoryEventHeaderV4 {
    pub fn from_record(record: &HistoryEventRecord) -> Self {
        Self {
            seq: record.seq,
            event_id: record.event_id.clone(),
            kind: record.kind.clone(),
            timeline_role: record.timeline_role,
            occurred_at: record.occurred_at,
            recorded_at: record.recorded_at,
            run_id: record.run_id.clone(),
            turn_id: record.turn_id.clone(),
            attempt_id: record.attempt_id.clone(),
            call_id: record.call_id.clone(),
            entity_id: record.entity_id.clone(),
            message_id: record.message_id.clone(),
            tool_name: record.tool_name.clone(),
            source: record.source.clone(),
            original: record.original.clone(),
            row_scope: record.row_scope,
            row_key: record.row_key.clone(),
            payload_schema: record.payload_schema.clone(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ChatItemHeaderExportV4 {
    pub event: ExportedHistoryEventHeaderV4,
}

impl ChatItemHeaderExportV4 {
    pub fn from_history(record: &HistoryEventRecord) -> Self {
        Self {
            event: ExportedHistoryEventHeaderV4::from_record(record),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ExportedBlobV4 {
    pub path: String,
    pub byte_length: u64,
    pub sha256: String,
    pub media_type: Option<String>,
    pub encoding: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ExportedContentV4 {
    pub json_pointer: String,
    pub resource_ref: any_agent::context::ResourceReference,
    pub role: Option<ChatContentRole>,
    pub path: String,
    pub byte_length: u64,
    pub sha256: String,
    pub media_type: Option<String>,
    pub encoding: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SealedMemberCutV4 {
    pub thread_id: String,
    pub agent_id: String,
    pub parent_agent_id: Option<String>,
    pub role: Option<String>,
    pub through_effect_seq: u64,
    pub history_cut: CompletionCursorV4,
    pub aborted: bool,
    pub sealed: bool,
}

/// One canonical History event projected into bounded export metadata.
///
/// The full `HistoryEvent` and its bodies stay in the writer transaction. The export queue retains
/// only this accepted identity, time, kind, and decoded metadata.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ExecutionLifecycleExportV4 {
    pub event_id: String,
    pub event_kind: HistoryEventKind,
    pub occurred_at: Option<i64>,
    pub recorded_at: i64,
    pub head: HistoryEventMeta,
}

impl From<LifecycleFact> for ExecutionLifecycleExportV4 {
    fn from(fact: LifecycleFact) -> Self {
        Self {
            event_id: fact.event_id,
            event_kind: fact.event_kind,
            occurred_at: fact.occurred_at,
            recorded_at: fact.recorded_at,
            head: fact.head,
        }
    }
}

/// Reuse the encoded queue charge for the run-local redelivery identity. Lifecycle
/// facts consist of typed fields in declaration order. The JSON array is self-delimiting
/// and the revision has fixed width, so the intervening owner ID is unambiguous.
pub(super) fn measure_handoff(
    lifecycle: &[ExecutionLifecycleExportV4],
    current_owner_id: &str,
    current_revision: u64,
) -> serde_json::Result<(usize, [u8; 32])> {
    let bytes = serde_json::to_vec(lifecycle)?;
    let fingerprint = Sha256::new()
        .chain_update(&bytes)
        .chain_update(current_owner_id.as_bytes())
        .chain_update(current_revision.to_le_bytes())
        .finalize();
    Ok((bytes.len(), fingerprint.into()))
}

/// Typed `EventV4` payload variants (`type` + `data`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(
    tag = "type",
    content = "data",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum EventBodyV4 {
    RunStarted {
        run_id: String,
        build: BuildInfoV4,
        manifest_sha256: String,
    },
    AgentRegistered {
        agent_id: String,
        thread_id: String,
        parent_agent_id: Option<String>,
        parent_thread_id: Option<String>,
        role: Option<String>,
        workspace_id: String,
        spawn_tool_call_id: Option<String>,
        initial_effect_seq: u64,
        initial_history_cursor: CompletionCursorV4,
    },
    SkillsDiscovered {
        thread_id: String,
        source_fingerprint: String,
        sources: Vec<SkillDiscoverySourceSummary>,
        winners: Vec<SkillWinnerSummary>,
        warnings: Vec<String>,
        complete: bool,
    },
    InferenceFinished {
        status: String,
        auxiliary: bool,
        billing: Box<InferenceBillingRecord>,
    },
    ExecutionLifecycle {
        facts: Vec<ExecutionLifecycleExportV4>,
    },
    Completion {
        header: Box<ChatItemHeaderExportV4>,
        atom: Box<HistoryEventMeta>,
        payload: ExportedBlobV4,
        contents_manifest: ExportedBlobV4,
    },
    ThreadSealed {
        thread_id: String,
        through_effect_seq: u64,
        history_cut: CompletionCursorV4,
        summary: Box<UsageSummary>,
        status: Option<String>,
        aborted: bool,
        error: Option<String>,
    },
    RunSealed {
        members: Vec<SealedMemberCutV4>,
        reconciled: bool,
        reconcile_error: Option<String>,
        trace_complete: bool,
        usage_complete: bool,
        cost_complete: bool,
    },
}

/// One JSONL record written to `<output-dir>/events.jsonl`.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EventV4 {
    pub schema_version: u32,
    pub run_id: String,
    pub event_seq: u64,
    #[serde(flatten)]
    pub body: EventBodyV4,
    pub emitted_at: String,
    pub thread_id: Option<String>,
    pub source: EventSourceV4,
}

// Flattening a tagged body into Serde's buffered Content loses access to
// raw historical accounting and to the usage summary's RawValue decoder.
// Read the JSONL envelope fields directly and only then decode the typed body.
impl<'de> Deserialize<'de> for EventV4 {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Wire {
            schema_version: u32,
            run_id: String,
            event_seq: u64,
            #[serde(rename = "type")]
            kind: String,
            data: Box<serde_json::value::RawValue>,
            emitted_at: String,
            thread_id: Option<String>,
            source: EventSourceV4,
        }
        let wire = Wire::deserialize(deserializer)?;
        let kind = serde_json::to_string(&wire.kind).map_err(serde::de::Error::custom)?;
        let body =
            serde_json::from_str(&format!(r#"{{"type":{kind},"data":{}}}"#, wire.data.get()))
                .map_err(serde::de::Error::custom)?;
        Ok(Self {
            schema_version: wire.schema_version,
            run_id: wire.run_id,
            event_seq: wire.event_seq,
            body,
            emitted_at: wire.emitted_at,
            thread_id: wire.thread_id,
            source: wire.source,
        })
    }
}

/// Final exporter report isolated from native `StudioShutdownReport`.
#[derive(Debug, Clone)]
pub struct RunExportReport {
    pub run_id: String,
    pub started_at: String,
    pub manifest_sha256: String,
    pub root_thread_id: Option<String>,
    pub trace_complete: bool,
    pub usage_complete: bool,
    pub cost_complete: bool,
    pub trace: TraceSummaryV4,
    pub usage: Option<UsageExportV4>,
    pub export_finalize_ms: Option<u64>,
    pub settlement: SettlementReport,
    pub artifacts: ArtifactReport,
}
