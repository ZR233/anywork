//! Session costs are read from the committed calls ledger on consumer demand.

use anyhow::{Result, ensure};
use pl_protocol::SessionId;
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;

use super::super::StudioRuntime;
use super::StatisticsService;
use crate::studio::product_event_bus::ThreadMetadataSignal;
use crate::studio::storage::calls::{
    CallsMaterialProgress, CallsStore, SessionCostRollup, SessionCostRollupRead, SessionCostSignal,
};
use crate::studio::{ProductEventBus, unix_seconds};
use crate::{
    StudioError, StudioErrorCode, StudioPurposeCostSnapshot, StudioSessionCostReadFailure,
    StudioSessionCostSnapshot, StudioSessionCostsSource, StudioSessionCostsState,
};
use pl_observation::{ObservationGate, PullSignal, PullStep, SignalClosed};

struct WriterCut {
    admitted: u64,
    processed: u64,
    status: u64,
    gap: bool,
    pending: bool,
}

#[derive(Clone, Copy)]
struct MaterialCut {
    processed: u64,
    status: u64,
    gap: bool,
}

impl From<&CallsMaterialProgress> for MaterialCut {
    fn from(progress: &CallsMaterialProgress) -> Self {
        Self {
            processed: progress.processed_ticket,
            status: progress.versions.status,
            gap: progress.statistics_gap,
        }
    }
}

impl WriterCut {
    fn read(calls: &CallsStore, progress: MaterialCut, session_id: Option<&SessionId>) -> Self {
        Self {
            admitted: calls.admitted_ticket(),
            processed: progress.processed,
            status: progress.status,
            gap: progress.gap,
            pending: session_id
                .is_some_and(|id| calls.session_costs_pending(id, progress.processed)),
        }
    }
}

struct CostQueryCut {
    directory_clock: u64,
    session: Option<(String, bool)>,
    writer: WriterCut,
}

impl CostQueryCut {
    fn capture(
        events: &ProductEventBus,
        calls: &CallsStore,
        progress: MaterialCut,
        session_id: &SessionId,
    ) -> Self {
        let (directory_clock, session) = events.session_cost_directory(session_id);
        let writer = WriterCut::read(calls, progress, session.as_ref().map(|_| session_id));
        Self {
            directory_clock,
            session,
            writer,
        }
    }

    fn accept(
        self,
        after: Self,
        session_id: &SessionId,
        material: SessionCostRollupRead,
    ) -> Result<CostRead> {
        if self.session != after.session
            || self.writer.pending != after.writer.pending
            || self.writer.status != after.writer.status
        {
            return Err(StudioError::new(
                StudioErrorCode::StaleRevision,
                "The session or call writer changed during the costs read",
                true,
            )
            .into());
        }
        if let Some(rollup) = &material.rollup {
            ensure!(
                self.session.is_some() && rollup.session_id == session_id.as_str(),
                "session cost row identity does not match the directory"
            );
        }
        Ok(CostRead {
            version: CostVersion {
                ledger: material.scope_revision,
                session: after.session,
                writer_status: self.writer.status,
                pending: self.writer.pending,
            },
            directory_clock: after.directory_clock,
            ledger_clock: material.ledger_clock,
            // The writer cut before SQL is a completed lower bound for the material.
            writer: self.writer,
            cost: material
                .rollup
                .map(|rollup| session_cost_snapshot(session_id, rollup)),
        })
    }
}

fn cost_read_error(error: anyhow::Error) -> StudioError {
    tracing::warn!(%error, "unable to read committed session costs");
    StudioError::new(
        StudioErrorCode::Storage,
        "Unable to read session costs",
        true,
    )
}

#[derive(PartialEq, Eq)]
struct CostVersion {
    ledger: u64,
    session: Option<(String, bool)>,
    writer_status: u64,
    pending: bool,
}

struct CostRead {
    version: CostVersion,
    directory_clock: u64,
    ledger_clock: u64,
    writer: WriterCut,
    cost: Option<StudioSessionCostSnapshot>,
}

impl CostRead {
    fn compatibility_revision(&self) -> Result<u64> {
        // Keep the existing scalar monotonic even at removal. These global clocks do not
        // participate in delivering or rejecting scope updates.
        [
            self.directory_clock,
            self.writer.admitted,
            self.writer.processed,
            self.writer.status,
        ]
        .into_iter()
        .try_fold(self.ledger_clock, u64::checked_add)
        .filter(|revision| i64::try_from(*revision).is_ok())
        .ok_or_else(|| anyhow::anyhow!("session costs revision exhausted"))
    }

