//! Source-independent facts admitted into the statistics service.
//!
//! Producers hand over explicit enum values, never JSON with string event names. Every optional
//! field is unknown (`None`) rather than zero-filled, so a reported zero and a missing value stay
//! distinguishable through persistence and into the published snapshot.

use pl_model_types::model::{
    CostEvidence, CostKind, CostValue, Currency, Decimal, UsageCosts, decimal_string,
};
use pl_model_types::usage::{CoverageReason, UsageField};
use pl_protocol::FirstOutputSource;
use serde::{Deserialize, Serialize};
#[cfg(feature = "ledger")]
use std::sync::Arc;

use crate::agent::AgentKey;
use crate::models::UsageReportStatus;

/// Monotonic ticket assigned synchronously when a durable [`StatisticsFact`] is admitted.
///
/// Admission does not mean the fact is already durable; the single `CallsWriter` advances the
/// processed watermark after committing or explicitly rejecting the fact.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct AdmissionTicket(pub u64);

/// One durable statistics fact admitted through [`crate::service::StatisticsSink::try_submit_fact`].
///
/// Reuses existing normalized receipt/observation types without parallel DTOs.
#[derive(Debug, Clone)]
#[cfg_attr(not(feature = "ledger"), allow(clippy::large_enum_variant))]
pub enum StatisticsFact {
    /// Native physical sub-attempt receipt with optional export run correlation.
    #[cfg(feature = "ledger")]
    NativeReceipt {
        receipt: any_agent::model::ApiCallEvent,
        run_id: Option<Arc<str>>,
    },
    /// Normalized ACP prompt terminal observation.
    AcpTerminal(Box<TerminalObservation>),
    /// Verified AGY generation archive row.
    AcpGeneration(Box<AcpGeneration>),
    /// Cumulative remote session cost report.
    AcpCost(AcpCostObservation),
}

impl StatisticsFact {
    /// Validates structural invariants before entering the single writer queue.
    pub fn validate(&self) -> Result<(), StatisticsAdmissionError> {
        match self {
            #[cfg(feature = "ledger")]
            Self::NativeReceipt { .. } => Ok(()),
            Self::AcpTerminal(observation) => observation.validate(),
            Self::AcpGeneration(generation) => generation.validate(),
            Self::AcpCost(observation) => observation.validate(),
        }
    }
}

/// One non-durable owner/live observation admitted through a bound statistics sink.
///
/// Durable facts go exclusively through [`StatisticsFact`] / `try_submit_fact`.
/// The bound `AgentKey` is known to the sink and never travels inside the input.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum StatisticsInput {
    /// Progress of the foreground attempt; latest-value, never billed and never accumulated.
    Live(LiveObservation),
    /// Current context capacity and occupancy, including notifications between prompts.
    Context(ContextObservation),
    /// The bound execution finished: its live baseline ends and its admission closes.
    ExecutionEnded,
}

/// Absolute context occupancy of the bound execution, never a usage delta.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ContextObservation {
    pub source_sequence: u64,
    pub used_tokens: u64,
    pub size_tokens: u64,
    pub observed_at: i64,
}

/// Nature of the evidence behind a fact.
///
/// This is the sample's quality and never substitutes [`UsageReportStatus`], which only says how
/// complete the original usage report was.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Evidence {
    Measured,
    Estimated,
    #[default]
    Unknown,
}

/// Producer that observed a fact.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Source {
    NativeApi,
    AcpProtocol,
    /// ACP prompt text progress converted to tokens; never a measured model call.
    AcpTextEstimate,
    /// Verified generation log of an ACP agent.
    AgYLog,
    #[default]
    LegacyUnknown,
}

/// What one terminal counts as.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ObservationUnit {
    /// One physical Native API transport attempt; a domain request retry has its own record.
    ApiAttempt,
    /// One ACP prompt whatever happened internally; never an API request count.
    AcpPrompt,
    /// One verified generation of an ACP conversation archive; the counted unit of ACP
    /// measurement. It belongs to exactly one prompt and is never a prompt itself.
    AcpGeneration,
}

