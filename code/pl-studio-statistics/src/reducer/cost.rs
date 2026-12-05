//! Cost attribution over committed facts. The caller owns transaction/replay and publication;
//! this reducer does not own a sink, a task, a database, or a second statistics feed.

mod aggregate;
mod incremental;
mod stream;

use std::collections::{BTreeMap, BTreeSet, btree_map::Entry};

use pl_model_types::model::{CostKind, Currency};

use crate::input::{ObservationUnit, cost_rank};
use crate::{
    AcpCostGap, AcpCostObservation, AcpCostStreamSnapshot, AcpMeasurement, AcpRemoteSession,
    AgentExecutionKey, AgentKey, ReportedCostKind, StatisticsAdmissionError, StatisticsInput,
    TerminalObservation,
};

pub use aggregate::{
    AcpPromptCoverage, AcpPromptMatch, CostGroupBy, CostQuery, CostQueryTotals, CostScope,
};
pub use incremental::{CommittedCosts, CostAccumulator, SelectedCostDimension, SelectedCosts};
use stream::Stream;

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, serde::Serialize, serde::Deserialize)]
struct StreamKey {
    session: AcpRemoteSession,
    kind: ReportedCostKind,
    currency: Currency,
}

impl From<&AcpCostObservation> for StreamKey {
    fn from(report: &AcpCostObservation) -> Self {
        Self {
            session: report.session.clone(),
            kind: report.kind,
            currency: report.currency.clone(),
        }
    }
}

#[derive(Debug)]
struct Terminal {
    execution: AgentExecutionKey,
    original: TerminalObservation,
    /// The verified measurement whose non-cost facts own the upgraded projection.
    measurement: Option<AcpMeasurement>,
    upgraded: Option<TerminalObservation>,
    supplemented: BTreeSet<CostKind>,
    conflicts: BTreeSet<CostKind>,
}

impl Terminal {
    fn effective(&self) -> &TerminalObservation {
        self.upgraded.as_ref().unwrap_or(&self.original)
    }
}

type MeasurementIdentity = (String, String, u64);

/// Compact report state of one remote session. The durable reports and movements remain the
/// source of detailed and time-filtered analysis.
#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct AcpReportHead {
    streams: Vec<(StreamKey, Stream)>,
    primary: Vec<(ReportedCostKind, Currency)>,
    gaps: Vec<(StreamKey, BTreeSet<AcpCostGap>)>,
}

/// Ordering and movement information used by the durable writer after applying a report.
pub struct AcpReportMutation<'a> {
    pub report: &'a AcpCostObservation,
    pub baseline: pl_model_types::model::Decimal,
    pub total_movements: u64,
    /// Advances on accepted order-only reports as well as monetary changes.
    pub last_accepted_sequence: u64,
    pub adopted: bool,
    pub new_movements: &'a [crate::AcpCostDelta],
}

/// Single-writer reducer for cost facts across Agents sharing remote session ownership.
/// Rebuild by replaying committed terminal/measurement/report facts with their original execution
/// bindings and ends, in writer order. An execution id must never be reused. The revision is local
/// to this reducer; the owner publishes changes with its existing epoch/revision and feed.
/// Live/context observations never enter this state.
#[derive(Debug, Default)]
pub struct CostReducer {
    revision: u64,
    active: BTreeMap<AgentKey, AgentExecutionKey>,
    seen_executions: BTreeSet<(AgentKey, String)>,
    owners: BTreeMap<AcpRemoteSession, AgentKey>,
    terminals: BTreeMap<(ObservationUnit, String), Terminal>,
    measurements: BTreeMap<MeasurementIdentity, String>,
    streams: BTreeMap<StreamKey, Stream>,
    primary_currency: BTreeMap<(AcpRemoteSession, ReportedCostKind), Currency>,
    stream_gaps: BTreeMap<(AgentKey, StreamKey), BTreeSet<AcpCostGap>>,
    record_gaps: BTreeSet<AgentKey>,
}

