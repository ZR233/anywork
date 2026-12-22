//! Typed bridge conversions for the statistics-only feed protocol.

mod agent;

pub(super) use agent::{bridge_agent_history, health, history_query};
pub(in crate::api::studio) use agent::{bridge_agent_key, bridge_agent_snapshot};

use super::types::{
    BridgeStatisticsDelivery, BridgeStatisticsEffortPage, BridgeStatisticsEffortSummary,
    BridgeStatisticsFeedHeader, BridgeStatisticsHistoryChange, BridgeStatisticsHistoryChangePage,
    BridgeStatisticsHistoryPage, BridgeStatisticsModelMatchState, BridgeStatisticsSample,
    BridgeStatisticsSummary, BridgeStatisticsSummaryChange, BridgeStatisticsSummaryChangePage,
    BridgeStatisticsSummaryMaterial, BridgeStatisticsSummaryPage,
};
use crate::api::studio::types::BridgeError;
use pl_studio_statistics::{
    StatisticsDelivery, StatisticsEffortPage, StatisticsError, StatisticsFeedHeader,
    StatisticsHistoryChangePage, StatisticsHistoryPage, StatisticsSummary,
    StatisticsSummaryChangePage, StatisticsSummaryMaterial, StatisticsSummaryPage,
};

pub(super) fn bridge_header(value: StatisticsFeedHeader) -> BridgeStatisticsFeedHeader {
    BridgeStatisticsFeedHeader {
        owner_epoch: value.owner_epoch,
        feed_id: value.feed_id,
        delivery_sequence: value.delivery_sequence,
        publication_revision: value.publication_revision,
        summaries_revision: value.summaries_revision,
        history_revision: value.history_revision,
        summary_count: value.summary_count,
        history_count: value.history_count,
        statistics_pending: value.statistics_pending,
        statistics_gap: value.statistics_gap,
        read_failed: value.read_failed,
        delivery: match value.delivery {
            StatisticsDelivery::Baseline => BridgeStatisticsDelivery::Baseline,
            StatisticsDelivery::Changes => BridgeStatisticsDelivery::Changes,
        },
        base_summaries_revision: value.base_summaries_revision,
        base_history_revision: value.base_history_revision,
        summary_change_count: value.summary_change_count,
        history_change_count: value.history_change_count,
    }
}

pub(super) fn bridge_summary_page(value: StatisticsSummaryPage) -> BridgeStatisticsSummaryPage {
    BridgeStatisticsSummaryPage {
        owner_epoch: value.owner_epoch,
        feed_id: value.feed_id,
        scope_id: value.scope_id,
        publication_revision: value.publication_revision,
        material_revision: value.material_revision,
        offset: value.offset,
        total_count: value.total_count,
        next_offset: value.next_offset,
        source_bytes: value.source_bytes,
        items: value.items.into_iter().map(bridge_summary).collect(),
    }
}

fn bridge_summary(value: StatisticsSummary) -> BridgeStatisticsSummary {
    BridgeStatisticsSummary {
        account_id: value.account_id,
        account_display_name: value.account_display_name,
        model_id: value.model_id,
        sample_count: value.sample_count,
        completion_tokens: value.completion_tokens,
        total_ttft_millis: value.total_ttft_millis,
        ttft_sample_count: value.ttft_sample_count,
        total_response_millis: value.total_response_millis,
        tokens_per_second: value.tokens_per_second,
        average_ttft_millis: value.average_ttft_millis,
        average_response_millis: value.average_response_millis,
        effort_count: value.effort_count,
    }
}

pub(super) fn bridge_history_page(value: StatisticsHistoryPage) -> BridgeStatisticsHistoryPage {
    BridgeStatisticsHistoryPage {
        owner_epoch: value.owner_epoch,
        feed_id: value.feed_id,
        scope_id: value.scope_id,
        publication_revision: value.publication_revision,
        material_revision: value.material_revision,
        offset: value.offset,
        total_count: value.total_count,
        next_offset: value.next_offset,
        source_bytes: value.source_bytes,
        items: value.items.into_iter().map(bridge_sample).collect(),
    }
}

fn bridge_sample(
    value: pl_studio_statistics::StudioModelPerformanceSample,
) -> BridgeStatisticsSample {
    BridgeStatisticsSample {
        thread_id: value.thread_id,
        call_id: value.call_id,
        agent: value.agent.as_ref().map(agent::bridge_agent_key),
        purpose: value.purpose,
        source: agent::source(value.source),
        evidence: agent::evidence(value.evidence),
        unit: value.unit.map(agent::unit),
        call_count: value.call_count,
        usage: value.usage.as_ref().map(agent::usage),
        first_output_source: value.first_output_source.into(),
        usage_status: value.usage_status.into(),
        ttft_availability: value.ttft_availability.into(),
        throughput_availability: value.throughput_availability.into(),
        completed_at: value.completed_at,
        account_id: value.account_id,
        account_display_name: value.account_display_name,
        model_id: value.model_id,
        sent_model: value.sent_model,
        reported_model: value.reported_model,
        model_match_state: match value.model_match_state {
            pl_studio_runtime::ModelMatchState::Matched => BridgeStatisticsModelMatchState::Matched,
            pl_studio_runtime::ModelMatchState::Mismatched => {
                BridgeStatisticsModelMatchState::Mismatched
            }
            pl_studio_runtime::ModelMatchState::Unreported => {
                BridgeStatisticsModelMatchState::Unreported
            }
            pl_studio_runtime::ModelMatchState::LegacyUnknown => {
                BridgeStatisticsModelMatchState::LegacyUnknown
            }
        },
        effort: value.effort,
        requested_service_tier: value.requested_service_tier,
        completion_tokens: value.completion_tokens,
        ttft_millis: value.ttft_millis,
        decode_millis: value.decode_millis,
        total_response_millis: value.total_response_millis,
        tokens_per_second: value.tokens_per_second,
    }
}