/// Final result of one terminal.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Outcome {
    Succeeded,
    Failed,
    Cancelled,
    #[default]
    Unknown,
}

/// Execution phase carried by a live observation.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum StatisticsPhase {
    Preparing,
    AwaitingStorage,
    #[default]
    Running,
    Stopping,
}

/// Raw usage counters of one report; every counter is independently unknown.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UsageCounters {
    pub input_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
    pub cache_read_tokens: Option<u64>,
    pub cache_write_tokens: Option<u64>,
    pub reasoning_tokens: Option<u64>,
    pub total_tokens: Option<u64>,
}

/// Latencies of one terminal in milliseconds; a missing value was never measured.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TimingObservation {
    pub ttft_millis: Option<u64>,
    /// Post-first-token generation time; a diagnostic, never a throughput denominator.
    pub decode_millis: Option<u64>,
    /// Total response time including the wait for the first token.
    pub response_millis: Option<u64>,
    pub first_output_source: FirstOutputSource,
}

impl TimingObservation {
    /// The first-token boundary is either fully known inside the total response or fully unknown.
    pub fn first_output_boundary_consistent(&self) -> bool {
        match (self.ttft_millis, self.decode_millis) {
            (None, None) => true,
            (Some(ttft_millis), Some(decode_millis)) => match self.response_millis {
                Some(response_millis) => {
                    ttft_millis <= response_millis && decode_millis == response_millis - ttft_millis
                }
                None => false,
            },
            (Some(_), None) | (None, Some(_)) => false,
        }
    }

    /// A known positive total response time with a consistent optional first-token boundary.
    /// Only such timing pairs with output tokens for throughput.
    pub fn has_throughput_sample(&self) -> bool {
        matches!(self.response_millis, Some(response_millis) if response_millis > 0)
            && self.first_output_boundary_consistent()
    }

    /// The measured first-token latency, only when the boundary is consistent.
    pub fn ttft_sample(&self) -> Option<u64> {
        if self.first_output_boundary_consistent() {
            self.ttft_millis
        } else {
            None
        }
    }
}

/// Turn and run a terminal belongs to; either part may be unknown.
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunCorrelation {
    pub turn_id: Option<String>,
    pub run_id: Option<String>,
}

pub(crate) fn validate_costs(costs: &UsageCosts) -> Result<(), StatisticsAdmissionError> {
    for assessment in [&costs.standard, &costs.actual] {
        if let CostValue::Known { amount, .. } = &assessment.value
            && amount.amount < Decimal::ZERO
        {
            return Err(StatisticsAdmissionError::Invalid {
                reason: "cost amount must be non-negative",
            });
        }
    }
    Ok(())
}

/// One per-field diagnostic entry explaining why a field is missing, invalid, non-terminal, or legacy.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FieldDiagnostic {
    pub field: UsageField,
    pub reason: CoverageReason,
}

/// Final state of one API attempt or ACP prompt, normalized from any source.
///
/// `record_id` is the physical record identity (Native `inference_id`, ACP
/// `acp:{generation}:{sequence}`): the same id with the same content is a no-op, the same id
/// with different facts is a conflict. `completed_at` is the original observation time in UTC
/// seconds, not the storage time. Every optional field is unknown rather than defaulted, so a
/// reported zero stays `Some(0)`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TerminalObservation {
    pub record_id: String,
    pub unit: ObservationUnit,
    pub source: Source,
    pub outcome: Outcome,
    /// Original observation time in UTC seconds.
    pub completed_at: i64,
    pub purpose: Option<String>,
    pub account_id: Option<String>,
    pub account_name: Option<String>,
    pub configured_model: Option<String>,
    pub sent_model: Option<String>,
    pub reported_model: Option<String>,
    pub effort: Option<String>,
    pub requested_service_tier: Option<String>,
    pub correlation: RunCorrelation,
    /// Verified internal API calls behind an ACP prompt; unknown without a measurement.
    pub call_count: Option<u64>,
    pub usage: UsageCounters,
    pub timing: TimingObservation,
    pub usage_status: UsageReportStatus,
    pub evidence: Evidence,
    /// Frozen pricing or charge evidence. Even a wholly unpriced record carries two unknowns.
    pub costs: UsageCosts,
    /// Adapter-proven ACP coverage identity; missing positions cannot prove disjointness.
    pub acp_cost_scope: Option<AcpPromptCostScope>,
    /// Derived missing/invalid/non-terminal/legacy field diagnostics (never raw API payloads).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub field_issues: Vec<FieldDiagnostic>,
}