    fn into_state(
        self,
        session_id: &SessionId,
        owner_epoch: &str,
    ) -> Result<(StudioSessionCostsState, CostVersion)> {
        let revision = self.compatibility_revision()?;
        let (published_session, archived) = self
            .version
            .session
            .as_ref()
            .map_or((None, false), |(_, archived)| {
                (Some(session_id.to_string()), *archived)
            });
        let state = StudioSessionCostsState {
            root_thread_id: session_id.to_string(),
            revision,
            updated_at: unix_seconds(),
            statistics_pending: self.version.pending,
            statistics_gap: self.writer.gap,
            read_failed: false,
            cost: self.cost,
            source: Some(StudioSessionCostsSource {
                owner_epoch: owner_epoch.to_owned(),
                session_id: published_session,
                archived,
                ledger_revision: self.version.ledger,
                directory_revision: self.directory_clock,
                admitted_ticket: self.writer.admitted,
                processed_ticket: self.writer.processed,
                writer_status_revision: self.writer.status,
            }),
        };
        Ok((state, self.version))
    }
}

impl StatisticsService {
    #[cfg(test)]
    pub(in crate::studio::runtime) fn pause_after_session_cost_sql(
        &self,
    ) -> std::sync::Arc<tokio::sync::Barrier> {
        let barrier = std::sync::Arc::new(tokio::sync::Barrier::new(2));
        let previous = self
            .inner
            .after_cost_sql
            .lock()
            .unwrap()
            .replace(barrier.clone());
        assert!(previous.is_none());
        barrier
    }

    async fn read_session_costs(
        &self,
        events: &ProductEventBus,
        session_id: &SessionId,
        missing_is_error: bool,
    ) -> Result<CostRead> {
        self.ensure_open().map_err(StudioError::from)?;
        let calls = &self.inner.calls;
        let progress = calls.subscribe_materials();
        // End the watch borrow before taking either directory or CallsWriter locks.
        let before_progress = MaterialCut::from(&*progress.borrow());
        let before = CostQueryCut::capture(events, calls, before_progress, session_id);
        if missing_is_error && before.session.is_none() {
            return Err(StudioError::not_found("session costs").into());
        }
        let material = calls
            .read_session_cost_rollup(before.session.as_ref().map(|_| session_id))
            .await
            .map_err(cost_read_error)?;
        #[cfg(test)]
        {
            let pause = self.inner.after_cost_sql.lock().unwrap().take();
            if let Some(barrier) = pause {
                barrier.wait().await;
                barrier.wait().await;
            }
        }
        let after_progress = MaterialCut::from(&*progress.borrow());
        let after = CostQueryCut::capture(events, calls, after_progress, session_id);
        before.accept(after, session_id, material)
    }
}

impl StudioRuntime {
    pub(in crate::studio::runtime) async fn read_session_costs(
        &self,
        session_id: &SessionId,
    ) -> Result<StudioSessionCostsState> {
        self.statistics
            .read_session_costs(&self.agent_facility.product_events, session_id, true)
            .await?
            .into_state(session_id, &self.owner_epoch)
            .map(|(state, _)| state)
    }

    pub(in crate::studio::runtime) async fn read_full_state_costs(
        &self,
        session_ids: Vec<SessionId>,
    ) -> (
        Vec<StudioSessionCostsState>,
        Vec<StudioSessionCostReadFailure>,
    ) {
        let events = &self.agent_facility.product_events;
        let calls = &self.statistics.inner.calls;
        let progress = calls.subscribe_materials();
        let before_progress = MaterialCut::from(&*progress.borrow());
        let is_active = |session: &Option<(String, bool)>| {
            session.as_ref().is_some_and(|(_, archived)| !archived)
        };
        let cuts: Vec<_> = session_ids
            .into_iter()
            .filter_map(|id| {
                let cut = CostQueryCut::capture(events, calls, before_progress, &id);
                is_active(&cut.session).then_some((id, cut))
            })
            .collect();
        let keys: Vec<_> = cuts.iter().map(|(id, _)| id).collect();
        let rows = match self.statistics.ensure_open() {
            Ok(()) => calls
                .read_session_cost_rollups(&keys)
                .await
                .map_err(cost_read_error),
            Err(error) => Err(StudioError::from(error)),
        };
        let (mut costs, mut failures) = (Vec::new(), Vec::new());
        let mut rows = match rows {
            Ok(rows) => rows,
            Err(error) => {
                failures.extend(cuts.into_iter().filter_map(|(session_id, _)| {
                    is_active(&events.session_cost_directory(&session_id).1).then(|| {
                        StudioSessionCostReadFailure {
                            session_id,
                            error: error.clone(),
                        }
                    })
                }));
                return (costs, failures);
            }
        };
        let after_progress = MaterialCut::from(&*progress.borrow());
        for (id, before) in cuts {
            let Some(material) = rows.remove(id.as_str()) else {
                continue;
            };
            let after = CostQueryCut::capture(events, calls, after_progress, &id);
            if !is_active(&after.session) {
                continue;
            }
            let result = material
                .and_then(|material| before.accept(after, &id, material))
                .and_then(|read| read.into_state(&id, &self.owner_epoch));
            match result {
                Ok((state, _)) => costs.push(state),
                Err(error) => failures.push(StudioSessionCostReadFailure {
                    session_id: id,
                    error: error
                        .downcast::<StudioError>()
                        .unwrap_or_else(cost_read_error),
                }),
            }
        }
        (costs, failures)
    }

