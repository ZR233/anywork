//! Typed bridge conversions for the per-agent statistics read model.

use pl_studio_runtime::{TokenSpeed, TokenSpeedSource};
use pl_studio_statistics::{
    ActiveStatistics, AdmissionGapReason, AdmissionGapScope, AdmissionGapSummary, AgentId,
    AgentKey, AgentStatisticsPage, AgentStatisticsRecord, AgentStatisticsSnapshot,
    AgentUsageTotals, CompletedStatistics, Completeness, CoverageReason, CoverageReasons, Evidence,
    FieldDiagnostic, HistoryCursor, HistoryQuery, KnownCounter, ObservationUnit, Outcome,
    OutcomeCounts, RunCorrelation, SessionId, Source, StatisticsHealth, StatisticsPhase,
    StatisticsRecordKind, TerminalObservation, TimingObservation, TokenCounters, UsageCounters,
    UsageField,
};

use super::super::types::agent::{
    BridgeActiveStatistics, BridgeAdmissionGapReason, BridgeAdmissionGapScope,
    BridgeAdmissionGapSummary, BridgeAgentKey, BridgeAgentStatisticsPage,
    BridgeAgentStatisticsRecord, BridgeAgentStatisticsSnapshot, BridgeAgentUsageTotals,
    BridgeCompletedStatistics, BridgeContextStatistics, BridgeCoverageReason,
    BridgeFieldDiagnostic, BridgeHistoryCursor, BridgeKnownCounter, BridgeLiveRate,
    BridgeNativeCacheUsage, BridgeOutcomeCounts, BridgeRunCorrelation,
    BridgeStatisticsCompleteness, BridgeStatisticsEvidence, BridgeStatisticsHealth,
    BridgeStatisticsOutcome, BridgeStatisticsPhase, BridgeStatisticsRecordKind,
    BridgeStatisticsSource, BridgeStatisticsUnit, BridgeTerminalObservation,
    BridgeTimingObservation, BridgeTokenCounters, BridgeTokenSpeedSnapshot, BridgeTokenSpeedSource,
    BridgeUsageCounters, BridgeUsageField,
};
use crate::api::studio::types::BridgeError;

/// 桥接身份 → 合同身份；空身份在进入运行时前就以 `InvalidArgument` 拒绝。
impl TryFrom<BridgeAgentKey> for AgentKey {
    type Error = BridgeError;

    fn try_from(agent: BridgeAgentKey) -> Result<Self, Self::Error> {
        let invalid =
            |_| BridgeError::invalid_argument("agent statistics identity must not be empty");
        Ok(Self {
            session_id: SessionId::new(agent.session_id).map_err(invalid)?,
            agent_id: AgentId::new(agent.agent_id).map_err(invalid)?,
        })
    }
}

pub(in crate::api::studio) fn bridge_agent_key(agent: &AgentKey) -> BridgeAgentKey {
    BridgeAgentKey {
        session_id: agent.session_id.to_string(),
        agent_id: agent.agent_id.to_string(),
    }
}

pub(super) fn evidence(value: Evidence) -> BridgeStatisticsEvidence {
    match value {
        Evidence::Measured => BridgeStatisticsEvidence::Measured,
        Evidence::Estimated => BridgeStatisticsEvidence::Estimated,
        Evidence::Unknown => BridgeStatisticsEvidence::Unknown,
    }
}

impl From<TokenSpeed> for BridgeTokenSpeedSnapshot {
    fn from(value: TokenSpeed) -> Self {
        Self {
            tokens_per_second: value.tokens_per_second,
            source: match value.source {
                TokenSpeedSource::Live => BridgeTokenSpeedSource::Live,
                TokenSpeedSource::LastCompleted => BridgeTokenSpeedSource::LastCompleted,
                TokenSpeedSource::Unavailable => BridgeTokenSpeedSource::Unavailable,
            },
            evidence: value.evidence.map(evidence),
        }
    }
}

pub(super) fn source(value: Source) -> BridgeStatisticsSource {
    match value {
        Source::NativeApi => BridgeStatisticsSource::NativeApi,
        Source::AcpProtocol => BridgeStatisticsSource::AcpProtocol,
        Source::AcpTextEstimate => BridgeStatisticsSource::AcpTextEstimate,
        Source::AgYLog => BridgeStatisticsSource::AgYLog,
        Source::LegacyUnknown => BridgeStatisticsSource::LegacyUnknown,
    }
}