impl TerminalObservation {
    pub const fn cost_coverage_unit(&self) -> CostCoverageUnit {
        match self.unit {
            ObservationUnit::ApiAttempt => CostCoverageUnit::NativeAttempt,
            ObservationUnit::AcpPrompt => CostCoverageUnit::AcpPrompt,
            // A generation carries no cost evidence of its own; its prompt owns cost.
            ObservationUnit::AcpGeneration => CostCoverageUnit::AcpGeneration,
        }
    }

    /// Converts raw counters into `pl_model_types::model::ModelUsage` without repairing values.
    pub const fn model_usage(&self) -> pl_model_types::model::ModelUsage {
        pl_model_types::model::ModelUsage {
            input_tokens: self.usage.input_tokens,
            output_tokens: self.usage.output_tokens,
            cache_read_tokens: self.usage.cache_read_tokens,
            cache_write_tokens: self.usage.cache_write_tokens,
            reasoning_tokens: self.usage.reasoning_tokens,
            total_tokens: self.usage.total_tokens,
        }
    }

    /// Derives bounded per-field diagnostics from normalized field reports (no raw payload).
    pub fn derive_field_issues(&self, is_terminal: Option<bool>) -> Vec<FieldDiagnostic> {
        use pl_model_types::usage::{
            CachePairReport, FieldInvalidReason, FieldReport, UsageFieldMask, UsageOutcome,
            normalize_field_reports,
        };
        if self.usage_status == UsageReportStatus::LegacyUnknown
            || self.source == Source::LegacyUnknown
        {
            return [
                UsageField::Input,
                UsageField::Output,
                UsageField::CacheRead,
                UsageField::CacheWrite,
                UsageField::Reasoning,
                UsageField::Total,
            ]
            .into_iter()
            .map(|field| FieldDiagnostic {
                field,
                reason: CoverageReason::LegacyUnknown,
            })
            .collect();
        }
        // Estimated ACP text samples carry only output estimates, not provider usage.
        if self.evidence == Evidence::Estimated && self.source == Source::AcpTextEstimate {
            return Vec::new();
        }
        // Unknown-evidence stripped ACP prompt (superseded by AGY generations) has no own usage.
        if self.unit == ObservationUnit::AcpPrompt && self.evidence == Evidence::Unknown {
            return Vec::new();
        }
        let outcome = match self.outcome {
            Outcome::Succeeded => UsageOutcome::Succeeded,
            Outcome::Failed => UsageOutcome::Failed,
            Outcome::Cancelled => UsageOutcome::Cancelled,
            Outcome::Unknown => UsageOutcome::Interrupted,
        };
        let reports = normalize_field_reports(
            &self.model_usage(),
            outcome,
            is_terminal,
            UsageFieldMask::ALL,
        );
        let mut issues = Vec::new();
        let is_non_terminal = is_terminal == Some(false);
        for (field, report) in [
            (UsageField::Input, reports.input),
            (UsageField::Output, reports.output),
            (UsageField::CacheRead, reports.cache_read),
            (UsageField::CacheWrite, reports.cache_write),
            (UsageField::Reasoning, reports.reasoning),
            (UsageField::Total, reports.total),
        ] {
            match report {
                FieldReport::Reported(_) | FieldReport::Estimated(_) => {
                    if is_non_terminal {
                        issues.push(FieldDiagnostic {
                            field,
                            reason: CoverageReason::NonTerminal,
                        });
                    }
                }
                FieldReport::Unreported => {
                    let reason = if self.outcome == Outcome::Cancelled {
                        CoverageReason::CancelledBeforeUsage
                    } else if is_non_terminal {
                        CoverageReason::NonTerminal
                    } else {
                        CoverageReason::ProviderUnreported
                    };
                    issues.push(FieldDiagnostic { field, reason });
                }
                FieldReport::NotApplicable => {}
                FieldReport::Invalid(FieldInvalidReason::Overflow) => {
                    issues.push(FieldDiagnostic {
                        field,
                        reason: CoverageReason::Overflow,
                    });
                }
                FieldReport::Invalid(FieldInvalidReason::Inconsistent) => {
                    issues.push(FieldDiagnostic {
                        field,
                        reason: CoverageReason::Invalid,
                    });
                }
            }
        }
        match reports.cache_pair {
            CachePairReport::Valid { .. } => {}
            CachePairReport::NonTerminal { .. } => {
                issues.push(FieldDiagnostic {
                    field: UsageField::CachePair,
                    reason: CoverageReason::NonTerminal,
                });
            }
            CachePairReport::Invalid(_) => {
                issues.push(FieldDiagnostic {
                    field: UsageField::CachePair,
                    reason: CoverageReason::Invalid,
                });
            }
            CachePairReport::Unreported => {
                let reason = if self.outcome == Outcome::Cancelled {
                    CoverageReason::CancelledBeforeUsage
                } else {
                    CoverageReason::ProviderUnreported
                };
                issues.push(FieldDiagnostic {
                    field: UsageField::CachePair,
                    reason,
                });
            }
            CachePairReport::NotApplicable => {}
        }
        issues
    }