pub(super) fn bridge_effort_page(value: StatisticsEffortPage) -> BridgeStatisticsEffortPage {
    BridgeStatisticsEffortPage {
        owner_epoch: value.owner_epoch,
        feed_id: value.feed_id,
        scope_id: value.scope_id,
        publication_revision: value.publication_revision,
        material_revision: value.material_revision,
        summary_index: value.summary_index,
        offset: value.offset,
        total_count: value.total_count,
        next_offset: value.next_offset,
        source_bytes: value.source_bytes,
        items: value
            .items
            .into_iter()
            .map(|value| BridgeStatisticsEffortSummary {
                effort: value.effort,
                requested_service_tier: value.requested_service_tier,
                sample_count: value.sample_count,
                completion_tokens: value.completion_tokens,
                total_ttft_millis: value.total_ttft_millis,
                ttft_sample_count: value.ttft_sample_count,
                total_response_millis: value.total_response_millis,
                tokens_per_second: value.tokens_per_second,
                average_ttft_millis: value.average_ttft_millis,
                average_response_millis: value.average_response_millis,
            })
            .collect(),
    }
}

pub(super) fn bridge_summary_change_page(
    value: StatisticsSummaryChangePage,
) -> BridgeStatisticsSummaryChangePage {
    BridgeStatisticsSummaryChangePage {
        owner_epoch: value.owner_epoch,
        feed_id: value.feed_id,
        scope_id: value.scope_id,
        publication_revision: value.publication_revision,
        material_revision: value.material_revision,
        base_material_revision: value.base_material_revision,
        offset: value.offset,
        total_count: value.total_count,
        next_offset: value.next_offset,
        source_bytes: value.source_bytes,
        items: value
            .items
            .into_iter()
            .map(|change| BridgeStatisticsSummaryChange {
                account_id: change.identity.account_id,
                model_id: change.identity.model_id,
                position: change.position,
                summary: change.summary.map(bridge_summary_material),
            })
            .collect(),
    }
}

pub(super) fn bridge_history_change_page(
    value: StatisticsHistoryChangePage,
) -> BridgeStatisticsHistoryChangePage {
    BridgeStatisticsHistoryChangePage {
        owner_epoch: value.owner_epoch,
        feed_id: value.feed_id,
        scope_id: value.scope_id,
        publication_revision: value.publication_revision,
        material_revision: value.material_revision,
        base_material_revision: value.base_material_revision,
        offset: value.offset,
        total_count: value.total_count,
        next_offset: value.next_offset,
        source_bytes: value.source_bytes,
        items: value
            .items
            .into_iter()
            .map(|change| BridgeStatisticsHistoryChange {
                thread_id: change.identity.thread_id,
                call_id: change.identity.call_id,
                position: change.position,
                sample: change.sample.map(bridge_sample),
            })
            .collect(),
    }
}

fn bridge_summary_material(value: StatisticsSummaryMaterial) -> BridgeStatisticsSummaryMaterial {
    BridgeStatisticsSummaryMaterial {
        account_id: value.account_id,
        account_display_name: value.account_display_name,
        model_id: value.model_id,
        sample_count: value.sample_count,
        completion_tokens: value.completion_tokens,
        total_ttft_millis: value.total_ttft_millis,
        ttft_sample_count: value.ttft_sample_count,
        total_response_millis: value.total_response_millis,
        tokens_per_second: value.tokens_per_second,
        average_ttft_millis: value.average_ttft_millis,
        average_response_millis: value.average_response_millis,
        effort_breakdowns: value
            .effort_breakdowns
            .into_iter()
            .map(|effort| BridgeStatisticsEffortSummary {
                effort: effort.effort,
                requested_service_tier: effort.requested_service_tier,
                sample_count: effort.sample_count,
                completion_tokens: effort.completion_tokens,
                total_ttft_millis: effort.total_ttft_millis,
                ttft_sample_count: effort.ttft_sample_count,
                total_response_millis: effort.total_response_millis,
                tokens_per_second: effort.tokens_per_second,
                average_ttft_millis: effort.average_ttft_millis,
                average_response_millis: effort.average_response_millis,
            })
            .collect(),
    }
}

pub(super) fn statistics_error(error: StatisticsError) -> BridgeError {
    use pl_studio_runtime::{StudioError, StudioErrorCode};
    let (code, retryable) = match error {
        StatisticsError::Closed => (StudioErrorCode::RuntimeStopped, false),
        StatisticsError::InvalidReference | StatisticsError::InvalidPageLimit => {
            (StudioErrorCode::InvalidArgument, false)
        }
        StatisticsError::NextInFlight | StatisticsError::PageInFlight => {
            (StudioErrorCode::Busy, true)
        }
        StatisticsError::ScopeCapacity | StatisticsError::PageCapacity => {
            (StudioErrorCode::Overloaded, true)
        }
    };
    let category = match error {
        StatisticsError::Closed => "closed",
        StatisticsError::InvalidReference => "invalidReference",
        StatisticsError::NextInFlight => "nextInFlight",
        StatisticsError::ScopeCapacity => "scopeCapacity",
        StatisticsError::PageInFlight => "pageInFlight",
        StatisticsError::InvalidPageLimit => "invalidPageLimit",
        StatisticsError::PageCapacity => "pageCapacity",
    };
    let mut failure = BridgeError::from(StudioError::new(code, error.to_string(), retryable));
    failure.details_json = Some(serde_json::json!({"statisticsError": category}).to_string());
    failure
}
