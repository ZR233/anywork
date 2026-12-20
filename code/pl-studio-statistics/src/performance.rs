//! Pure projection of persisted model-performance material into the published summary and
//! sample values.
//!
//! Storage adapters fill the neutral row types from their own reads; this module owns the
//! grouping, weighting and availability rules, so every consumer of a material read sees the
//! same numbers. It performs no IO, starts no task and keeps no state.

use crate::agent::AgentKey;
use crate::input::{Evidence, ObservationUnit, Source, UsageCounters};
use crate::models::{
    MetricAvailability, ModelMatchState, StudioModelPerformanceEffortSummary,
    StudioModelPerformanceSample, StudioModelPerformanceSummary, UsageReportStatus,
};
use pl_protocol::FirstOutputSource;

/// One successful persisted call; an unmeasured latency stays `None` and never becomes zero.
#[derive(Debug, Clone)]
pub struct PerformanceSampleRow {
    pub thread_id: String,
    pub call_id: String,
    pub purpose: Option<String>,
    pub completed_at: i64,
    pub account_id: String,
    pub account_display_name: String,
    pub model_id: Option<String>,
    pub sent_model: String,
    pub reported_model: Option<String>,
    pub effort: Option<String>,
    pub requested_service_tier: Option<String>,
    pub completion_tokens: Option<u64>,
    pub usage_status: UsageReportStatus,
    pub first_output_source: FirstOutputSource,
    pub ttft_millis: Option<u64>,
    pub decode_millis: Option<u64>,
    pub response_millis: Option<u64>,
    pub has_throughput_sample: bool,
    /// Owning agent; a legacy record that cannot be attributed stays `None`.
    pub session_id: Option<String>,
    pub agent_id: Option<String>,
    pub source: Source,
    pub evidence: Evidence,
    pub unit: Option<ObservationUnit>,
    /// Verified internal model calls within one ACP prompt.
    pub call_count: Option<u64>,
    pub usage: Option<UsageCounters>,
}

/// Aggregated by account, model, effort and requested service tier; the AGY display model uses
/// the measured reported model name.
#[derive(Debug, Clone)]
pub struct PerformanceSummaryRow {
    pub account_id: String,
    pub account_display_name: String,
    pub model_id: String,
    pub effort: Option<String>,
    pub requested_service_tier: Option<String>,
    pub sample_count: u64,
    pub completion_tokens: u64,
    /// Only samples with a real first-token measurement are summed, so this is also the
    /// independent denominator of the average first-token latency.
    pub total_ttft_millis: u64,
    pub ttft_sample_count: u64,
    /// Total response latency including the first-token wait; the throughput denominator.
    pub total_response_millis: u64,
}

/// 把 (account_id, model_id, effort, requested_service_tier) 分组折叠为唯一顶层汇总。
///
/// 同一账号模型在不同推理强度下的样本先在该组内累加得到顶层指标，再以
/// `effort_breakdowns` 提供推理强度与请求档位的交叉细分。调用库已按这些键稳定排序，
/// 沿相邻身份折叠即可；显示名保留有序输入中首个非空值，不参与身份。
pub fn summary_snapshots(rows: &[PerformanceSummaryRow]) -> Vec<StudioModelPerformanceSummary> {
    let mut groups: Vec<StudioModelPerformanceSummary> = Vec::new();
    for row in rows {
        if groups.last().is_none_or(|summary| {
            summary.account_id != row.account_id || summary.model_id != row.model_id
        }) {
            groups.push(StudioModelPerformanceSummary {
                account_id: row.account_id.clone(),
                account_display_name: row.account_display_name.clone(),
                model_id: row.model_id.clone(),
                sample_count: 0,
                completion_tokens: 0,
                total_ttft_millis: 0,
                ttft_sample_count: 0,
                total_response_millis: 0,
                tokens_per_second: 0.0,
                average_ttft_millis: None,
                average_response_millis: 0.0,
                effort_breakdowns: Vec::new(),
            });
        }
        let summary = groups
            .last_mut()
            .expect("group created for the current row");
        if summary.account_display_name.is_empty() && !row.account_display_name.is_empty() {
            summary.account_display_name = row.account_display_name.clone();
        }
        summary.sample_count = summary.sample_count.saturating_add(row.sample_count);
        summary.completion_tokens = summary
            .completion_tokens
            .saturating_add(row.completion_tokens);
        summary.total_ttft_millis = summary
            .total_ttft_millis
            .saturating_add(row.total_ttft_millis);
        summary.ttft_sample_count = summary
            .ttft_sample_count
            .saturating_add(row.ttft_sample_count);
        summary.total_response_millis = summary
            .total_response_millis
            .saturating_add(row.total_response_millis);
        summary
            .effort_breakdowns
            .push(StudioModelPerformanceEffortSummary {
                effort: row.effort.clone(),
                requested_service_tier: row.requested_service_tier.clone(),
                sample_count: row.sample_count,
                completion_tokens: row.completion_tokens,
                total_ttft_millis: row.total_ttft_millis,
                ttft_sample_count: row.ttft_sample_count,
                total_response_millis: row.total_response_millis,
                tokens_per_second: throughput(row.completion_tokens, row.total_response_millis),
                average_ttft_millis: average_ttft(row.total_ttft_millis, row.ttft_sample_count),
                average_response_millis: row.total_response_millis as f64 / row.sample_count as f64,
            });
    }
    groups
        .into_iter()
        .map(|mut summary| {
            let samples = summary.sample_count as f64;
            summary.tokens_per_second =
                throughput(summary.completion_tokens, summary.total_response_millis);
            summary.average_ttft_millis =
                average_ttft(summary.total_ttft_millis, summary.ttft_sample_count);
            summary.average_response_millis = summary.total_response_millis as f64 / samples;
            summary
        })
        .collect()
}