impl CostReducer {
    pub const fn revision(&self) -> u64 {
        self.revision
    }

    /// Marks the execution lease current without discarding any baseline or terminal.
    /// Binding the current lease again is harmless.
    ///
    /// # Errors
    ///
    /// Rejects empty instance ids or attempts to reopen a replaced/ended execution id.
    pub fn bind_execution(
        &mut self,
        execution: AgentExecutionKey,
    ) -> Result<(), StatisticsAdmissionError> {
        if execution.instance_id.trim().is_empty() {
            return Err(invalid("execution instance id is empty"));
        }
        if self.is_current(&execution) {
            return Ok(());
        }
        if !self
            .seen_executions
            .insert((execution.agent.clone(), execution.instance_id.clone()))
        {
            return Err(conflict("execution instance id has already been used"));
        }
        self.active.insert(execution.agent.clone(), execution);
        Ok(())
    }

    /// Applies one fact under the admitting lease. The result is true if published material
    /// changed. Live/context and identical terminal replays are no-ops. A same-value ACP
    /// report can advance the ordering guard without advancing the publication revision:
    /// the writer must still retain accepted ordering information for restart/replay.
    ///
    /// # Errors
    ///
    /// Invalid or conflicting facts do not replace the settled fact. A rejected conflict can
    /// still publish new health/coverage; compare [`Self::revision`] even on `Err`.
    pub fn apply(
        &mut self,
        execution: &AgentExecutionKey,
        input: StatisticsInput,
    ) -> Result<bool, StatisticsAdmissionError> {
        input.validate()?;
        let revision = self.revision;
        match input {
            StatisticsInput::Live(_) | StatisticsInput::Context(_) => return Ok(false),
            StatisticsInput::ExecutionEnded => {
                if self.is_current(execution) {
                    self.active.remove(&execution.agent);
                }
                return Ok(false);
            }
            _ => {}
        }
        let next = revision
            .checked_add(1)
            .ok_or_else(|| invalid("cost revision overflow"))?;
        let (changed, result) = match input {
            StatisticsInput::Terminal(terminal) => self.record_terminal(execution, *terminal),
            StatisticsInput::AcpMeasurement(measurement) => {
                self.record_measurement(execution, measurement)
            }
            StatisticsInput::AcpCost(report) => {
                self.record_report(execution, report, self.is_current(execution))
            }
            _ => return Ok(false),
        };
        if changed {
            self.revision = next;
        }
        result.map(|()| changed)
    }

    /// Applies a report whose execution lease was decided by the durable writer.
    ///
    /// This lets an explicitly selected remote stream apply reports without replaying the
    /// unrelated reports that originally opened or retired their execution leases.
    ///
    /// # Errors
    ///
    /// Rejects invalid reports and coverage, ordering, ownership or lease conflicts.
    pub fn apply_report_with_lease(
        &mut self,
        execution: &AgentExecutionKey,
        report: AcpCostObservation,
        lease_current: bool,
    ) -> Result<bool, StatisticsAdmissionError> {
        report.validate()?;
        let next = self
            .revision
            .checked_add(1)
            .ok_or_else(|| invalid("cost revision overflow"))?;
        let (changed, result) = self.record_report(execution, report, lease_current);
        if changed {
            self.revision = next;
        }
        result.map(|()| changed)
    }

    /// Export the current source-selection and order guards without report history.
    pub fn report_head(&self, agent: &AgentKey, remote: &AcpRemoteSession) -> AcpReportHead {
        let streams = self
            .streams
            .iter()
            .filter_map(|(key, stream)| {
                if &key.session != remote || self.owners.get(remote) != Some(agent) {
                    return None;
                }
                let mut head = stream.clone();
                head.deltas.clear();
                Some((key.clone(), head))
            })
            .collect();
        let primary = self
            .primary_currency
            .iter()
            .filter(|((session, _), _)| session == remote)
            .map(|((_, kind), currency)| (*kind, currency.clone()))
            .collect();
        let gaps = self
            .stream_gaps
            .iter()
            .filter(|((owner, key), _)| owner == agent && &key.session == remote)
            .map(|((_, key), gaps)| (key.clone(), gaps.clone()))
            .collect();
        AcpReportHead {
            streams,
            primary,
            gaps,
        }
    }

