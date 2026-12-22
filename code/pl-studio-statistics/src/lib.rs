//! Canonical model-performance domain values, the bounded GUI read feed, and the
//! source-independent agent statistics contract with its pure reducer.
//!
//! The statistics owner publishes immutable material. HTTP product consumers retain their
//! existing complete projection, while native GUI consumers use feed identities and scoped pages.
//! Agent-level inputs, snapshots and computations are shared by every runtime adapter; the
//! crate itself performs no IO and owns no tasks.

mod agent;
mod feed;
mod input;
mod models;
mod performance;
mod reducer;
mod snapshot;

pub use agent::{AgentExecutionKey, AgentKey};
pub use feed::{
    StatisticsCallIdentity, StatisticsChanges, StatisticsDelivery, StatisticsEffortPage,
    StatisticsError, StatisticsFeed, StatisticsFeedHeader, StatisticsHistoryChange,
    StatisticsHistoryChangePage, StatisticsHistoryPage, StatisticsPublisher, StatisticsReadScope,
    StatisticsSummary, StatisticsSummaryChange, StatisticsSummaryChangePage,
    StatisticsSummaryIdentity, StatisticsSummaryMaterial, StatisticsSummaryPage,
};
pub use input::{
    AcpCostClassification, AcpCostCoverageScope, AcpCostInterval, AcpCostObservation,
    AcpCostSessionOrigin, AcpGeneration, AcpPromptCostScope, AcpRemoteSession, AdmissionTicket,
    ContextObservation, CostCoverageUnit, Evidence, FieldDiagnostic, LiveObservation,
    ObservationUnit, Outcome, ReportedCostKind, RunCorrelation, Source, StatisticsAdmissionError,
    StatisticsFact, StatisticsInput, StatisticsPhase, TerminalObservation, TimingObservation,
    UsageCounters, acp_generation_record_id,
};
pub use models::{
    MetricAvailability, ModelMatchState, StudioModelPerformanceEffortSummary,
    StudioModelPerformanceSample, StudioModelPerformanceSnapshot, StudioModelPerformanceSummary,
    UsageReportStatus, usage_report_status,
};
pub use performance::{
    PerformanceSampleRow, PerformanceSummaryRow, performance_sample, summary_snapshots,
};
pub use pl_model_types::model::{
    CostAssessment, CostBreakdown, CostEvidence, CostKind, CostUnknownReason, CostValue, Currency,
    Decimal, Money, TariffSnapshot, UsageCosts, ZeroCostReason,
};
pub use pl_model_types::usage::{
    CoverageReason, CoverageReasons, FieldCoverage, FieldInvalidReason, FieldReport, FieldReports,
    UsageField, UsageFieldMask,
};
pub use pl_protocol::{AgentId, FirstOutputSource, SessionId, ThreadId};

#[cfg(feature = "ledger")]
pub use pl_model::completion::{
    InferenceBillingRecord, InferenceModelObservation, InferenceTiming,
};
#[cfg(feature = "ledger")]
pub use pl_model::model::{InferenceAccounting, UsageReport};
#[cfg(feature = "ledger")]
pub use pl_model_wire::completion::legacy_billing::{LegacyCostAmount, legacy_finite_number};

#[cfg(feature = "ledger")]
pub(crate) fn unix_seconds() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64
}

#[cfg(feature = "ledger")]
pub(crate) fn new_id(prefix: &str) -> String {
    use std::sync::atomic::{AtomicU64, Ordering};
    static ID_COUNTER: AtomicU64 = AtomicU64::new(0);
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_micros();
    let seq = ID_COUNTER.fetch_add(1, Ordering::Relaxed);
    format!("{prefix}-{now:x}-{seq:x}")
}
pub use reducer::{
    AcpPromptCoverage, AcpPromptMatch, AcpReportHead, AcpReportMutation, AgentUsageAccumulator,
    CacheCoverageAccumulator, CommittedCosts, CostAccumulator, CostGroupBy, CostQuery,
    CostQueryTotals, CostReducer, CostScope, LiveIgnoredReason, LiveRate, LiveRateReducer,
    LiveSampleOutcome, PerformanceAggregate, PerformanceContribution, PerformancePopulation,
    PopulationCoverage, SelectedCostDimension, SelectedCosts, StatisticsArithmeticError,
    StatisticsCounter, ThroughputSample, UsageContribution, performance_population,
    terminal_throughput_sample,
};
pub use snapshot::{
    AcpCostDelta, AcpCostGap, AcpCostScopeCoverage, AcpCostStreamSnapshot, ActiveStatistics,
    AdmissionGapReason, AdmissionGapScope, AdmissionGapSummary, AgentCostSnapshot,
    AgentStatisticsPage, AgentStatisticsRecord, AgentStatisticsSnapshot, AgentUsageTotals,
    CompletedStatistics, Completeness, ContextStatistics, CostCompleteness, CostCoverage,
    CostGroup, CostGroupKey, CostProjection, CostRecordCoverage, CostSummary, CostTotals,
    CurrencyTotal, DEFAULT_HISTORY_LIMIT, HistoryCursor, HistoryQuery, KnownCounter,
    MAX_HISTORY_LIMIT, NativeCacheUsage, OutcomeCounts, StatisticsGapKind, StatisticsHealth,
    StatisticsRecordKind, TokenCounters,
};

#[cfg(feature = "ledger")]
pub mod ledger;

#[cfg(feature = "ledger")]
pub mod service;

#[cfg(all(test, feature = "ledger"))]
mod test_support;