pub(super) fn unit(value: ObservationUnit) -> BridgeStatisticsUnit {
    match value {
        ObservationUnit::ApiAttempt => BridgeStatisticsUnit::ApiAttempt,
        ObservationUnit::AcpPrompt => BridgeStatisticsUnit::AcpPrompt,
        ObservationUnit::AcpGeneration => BridgeStatisticsUnit::AcpGeneration,
    }
}

fn outcome(value: Outcome) -> BridgeStatisticsOutcome {
    match value {
        Outcome::Succeeded => BridgeStatisticsOutcome::Succeeded,
        Outcome::Failed => BridgeStatisticsOutcome::Failed,
        Outcome::Cancelled => BridgeStatisticsOutcome::Cancelled,
        Outcome::Unknown => BridgeStatisticsOutcome::Unknown,
    }
}

fn phase(value: StatisticsPhase) -> BridgeStatisticsPhase {
    match value {
        StatisticsPhase::Preparing => BridgeStatisticsPhase::Preparing,
        StatisticsPhase::AwaitingStorage => BridgeStatisticsPhase::AwaitingStorage,
        StatisticsPhase::Running => BridgeStatisticsPhase::Running,
        StatisticsPhase::Stopping => BridgeStatisticsPhase::Stopping,
    }
}

fn completeness(value: Completeness) -> BridgeStatisticsCompleteness {
    match value {
        Completeness::Complete => BridgeStatisticsCompleteness::Complete,
        Completeness::Partial => BridgeStatisticsCompleteness::Partial,
        Completeness::Unknown => BridgeStatisticsCompleteness::Unknown,
    }
}

fn coverage_reason(value: CoverageReason) -> BridgeCoverageReason {
    match value {
        CoverageReason::ProviderUnreported => BridgeCoverageReason::ProviderUnreported,
        CoverageReason::NotApplicable => BridgeCoverageReason::NotApplicable,
        CoverageReason::NonTerminal => BridgeCoverageReason::NonTerminal,
        CoverageReason::CancelledBeforeUsage => BridgeCoverageReason::CancelledBeforeUsage,
        CoverageReason::Invalid => BridgeCoverageReason::Invalid,
        CoverageReason::LegacyUnknown => BridgeCoverageReason::LegacyUnknown,
        CoverageReason::LedgerAdmissionGap => BridgeCoverageReason::LedgerAdmissionGap,
        CoverageReason::Overflow => BridgeCoverageReason::Overflow,
    }
}

fn coverage_reasons(value: CoverageReasons) -> Vec<BridgeCoverageReason> {
    value.iter().into_iter().map(coverage_reason).collect()
}

fn usage_field(value: UsageField) -> BridgeUsageField {
    match value {
        UsageField::Input => BridgeUsageField::Input,
        UsageField::Output => BridgeUsageField::Output,
        UsageField::CacheRead => BridgeUsageField::CacheRead,
        UsageField::CacheWrite => BridgeUsageField::CacheWrite,
        UsageField::Reasoning => BridgeUsageField::Reasoning,
        UsageField::Total => BridgeUsageField::Total,
        UsageField::InferenceCount => BridgeUsageField::InferenceCount,
        UsageField::CachePair => BridgeUsageField::CachePair,
        UsageField::ThroughputPair => BridgeUsageField::ThroughputPair,
    }
}

fn usage_field_from_bridge(value: BridgeUsageField) -> UsageField {
    match value {
        BridgeUsageField::Input => UsageField::Input,
        BridgeUsageField::Output => UsageField::Output,
        BridgeUsageField::CacheRead => UsageField::CacheRead,
        BridgeUsageField::CacheWrite => UsageField::CacheWrite,
        BridgeUsageField::Reasoning => UsageField::Reasoning,
        BridgeUsageField::Total => UsageField::Total,
        BridgeUsageField::InferenceCount => UsageField::InferenceCount,
        BridgeUsageField::CachePair => UsageField::CachePair,
        BridgeUsageField::ThroughputPair => UsageField::ThroughputPair,
    }
}