    /// Populates `self.field_issues` from normalized reports.
    pub fn populate_field_issues(&mut self, is_terminal: Option<bool>) {
        self.field_issues = self.derive_field_issues(is_terminal);
    }

    /// # Errors
    ///
    /// Returns [`StatisticsAdmissionError::Invalid`] for a blank record id or an invalid cost.
    pub fn validate(&self) -> Result<(), StatisticsAdmissionError> {
        if self.record_id.trim().is_empty() {
            return Err(StatisticsAdmissionError::Invalid {
                reason: "terminal record id is empty",
            });
        }
        if let Some(scope) = &self.acp_cost_scope {
            scope.session.validate()?;
            if self.unit != ObservationUnit::AcpPrompt
                || self
                    .account_id
                    .as_ref()
                    .is_some_and(|account| account != &scope.session.account_id)
                || scope
                    .interval
                    .is_some_and(|interval| interval.start >= interval.end)
            {
                return Err(StatisticsAdmissionError::Invalid {
                    reason: "terminal ACP scope is inconsistent or empty",
                });
            }
        }
        validate_costs(&self.costs)
    }
}

/// Progress of the foreground attempt of one execution instance.
///
/// Live data is never billed, never enters the ledger and never accumulates into totals. The
/// `(instance_id, run_id, transport_attempt)` key separates retries and auxiliary calls; a
/// model change is a new run, so samples are never differenced across models.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LiveObservation {
    pub instance_id: String,
    /// Request or prompt the sample belongs to.
    pub run_id: String,
    pub turn_id: Option<String>,
    /// Opaque purpose of an auxiliary call (title, review, compaction); such samples never
    /// become the foreground display.
    pub purpose: Option<String>,
    pub transport_attempt: u32,
    /// Monotonic sequence of the producing source; stale samples are ignored.
    pub source_sequence: u64,
    /// Time since the attempt started, as reported by the source.
    pub elapsed_ms: u64,
    /// Cumulative output tokens reported so far; `None` when this sample carried none.
    pub output_tokens: Option<u64>,
    /// Current context occupancy; this is not a cumulative token count.
    pub context_used_tokens: Option<u64>,
    pub context_size_tokens: Option<u64>,
    pub phase: StatisticsPhase,
    pub usage_status: UsageReportStatus,
    pub evidence: Evidence,
}