    pub(in crate::studio::runtime) fn observe_session_costs(
        &self,
        session_id: SessionId,
        cancellation: CancellationToken,
    ) -> SessionCostsObservation {
        let events = self.agent_facility.product_events.clone();
        let calls = self.statistics.inner.calls.clone();
        let signals = CostSignals {
            directory: events.subscribe_session_cost_directory(&session_id),
            writer_health: calls.subscribe_writer_health(),
            costs: calls.subscribe_session_costs(&session_id),
        };
        SessionCostsObservation {
            statistics: self.statistics.clone(),
            events,
            session_id,
            owner_epoch: self.owner_epoch.clone(),
            pull: ObservationGate::open(signals, None, cancellation),
        }
    }
}

pub(in crate::studio::runtime) struct SessionCostsObservation {
    statistics: StatisticsService,
    events: ProductEventBus,
    session_id: SessionId,
    owner_epoch: String,
    pull: ObservationGate<CostSignals, Option<CostVersion>>,
}

impl SessionCostsObservation {
    pub(in crate::studio::runtime) async fn next(&self) -> Result<Option<StudioSessionCostsState>> {
        match self.next_read().await {
            Err(error)
                if error
                    .downcast_ref::<StudioError>()
                    .is_some_and(|error| error.code == StudioErrorCode::StaleRevision) =>
            {
                // The gate kept its current registration and marked the read pending.
                // Bound the retry here so persistent contention still surfaces to transport.
                self.next_read().await
            }
            other => other,
        }
    }

    async fn next_read(&self) -> Result<Option<StudioSessionCostsState>> {
        self.pull
            .next_async(
                StudioError::new(
                    StudioErrorCode::Busy,
                    "A session costs read is already in progress",
                    true,
                )
                .into(),
                |last| {
                    self.statistics.read_session_costs(
                        &self.events,
                        &self.session_id,
                        last.is_none(),
                    )
                },
                |last, read| {
                    if last.as_ref() == Some(&read.version) {
                        return PullStep::WaitAgain;
                    }
                    let state = read.into_state(&self.session_id, &self.owner_epoch).map(
                        |(state, version)| {
                            *last = Some(version);
                            state
                        },
                    );
                    PullStep::Deliver(state)
                },
            )
            .await?
            .transpose()
    }
}

struct CostSignals {
    directory: ThreadMetadataSignal,
    writer_health: watch::Receiver<()>,
    costs: SessionCostSignal,
}

impl PullSignal for CostSignals {
    async fn changed(&mut self) -> Result<(), SignalClosed> {
        tokio::select! {
            directory = self.directory.changed() => directory.map_err(|_| SignalClosed),
            health = self.writer_health.changed() => health.map_err(|_| SignalClosed),
            costs = self.costs.changed() => costs.map_err(|_| SignalClosed),
        }
    }

    fn mark_current(&mut self) {
        self.directory.mark_current();
        self.writer_health.borrow_and_update();
        self.costs.mark_current();
    }
}

pub(super) fn session_cost_snapshot(
    session_id: &SessionId,
    rollup: SessionCostRollup,
) -> StudioSessionCostSnapshot {
    StudioSessionCostSnapshot {
        root_thread_id: session_id.to_string(),
        costs: rollup.costs,
        purpose_costs: rollup
            .purpose_costs
            .into_iter()
            .map(|entry| StudioPurposeCostSnapshot {
                purpose: entry.purpose,
                costs: entry.costs,
            })
            .collect(),
    }
}