fn field_diagnostic(value: &FieldDiagnostic) -> BridgeFieldDiagnostic {
    BridgeFieldDiagnostic {
        field: usage_field(value.field),
        reason: coverage_reason(value.reason),
    }
}

fn admission_gap_reason(value: AdmissionGapReason) -> BridgeAdmissionGapReason {
    match value {
        AdmissionGapReason::QueueFull => BridgeAdmissionGapReason::QueueFull,
        AdmissionGapReason::QueueBytes => BridgeAdmissionGapReason::QueueBytes,
        AdmissionGapReason::WriterClosed => BridgeAdmissionGapReason::WriterClosed,
        AdmissionGapReason::Unattributed => BridgeAdmissionGapReason::Unattributed,
        AdmissionGapReason::Invalid => BridgeAdmissionGapReason::Invalid,
        AdmissionGapReason::Conflict => BridgeAdmissionGapReason::Conflict,
        AdmissionGapReason::Overflow => BridgeAdmissionGapReason::Overflow,
        AdmissionGapReason::WriterPanic => BridgeAdmissionGapReason::WriterPanic,
        AdmissionGapReason::PostLeaseRejected => BridgeAdmissionGapReason::PostLeaseRejected,
    }
}

fn admission_gap_scope(value: AdmissionGapScope) -> BridgeAdmissionGapScope {
    match value {
        AdmissionGapScope::Agent => BridgeAdmissionGapScope::Agent,
        AdmissionGapScope::Session => BridgeAdmissionGapScope::Session,
        AdmissionGapScope::Global => BridgeAdmissionGapScope::Global,
    }
}

fn admission_gap_summary(value: &AdmissionGapSummary) -> BridgeAdmissionGapSummary {
    BridgeAdmissionGapSummary {
        scope: admission_gap_scope(value.scope),
        reason: admission_gap_reason(value.reason),
        count: value.count,
        first_at: value.first_at,
        last_at: value.last_at,
        recent_record_ids: value.recent_record_ids.clone(),
    }
}

fn known(value: &KnownCounter) -> BridgeKnownCounter {
    BridgeKnownCounter {
        known: value.known,
        completeness: completeness(value.completeness),
        covered: value.covered,
        applicable: value.applicable,
        reasons: coverage_reasons(value.reasons),
        overflow: value.overflow,
    }
}

fn tokens(value: &TokenCounters) -> BridgeTokenCounters {
    BridgeTokenCounters {
        input_tokens: known(&value.input_tokens),
        output_tokens: known(&value.output_tokens),
        cache_read_tokens: known(&value.cache_read_tokens),
        cache_write_tokens: known(&value.cache_write_tokens),
        reasoning_tokens: known(&value.reasoning_tokens),
        total_tokens: known(&value.total_tokens),
    }
}

fn outcomes(value: &OutcomeCounts) -> BridgeOutcomeCounts {
    BridgeOutcomeCounts {
        succeeded: value.succeeded,
        failed: value.failed,
        cancelled: value.cancelled,
        unknown: value.unknown,
    }
}

fn totals(value: &AgentUsageTotals) -> BridgeAgentUsageTotals {
    BridgeAgentUsageTotals {
        measured: tokens(&value.measured),
        estimated: tokens(&value.estimated),
        native_api_attempts: outcomes(&value.native_api_attempts),
        native_inference_calls: known(&value.native_inference_calls),
        native_cache_usage: BridgeNativeCacheUsage {
            sample_count: value.native_cache_usage.sample_count,
            input_tokens: value.native_cache_usage.input_tokens,
            read_tokens: value.native_cache_usage.read_tokens,
            incomplete: value.native_cache_usage.incomplete,
            applicable_count: value.native_cache_usage.applicable_count,
            non_terminal_count: value.native_cache_usage.non_terminal_count,
            invalid_count: value.native_cache_usage.invalid_count,
            unreported_count: value.native_cache_usage.unreported_count,
            legacy_unknown_count: value.native_cache_usage.legacy_unknown_count,
            overflow: value.native_cache_usage.overflow,
            reasons: coverage_reasons(value.native_cache_usage.reasons),
        },
        acp_prompts: outcomes(&value.acp_prompts),
        known_internal_api_calls: known(&value.known_internal_api_calls),
    }
}

