//! Original worker task, its fixed settlement barrier, and close joins.
use super::{
    NativeDelivery, ObservationSlot,
    worker::{Progress, WorkerState, await_history_durable, run},
};
use any_agent::thread::{AgentHost, ThreadLifecycle, ThreadSnapshot};
use anyhow::{Context, Result, bail};
use pl_studio_storage::{ClosePurpose, thread_writer::HistoryChannel};
use std::sync::Arc;
use tokio::{
    sync::{Notify, watch},
    task::JoinHandle,
};

pub struct NativeObservation {
    thread: AgentHost,
    state: Arc<WorkerState>,
    task: tokio::sync::Mutex<Option<JoinHandle<()>>>,
}

impl Drop for NativeObservation {
    fn drop(&mut self) {
        if let Some(task) = self.task.get_mut().take() {
            task.abort();
        }
    }
}

impl NativeObservation {
    pub async fn join(&self) -> Result<()> {
        self.join_for_purpose(ClosePurpose::Preserve).await
    }

    async fn join_for_purpose(&self, purpose: ClosePurpose) -> Result<()> {
        let mut slot = self.task.lock().await;
        if let Some(task) = slot.as_mut() {
            let joined = task.await;
            *slot = None;
            if let Err(error) = joined {
                let error = Arc::new(anyhow::Error::new(error));
                *self
                    .state
                    .join_failure
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(error.clone());
                self.state.progress.send_modify(|progress| {
                    progress.finished = true;
                    progress.error = Some(error.clone());
                });
                return Err(crate::error::shared_session_error(error)
                    .context("join Thread reliable delivery task"));
            }
            if purpose == ClosePurpose::Preserve && !self.state.progress.borrow().finished {
                let error = Arc::new(anyhow::anyhow!(
                    "Thread product observer ended without its final durable projection"
                ));
                self.state.progress.send_modify(|progress| {
                    progress.finished = true;
                    progress.error = Some(error.clone());
                });
            }
        }
        if let Some(error) = self
            .state
            .join_failure
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .as_ref()
        {
            return Err(crate::error::shared_session_error(error.clone())
                .context("join Thread reliable delivery task"));
        }
        if purpose == ClosePurpose::Delete {
            return Ok(());
        }
        if let Some(error) = self.state.progress.borrow().error.as_ref() {
            return Err(crate::error::shared_session_error(error.clone())
                .context("settle Thread reliable delivery"));
        }
        Ok(())
    }
}

impl NativeObservation {
    pub fn start(
        delivery: NativeDelivery,
        id: String,
        thread: AgentHost,
        observed: &ThreadSnapshot,
        channel: Arc<HistoryChannel>,
        slot: Arc<ObservationSlot>,
    ) -> Self {
        let recovered_through = observed.commit_sequence;
        // Bootstrap facts/extensions can already have commits. The monotonic execution/call
        // ledgers, not a zero commit fence, prove that no prior model Turn needs reconciliation.
        let observed_before_execution = observed.lifecycle == ThreadLifecycle::Open
            && observed.execution_sequence == 0
            && observed.execution.is_none()
            && observed.turns.is_empty()
            && observed.attempts.is_empty()
            && observed.attempt_ids.is_empty()
            && observed.live_calls.is_empty()
            && observed
                .context
                .records
                .iter()
                .all(|record| record.turn_id.is_none());
        let (progress, _) = watch::channel(Progress {
            applied: recovered_through,
            ..Progress::default()
        });
        let state = Arc::new(WorkerState {
            #[cfg(any(test, feature = "test-support"))]
            probe: Default::default(),
            deletion: Default::default(),
            join_failure: Default::default(),
            terminal_transfer: Default::default(),
            progress,
            retry: Notify::new(),
            display_request: watch::channel(0).0,
            display_failure: watch::channel(None).0,
            channel,
            reconciliation_through: Arc::new(std::sync::atomic::AtomicU64::new(recovered_through)),
            observed_before_execution,
            presentation: std::sync::Mutex::new(None),
        });
        let worker_thread = thread.clone();
        let worker_state = state.clone();
        let deletion = state.deletion.clone();
        let task = tokio::spawn(async move {
            tokio::select! {
                biased;
                () = deletion.cancelled() => {},
                () = run(
                delivery,
                id,
                worker_thread,
                worker_state,
                recovered_through,
                slot,
                ) => {},
            }
        });

        Self {
            thread,
            state,
            task: tokio::sync::Mutex::new(Some(task)),
        }
    }

    pub fn thread(&self) -> &AgentHost {
        &self.thread
    }

    pub fn request_deletion(&self) {
        self.state.deletion.cancel();
    }

    pub fn is_deleted(&self) -> bool {
        self.state.deletion.is_cancelled()
    }

    pub async fn deleted(&self) {
        self.state.deletion.cancelled().await;
    }