/// Projects one persisted sample row into the published sample value.
///
/// A missing configured model stays unknown: sent and reported identities are frozen
/// diagnostics and never repair or split the configured model.
pub fn performance_sample(row: &PerformanceSampleRow) -> StudioModelPerformanceSample {
    // The configured model decides whether the wire identities are meaningful at all.
    let configured = row.model_id.is_some();
    // 存储层把缺失的发送身份读成空串；空串不是发送证据，也不能用配置模型冒充发送身份。
    let sent_evidence = !row.sent_model.trim().is_empty();
    let agent = row
        .session_id
        .as_ref()
        .zip(row.agent_id.as_ref())
        .and_then(|(session, agent)| {
            Some(AgentKey {
                session_id: pl_protocol::SessionId::new(session.as_str()).ok()?,
                agent_id: pl_protocol::AgentId::new(agent.as_str()).ok()?,
            })
        });
    StudioModelPerformanceSample {
        thread_id: row.thread_id.clone(),
        call_id: row.call_id.clone(),
        agent,
        purpose: row.purpose.clone(),
        source: row.source,
        evidence: row.evidence,
        unit: row.unit,
        call_count: row.call_count,
        usage: row.usage,
        first_output_source: row.first_output_source,
        usage_status: row.usage_status,
        ttft_availability: ttft_availability(row),
        throughput_availability: throughput_availability(row),
        completed_at: row.completed_at,
        account_id: row.account_id.clone(),
        account_display_name: row.account_display_name.clone(),
        model_id: row.model_id.clone(),
        sent_model: (configured && sent_evidence).then(|| row.sent_model.clone()),
        // A verified AGY measurement keeps its reported model even without a configured one.
        reported_model: if row.source == Source::AgYLog || configured {
            row.reported_model.clone()
        } else {
            None
        },
        model_match_state: match (configured, sent_evidence) {
            (true, true) => {
                ModelMatchState::from_observation(&row.sent_model, row.reported_model.as_deref())
            }
            // 有报告但没有实际发送证据：无从比较，按未知处理，不进入 mismatch 筛选。
            (true, false) if row.reported_model.is_some() => ModelMatchState::LegacyUnknown,
            // 未报告仍按原契约。
            (true, false) => ModelMatchState::Unreported,
            (false, _) => ModelMatchState::LegacyUnknown,
        },
        effort: row.effort.clone(),
        requested_service_tier: row.requested_service_tier.clone(),
        completion_tokens: row.completion_tokens,
        ttft_millis: row.ttft_millis,
        decode_millis: row.decode_millis,
        total_response_millis: row.response_millis,
        tokens_per_second: row
            .completion_tokens
            .zip(row.response_millis)
            .filter(|_| row.has_throughput_sample)
            .map(|(tokens, millis)| throughput(tokens, millis)),
    }
}

fn ttft_availability(row: &PerformanceSampleRow) -> MetricAvailability {
    use MetricAvailability as Availability;
    if row.source == Source::AcpTextEstimate {
        return Availability::NotCollected;
    }
    match (row.ttft_millis, row.decode_millis, row.response_millis) {
        (Some(ttft), Some(decode), Some(response))
            if ttft <= response && decode == response - ttft =>
        {
            Availability::Available
        }
        (None, None, _) if row.first_output_source == FirstOutputSource::LegacyUnknown => {
            Availability::LegacyUnknown
        }
        (None, None, None) => Availability::NotCollected,
        (None, None, Some(_)) => Availability::NoVisibleOutput,
        _ => Availability::InvalidTiming,
    }
}

fn throughput_availability(row: &PerformanceSampleRow) -> MetricAvailability {
    use MetricAvailability as Availability;
    if row.usage_status == UsageReportStatus::LegacyUnknown {
        return Availability::LegacyUnknown;
    }
    if row.usage_status == UsageReportStatus::Invalid {
        return Availability::InvalidUsage;
    }
    match row.completion_tokens {
        None => return Availability::MissingOutput,
        Some(0) => return Availability::ZeroOutput,
        Some(_) => {}
    }
    if row.response_millis.is_none() {
        return Availability::NotCollected;
    }
    if row.has_throughput_sample {
        Availability::Available
    } else {
        Availability::InvalidTiming
    }
}

/// 平均首字延迟只用真正测得首字的样本；没有此类样本时保持未知。
fn average_ttft(total_ttft_millis: u64, ttft_sample_count: u64) -> Option<f64> {
    (ttft_sample_count > 0).then(|| total_ttft_millis as f64 / ttft_sample_count as f64)
}

/// 含首字等待的输出吞吐：成对加权 output / 总响应耗时，不平均各次速率。
fn throughput(completion_tokens: u64, response_millis: u64) -> f64 {
    completion_tokens as f64 * 1_000.0 / response_millis as f64
}
