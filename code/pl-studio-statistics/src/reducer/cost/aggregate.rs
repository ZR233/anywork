use std::collections::{BTreeMap, BTreeSet};
use std::ops::Range;

use pl_model_types::model::{CostKind, CostValue, Currency, Decimal};

use super::incremental::{CommittedCosts, SelectedCostDimension, SelectedCosts};
use super::{CostAccumulator, CostReducer, StreamKey, Terminal};
use crate::input::{ObservationUnit, cost_evidence_rank, cost_rank};
use crate::{
    AcpCostGap, AcpCostInterval, AcpCostScopeCoverage, AgentCostSnapshot, AgentKey, CostCoverage,
    CostGroup, CostGroupKey, CostProjection, CostSummary, CostTotals, SessionId, StatisticsGapKind,
    StatisticsHealth, TerminalObservation,
};

const KINDS: [CostKind; 2] = [CostKind::Standard, CostKind::Actual];

/// Selects committed effective contributions of one Agent, session, account or all Agents.
#[derive(Debug, Clone, Copy, Default)]
pub enum CostScope<'a> {
    #[default]
    Global,
    Agent(&'a AgentKey),
    Session(&'a SessionId),
    Account(&'a str),
}

impl CostScope<'_> {
    fn includes(self, agent: &AgentKey, account: Option<&str>) -> bool {
        match self {
            Self::Global => true,
            Self::Agent(id) => id == agent,
            Self::Session(id) => id == &agent.session_id,
            Self::Account(id) => Some(id) == account,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CostGroupBy {
    Agent,
    Account,
    Model,
    Purpose,
    UtcDay,
}

/// The range is half-open UTC seconds. Prompts/attempts use completion time; cumulative
/// movements use report time. Source selection uses the whole effective coverage domain
/// before filtering, never just the evidence in the displayed time window.
#[derive(Debug, Clone, Default)]
pub struct CostQuery<'a> {
    pub scope: CostScope<'a>,
    pub time_range: Option<Range<i64>>,
    pub group_by: Option<CostGroupBy>,
    /// Request per-remote diagnostics from a committed no-history query.
    pub include_report_details: bool,
}

impl CostQuery<'_> {
    fn includes_time(&self, time: i64) -> bool {
        self.time_range
            .as_ref()
            .is_none_or(|range| range.contains(&time))
    }

    fn group(
        &self,
        agent: &AgentKey,
        account: Option<&str>,
        terminal: Option<&TerminalObservation>,
        at: i64,
    ) -> Option<CostGroupKey> {
        let key = match self.group_by? {
            CostGroupBy::Agent => CostGroupKey::Agent(agent.clone()),
            CostGroupBy::Account => account
                .map(|id| CostGroupKey::Account(id.to_owned()))
                .unwrap_or(CostGroupKey::Unattributed),
            CostGroupBy::Model => terminal
                .and_then(|record| {
                    record.reported_model.as_ref().or_else(|| {
                        (record.unit == ObservationUnit::ApiAttempt)
                            .then(|| {
                                record
                                    .sent_model
                                    .as_ref()
                                    .or(record.configured_model.as_ref())
                            })
                            .flatten()
                    })
                })
                .map(|model| CostGroupKey::Model(model.clone()))
                .unwrap_or(CostGroupKey::Unattributed),
            CostGroupBy::Purpose => terminal
                .and_then(|record| record.purpose.as_ref())
                .map(|purpose| CostGroupKey::Purpose(purpose.clone()))
                .unwrap_or(CostGroupKey::Unattributed),
            CostGroupBy::UtcDay => CostGroupKey::Day(at.div_euclid(86_400)),
        };
        Some(key)
    }
}

/// The primary classified stream that can replace one dimension of prompt cost.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct AcpPromptCoverage {
    pub kind: CostKind,
    currency: Currency,
    interval: AcpCostInterval,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AcpPromptMatch {
    Disjoint,
    Covered,
    Ambiguous,
}

impl AcpPromptCoverage {
    /// The newly covered suffix when this rule only increased its end, in the same dimension
    /// and currency. Previous overlapping prompts can only be affected if they touch this suffix.
    pub fn extended_suffix(&self, old: &Self) -> Option<AcpCostInterval> {
        (self.kind == old.kind
            && self.currency == old.currency
            && self.interval.start == old.interval.start
            && self.interval.end > old.interval.end)
            .then_some(AcpCostInterval {
                start: old.interval.end,
                end: self.interval.end,
            })
    }

    /// Match a prompt already scoped to this remote, or an unbound prompt of this Agent.
    pub fn classify(
        &self,
        remote: &crate::AcpRemoteSession,
        prompt: &TerminalObservation,
    ) -> AcpPromptMatch {
        if prompt.unit != ObservationUnit::AcpPrompt
            || !matches_currency(
                prompt.costs.get(self.kind).value.amount_currency(),
                &self.currency,
            )
        {
            return AcpPromptMatch::Disjoint;
        }
        if let Some(scope) = &prompt.acp_cost_scope {
            if &scope.session != remote {
                return AcpPromptMatch::Disjoint;
            }
            return match scope.interval {
                Some(interval) if contains(self.interval, interval) => AcpPromptMatch::Covered,
                Some(interval) if disjoint(self.interval, interval) => AcpPromptMatch::Disjoint,
                _ => AcpPromptMatch::Ambiguous,
            };
        }
        if prompt
            .account_id
            .as_deref()
            .is_none_or(|account| account == remote.account_id)
        {
            AcpPromptMatch::Ambiguous
        } else {
            AcpPromptMatch::Disjoint
        }
    }
}

impl CostReducer {
    pub fn agent_snapshot(&self, agent: &AgentKey) -> AgentCostSnapshot {
        let result = self.query(&CostQuery {
            scope: CostScope::Agent(agent),
            ..Default::default()
        });
        AgentCostSnapshot {
            agent: agent.clone(),
            revision: result.revision,
            costs: result.costs,
            health: result.health,
        }
    }

    /// Folds the selected Agent/Session/Account/Global totals and optional groups from one
    /// effective-source selection at one revision.
    pub fn query(&self, query: &CostQuery<'_>) -> CostProjection {
        self.select(query, Projection::default())
            .finish(self.revision)
    }

    /// Select wide contributions for a historical query before combining multiple ledgers.
    pub fn select_query(&self, query: &CostQuery<'_>) -> SelectedCostQuery {
        let projection = self.select(query, Projection::default());
        SelectedCostQuery {
            overall: projection.overall.selected(),
            groups: projection
                .groups
                .into_iter()
                .map(|(key, fold)| (key, fold.selected()))
                .collect(),
            health: projection.health,
        }
    }

    /// Coverage candidates before considering prompt overlap.
    pub fn prompt_coverage(&self) -> Vec<AcpPromptCoverage> {
        self.streams
            .iter()
            .filter_map(|(key, stream)| self.coverage_rule(key, stream))
            .collect()
    }

    /// Select report contributions using the current primary streams' blocker counts.
    pub fn selected_reports(&self, agent: &AgentKey, blocked: BTreeSet<CostKind>) -> SelectedCosts {
        self.select(
            &CostQuery {
                scope: CostScope::Agent(agent),
                ..Default::default()
            },
            Projection {
                blocked,
                reports_only: true,
                ..Default::default()
            },
        )
        .overall
        .selected()
    }

    fn coverage_rule(
        &self,
        key: &StreamKey,
        stream: &super::stream::Stream,
    ) -> Option<AcpPromptCoverage> {
        let (interval, kind) = stream.covered.zip(key.kind.classified())?;
        (self.primary_currency.get(&(key.session.clone(), key.kind)) == Some(&key.currency)).then(
            || AcpPromptCoverage {
                kind,
                currency: key.currency.clone(),
                interval,
            },
        )
    }

    fn select(&self, query: &CostQuery<'_>, mut projection: Projection) -> Projection {
        for agent in &self.record_gaps {
            if query.scope.includes(agent, None) {
                projection.health.mark(StatisticsGapKind::Conflict);
                for kind in KINDS {
                    projection.each(kind, None, |fold| {
                        fold.coverage.record_conflict = true;
                    });
                }
            }
        }

        let mut covered = BTreeSet::new();
        let mut scoped = BTreeMap::<_, Vec<&Terminal>>::new();
        let mut unbound = BTreeMap::<_, Vec<&Terminal>>::new();
        for record in self.terminals.values().filter(|_| !projection.reports_only) {
            let terminal = record.effective();
            if terminal.unit != ObservationUnit::AcpPrompt {
                continue;
            }
            if let Some(scope) = &terminal.acp_cost_scope {
                scoped.entry(&scope.session).or_default().push(record);
            } else {
                unbound
                    .entry(&record.execution.agent)
                    .or_default()
                    .push(record);
            }
        }
        for (key, stream) in &self.streams {
            let Some(agent) = self.owners.get(&key.session) else {
                continue;
            };
            let account = key.session.account_id.as_str();
            if !query.scope.includes(agent, Some(account)) {
                continue;
            }
            let mut gaps = self
                .stream_gaps
                .get(&(agent.clone(), key.clone()))
                .cloned()
                .unwrap_or_default();
            let currency_matches =
                self.primary_currency.get(&(key.session.clone(), key.kind)) == Some(&key.currency);
            let mut effective_scope = stream.covered.filter(|_| currency_matches);
            if stream.adopted {
                gaps.insert(AcpCostGap::AdoptedPrefix);
            }
            if key.kind.classified().is_none() {
                gaps.insert(AcpCostGap::Unclassified);
            } else if effective_scope.is_none()
                && (!stream.adopted || stream.report.reported_amount != stream.baseline)
            {
                gaps.insert(AcpCostGap::UnspecifiedCoverage);
            }

            let mut prompt_selected = false;
            if let Some(rule) = self.coverage_rule(key, stream) {
                let mut covered_records = Vec::new();
                let mut overlap = projection.blocked.contains(&rule.kind);
                for record in unbound
                    .get(agent)
                    .into_iter()
                    .flatten()
                    .chain(scoped.get(&key.session).into_iter().flatten())
                    .copied()
                {
                    match rule.classify(&key.session, record.effective()) {
                        AcpPromptMatch::Covered => covered_records.push(record),
                        AcpPromptMatch::Ambiguous => overlap = true,
                        AcpPromptMatch::Disjoint => continue,
                    }
                    prompt_selected |= query.includes_time(record.original.completed_at);
                }
                let kind = rule.kind;
                if overlap {
                    effective_scope = None;
                    gaps.insert(AcpCostGap::AmbiguousOverlap);
                } else {
                    covered.extend(
                        covered_records
                            .iter()
                            .map(|record| (record.original.record_id.as_str(), kind)),
                    );
                }
            }

            // Register the coverage context for selected report/delta material or covered prompts.
            // Authority itself was selected before time filtering.
            let report_selected = query.includes_time(stream.report.observed_at);
            let delta_selected = stream
                .deltas
                .iter()
                .any(|delta| query.includes_time(delta.observed_at));
            let zero_selected = stream.zero_at.is_some_and(|at| query.includes_time(at));
            if report_selected || delta_selected || prompt_selected || zero_selected {
                for kind in KINDS.into_iter().filter(|kind| affects(key, *kind)) {
                    projection.each(
                        kind,
                        report_selected
                            .then(|| {
                                query.group(agent, Some(account), None, stream.report.observed_at)
                            })
                            .flatten(),
                        |fold| {
                            fold.scope(key, effective_scope, &gaps);
                        },
                    );
                }
            }
            if gaps.iter().copied().any(permanent_gap) {
                projection.health.mark(StatisticsGapKind::StatisticsGap);
            }
            let Some((interval, kind)) = effective_scope.zip(key.kind.classified()) else {
                continue;
            };
            let confirmed = cost_evidence_rank(stream.report.classification.evidence) == 2;
            if query.time_range.is_none() && query.group_by != Some(CostGroupBy::UtcDay) {
                projection.each(
                    kind,
                    query.group(agent, Some(account), None, stream.report.observed_at),
                    |fold| {
                        if stream.zero_at.is_some() {
                            fold.report(key, interval, &gaps, Decimal::ZERO, confirmed);
                        }
                        if stream.delta_count != 0 {
                            fold.report_span(key, stream, confirmed);
                        }
                    },
                );
                continue;
            }
            let mut contribution = |amount, observed_at| {
                if query.includes_time(observed_at) {
                    projection.each(
                        kind,
                        query.group(agent, Some(account), None, observed_at),
                        |fold| {
                            fold.report(key, interval, &gaps, amount, confirmed);
                        },
                    );
                }
            };
            if let Some(at) = stream.zero_at {
                contribution(Decimal::ZERO, at);
            }
            for delta in &stream.deltas {
                contribution(delta.amount, delta.observed_at);
            }
        }
        // Rejected leases and second owners without an accepted stream carry no amount.
        for ((agent, key), gaps) in &self.stream_gaps {
            if self.owners.get(&key.session) == Some(agent) && self.streams.contains_key(key) {
                continue;
            }
            let account = Some(key.session.account_id.as_str());
            if query.scope.includes(agent, account) {
                projection.health.mark(StatisticsGapKind::StatisticsGap);
                for kind in KINDS.into_iter().filter(|kind| affects(key, *kind)) {
                    // A rejected report is not a dated contribution; do not invent a Day.
                    projection.each(
                        kind,
                        query
                            .group(agent, account, None, 0)
                            .filter(|key| !matches!(key, CostGroupKey::Day(_))),
                        |fold| {
                            fold.scope(key, None, gaps);
                        },
                    );
                }
            }
        }

        if projection.reports_only {
            return projection;
        }
        for record in self.terminals.values() {
            let terminal = record.effective();
            let agent = &record.execution.agent;
            let account = terminal.account_id.as_deref().or_else(|| {
                terminal
                    .acp_cost_scope
                    .as_ref()
                    .map(|scope| scope.session.account_id.as_str())
            });
            if !query.scope.includes(agent, account) || !query.includes_time(terminal.completed_at)
            {
                continue;
            }
            for kind in KINDS {
                let suppressed = terminal.unit == ObservationUnit::AcpPrompt
                    && covered.contains(&(terminal.record_id.as_str(), kind));
                let conflict = record.conflicts.contains(&kind);
                if conflict {
                    projection.health.mark(StatisticsGapKind::Conflict);
                }
                projection.each(
                    kind,
                    query.group(agent, account, Some(terminal), terminal.completed_at),
                    |fold| {
                        fold.coverage.record_conflict |= conflict;
                        fold.terminal(terminal, kind, suppressed);
                    },
                );
            }
        }
        projection
    }
}

impl SelectedCosts {
    /// One group of identical, independently selected assessments from SQLite.
    #[cfg(feature = "ledger")]
    pub(crate) fn from_uncovered_assessment(
        unit: ObservationUnit,
        kind: CostKind,
        value: &CostValue,
        copies: u64,
    ) -> Self {
        let mut summary = SummaryFold::default();
        summary
            .dimension(kind)
            .assessment(unit, value, false, copies);
        summary.selected()
    }

    /// Select an individual terminal's assessments when no cumulative report can cover it.
    pub fn from_uncovered_terminal(terminal: &TerminalObservation) -> Self {
        Self::from_terminal_selection(terminal, |_| false)
    }

    /// Select a prompt after deciding independently which dimensions a report covers.
    pub fn from_terminal_selection(
        terminal: &TerminalObservation,
        suppressed: impl Fn(CostKind) -> bool,
    ) -> Self {
        let mut summary = SummaryFold::default();
        for kind in KINDS {
            summary
                .dimension(kind)
                .terminal(terminal, kind, suppressed(kind));
        }
        summary.selected()
    }
}

impl CostSummary {
    /// The two assessments carried by a single history item. This is the terminal's evidence,
    /// not its selected contribution to a wider aggregate.
    pub fn from_terminal(terminal: &TerminalObservation) -> Self {
        let mut summary = SummaryFold::default();
        for kind in KINDS {
            summary.dimension(kind).terminal(terminal, kind, false);
        }
        summary.finish()
    }
}

trait CurrencyOfCost {
    fn amount_currency(&self) -> Option<&Currency>;
}

impl CurrencyOfCost for CostValue {
    fn amount_currency(&self) -> Option<&Currency> {
        match self {
            Self::Known { amount, .. } => Some(&amount.currency),
            Self::Zero { currency, .. } => currency.as_ref(),
            Self::Unknown { .. } => None,
        }
    }
}

fn matches_currency(value: Option<&Currency>, currency: &Currency) -> bool {
    value.is_none_or(|value| value == currency)
}

fn contains(outer: AcpCostInterval, inner: AcpCostInterval) -> bool {
    outer.start <= inner.start && inner.end <= outer.end
}

fn disjoint(left: AcpCostInterval, right: AcpCostInterval) -> bool {
    left.end <= right.start || right.end <= left.start
}

fn affects(key: &StreamKey, kind: CostKind) -> bool {
    key.kind
        .classified()
        .is_none_or(|reported| reported == kind)
}

pub(super) fn permanent_gap(gap: AcpCostGap) -> bool {
    !matches!(
        gap,
        AcpCostGap::AdoptedPrefix
            | AcpCostGap::Unclassified
            | AcpCostGap::AmbiguousOverlap
            | AcpCostGap::UnspecifiedCoverage
    )
}

#[derive(Default)]
struct Projection {
    blocked: BTreeSet<CostKind>,
    reports_only: bool,
    overall: SummaryFold,
    groups: BTreeMap<CostGroupKey, SummaryFold>,
    health: StatisticsHealth,
}

impl Projection {
    fn each(
        &mut self,
        kind: CostKind,
        group: Option<CostGroupKey>,
        mut f: impl FnMut(&mut TotalsFold),
    ) {
        f(self.overall.dimension(kind));
        if let Some(group) = group {
            f(self.groups.entry(group).or_default().dimension(kind));
        }
    }

    fn finish(mut self, revision: u64) -> CostProjection {
        let costs = self.overall.finish();
        let groups: Vec<_> = self
            .groups
            .into_iter()
            .map(|(key, summary)| CostGroup {
                key,
                costs: summary.finish(),
            })
            .collect();
        if has_arithmetic_gap(&costs) || groups.iter().any(|group| has_arithmetic_gap(&group.costs))
        {
            self.health.mark(StatisticsGapKind::Overflow);
        }
        CostProjection {
            revision,
            costs,
            groups,
            health: self.health,
        }
    }
}

#[derive(Default)]
struct SummaryFold {
    standard: TotalsFold,
    actual: TotalsFold,
}

impl SummaryFold {
    fn selected(self) -> SelectedCosts {
        SelectedCosts {
            standard: self.standard.selected(),
            actual: self.actual.selected(),
        }
    }

    fn dimension(&mut self, kind: CostKind) -> &mut TotalsFold {
        match kind {
            CostKind::Standard => &mut self.standard,
            CostKind::Actual => &mut self.actual,
        }
    }

    fn finish(self) -> CostSummary {
        CostSummary {
            standard: self.standard.finish(),
            actual: self.actual.finish(),
        }
    }
}

#[derive(Default)]
struct TotalsFold {
    amounts: CostAccumulator,
    coverage: CostCoverage,
    sessions: BTreeMap<StreamKey, AcpCostScopeCoverage>,
    session_nonzero: bool,
    session_zero: bool,
}

impl TotalsFold {
    fn selected(self) -> SelectedCostDimension {
        let mut coverage = self.coverage;
        coverage.session_reports = self.sessions.into_values().collect();
        coverage.has_unresolved_reports = coverage
            .session_reports
            .iter()
            .any(|scope| !scope.unresolved_scope.is_empty());
        SelectedCostDimension {
            amounts: self.amounts,
            coverage,
            session_nonzero: self.session_nonzero,
            session_zero: self.session_zero,
        }
    }

    fn terminal(&mut self, terminal: &TerminalObservation, kind: CostKind, suppressed: bool) {
        self.assessment(
            terminal.unit,
            &terminal.costs.get(kind).value,
            suppressed,
            1,
        );
    }

    fn assessment(
        &mut self,
        unit: ObservationUnit,
        value: &CostValue,
        suppressed: bool,
        copies: u64,
    ) {
        let unit = match unit {
            ObservationUnit::ApiAttempt => &mut self.coverage.native_attempts,
            ObservationUnit::AcpPrompt => &mut self.coverage.acp_prompts,
            ObservationUnit::AcpGeneration => {
                // Independent generation charges are not prompt coverage.
                // Unknown dimensions on a generation must not create a second gap.
                let (currency, amount) = match value {
                    CostValue::Known { amount, .. } => (Some(&amount.currency), amount.amount),
                    CostValue::Zero { currency, .. } => (currency.as_ref(), Decimal::ZERO),
                    CostValue::Unknown { .. } => return,
                };
                if let Some(currency) = currency
                    && self
                        .amounts
                        .apply_amount_copies(currency, amount, cost_rank(value) == 2, copies, false)
                        .is_err()
                {
                    self.coverage.arithmetic_gap = true;
                    return;
                }
                if amount.is_zero() {
                    self.session_zero = true;
                } else {
                    self.session_nonzero = true;
                }
                return;
            }
        };
        let gap = &mut self.coverage.arithmetic_gap;
        if suppressed {
            bump_by(&mut unit.covered_by_session_report, copies, gap);
            return;
        }
        let confirmed = cost_rank(value) == 2;
        let (currency, amount) = match value {
            CostValue::Known { amount, .. } if amount.amount >= Decimal::ZERO => {
                (Some(&amount.currency), amount.amount)
            }
            CostValue::Zero { currency, .. } => (currency.as_ref(), Decimal::ZERO),
            CostValue::Known { .. } | CostValue::Unknown { .. } => {
                bump_by(&mut unit.unknown_records, copies, gap);
                bump_by(&mut self.coverage.unknown_records, copies, gap);
                return;
            }
        };
        if let Some(currency) = currency
            && self
                .amounts
                .apply_amount_copies(currency, amount, confirmed, copies, false)
                .is_err()
        {
            *gap = true;
            bump_by(&mut unit.unknown_records, copies, gap);
            bump_by(&mut self.coverage.unknown_records, copies, gap);
            return;
        }
        if amount.is_zero() {
            bump_by(&mut unit.zero_cost_records, copies, gap);
            bump_by(&mut self.coverage.zero_cost_records, copies, gap);
        } else {
            bump_by(&mut unit.known_nonzero_records, copies, gap);
            bump_by(&mut self.coverage.known_nonzero_records, copies, gap);
        }
        if confirmed {
            bump_by(&mut unit.confirmed_records, copies, gap);
        } else {
            bump_by(&mut unit.estimated_records, copies, gap);
        }
    }

    fn scope(
        &mut self,
        key: &StreamKey,
        covered_scope: Option<AcpCostInterval>,
        gaps: &BTreeSet<AcpCostGap>,
    ) {
        let scope = self
            .sessions
            .entry(key.clone())
            .or_insert_with(|| AcpCostScopeCoverage {
                session: key.session.clone(),
                currency: key.currency.clone(),
                kind: key.kind,
                covered_scope,
                unresolved_scope: Vec::new(),
                estimated_reports: 0,
                confirmed_reports: 0,
            });
        // A rejected second owner can add a gap to a globally selected stream without
        // erasing the first owner's coverage or adding an amount.
        for &gap in gaps {
            if let Err(index) = scope.unresolved_scope.binary_search(&gap) {
                scope.unresolved_scope.insert(index, gap);
            }
        }
    }

    fn report(
        &mut self,
        key: &StreamKey,
        interval: AcpCostInterval,
        gaps: &BTreeSet<AcpCostGap>,
        amount: Decimal,
        confirmed: bool,
    ) {
        self.scope(key, Some(interval), gaps);
        if self
            .amounts
            .apply_amount(&key.currency, amount, confirmed, false)
            .is_err()
        {
            self.coverage.arithmetic_gap = true;
            return;
        }
        self.session_zero |= amount.is_zero();
        self.session_nonzero |= !amount.is_zero();
        if let Some(entry) = self.sessions.get_mut(key) {
            bump(
                if confirmed {
                    &mut entry.confirmed_reports
                } else {
                    &mut entry.estimated_reports
                },
                &mut self.coverage.arithmetic_gap,
            );
        }
    }

    fn report_span(&mut self, key: &StreamKey, stream: &super::stream::Stream, confirmed: bool) {
        if !self.amounts.add_report_span(
            &key.currency,
            stream.report.reported_amount,
            stream.baseline,
            stream.delta_count,
            confirmed,
        ) {
            self.coverage.arithmetic_gap = true;
            return;
        }
        self.session_nonzero = true;
        if let Some(entry) = self.sessions.get_mut(key) {
            let target = if confirmed {
                &mut entry.confirmed_reports
            } else {
                &mut entry.estimated_reports
            };
            if let Some(count) = target.checked_add(stream.delta_count) {
                *target = count;
            } else {
                self.coverage.arithmetic_gap = true;
            }
        }
    }

    fn finish(mut self) -> CostTotals {
        let (amounts, arithmetic_gap) = self.amounts.snapshot();
        self.coverage.arithmetic_gap |= arithmetic_gap;
        let nonzero = self.coverage.known_nonzero_records != 0 || self.session_nonzero;
        let zero = self.coverage.zero_cost_records != 0 || self.session_zero;
        self.coverage.has_unresolved_reports = self
            .sessions
            .values()
            .any(|scope| !scope.unresolved_scope.is_empty());
        let incomplete = self.coverage.unknown_records != 0
            || self.coverage.arithmetic_gap
            || self.coverage.record_conflict
            || self.coverage.has_unresolved_reports;
        self.coverage.session_reports = self.sessions.into_values().collect();
        let completeness = super::incremental::cost_completeness(nonzero, zero, incomplete);
        CostTotals {
            amounts,
            coverage: self.coverage,
            completeness,
        }
    }
}

fn bump(counter: &mut u64, arithmetic_gap: &mut bool) {
    bump_by(counter, 1, arithmetic_gap);
}

fn bump_by(counter: &mut u64, count: u64, arithmetic_gap: &mut bool) {
    if let Some(value) = counter.checked_add(count) {
        *counter = value;
    } else {
        *arithmetic_gap = true;
    }
}

/// Selected contributions prior to conversion into public decimal amounts.
pub struct SelectedCostQuery {
    pub overall: SelectedCosts,
    pub groups: BTreeMap<CostGroupKey, SelectedCosts>,
    pub health: StatisticsHealth,
}

/// Cost query totals that retain exact amounts across independent ledger selections.
#[derive(Default)]
pub struct CostQueryTotals {
    costs: CommittedCosts,
    reports: Vec<(Vec<AcpCostScopeCoverage>, Vec<AcpCostScopeCoverage>)>,
}

impl CostQueryTotals {
    /// Merge a committed aggregate without narrowing its amounts.
    pub fn add_aggregate(
        &mut self,
        costs: &CommittedCosts,
    ) -> Result<(), crate::StatisticsArithmeticError> {
        self.costs.replace_aggregate(None, Some(costs))
    }

    /// Merge selected facts, retaining coverage details for this explicit query.
    pub fn add_selection(
        &mut self,
        costs: SelectedCosts,
    ) -> Result<(), crate::StatisticsArithmeticError> {
        self.costs.replace(None, Some(&costs))?;
        self.reports.push((
            costs.standard.coverage.session_reports,
            costs.actual.coverage.session_reports,
        ));
        Ok(())
    }

    pub fn finish(self) -> CostSummary {
        let mut costs = self.costs.snapshot();
        for (standard, actual) in self.reports {
            costs.standard.coverage.session_reports.extend(standard);
            costs.actual.coverage.session_reports.extend(actual);
        }
        costs
    }
}

fn has_arithmetic_gap(costs: &CostSummary) -> bool {
    costs.standard.coverage.arithmetic_gap || costs.actual.coverage.arithmetic_gap
}
