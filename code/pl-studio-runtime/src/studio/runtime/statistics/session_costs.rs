//! Session costs are read from the committed calls ledger on consumer demand.

use anyhow::{Result, ensure};
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;

use super::super::StudioRuntime;
use super::super::pull_observation::{PullObservation, PullSignal, PullStep};
use super::StatisticsService;
use crate::studio::product_event_bus::ThreadMetadataSignal;
use crate::studio::storage::calls::{
    CallsMaterialProgress, CallsStore, SessionCostRollup, SessionCostSignal,
};
use crate::studio::{ProductEventBus, unix_seconds};
use crate::{
    StudioError, StudioErrorCode, StudioPurposeCostSnapshot, StudioSessionCostSnapshot,
    StudioSessionCostsSource, StudioSessionCostsState,
};

struct WriterCut {
    admitted: u64,
    processed: u64,
    status: u64,
    gap: bool,
    pending: bool,
}

impl WriterCut {
    fn read(
        calls: &CallsStore,
        progress: &CallsMaterialProgress,
        session_id: Option<&str>,
    ) -> Self {
        Self {
            admitted: calls.admitted_ticket(),
            processed: progress.processed_ticket,
            status: progress.versions.status,
            gap: progress.statistics_gap,
            pending: session_id
                .is_some_and(|id| calls.session_costs_pending(id, progress.processed_ticket)),
        }
    }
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
        root: &str,
        owner_epoch: &str,
    ) -> Result<(StudioSessionCostsState, CostVersion)> {
        let revision = self.compatibility_revision()?;
        let (session_id, archived) = self
            .version
            .session
            .as_ref()
            .map_or((None, false), |(session, archived)| {
                (Some(session.clone()), *archived)
            });
        let state = StudioSessionCostsState {
            root_thread_id: root.to_owned(),
            revision,
            updated_at: unix_seconds(),
            statistics_pending: self.version.pending,
            statistics_gap: self.writer.gap,
            read_failed: false,
            cost: self.cost,
            source: Some(StudioSessionCostsSource {
                owner_epoch: owner_epoch.to_owned(),
                session_id,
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
    async fn read_session_costs(
        &self,
        events: &ProductEventBus,
        root: &str,
        missing_is_error: bool,
    ) -> Result<CostRead> {
        self.ensure_open().map_err(StudioError::from)?;
        let calls = &self.inner.calls;
        let progress = calls.subscribe_materials();
        let before = events.session_cost_directory(root);
        if missing_is_error && before.1.is_none() {
            return Err(StudioError::not_found("root session").into());
        }
        let session_id = before.1.as_ref().map(|(id, _)| id.as_str());
        let before_writer = WriterCut::read(calls, &progress.borrow(), session_id);
        let material = calls
            .read_session_cost_rollup(session_id)
            .await
            .map_err(|error| {
                tracing::warn!(%error, "unable to read committed session costs");
                StudioError::new(
                    StudioErrorCode::Storage,
                    "Unable to read session costs",
                    true,
                )
            })?;
        let writer = WriterCut::read(calls, &progress.borrow(), session_id);
        let after = events.session_cost_directory(root);
        if before.1 != after.1
            || before_writer.pending != writer.pending
            || before_writer.status != writer.status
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
                Some(rollup.root_thread_id.as_str()) == session_id,
                "session cost row identity does not match the directory"
            );
        }
        Ok(CostRead {
            version: CostVersion {
                ledger: material.scope_revision,
                session: after.1,
                writer_status: writer.status,
                pending: writer.pending,
            },
            directory_clock: after.0,
            ledger_clock: material.ledger_clock,
            writer,
            cost: material
                .rollup
                .map(|rollup| session_cost_snapshot(root, rollup)),
        })
    }
}

impl StudioRuntime {
    pub(in crate::studio::runtime) async fn read_session_costs(
        &self,
        root: &str,
    ) -> Result<StudioSessionCostsState> {
        self.statistics
            .read_session_costs(&self.agent_facility.product_events, root, true)
            .await?
            .into_state(root, &self.owner_epoch)
            .map(|(state, _)| state)
    }

    pub(in crate::studio::runtime) fn observe_session_costs(
        &self,
        root: String,
        cancellation: CancellationToken,
    ) -> SessionCostsObservation {
        let events = self.agent_facility.product_events.clone();
        let calls = self.statistics.inner.calls.clone();
        let signals = CostSignals {
            directory: events.subscribe_thread_metadata(&root),
            writer_health: calls.subscribe_writer_health(),
            costs: None,
            calls,
            events: events.clone(),
            root: root.clone(),
            seen: None,
        };
        SessionCostsObservation {
            statistics: self.statistics.clone(),
            events,
            root,
            owner_epoch: self.owner_epoch.clone(),
            pull: PullObservation::open(signals, None, cancellation),
        }
    }
}

pub(in crate::studio::runtime) struct SessionCostsObservation {
    statistics: StatisticsService,
    events: ProductEventBus,
    root: String,
    owner_epoch: String,
    pull: PullObservation<CostSignals, Option<CostVersion>>,
}

impl SessionCostsObservation {
    pub(in crate::studio::runtime) async fn next(&self) -> Result<Option<StudioSessionCostsState>> {
        self.pull
            .next_async(
                StudioError::new(
                    StudioErrorCode::Busy,
                    "A session costs read is already in progress",
                    true,
                ),
                |last| {
                    self.statistics
                        .read_session_costs(&self.events, &self.root, last.is_none())
                },
                |last, read| {
                    if last.as_ref() == Some(&read.version) {
                        return PullStep::WaitAgain;
                    }
                    let state =
                        read.into_state(&self.root, &self.owner_epoch)
                            .map(|(state, version)| {
                                *last = Some(version);
                                state
                            });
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
    costs: Option<(String, SessionCostSignal)>,
    calls: CallsStore,
    events: ProductEventBus,
    root: String,
    seen: Option<(String, bool)>,
}

impl PullSignal for CostSignals {
    async fn changed(&mut self) -> Result<(), watch::error::RecvError> {
        loop {
            tokio::select! {
                directory = self.directory.changed() => {
                    directory?;
                    if self.events.session_cost_directory(&self.root).1 != self.seen {
                        return Ok(());
                    }
                }
                health = self.writer_health.changed() => return health,
                costs = async {
                    match &mut self.costs {
                        Some((_, signal)) => signal.receiver().changed().await,
                        None => std::future::pending().await,
                    }
                } => return costs,
            }
        }
    }

    fn mark_current(&mut self) {
        self.directory.mark_current();
        self.writer_health.borrow_and_update();
        self.seen = self.events.session_cost_directory(&self.root).1;
        let session_id = self.seen.as_ref().map(|(id, _)| id);
        if self.costs.as_ref().map(|(id, _)| id) != session_id {
            self.costs = session_id.map(|id| (id.clone(), self.calls.subscribe_session_costs(id)));
        }
        if let Some((_, signal)) = &mut self.costs {
            signal.receiver().borrow_and_update();
        }
    }
}

pub(super) fn session_cost_snapshot(
    root: &str,
    rollup: SessionCostRollup,
) -> StudioSessionCostSnapshot {
    StudioSessionCostSnapshot {
        root_thread_id: root.to_owned(),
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