    /// Match the original Core, not merely the ThreadId reused across activations.
    pub fn observes(&self, thread: &AgentHost) -> bool {
        self.thread.same_instance(thread)
    }

    /// Physical task termination is deliberately independent of final writer receipts.
    pub async fn delivery_has_exited(&self) -> bool {
        self.task
            .lock()
            .await
            .as_ref()
            .is_none_or(JoinHandle::is_finished)
    }

    pub fn progress(&self) -> watch::Receiver<Progress> {
        self.state.progress.subscribe()
    }

    pub fn request_display(&self) -> DisplayRequest {
        let failure = self.state.display_failure.subscribe();
        let mut attempt = 0;
        self.state.display_request.send_modify(|requested| {
            *requested = requested.saturating_add(1);
            attempt = *requested;
        });
        DisplayRequest { attempt, failure }
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn probe(&self) -> &super::worker::WorkerProbe {
        &self.state.probe
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn history_channel(&self) -> &HistoryChannel {
        &self.state.channel
    }

    pub async fn synchronize(&self, id: &str) -> Result<()> {
        let target_snapshot = self.thread.snapshot();
        let target = target_snapshot.commit_sequence;
        // A fixed durability wait is not a new observation source. Only recovery from a
        // discontinuity revokes first-send authority; otherwise a caller merely observing a
        // healthy terminal could race and cancel its legitimate live feedback.
        if self.state.progress.borrow().error.is_some() {
            self.state
                .reconciliation_through
                .fetch_max(target, std::sync::atomic::Ordering::AcqRel);
        }
        // The explicit retry only wakes the worker: an unresolved error is reported as it
        // stands, and only the worker's own successful pass — which replaces the whole
        // progress value, error included — can settle the observation again.
        self.state.retry.notify_one();
        let durable_through = await_settled_target(id, self, &target_snapshot).await?;
        // A settled observation is also durable. Observation no longer flushes history per batch,
        // so this barrier is what keeps "the observer applied commit N" meaning "history holds
        // commit N" for explicit history queries and shutdown verification. The wait is for
        // the handoff ticket the
        // projection had reached when it applied `target` — every commit up to `target` it owns —
        // so it neither waits on the owner's command queue nor on a later, unprojected commit, and
        // it never asks for a watermark a channel created by a re-activation cannot move.
        await_history_durable(&self.state.channel, id, durable_through)
            .await
            .with_context(|| format!("Thread {id} product observation barrier"))?;

        Ok(())
    }

    pub async fn drain(&self, purpose: ClosePurpose) -> Result<()> {
        anyhow::ensure!(
            self.thread.snapshot().lifecycle == ThreadLifecycle::Closed,
            "cannot retire workers of an open Thread"
        );
        self.join_for_purpose(purpose).await?;
        if purpose == ClosePurpose::Delete {
            self.state.channel.stop_and_join_for_deletion().await
        } else {
            self.state.channel.stop_and_join().await
        }
    }

    pub fn close_presentation(&self) {
        let presentation = self
            .state
            .presentation
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take();
        if let Some(presentation) = presentation {
            presentation.close();
        }
    }

    pub async fn finish(&self) -> Result<()> {
        let mut progress = self.state.progress.subscribe();
        loop {
            let state = progress.borrow().clone();
            if let Some(error) = state.error {
                return Err(crate::error::shared_session_error(error.clone())
                    .context("settle Thread reliable delivery"));
            }
            if state.finished {
                break;
            }
            tokio::select! {
                changed = progress.changed() => {
                    changed.context("Thread product observer ended without final state")?;
                }
                joined = self.join() => joined?,
            }
        }
        self.join().await?;
        self.state.channel.stop_and_join().await?;

        Ok(())
    }
}

pub struct DisplayRequest {
    pub attempt: u64,
    pub failure: watch::Receiver<Option<(u64, Arc<anyhow::Error>)>>,
}

/// Waits for the fixed commit target, returning the handoff ticket for its durable barrier.
///
/// A call can wake a retry and still see the original error. Only the worker's next successful
/// pass clears that error by replacing the progress value.
async fn await_settled_target(
    id: &str,
    observation: &NativeObservation,
    target_snapshot: &ThreadSnapshot,
) -> Result<u64> {
    let target = target_snapshot.commit_sequence;
    let mut progress = observation.state.progress.subscribe();
    loop {
        let state = progress.borrow().clone();
        if let Some(error) = state.error {
            return Err(crate::error::shared_session_error(error)
                .context(format!("settle Thread {id} reliable delivery")));
        }
        if state.initialized
            && state.applied >= target
            && (target_snapshot.lifecycle != ThreadLifecycle::Closed || state.finished)
        {
            break Ok(state.handoff);
        }
        if state.finished {
            bail!("Thread {id} product observer ended before commit {target}");
        }
        tokio::select! {
            changed = progress.changed() => {
                changed.context("Thread product observer progress closed")?;
            }
            joined = observation.join() => joined?,
        }
    }
}