    /// Reopen one remote report reducer for current selection or append admission.
    ///
    /// # Errors
    ///
    /// Rejects a stored head with another remote identity.
    pub fn from_report_head(
        agent: &AgentKey,
        remote: &AcpRemoteSession,
        head: AcpReportHead,
    ) -> Result<Self, StatisticsAdmissionError> {
        let mut state = Self::default();
        if !head.streams.is_empty() {
            state.owners.insert(remote.clone(), agent.clone());
        }
        for (key, stream) in head.streams {
            if &key.session != remote
                || key != StreamKey::from(&stream.report)
                || !stream.deltas.is_empty()
            {
                return Err(invalid(
                    "ACP report head has inconsistent stream identity or movements",
                ));
            }
            state.streams.insert(key, stream);
        }
        for (kind, currency) in head.primary {
            state
                .primary_currency
                .insert((remote.clone(), kind), currency);
        }
        for (key, gaps) in head.gaps {
            if &key.session != remote {
                return Err(invalid("ACP report head has inconsistent gap identity"));
            }
            state.stream_gaps.insert((agent.clone(), key), gaps);
        }
        Ok(state)
    }

    /// Inspect the selected stream and movements produced since opening its head.
    pub fn report_mutation(&self, report: &AcpCostObservation) -> Option<AcpReportMutation<'_>> {
        let stream = self.streams.get(&StreamKey::from(report))?;
        Some(AcpReportMutation {
            report: &stream.report,
            baseline: stream.baseline,
            total_movements: stream.delta_count,
            last_accepted_sequence: stream.last.source_sequence,
            adopted: stream.adopted,
            new_movements: &stream.deltas,
        })
    }

    pub fn original_terminal(
        &self,
        agent: &AgentKey,
        unit: ObservationUnit,
        record_id: &str,
    ) -> Option<&TerminalObservation> {
        self.terminal(agent, unit, record_id)
            .map(|record| &record.original)
    }

    /// Latest evidence for a terminal, before effective source selection. History can display
    /// it even if a cumulative source replaces its monetary contribution in an aggregate.
    pub fn effective_terminal(
        &self,
        agent: &AgentKey,
        unit: ObservationUnit,
        record_id: &str,
    ) -> Option<&TerminalObservation> {
        self.terminal(agent, unit, record_id)
            .map(Terminal::effective)
    }

    /// Diagnostic reports and deltas, including unclassified and quarantined currencies.
    /// They do not represent the selected contribution or the latest ordering watermark.
    pub fn acp_streams(&self, agent: &AgentKey) -> impl Iterator<Item = AcpCostStreamSnapshot> {
        self.streams
            .iter()
            .filter(move |(key, _)| self.owners.get(&key.session) == Some(agent))
            .map(move |(key, stream)| AcpCostStreamSnapshot {
                agent: agent.clone(),
                report: stream.report.clone(),
                baseline: stream.baseline,
                deltas: stream.deltas.clone(),
                gaps: self
                    .stream_gaps
                    .get(&(agent.clone(), key.clone()))
                    .into_iter()
                    .flatten()
                    .copied()
                    .collect(),
            })
    }

    fn terminal(
        &self,
        agent: &AgentKey,
        unit: ObservationUnit,
        record_id: &str,
    ) -> Option<&Terminal> {
        self.terminals
            .get(&(unit, record_id.to_owned()))
            .filter(|record| &record.execution.agent == agent)
    }

    fn is_current(&self, execution: &AgentExecutionKey) -> bool {
        self.active.get(&execution.agent) == Some(execution)
    }

    fn claim(&mut self, session: &AcpRemoteSession, agent: &AgentKey) -> bool {
        self.owners
            .entry(session.clone())
            .or_insert_with(|| agent.clone())
            == agent
    }

    fn record_terminal(
        &mut self,
        execution: &AgentExecutionKey,
        terminal: TerminalObservation,
    ) -> Transition {
        if !self.is_current(execution) {
            return rejected(
                self.record_gaps.insert(execution.agent.clone()),
                "terminal execution is stale",
            );
        }
        let key = (terminal.unit, terminal.record_id.clone());
        if let Some(existing) = self.terminals.get_mut(&key) {
            if existing.execution == *execution && existing.original == terminal {
                return (false, Ok(()));
            }
            if existing.execution.agent != execution.agent {
                return rejected(
                    self.record_gaps.insert(execution.agent.clone()),
                    "terminal belongs to another agent",
                );
            }
            let previous = existing.conflicts.len();
            existing
                .conflicts
                .extend([CostKind::Standard, CostKind::Actual]);
            return rejected(
                existing.conflicts.len() != previous,
                "terminal conflicts with the immutable original",
            );
        }
        if let Some(scope) = &terminal.acp_cost_scope
            && !self.claim(&scope.session, &execution.agent)
        {
            return rejected(
                self.record_gaps.insert(execution.agent.clone()),
                "ACP remote session belongs to another agent",
            );
        }
        self.terminals.insert(
            key,
            Terminal {
                execution: execution.clone(),
                original: terminal,
                measurement: None,
                upgraded: None,
                supplemented: BTreeSet::new(),
                conflicts: BTreeSet::new(),
            },
        );
        (true, Ok(()))
    }

    fn record_measurement(
        &mut self,
        execution: &AgentExecutionKey,
        measurement: AcpMeasurement,
    ) -> Transition {
        let valid_lease = self.is_current(execution) && measurement.agent == execution.agent;
        let Some(record) = self
            .terminals
            .get_mut(&(ObservationUnit::AcpPrompt, measurement.record_id.clone()))
            .filter(|record| {
                valid_lease
                    && record.execution == *execution
                    && record.original.unit == ObservationUnit::AcpPrompt
            })
        else {
            return rejected(
                self.record_gaps.insert(execution.agent.clone()),
                "measurement has no terminal in the current lease",
            );
        };
        let identity = (
            measurement.account_id.clone(),
            measurement.conversation_id.clone(),
            measurement.prompt_index,
        );
        if self
            .measurements
            .get(&identity)
            .is_some_and(|id| id != &measurement.record_id)
            || record
                .measurement
                .as_ref()
                .is_some_and(|previous| !same_measurement(previous, &measurement))
        {
            let prior = record.conflicts.len();
            record
                .conflicts
                .extend([CostKind::Standard, CostKind::Actual]);
            return rejected(
                prior != record.conflicts.len(),
                "measurement conflicts with settled evidence",
            );
        }
        let mut upgraded = match measurement.upgrade(&record.original) {
            Ok(upgraded) => upgraded,
            Err(error) => return (self.record_gaps.insert(execution.agent.clone()), Err(error)),
        };
        let mut conflicts = BTreeSet::new();
        let mut supplemented = record.supplemented.clone();
        for (kind, selected) in [
            (CostKind::Standard, &mut upgraded.costs.standard),
            (CostKind::Actual, &mut upgraded.costs.actual),
        ] {
            let current = record.effective().costs.get(kind);
            *selected = current.clone();
            let Some(candidate) = measurement.costs.as_ref().map(|costs| costs.get(kind)) else {
                continue;
            };
            let (prior_rank, next_rank) = (cost_rank(&current.value), cost_rank(&candidate.value));
            let replaces_terminal_estimate = prior_rank == 1 && !supplemented.contains(&kind);
            if next_rank > prior_rank || next_rank == prior_rank && replaces_terminal_estimate {
                *selected = candidate.clone();
                supplemented.insert(kind);
            } else if next_rank != 0 && next_rank == prior_rank && candidate != current {
                conflicts.insert(kind);
            }
        }
        if !conflicts.is_empty() {
            let previous = record.conflicts.len();
            record.conflicts.extend(conflicts);
            return rejected(
                record.conflicts.len() != previous,
                "measurement cost contradicts equally strong evidence",
            );
        }
        if record.measurement.is_some()
            && record.effective() == &upgraded
            && record.supplemented == supplemented
        {
            return (false, Ok(()));
        }
        self.measurements
            .insert(identity, measurement.record_id.clone());
        record.supplemented = supplemented;
        record.measurement.get_or_insert(measurement);
        record.upgraded = Some(upgraded);
        (true, Ok(()))
    }

    fn record_report(
        &mut self,
        execution: &AgentExecutionKey,
        report: AcpCostObservation,
        lease_current: bool,
    ) -> Transition {
        let agent = &execution.agent;
        let key = StreamKey::from(&report);
        let reject = |this: &mut Self, gap, reason| {
            let changed = this
                .stream_gaps
                .entry((agent.clone(), key.clone()))
                .or_default()
                .insert(gap);
            rejected(changed, reason)
        };
        if !lease_current || execution.instance_id != report.instance_id {
            return reject(
                self,
                AcpCostGap::StaleExecution,
                "ACP cost execution is stale",
            );
        }
        if !self.claim(&report.session, agent) {
            return reject(
                self,
                AcpCostGap::Conflict,
                "ACP remote session belongs to another agent",
            );
        }
        let primary = self
            .primary_currency
            .entry((key.session.clone(), key.kind))
            .or_insert_with(|| key.currency.clone());
        if primary != &key.currency {
            let primary_key = StreamKey {
                currency: primary.clone(),
                ..key.clone()
            };
            let changed = self
                .stream_gaps
                .entry((agent.clone(), primary_key))
                .or_default()
                .insert(AcpCostGap::CurrencyChanged);
            let diagnostic_changed = match self.streams.entry(key.clone()) {
                Entry::Vacant(entry) => {
                    entry.insert(Stream::new(report));
                    true
                }
                Entry::Occupied(mut entry) => match entry.get_mut().advance(report) {
                    Ok(changed) => changed,
                    Err((gap, reason)) => return reject(self, gap, reason),
                },
            };
            let (new_gap, result) = reject(
                self,
                AcpCostGap::CurrencyChanged,
                "ACP cost stream changed currency",
            );
            return (changed || diagnostic_changed || new_gap, result);
        }
        match self.streams.entry(key.clone()) {
            Entry::Vacant(entry) => {
                entry.insert(Stream::new(report));
                (true, Ok(()))
            }
            Entry::Occupied(mut entry) => match entry.get_mut().advance(report) {
                Ok(changed) => (changed, Ok(())),
                Err((gap, reason)) => reject(self, gap, reason),
            },
        }
    }
}

type Transition = (bool, Result<(), StatisticsAdmissionError>);

fn same_measurement(left: &AcpMeasurement, right: &AcpMeasurement) -> bool {
    left.run_id == right.run_id
        && left.window == right.window
        && left.account_id == right.account_id
        && left.conversation_id == right.conversation_id
        && left.prompt_index == right.prompt_index
        && left.output_tokens == right.output_tokens
        && left.response_millis == right.response_millis
        && left.calls == right.calls
        && left.reported_model == right.reported_model
}

fn invalid(reason: &'static str) -> StatisticsAdmissionError {
    StatisticsAdmissionError::Invalid { reason }
}

fn conflict(reason: &'static str) -> StatisticsAdmissionError {
    StatisticsAdmissionError::Conflict { reason }
}

fn rejected(changed: bool, reason: &'static str) -> Transition {
    (changed, Err(conflict(reason)))
}