impl LiveObservation {
    /// # Errors
    ///
    /// Returns [`StatisticsAdmissionError::Invalid`] for blank identities or a context usage
    /// larger than its size.
    pub fn validate(&self) -> Result<(), StatisticsAdmissionError> {
        if self.instance_id.trim().is_empty() || self.run_id.trim().is_empty() {
            return Err(StatisticsAdmissionError::Invalid {
                reason: "live observation identity is empty",
            });
        }
        if let (Some(used), Some(size)) = (self.context_used_tokens, self.context_size_tokens)
            && used > size
        {
            return Err(StatisticsAdmissionError::Invalid {
                reason: "live context usage exceeds its size",
            });
        }
        Ok(())
    }
}

/// One verified generation of an ACP conversation archive.
///
/// Generations are the counted unit of ACP measurement: one prompt may produce several of
/// them, each with its own identity, usage, timing and reported model. A generation is
/// admitted as soon as its own evidence is verified, so it may precede the prompt terminal;
/// a late revision of the same generation completes previously unknown fields and never
/// creates a second record.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AcpGeneration {
    /// Stable call identity of this generation row.
    pub record_id: String,
    /// Prompt terminal this generation belongs to (`acp:{generation}:{sequence}`).
    pub prompt_record_id: String,
    /// Run of the owning prompt.
    pub run_id: String,
    /// Agent the owning prompt belonged to; must equal the key of the admitting sink.
    pub agent: AgentKey,
    pub account_id: String,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub account_name: Option<String>,
    /// UUID of the source conversation; with the account and the generation index it
    /// identifies the measured fact uniquely across rescans and recoveries.
    pub conversation_id: String,
    /// Row index of this generation in the source archive.
    pub generation_index: u64,
    /// Step index of the user-input step that opened the owning prompt.
    pub prompt_index: u64,
    /// Original observation time in UTC seconds, not the storage time.
    pub completed_at: i64,
    /// Only the counters this generation proves; missing counters stay unknown.
    pub usage: UsageCounters,
    /// This generation's own first-token, post-first-token and total response time.
    pub timing: TimingObservation,
    /// Independently attested generation assessments. Archive counters alone
    /// do not prove a charge, and cumulative session reports stay separate.
    #[serde(default)]
    pub costs: UsageCosts,
    /// Source-reported model of this generation; never the configured model.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub reported_model: Option<String>,
    /// Configured model identity frozen when the owning prompt was dispatched.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub configured_model: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub effort: Option<String>,
}

/// Stable call identity of one generation detail, derived only from its external evidence.
///
/// The same `(account, conversation, generation_index)` always yields the same record id, so a
/// rescan, a recovery or a second execution instance addressing the same archive row converges
/// on one ledger record instead of creating a second one.
pub fn acp_generation_record_id(
    account_id: &str,
    conversation_id: &str,
    generation_index: u64,
) -> String {
    format!("agy:{account_id}:{conversation_id}:{generation_index}")
}

impl AcpGeneration {
    /// # Errors
    ///
    /// Returns [`StatisticsAdmissionError::Invalid`] for blank identities, a negative
    /// observation time, missing or zero output, or a response time that cannot pair with
    /// its output tokens.
    pub fn validate(&self) -> Result<(), StatisticsAdmissionError> {
        if self.record_id.trim().is_empty()
            || self.prompt_record_id.trim().is_empty()
            || self.run_id.trim().is_empty()
            || self.account_id.trim().is_empty()
            || self.conversation_id.trim().is_empty()
        {
            return Err(StatisticsAdmissionError::Invalid {
                reason: "generation identity is empty",
            });
        }
        if self.completed_at < 0 {
            return Err(StatisticsAdmissionError::Invalid {
                reason: "generation observation time is negative",
            });
        }
        if !matches!(self.usage.output_tokens, Some(output) if output > 0) {
            return Err(StatisticsAdmissionError::Invalid {
                reason: "generation output tokens must be positive",
            });
        }
        if !self.timing.has_throughput_sample() {
            return Err(StatisticsAdmissionError::Invalid {
                reason: "generation timing cannot pair with its output tokens",
            });
        }
        validate_costs(&self.costs)
    }

