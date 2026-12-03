//! Typed bridge conversions for the per-agent statistics read model.

use pl_studio_statistics::{
    ActiveStatistics, AgentCostSummary, AgentId, AgentKey, AgentStatisticsPage,
    AgentStatisticsRecord, AgentStatisticsSnapshot, AgentUsageTotals, CompletedStatistics,
    Completeness, CostSource, CurrencyCost, Evidence, HistoryCursor, HistoryQuery, KnownCounter,
    ObservationUnit, Outcome, OutcomeCounts, RunCorrelation, SessionId, Source, StatisticsHealth,
    StatisticsPhase, StatisticsRecordKind, TerminalObservation, TimingObservation, TokenCounters,
    UsageCounters,
};

use super::super::types::agent::{
    BridgeActiveStatistics, BridgeAgentCostSummary, BridgeAgentKey, BridgeAgentStatisticsPage,
    BridgeAgentStatisticsRecord, BridgeAgentStatisticsSnapshot, BridgeAgentUsageTotals,
    BridgeCompletedStatistics, BridgeContextStatistics, BridgeCurrencyCost, BridgeHistoryCursor,
    BridgeKnownCounter, BridgeLiveRate, BridgeOutcomeCounts, BridgeRunCorrelation,
    BridgeStatisticsCompleteness, BridgeStatisticsCostObservation, BridgeStatisticsCostSource,
    BridgeStatisticsEvidence, BridgeStatisticsHealth, BridgeStatisticsOutcome,
    BridgeStatisticsPhase, BridgeStatisticsRecordKind, BridgeStatisticsSource,
    BridgeStatisticsUnit, BridgeTerminalObservation, BridgeTimingObservation, BridgeTokenCounters,
    BridgeUsageCounters,
};
use crate::api::studio::types::BridgeError;

/// 桥接身份 → 合同身份；空身份在进入运行时前就以 `InvalidArgument` 拒绝。
pub(in crate::api::studio::statistics) fn agent_key(
    agent: BridgeAgentKey,
) -> Result<AgentKey, BridgeError> {
    let invalid = |_| {
        BridgeError::from(pl_studio_runtime::StudioError::invalid_argument(
            "agent statistics identity must not be empty",
        ))
    };
    Ok(AgentKey {
        session_id: SessionId::new(agent.session_id).map_err(invalid)?,
        agent_id: AgentId::new(agent.agent_id).map_err(invalid)?,
    })
}

pub(in crate::api::studio::statistics) fn bridge_agent_key(agent: &AgentKey) -> BridgeAgentKey {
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

fn known(value: &KnownCounter) -> BridgeKnownCounter {
    BridgeKnownCounter {
        known: value.known,
        completeness: completeness(value.completeness),
    }
}

fn tokens(value: &TokenCounters) -> BridgeTokenCounters {
    BridgeTokenCounters {
        input_tokens: known(&value.input_tokens),
        output_tokens: known(&value.output_tokens),
        cache_read_tokens: known(&value.cache_read_tokens),
        cache_write_tokens: known(&value.cache_write_tokens),
        reasoning_tokens: known(&value.reasoning_tokens),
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

fn usage(value: &UsageCounters) -> BridgeUsageCounters {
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

fn cost_source(value: CostSource) -> BridgeStatisticsCostSource {
    match value {
        CostSource::PriceEstimate => BridgeStatisticsCostSource::PriceEstimate,
        CostSource::NoCharge => BridgeStatisticsCostSource::NoCharge,
        CostSource::Unpriced => BridgeStatisticsCostSource::Unpriced,
        CostSource::Disabled => BridgeStatisticsCostSource::Disabled,
        CostSource::LegacyUnknown => BridgeStatisticsCostSource::LegacyUnknown,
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
        cost: value
            .cost
            .as_ref()
            .map(|cost| BridgeStatisticsCostObservation {
                amount: cost.amount,
                currency: cost.currency.clone(),
                source: cost_source(cost.source),
            }),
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
        usage_status: value.usage_status.into(),
        evidence: evidence(value.evidence),
    }
}

fn health(value: &StatisticsHealth) -> BridgeStatisticsHealth {
    BridgeStatisticsHealth {
        live_gap: value.live_gap,
        statistics_pending: value.statistics_pending,
        statistics_gap: value.statistics_gap,
        read_failed: value.read_failed,
        measurement_unavailable: value.measurement_unavailable,
    }
}

pub(in crate::api::studio::statistics) fn bridge_cost_summary(
    value: &AgentCostSummary,
) -> BridgeAgentCostSummary {
    BridgeAgentCostSummary {
        currencies: value.currencies.iter().map(bridge_currency_cost).collect(),
        observations_without_cost: value.observations_without_cost,
    }
}

fn bridge_currency_cost(value: &CurrencyCost) -> BridgeCurrencyCost {
    BridgeCurrencyCost {
        currency: value.currency.clone(),
        native_estimated: value.native_estimated,
        reported_acp_attributed: value.reported_acp_attributed,
        reported_acp_lifetime: value.reported_acp_lifetime,
        known_attributed_total: value.known_attributed_total,
        completeness: completeness(value.completeness),
    }
}

pub(in crate::api::studio::statistics) fn bridge_agent_snapshot(
    value: &AgentStatisticsSnapshot,
) -> BridgeAgentStatisticsSnapshot {
    BridgeAgentStatisticsSnapshot {
        agent: bridge_agent_key(&value.agent),
        owner_epoch: value.owner_epoch.clone(),
        revision: value.revision,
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
        totals: totals(&value.totals),
        cost: bridge_cost_summary(&value.cost),
        health: health(&value.health),
    }
}

pub(in crate::api::studio::statistics) fn history_query(
    cursor: Option<BridgeHistoryCursor>,
    limit: Option<u32>,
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
