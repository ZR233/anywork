//! Pulls one validated SessionCosts cut from the directory and calls owners.

use pl_observation::{ObservationGate, PullSignal, PullStep, SignalClosed};
use pl_protocol::SessionId;
use pl_studio_statistics::CostSummary;
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;

use super::super::StudioRuntime;
use super::{StatisticsService, studio_error_from_statistics};
use crate::studio::StudioDirectoryState;
use crate::{StudioError, StudioErrorCode, StudioPurposeCostSnapshot, StudioResult};
use pl_bus::{Signal, Subscription};
use pl_studio_statistics::ledger::calls::{SessionCostProgressView, SessionCostSignal};

#[derive(Debug, Clone, PartialEq)]
pub struct CommittedSessionCosts {
    pub costs: CostSummary,
    pub purpose_costs: Vec<StudioPurposeCostSnapshot>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SessionCostsSnapshot {
    pub session_id: SessionId,
    pub root_agent_id: String,
    pub root_thread_id: String,
    pub archived: bool,
    pub statistics_pending: bool,
    pub global_writer_statistics_gap: bool,
    pub ledger_revision: u64,
    pub cost: Option<CommittedSessionCosts>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum SessionCostsFrame {
    Snapshot {
        owner_epoch: String,
        revision: u64,
        value: Box<SessionCostsSnapshot>,
    },
    /// The directory proved a tombstone for this key. There is no deletion revision.
    Deleted {
        owner_epoch: String,
        session_id: SessionId,
    },
}

struct Signals {
    directory: Subscription<(), Signal>,
    costs: SessionCostSignal,
    health: watch::Receiver<()>,
}

impl PullSignal for Signals {
    async fn changed(&mut self) -> Result<(), SignalClosed> {
        tokio::select! {
            result = self.directory.changed() => result.map_err(|_| SignalClosed),
            result = self.costs.changed() => result.map_err(|_| SignalClosed),
            result = self.health.changed() => result.map_err(|_| SignalClosed),
        }
    }

    fn mark_current(&mut self) {
        self.directory.mark_current();
        self.costs.mark_current();
        self.health.borrow_and_update();
    }
}

struct ReadState {
    progress: Option<SessionCostProgressView>,
    last_revision: Option<u64>,
}

pub struct TypedSessionCostsObservation {
    events: StudioDirectoryState,
    statistics: StatisticsService,
    session_id: SessionId,
    owner_epoch: String,
    gate: ObservationGate<Signals, ReadState>,
}

impl StudioRuntime {
    /// Opens a typed, demand-scoped observation of one session's committed costs.
    ///
    /// Opening registers wakeups only. The first `next` checks the authoritative
    /// directory and distinguishes an unknown identity from a confirmed deletion.
    pub(super) fn open_session_costs_observation_impl(
        &self,
        session_id: SessionId,
        cancellation: CancellationToken,
    ) -> TypedSessionCostsObservation {
        let events = self.workspaces.directory_state.clone();
        let calls = self.statistics.calls();
        let directory = events.subscribe_session_cost_directory(&session_id);
        let costs = calls.subscribe_session_costs(&session_id);
        let health = calls.subscribe_writer_health();
        let progress = costs.progress_view();
        let signal = Signals {
            directory,
            costs,
            health,
        };
        let state = ReadState {
            progress: Some(progress),
            last_revision: None,
        };
        TypedSessionCostsObservation {
            events,
            statistics: self.statistics.clone(),
            session_id,
            owner_epoch: self.owner_epoch().to_owned(),
            gate: ObservationGate::open(signal, state, cancellation.child_token())
                .with_runtime_cancellation(self.lifecycle.observations.readers_cancellation()),
        }
    }
}

impl TypedSessionCostsObservation {
    pub async fn next(&self) -> StudioResult<Option<SessionCostsFrame>> {
        self.next_classified(|frame| matches!(frame, SessionCostsFrame::Deleted { .. }))
            .await
    }

    async fn next_classified(
        &self,
        terminal: impl FnMut(&SessionCostsFrame) -> bool + Send,
    ) -> StudioResult<Option<SessionCostsFrame>> {
        self.gate
            .next_async_with_terminal(
                StudioError::new(
                    StudioErrorCode::Busy,
                    "A session costs read is already in progress",
                    true,
                ),
                |state| {
                    let progress = state.progress.clone();
                    async move {
                        let progress = progress.ok_or_else(|| {
                            StudioError::new(
                                StudioErrorCode::Internal,
                                "Missing session costs progress registration",
                                false,
                            )
                        })?;
                        // A stale read is explicit. Gate keeps the read pending
                        // and the next call checks cancellation before retrying.
                        self.read_once(&progress).await
                    }
                },
                |state, frame| match frame {
                    SessionCostsFrame::Snapshot { revision, .. }
                        if state.last_revision == Some(revision) =>
                    {
                        Ok(PullStep::WaitAgain)
                    }
                    SessionCostsFrame::Snapshot { revision, .. } => {
                        if state
                            .last_revision
                            .is_some_and(|previous| revision < previous)
                        {
                            return Err(StudioError::new(
                                StudioErrorCode::Internal,
                                "Session costs revision regressed",
                                false,
                            ));
                        }
                        state.last_revision = Some(revision);
                        Ok(PullStep::Deliver(frame))
                    }
                    SessionCostsFrame::Deleted { .. } => Ok(PullStep::Deliver(frame)),
                },
                terminal,
            )
            .await
    }

    pub fn request_close(&self) {
        self.gate.request_close();
    }

    pub async fn close(&self) -> StudioResult<()> {
        // release first requests close, then joins the leased read, then
        // drops Signals before clearing this last source-owned progress view.
        self.gate
            .release(|state| {
                state.progress.take();
            })
            .await;
        Ok(())
    }

    fn deleted(&self) -> SessionCostsFrame {
        // The directory's keyed tombstone lookup validated this SessionId.
        SessionCostsFrame::Deleted {
            owner_epoch: self.owner_epoch.clone(),
            session_id: self.session_id.clone(),
        }
    }

    async fn read_once(
        &self,
        progress: &SessionCostProgressView,
    ) -> StudioResult<SessionCostsFrame> {
        self.statistics
            .ensure_open()
            .map_err(studio_error_from_statistics)?;
        let calls = self.statistics.calls();
        let directory_before = self
            .events
            .session_cost_directory_sample(&self.session_id)?;
        if directory_before.is_deleted() {
            return Ok(self.deleted());
        }
        let directory = directory_before
            .present()
            .ok_or_else(|| StudioError::not_found("session costs"))?;
        let root = directory.root.as_ref().ok_or_else(|| {
            StudioError::new(
                StudioErrorCode::Unavailable,
                "The session costs root is not available",
                true,
            )
        })?;
        if directory.session_id != self.session_id
            || root.session_id != directory.session_id.as_str()
            || root.agent_id != directory.root_agent_id
            || root.parent_agent_id.is_some()
            || root.thread_id.is_empty()
        {
            return Err(StudioError::new(
                StudioErrorCode::Internal,
                "Invalid session costs directory identity",
                false,
            ));
        }

        let writer_before = progress.progress_cut().map_err(progress_error)?;
        // Do not propagate SQL or the second progress error before sampling
        // the directory: a genuine tombstone that raced this read wins.
        let material = calls
            .read_session_cost_rollup(Some(&directory.session_id))
            .await;
        #[cfg(test)]
        self.statistics.wait_after_session_cost_sql().await;
        let writer_after = progress.progress_cut();
        let directory_after = self
            .events
            .session_cost_directory_sample(&self.session_id)?;
        if directory_after.is_deleted() {
            return Ok(self.deleted());
        }
        let writer_after = writer_after.map_err(progress_error)?;
        if directory_after != directory_before || writer_after != writer_before {
            return Err(StudioError::new(
                StudioErrorCode::StaleRevision,
                "The session or call writer changed during the costs read",
                true,
            ));
        }

        let material = material.map_err(|error| {
            tracing::warn!(%error, "unable to read committed session costs");
            StudioError::new(
                StudioErrorCode::Storage,
                "Unable to read session costs",
                true,
            )
        })?;
        let revision = [
            writer_before.generation,
            writer_before.health_generation,
            material.scope_revision,
        ]
        .into_iter()
        .try_fold(directory.generation.get(), u64::checked_add)
        .ok_or_else(|| {
            StudioError::new(
                StudioErrorCode::Internal,
                "Session costs observation revision exhausted",
                false,
            )
        })?;
        let cost = if let Some(rollup) = material.rollup {
            if rollup.session_id != directory.session_id.as_str() {
                return Err(StudioError::new(
                    StudioErrorCode::Internal,
                    "Session costs ledger identity does not match the directory",
                    false,
                ));
            }
            Some(CommittedSessionCosts {
                costs: rollup.costs,
                purpose_costs: rollup
                    .purpose_costs
                    .into_iter()
                    .map(|entry| StudioPurposeCostSnapshot {
                        purpose: entry.purpose,
                        costs: entry.costs,
                    })
                    .collect(),
            })
        } else {
            None
        };
        Ok(SessionCostsFrame::Snapshot {
            owner_epoch: self.owner_epoch.clone(),
            revision,
            value: Box::new(SessionCostsSnapshot {
                session_id: directory.session_id.clone(),
                root_agent_id: root.agent_id.clone(),
                root_thread_id: root.thread_id.clone(),
                archived: directory.archived,
                statistics_pending: writer_before.pending,
                global_writer_statistics_gap: writer_before.gap,
                ledger_revision: material.scope_revision,
                cost,
            }),
        })
    }
}

fn progress_error(error: anyhow::Error) -> StudioError {
    tracing::warn!(%error, "unable to validate session costs writer progress");
    StudioError::new(
        StudioErrorCode::Internal,
        "Unable to validate session costs writer progress",
        false,
    )
}

#[cfg(test)]
mod tests {
    use std::{
        future::Future,
        task::{Context, Waker},
        time::Duration,
    };

    use super::*;
    use crate::studio::runtime::thread_service::test_support::{configure, options};
    use any_agent::thread::ApiCallEventSink as _;
    use anyhow::Context as _;
    use pl_studio_statistics::ledger::calls::test_support::native_call_fixture;
    use pl_studio_statistics::ledger::calls::{CallAgentKey, CallIdentity};

    async fn next(source: &TypedSessionCostsObservation) -> anyhow::Result<SessionCostsFrame> {
        tokio::time::timeout(Duration::from_secs(5), source.next())
            .await??
            .context("observation frame")
    }

    #[tokio::test]
    async fn committed_session_cut_and_other_session_isolation() -> anyhow::Result<()> {
        let temp = tempfile::tempdir()?;
        let home = temp.path().join("home");
        let provider = configure(&home).await?;
        let runtime = StudioRuntime::initialize(options(&home)).await?;
        let workspace = temp.path().join("workspace");
        std::fs::create_dir(&workspace)?;
        let project = runtime.open_project(&workspace).await?;
        let a = runtime.create_thread(&project.id, "a").await?;
        let b = runtime.create_thread(&project.id, "b").await?;
        let events = &runtime.workspaces.directory_state;
        let a_member = events.directory_member(&a.id)?.context("session A")?;
        let b_member = events.directory_member(&b.id)?.context("session B")?;
        let a_id = SessionId::new(a_member.session.session_id.as_str())?;
        let b_id = SessionId::new(b_member.session.session_id.as_str())?;
        let read = runtime
            .statistics()
            .observe_session_costs(a_id.clone(), CancellationToken::new());
        let SessionCostsFrame::Snapshot {
            revision,
            value,
            owner_epoch,
        } = next(&read).await?
        else {
            anyhow::bail!("expected the present session");
        };
        assert_eq!(owner_epoch, runtime.owner_epoch());
        assert_eq!(value.root_thread_id, a_member.root_thread_id);
        assert_eq!(value.session_id, a_id);
        assert!(value.cost.is_none());

        let calls = runtime.statistics.calls();
        let submit = |id: &SessionId,
                      agent: &str,
                      thread: &str,
                      root: &str,
                      name: &str|
         -> anyhow::Result<()> {
            let identity = CallIdentity::new(
                CallAgentKey::new(id.as_str(), agent)?,
                "session-observation",
            )?;
            calls
                .native_call_sink_for_agent(root, thread, None, Some(identity))
                .try_admit_receipt(native_call_fixture(name, 10, 0.25)?)?;
            Ok(())
        };
        submit(
            &b_id,
            &b_member.agent.agent_id,
            &b.id,
            &b_member.root_thread_id,
            "cost-b",
        )?;
        let mut processed = calls.subscribe_processed_ticket();
        let target = calls.admitted_ticket();
        tokio::time::timeout(
            Duration::from_secs(5),
            processed.wait_for(|done| *done >= target),
        )
        .await??;
        {
            let mut unrelated = std::pin::pin!(read.next());
            assert!(
                unrelated
                    .as_mut()
                    .poll(&mut Context::from_waker(Waker::noop()))
                    .is_pending()
            );
        }

        submit(
            &a_id,
            &a_member.agent.agent_id,
            &a.id,
            &a_member.root_thread_id,
            "cost-a",
        )?;
        let target = calls.admitted_ticket();
        tokio::time::timeout(
            Duration::from_secs(5),
            processed.wait_for(|done| *done >= target),
        )
        .await??;
        let SessionCostsFrame::Snapshot {
            revision: newer,
            value,
            ..
        } = next(&read).await?
        else {
            anyhow::bail!("expected the committed costs");
        };
        let ledger = calls.read_session_cost_rollup(Some(&a_id)).await?;
        assert!(newer > revision);
        assert!(!value.statistics_pending);
        assert_eq!(value.ledger_revision, ledger.scope_revision);
        assert_eq!(
            value.cost.context("nonempty committed costs")?.costs,
            ledger.rollup.context("rollup")?.costs
        );
        read.close().await?;
        runtime.shutdown_runtime().await?;
        drop(provider);
        Ok(())
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn directory_aba_then_deletion_and_join_while_sql_is_in_flight() -> anyhow::Result<()> {
        let temp = tempfile::tempdir()?;
        let home = temp.path().join("home");
        let _provider = configure(&home).await?;
        let runtime = StudioRuntime::initialize(options(&home)).await?;
        let workspace = temp.path().join("workspace");
        std::fs::create_dir(&workspace)?;
        let project = runtime.open_project(&workspace).await?;
        let root = runtime.create_thread(&project.id, "root").await?;
        let events = &runtime.workspaces.directory_state;
        let member = events.directory_member(&root.id)?.context("root member")?;
        let key = SessionId::new(member.session.session_id.as_str())?;
        let baseline = runtime
            .statistics()
            .observe_session_costs(key.clone(), CancellationToken::new());
        let SessionCostsFrame::Snapshot {
            revision: baseline_revision,
            ..
        } = next(&baseline).await?
        else {
            anyhow::bail!("expected a baseline");
        };
        let read = runtime
            .statistics()
            .observe_session_costs(key.clone(), CancellationToken::new());
        let barrier = runtime.statistics.pause_after_session_cost_sql();
        let (first, update) = tokio::time::timeout(Duration::from_secs(5), async {
            tokio::join!(read.next(), async {
                barrier.wait().await;
                let before = events.session_cost_directory_sample(&key)?;
                let mut archived = member.session.clone();
                archived.archived = true;
                events
                    .commit_session_update(member.session.clone(), archived.clone())
                    .await?;
                events
                    .commit_session_update(archived, member.session.clone())
                    .await?;
                let after = events.session_cost_directory_sample(&key)?;
                barrier.wait().await;
                Ok::<_, anyhow::Error>((
                    before.present().unwrap().generation,
                    after.present().unwrap().generation,
                ))
            })
        })
        .await?;
        let (old_directory, new_directory) = update?;
        assert_eq!(first.unwrap_err().code, StudioErrorCode::StaleRevision);
        let first = next(&read).await?;
        assert!(new_directory > old_directory);
        assert!(
            matches!(first, SessionCostsFrame::Snapshot { revision, value, .. }
            if !value.archived && revision.checked_sub(baseline_revision) == Some(new_directory.get() - old_directory.get()))
        );
        baseline.close().await?;

        let calls = runtime.statistics.calls();
        let deleting = std::sync::Arc::new(
            runtime
                .statistics()
                .observe_session_costs(key.clone(), CancellationToken::new()),
        );
        let closing = runtime
            .statistics()
            .observe_session_costs(key.clone(), CancellationToken::new());
        let barrier = runtime.statistics.pause_after_session_cost_sql();
        let (closed, close_result) = tokio::time::timeout(Duration::from_secs(5), async {
            tokio::join!(closing.next(), async {
                barrier.wait().await;
                assert_eq!(
                    closing.next().await.unwrap_err().code,
                    StudioErrorCode::Busy
                );
                {
                    let mut close = std::pin::pin!(closing.close());
                    assert!(
                        close
                            .as_mut()
                            .poll(&mut Context::from_waker(Waker::noop()))
                            .is_pending()
                    );
                } // Cancel this join attempt, not the original close request.
                barrier.wait().await;
                closing.close().await
            })
        })
        .await?;
        close_result?;
        assert!(closed?.is_none());
        read.close().await?;
        assert!(calls.has_session_cost_subscribers(&key));
        let previous_generation = calls
            .subscribe_session_costs(&key)
            .progress_cut()?
            .generation;

        let barrier = runtime.statistics.pause_after_session_cost_sql();
        let (at_terminal, terminal_ready) = tokio::sync::oneshot::channel();
        let (resume, resume_terminal) = std::sync::mpsc::channel();
        let deleting_task = {
            let deleting = deleting.clone();
            tokio::spawn(async move {
                let mut at_terminal = Some(at_terminal);
                deleting
                    .next_classified(move |frame| {
                        if !matches!(frame, SessionCostsFrame::Deleted { .. }) {
                            return false;
                        }
                        at_terminal.take().unwrap().send(()).unwrap();
                        // This is the real adopted Deleted, immediately before
                        // the gate's terminal CAS, not a pause in the SQL read.
                        resume_terminal
                            .recv_timeout(Duration::from_secs(5))
                            .unwrap();
                        true
                    })
                    .await
            })
        };
        tokio::time::timeout(Duration::from_secs(5), async {
            barrier.wait().await;
            // Retire the actual Thread owner before committing the tombstone.
            // A raw directory delete leaves the live owner orphaned at shutdown.
            let mutation = runtime
                .delete_thread("remove-cost-observation-root".into(), root.id.clone())
                .await;
            barrier.wait().await;
            mutation?.context("root deletion")?;
            terminal_ready.await?;
            assert_eq!(
                deleting.next().await.unwrap_err().code,
                StudioErrorCode::Busy
            );
            resume.send(())?;
            Ok::<_, anyhow::Error>(())
        })
        .await??;
        let deleted = tokio::time::timeout(Duration::from_secs(5), deleting_task).await??;
        assert_eq!(
            deleted?,
            Some(SessionCostsFrame::Deleted {
                owner_epoch: runtime.owner_epoch().to_owned(),
                session_id: key.clone(),
            })
        );
        assert!(deleting.next().await?.is_none());
        deleting.close().await?;
        assert!(!calls.has_session_cost_subscribers(&key));
        assert!(!events.has_session_cost_directory_subscribers(&key));
        let reopened_generation = calls
            .subscribe_session_costs(&key)
            .progress_cut()?
            .generation;
        assert!(reopened_generation > previous_generation);

        let retained = runtime
            .statistics()
            .observe_session_costs(key.clone(), CancellationToken::new());
        let mut terminal = Box::pin(retained.next());
        assert!(matches!(
            terminal.as_mut().await?,
            Some(SessionCostsFrame::Deleted { .. })
        ));
        assert!(retained.next().await?.is_none());
        tokio::time::timeout(Duration::from_secs(5), retained.close()).await??;
        assert!(!calls.has_session_cost_subscribers(&key));
        drop(terminal);
        runtime.shutdown_runtime().await?;
        Ok(())
    }
}
