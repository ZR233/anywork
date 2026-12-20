//! Stable-identity change projection of one statistics publication.
//!
//! A publication no longer asks every consumer to re-read the complete bounded material. It
//! carries only the rows that changed, keyed by the identities consumers already hold:
//! `(account_id, model_id)` for top-level summaries and `(thread_id, call_id)` for retained
//! history rows. Unchanged rows are never retransmitted, so a consumer keeps its existing
//! objects; a row that disappeared is delivered as an explicit removal of its identity.
//!
//! The projection is computed against the previous publication of the same owner. A consumer
//! that cannot apply it onto its current material revisions re-reads the complete baseline
//! instead; nothing here assumes that every publication reaches every consumer.

use std::collections::HashMap;

use serde::{Deserialize, Serialize};

use crate::models::{
    StudioModelPerformanceEffortSummary, StudioModelPerformanceSample,
    StudioModelPerformanceSummary,
};

/// Stable identity of one top-level aggregate. Display names and sent/reported aliases are not
/// identities and never split or merge an aggregate.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StatisticsSummaryIdentity {
    pub account_id: String,
    pub model_id: String,
}

/// Stable identity of one retained history row: the real thread and call identity, never a
/// timestamp, a model or a list position.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StatisticsCallIdentity {
    pub thread_id: String,
    pub call_id: String,
}

/// Complete summary material of one identity, including the effort breakdowns that the baseline
/// pages deliver separately.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StatisticsSummaryMaterial {
    pub account_id: String,
    pub account_display_name: String,
    pub model_id: String,
    pub sample_count: u64,
    pub completion_tokens: u64,
    pub total_ttft_millis: u64,
    pub ttft_sample_count: u64,
    pub total_response_millis: u64,
    pub tokens_per_second: f64,
    pub average_ttft_millis: Option<f64>,
    pub average_response_millis: f64,
    pub effort_breakdowns: Vec<StudioModelPerformanceEffortSummary>,
}

/// One stable-identity summary change: an update carries the complete row, a removal carries
/// only the identity.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StatisticsSummaryChange {
    pub identity: StatisticsSummaryIdentity,
    /// Index of an update in the projected material; `None` for a removal.
    pub position: Option<u64>,
    pub summary: Option<StatisticsSummaryMaterial>,
}

/// One stable-identity history change: an update carries the complete row, a removal carries
/// only the identity.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StatisticsHistoryChange {
    pub identity: StatisticsCallIdentity,
    /// Index of an update in the projected material; `None` for a removal.
    pub position: Option<u64>,
    pub sample: Option<StudioModelPerformanceSample>,
}

/// Bounded changes of one publication relative to the publication it was projected against.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StatisticsChanges {
    pub summaries: Vec<StatisticsSummaryChange>,
    pub history: Vec<StatisticsHistoryChange>,
}

/// Projects summary updates and removals between two bounded materials.
///
/// Updates keep the order of `next` and carry their index in it; removals keep the order of
/// `previous`. An identity that still exists in `next` is never reported as removed, even
/// when its row count changed. A consumer rebuilds the projected order from the delivered
/// positions and its own unchanged rows, without re-reading the material.
pub(super) fn summary_changes(
    previous: &[StudioModelPerformanceSummary],
    next: &[StudioModelPerformanceSummary],
) -> Vec<StatisticsSummaryChange> {
    let mut retained: HashMap<(&str, &str), Vec<&StudioModelPerformanceSummary>> =
        HashMap::with_capacity(previous.len());
    for row in previous {
        retained
            .entry((row.account_id.as_str(), row.model_id.as_str()))
            .or_default()
            .push(row);
    }
    let mut consumed: HashMap<(&str, &str), usize> = HashMap::with_capacity(next.len());
    let mut changes = Vec::new();
    for (index, row) in next.iter().enumerate() {
        let key = (row.account_id.as_str(), row.model_id.as_str());
        let cursor = consumed.entry(key).or_insert(0);
        let unchanged = retained
            .get(&key)
            .and_then(|rows| rows.get(*cursor))
            .is_some_and(|old| *old == row);
        *cursor += 1;
        if unchanged {
            continue;
        }
        changes.push(StatisticsSummaryChange {
            identity: StatisticsSummaryIdentity {
                account_id: row.account_id.clone(),
                model_id: row.model_id.clone(),
            },
            position: Some(index as u64),
            summary: Some(summary_material(row)),
        });
    }
    let mut removed: HashMap<(&str, &str), bool> = HashMap::new();
    for row in previous {
        let key = (row.account_id.as_str(), row.model_id.as_str());
        if consumed.contains_key(&key) || removed.insert(key, true).is_some() {
            continue;
        }
        changes.push(StatisticsSummaryChange {
            identity: StatisticsSummaryIdentity {
                account_id: row.account_id.clone(),
                model_id: row.model_id.clone(),
            },
            position: None,
            summary: None,
        });
    }
    changes
}