    /// The normalized terminal this generation contributes to the ledger.
    ///
    /// # Errors
    ///
    /// Returns [`StatisticsAdmissionError::Invalid`] when the generation itself is invalid.
    pub fn observation(&self) -> Result<TerminalObservation, StatisticsAdmissionError> {
        self.validate()?;
        let usage_status = if [
            self.usage.input_tokens,
            self.usage.cache_read_tokens,
            self.usage.cache_write_tokens,
            self.usage.reasoning_tokens,
            self.usage.total_tokens,
        ]
        .into_iter()
        .all(|counter| counter.is_some())
        {
            UsageReportStatus::Reported
        } else {
            UsageReportStatus::Partial
        };
        Ok(TerminalObservation {
            record_id: self.record_id.clone(),
            unit: ObservationUnit::AcpGeneration,
            source: Source::AgYLog,
            outcome: Outcome::Succeeded,
            completed_at: self.completed_at,
            purpose: None,
            account_id: Some(self.account_id.clone()),
            account_name: self.account_name.clone(),
            configured_model: self.configured_model.clone(),
            sent_model: None,
            reported_model: self.reported_model.clone(),
            effort: self.effort.clone(),
            requested_service_tier: None,
            correlation: RunCorrelation {
                turn_id: None,
                run_id: Some(self.run_id.clone()),
            },
            call_count: None,
            usage: self.usage,
            timing: self.timing,
            usage_status,
            evidence: Evidence::Measured,
            costs: self.costs.clone(),
            acp_cost_scope: None,
            field_issues: Vec::new(),
        })
    }
}

pub(crate) fn cost_evidence_rank(evidence: CostEvidence) -> u8 {
    match evidence {
        CostEvidence::ProviderConfirmed | CostEvidence::BillingPolicy => 2,
        CostEvidence::OfficialTariff
        | CostEvidence::AccountTariff
        | CostEvidence::ProviderReported
        | CostEvidence::LegacyEstimate => 1,
    }
}

pub(crate) fn cost_rank(value: &CostValue) -> u8 {
    match value {
        CostValue::Known { evidence, .. } | CostValue::Zero { evidence, .. } => {
            cost_evidence_rank(*evidence)
        }
        CostValue::Unknown { .. } => 0,
    }
}

/// Cost classification asserted by the ACP adapter, not inferred from the amount.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ReportedCostKind {
    Standard,
    Actual,
    Unclassified,
}