fn live_rate(value: &pl_studio_statistics::LiveRate) -> BridgeLiveRate {
    BridgeLiveRate {
        tokens_per_second: value.tokens_per_second,
        interval_tokens: value.interval_tokens,
        interval_millis: value.interval_millis,
        evidence: evidence(value.evidence),
    }
}

fn active(value: &ActiveStatistics) -> BridgeActiveStatistics {
    BridgeActiveStatistics {
        instance_id: value.instance_id.clone(),
        run_id: value.run_id.clone(),
        transport_attempt: value.transport_attempt,
        phase: phase(value.phase),
        live_rate: value.live_rate.as_ref().map(live_rate),
        context_used_tokens: value.context_used_tokens,
        context_size_tokens: value.context_size_tokens,
        evidence: evidence(value.evidence),
        source_sequence: value.source_sequence,
        elapsed_ms: value.elapsed_ms,
    }
}

pub(super) fn usage(value: &UsageCounters) -> BridgeUsageCounters {
    BridgeUsageCounters {
        input_tokens: value.input_tokens,
        output_tokens: value.output_tokens,
        cache_read_tokens: value.cache_read_tokens,
        cache_write_tokens: value.cache_write_tokens,
        reasoning_tokens: value.reasoning_tokens,
        total_tokens: value.total_tokens,
    }
}

fn timing(value: &TimingObservation) -> BridgeTimingObservation {
    BridgeTimingObservation {
        ttft_millis: value.ttft_millis,
        decode_millis: value.decode_millis,
        response_millis: value.response_millis,
        first_output_source: value.first_output_source.into(),
    }
}

fn correlation(value: &RunCorrelation) -> BridgeRunCorrelation {
    BridgeRunCorrelation {
        turn_id: value.turn_id.clone(),
        run_id: value.run_id.clone(),
    }
}

fn terminal(value: &TerminalObservation) -> BridgeTerminalObservation {
    BridgeTerminalObservation {
        record_id: value.record_id.clone(),
        unit: unit(value.unit),
        source: source(value.source),
        outcome: outcome(value.outcome),
        completed_at: value.completed_at,
        purpose: value.purpose.clone(),
        account_id: value.account_id.clone(),
        account_name: value.account_name.clone(),
        configured_model: value.configured_model.clone(),
        sent_model: value.sent_model.clone(),
        reported_model: value.reported_model.clone(),
        effort: value.effort.clone(),
        requested_service_tier: value.requested_service_tier.clone(),
        correlation: correlation(&value.correlation),
        call_count: value.call_count,
        usage: usage(&value.usage),
        timing: timing(&value.timing),
        usage_status: value.usage_status.into(),
        evidence: evidence(value.evidence),
        costs: (&value.costs).into(),
        acp_cost_scope: value.acp_cost_scope.as_ref().map(Into::into),
        field_issues: value.field_issues.iter().map(field_diagnostic).collect(),
    }
}

fn completed(value: &CompletedStatistics) -> BridgeCompletedStatistics {
    BridgeCompletedStatistics {
        record_id: value.record_id.clone(),
        source: source(value.source),
        unit: unit(value.unit),
        outcome: outcome(value.outcome),
        completed_at: value.completed_at,
        tokens_per_second: value.tokens_per_second,
        ttft_millis: value.ttft_millis,
        response_millis: value.response_millis,
        usage: usage(&value.usage),
        costs: (&value.costs).into(),
        usage_status: value.usage_status.into(),
        evidence: evidence(value.evidence),
    }
}

pub(in crate::api::studio::statistics) fn health(
    value: &StatisticsHealth,
) -> BridgeStatisticsHealth {
    BridgeStatisticsHealth {
        live_gap: value.live_gap,
        statistics_pending: value.statistics_pending,
        statistics_gap: value.statistics_gap,
        read_failed: value.read_failed,
        measurement_unavailable: value.measurement_unavailable,
        gaps_stale: value.gaps_stale,
        admission_gaps: value
            .admission_gaps
            .iter()
            .map(admission_gap_summary)
            .collect(),
    }
}