/// Projects history updates and removals between two bounded materials.
pub(super) fn history_changes(
    previous: &[StudioModelPerformanceSample],
    next: &[StudioModelPerformanceSample],
) -> Vec<StatisticsHistoryChange> {
    let mut retained: HashMap<(&str, &str), Vec<&StudioModelPerformanceSample>> =
        HashMap::with_capacity(previous.len());
    for row in previous {
        retained
            .entry((row.thread_id.as_str(), row.call_id.as_str()))
            .or_default()
            .push(row);
    }
    let mut consumed: HashMap<(&str, &str), usize> = HashMap::with_capacity(next.len());
    let mut changes = Vec::new();
    for (index, row) in next.iter().enumerate() {
        let key = (row.thread_id.as_str(), row.call_id.as_str());
        let cursor = consumed.entry(key).or_insert(0);
        let unchanged = retained
            .get(&key)
            .and_then(|rows| rows.get(*cursor))
            .is_some_and(|old| *old == row);
        *cursor += 1;
        if unchanged {
            continue;
        }
        changes.push(StatisticsHistoryChange {
            identity: StatisticsCallIdentity {
                thread_id: row.thread_id.clone(),
                call_id: row.call_id.clone(),
            },
            position: Some(index as u64),
            sample: Some(row.clone()),
        });
    }
    let mut removed: HashMap<(&str, &str), bool> = HashMap::new();
    for row in previous {
        let key = (row.thread_id.as_str(), row.call_id.as_str());
        if consumed.contains_key(&key) || removed.insert(key, true).is_some() {
            continue;
        }
        changes.push(StatisticsHistoryChange {
            identity: StatisticsCallIdentity {
                thread_id: row.thread_id.clone(),
                call_id: row.call_id.clone(),
            },
            position: None,
            sample: None,
        });
    }
    changes
}

fn summary_material(row: &StudioModelPerformanceSummary) -> StatisticsSummaryMaterial {
    StatisticsSummaryMaterial {
        account_id: row.account_id.clone(),
        account_display_name: row.account_display_name.clone(),
        model_id: row.model_id.clone(),
        sample_count: row.sample_count,
        completion_tokens: row.completion_tokens,
        total_ttft_millis: row.total_ttft_millis,
        ttft_sample_count: row.ttft_sample_count,
        total_response_millis: row.total_response_millis,
        tokens_per_second: row.tokens_per_second,
        average_ttft_millis: row.average_ttft_millis,
        average_response_millis: row.average_response_millis,
        effort_breakdowns: row.effort_breakdowns.clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn summary(account: &str, model: &str, samples: u64) -> StudioModelPerformanceSummary {
        StudioModelPerformanceSummary {
            account_id: account.into(),
            account_display_name: "Account".into(),
            model_id: model.into(),
            sample_count: samples,
            completion_tokens: samples * 10,
            total_ttft_millis: samples,
            ttft_sample_count: samples,
            total_response_millis: samples * 100,
            tokens_per_second: 100.0,
            average_ttft_millis: Some(1.0),
            average_response_millis: 100.0,
            effort_breakdowns: Vec::new(),
        }
    }

    fn sample(thread: &str, call: &str, tokens: u64) -> StudioModelPerformanceSample {
        StudioModelPerformanceSample {
            thread_id: thread.into(),
            call_id: call.into(),
            agent: None,
            purpose: None,
            source: Default::default(),
            evidence: Default::default(),
            unit: None,
            call_count: None,
            usage: None,
            first_output_source: pl_protocol::FirstOutputSource::Unobserved,
            usage_status: crate::models::UsageReportStatus::Reported,
            ttft_availability: crate::models::MetricAvailability::Available,
            throughput_availability: crate::models::MetricAvailability::Available,
            completed_at: 1,
            account_id: "account".into(),
            account_display_name: "Account".into(),
            model_id: Some("model".into()),
            sent_model: None,
            reported_model: None,
            model_match_state: Default::default(),
            effort: None,
            requested_service_tier: None,
            completion_tokens: Some(tokens),
            ttft_millis: None,
            decode_millis: None,
            total_response_millis: None,
            tokens_per_second: None,
        }
    }

    #[test]
    fn unchanged_rows_are_not_retransmitted_and_removals_carry_only_identity() {
        let previous = vec![summary("a", "m1", 1), summary("a", "m2", 2)];
        let next = vec![summary("a", "m1", 1), summary("a", "m2", 3)];
        let changes = summary_changes(&previous, &next);
        assert_eq!(changes.len(), 1);
        assert_eq!(changes[0].identity.model_id, "m2");
        assert_eq!(changes[0].position, Some(1));
        assert_eq!(changes[0].summary.as_ref().unwrap().sample_count, 3);

        let removed = summary_changes(&previous, &[summary("a", "m1", 1)]);
        assert_eq!(removed.len(), 1);
        assert_eq!(removed[0].identity.model_id, "m2");
        assert_eq!(removed[0].position, None);
        assert!(removed[0].summary.is_none());

        assert!(summary_changes(&previous, &previous).is_empty());
    }

    #[test]
    fn history_rows_are_keyed_by_thread_and_call() {
        let previous = vec![sample("t", "c1", 1), sample("t", "c2", 2)];
        let next = vec![sample("t", "c1", 1), sample("t", "c3", 3)];
        let changes = history_changes(&previous, &next);
        assert_eq!(changes.len(), 2);
        assert_eq!(changes[0].identity.call_id, "c3");
        assert_eq!(changes[0].position, Some(1));
        assert!(changes[0].sample.is_some());
        assert_eq!(changes[1].identity.call_id, "c2");
        assert_eq!(changes[1].position, None);
        assert!(changes[1].sample.is_none());
    }
}