impl ReportedCostKind {
    pub const fn classified(self) -> Option<CostKind> {
        match self {
            Self::Standard => Some(CostKind::Standard),
            Self::Actual => Some(CostKind::Actual),
            Self::Unclassified => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum CostCoverageUnit {
    NativeAttempt,
    AcpPrompt,
    /// Generation details carry no cost evidence of their own; their prompt owns coverage.
    AcpGeneration,
    SessionCumulativeReport,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AcpRemoteSession {
    pub account_id: String,
    pub external_session_id: String,
}

impl AcpRemoteSession {
    fn validate(&self) -> Result<(), StatisticsAdmissionError> {
        if self.account_id.trim().is_empty() || self.external_session_id.trim().is_empty() {
            return Err(StatisticsAdmissionError::Invalid {
                reason: "ACP remote session identity is empty",
            });
        }
        Ok(())
    }
}

/// Half-open interval in an adapter-verified, session-local coverage coordinate.
/// These positions are neither timestamps nor inferred from prompt counts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AcpCostInterval {
    pub start: u64,
    pub end: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AcpPromptCostScope {
    pub session: AcpRemoteSession,
    pub interval: Option<AcpCostInterval>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "interval", rename_all = "camelCase")]
pub enum AcpCostCoverageScope {
    Unspecified,
    /// Attests continuous coverage from the local monetary baseline through `end`.
    /// A fresh session starts at 0; for an adopted session, the first report's
    /// `end` anchors the baseline. An empty interval can establish that anchor.
    LocalInterval(AcpCostInterval),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum AcpCostSessionOrigin {
    Fresh,
    Adopted,
}

/// Provenance of the amount and the independent basis for classifying its semantics.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AcpCostClassification {
    pub source: String,
    pub basis: Option<String>,
    pub evidence: CostEvidence,
}

/// Cumulative report for a remote session, never a per-call charge.
/// The admitting [`crate::AgentExecutionKey`] supplies Agent and lease identity.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AcpCostObservation {
    #[serde(flatten)]
    pub session: AcpRemoteSession,
    pub currency: Currency,
    #[serde(with = "decimal_string")]
    pub reported_amount: Decimal,
    pub kind: ReportedCostKind,
    pub classification: AcpCostClassification,
    pub coverage_scope: AcpCostCoverageScope,
    /// Only used to initialize a monetary baseline, never to reset an existing stream.
    pub origin: AcpCostSessionOrigin,
    pub instance_id: String,
    /// Monotonic within this execution and stream.
    pub source_sequence: u64,
    /// Observation time in UTC seconds, not the time of an underlying API call.
    pub observed_at: i64,
}

impl AcpCostObservation {
    pub const fn cost_coverage_unit(&self) -> CostCoverageUnit {
        CostCoverageUnit::SessionCumulativeReport
    }

    /// # Errors
    ///
    /// Returns [`StatisticsAdmissionError::Invalid`] for invalid identity, amount or provenance.
    pub fn validate(&self) -> Result<(), StatisticsAdmissionError> {
        self.session.validate()?;
        if self.instance_id.trim().is_empty() || self.classification.source.trim().is_empty() {
            return Err(StatisticsAdmissionError::Invalid {
                reason: "ACP cost identity or source is empty",
            });
        }
        if self.reported_amount < Decimal::ZERO {
            return Err(StatisticsAdmissionError::Invalid {
                reason: "reported cost amount must be non-negative",
            });
        }
        if self.kind.classified().is_some()
            && self
                .classification
                .basis
                .as_deref()
                .is_none_or(|basis| basis.trim().is_empty())
        {
            return Err(StatisticsAdmissionError::Invalid {
                reason: "classified ACP cost requires a classification basis",
            });
        }
        if let AcpCostCoverageScope::LocalInterval(interval) = self.coverage_scope
            && interval.start > interval.end
        {
            return Err(StatisticsAdmissionError::Invalid {
                reason: "ACP cost coverage interval is reversed",
            });
        }
        Ok(())
    }
}

/// Why a producer-side fact was not admitted.
///
/// Admission failures never interrupt the model or ACP business; the producer marks the
/// matching gap on the agent's health instead.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum StatisticsAdmissionError {
    #[error("statistics admission queue is full")]
    QueueFull,
    #[error("statistics admission is closed")]
    Closed,
    #[error("statistics fact cannot be attributed: {reason}")]
    Unattributed { reason: &'static str },
    #[error("invalid statistics input: {reason}")]
    Invalid { reason: &'static str },
    #[error("conflicting statistics fact: {reason}")]
    Conflict { reason: &'static str },
}

impl StatisticsInput {
    /// Checks the invariants every non-durable input must hold before it is admitted.
    ///
    /// # Errors
    ///
    /// Returns the [`StatisticsAdmissionError`] of the carried input; `ExecutionEnded` is always valid.
    pub fn validate(&self) -> Result<(), StatisticsAdmissionError> {
        match self {
            Self::Live(observation) => observation.validate(),
            Self::Context(_) | Self::ExecutionEnded => Ok(()),
        }
    }
}