pub(in crate::api::studio) fn bridge_agent_snapshot(
    value: &AgentStatisticsSnapshot,
) -> BridgeAgentStatisticsSnapshot {
    BridgeAgentStatisticsSnapshot {
        agent: bridge_agent_key(&value.agent),
        owner_epoch: value.owner_epoch.clone(),
        revision: value.revision,
        committed_revision: value.committed_revision,
        updated_at: value.updated_at,
        active: value.active.as_ref().map(active),
        context: value
            .context
            .as_ref()
            .map(|context| BridgeContextStatistics {
                used_tokens: context.used_tokens.clone(),
                size_tokens: context.size_tokens.clone(),
                previous_used_tokens: context.previous_used_tokens.clone(),
                observed_at: context.observed_at,
            }),
        last_completed: value.last_completed.as_ref().map(completed),
        latest_acp_generation: value.latest_acp_generation.as_ref().map(completed),
        totals: totals(&value.totals),
        costs: (&value.costs).into(),
        health: health(&value.health),
    }
}

pub(in crate::api::studio::statistics) fn history_query(
    cursor: Option<BridgeHistoryCursor>,
    limit: Option<u32>,
    missing_only: bool,
    field: Option<BridgeUsageField>,
) -> Result<HistoryQuery, BridgeError> {
    let cursor = match cursor {
        Some(cursor) => Some(HistoryCursor {
            recorded_at: cursor.recorded_at,
            kind: match cursor.kind {
                BridgeStatisticsRecordKind::Acp => StatisticsRecordKind::Acp,
                BridgeStatisticsRecordKind::LegacyEstimate => StatisticsRecordKind::LegacyEstimate,
                BridgeStatisticsRecordKind::Native => StatisticsRecordKind::Native,
            },
            record_id: cursor.record_id,
        }),
        None => None,
    };
    let query = HistoryQuery {
        cursor,
        limit: limit.unwrap_or(pl_studio_statistics::DEFAULT_HISTORY_LIMIT),
        missing_only,
        field: field.map(usage_field_from_bridge),
    };
    query
        .validate()
        .map_err(|error| BridgeError::from(pl_studio_runtime::StudioError::from(error)))?;
    Ok(query)
}

fn record_kind(value: StatisticsRecordKind) -> BridgeStatisticsRecordKind {
    match value {
        StatisticsRecordKind::Acp => BridgeStatisticsRecordKind::Acp,
        StatisticsRecordKind::LegacyEstimate => BridgeStatisticsRecordKind::LegacyEstimate,
        StatisticsRecordKind::Native => BridgeStatisticsRecordKind::Native,
    }
}

pub(in crate::api::studio::statistics) fn bridge_agent_history(
    value: &AgentStatisticsPage,
) -> BridgeAgentStatisticsPage {
    BridgeAgentStatisticsPage {
        items: value.items.iter().map(record).collect(),
        next_cursor: value
            .next_cursor
            .as_ref()
            .map(|cursor| BridgeHistoryCursor {
                recorded_at: cursor.recorded_at,
                kind: record_kind(cursor.kind),
                record_id: cursor.record_id.clone(),
            }),
    }
}

fn record(value: &AgentStatisticsRecord) -> BridgeAgentStatisticsRecord {
    BridgeAgentStatisticsRecord {
        recorded_at: value.recorded_at,
        kind: record_kind(value.kind),
        observation: terminal(&value.observation),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every owner unit keeps one bridge identity and one wire label; a new unit must not
    /// silently fall back to an existing one.
    #[test]
    fn every_observation_unit_keeps_its_bridge_identity_and_label() {
        for (owner, bridge) in [
            (
                ObservationUnit::ApiAttempt,
                BridgeStatisticsUnit::ApiAttempt,
            ),
            (ObservationUnit::AcpPrompt, BridgeStatisticsUnit::AcpPrompt),
            (
                ObservationUnit::AcpGeneration,
                BridgeStatisticsUnit::AcpGeneration,
            ),
        ] {
            assert_eq!(unit(owner), bridge);
            assert_eq!(
                serde_json::to_value(owner).unwrap(),
                serde_json::to_value(bridge).unwrap(),
                "owner and bridge labels must stay identical"
            );
        }
        assert_eq!(
            serde_json::to_value(ObservationUnit::AcpGeneration).unwrap(),
            "acpGeneration"
        );
    }
}
