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
mod reducer;
mod snapshot;

pub use agent::{AgentExecutionKey, AgentKey};
pub use feed::{
    StatisticsEffortPage, StatisticsError, StatisticsFeed, StatisticsFeedHeader,
    StatisticsHistoryPage, StatisticsPublisher, StatisticsReadScope, StatisticsSummary,
    StatisticsSummaryPage,
};
pub use input::{
    AcpCostObservation, AcpMeasurement, ContextObservation, CostObservation, CostSource, Evidence,
    LiveObservation, MeasurementWindow, ObservationUnit, Outcome, RunCorrelation, Source,
    StatisticsAdmissionError, StatisticsInput, StatisticsPhase, TerminalObservation,
    TimingObservation, UsageCounters,
};
pub use models::{
    MetricAvailability, ModelMatchState, StudioModelPerformanceEffortSummary,
    StudioModelPerformanceSample, StudioModelPerformanceSnapshot, StudioModelPerformanceSummary,
    UsageReportStatus,
};
pub use pl_protocol::{AgentId, FirstOutputSource, SessionId, ThreadId};
pub use reducer::{
    LiveIgnoredReason, LiveRate, LiveRateReducer, LiveSampleOutcome, PerformanceAggregate,
    PerformanceContribution, PerformancePopulation, StatisticsArithmeticError, StatisticsCounter,
    ThroughputSample, performance_population, terminal_throughput_sample,
};
pub use snapshot::{
    ActiveStatistics, AgentCostSummary, AgentStatisticsPage, AgentStatisticsRecord,
    AgentStatisticsSnapshot, AgentUsageTotals, CompletedStatistics, Completeness,
    ContextStatistics, CurrencyCost, DEFAULT_HISTORY_LIMIT, HistoryCursor, HistoryQuery,
    KnownCounter, MAX_HISTORY_LIMIT, OutcomeCounts, StatisticsGapKind, StatisticsHealth,
    StatisticsRecordKind, TokenCounters,
};
