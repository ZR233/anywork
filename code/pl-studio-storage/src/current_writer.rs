//! One registered current writer per Thread. History is neither a queue nor a durability gate here.

use std::{
    fmt,
    sync::{Arc, Mutex},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use any_agent::thread::{
    AgentHost, ThreadError, ThreadLifecycle,
    cold::ColdStoreError,
    current::{ExecutionPersistence, ProcessObservationSave, RuntimeEpoch, ThreadCurrent},
};
use anyhow::{Context, Result, anyhow, ensure};
use futures::future::BoxFuture;
use tokio::{
    sync::{Notify, mpsc, oneshot, watch},
    task::JoinHandle,
    time::Instant,
};
use tokio_util::sync::CancellationToken;

use super::current_file::{CurrentFile, VerifiedResources};
use crate::ClosePurpose;
use pl_studio_protocol::CurrentPersistenceSnapshot;

const RETRY_DELAY: Duration = Duration::from_secs(5);

/// Thin adapters to the existing Core owner. Capture must not hold a business lock across await.
/// Finish stops admission, cancels and joins producers, and returns their complete final handoff;
/// it must not ask an already destroyed producer to capture again or await another network frame.
#[derive(Clone)]
pub struct CurrentSource {
    capture: Arc<
        dyn Fn(RuntimeEpoch, CancellationToken) -> BoxFuture<'static, Result<ThreadCurrent>>
            + Send
            + Sync,
    >,
    finish: Arc<dyn Fn(RuntimeEpoch) -> BoxFuture<'static, Result<ThreadCurrent>> + Send + Sync>,
    /// Only the concrete Core binding has observations. The writer owns and joins its subscription.
    pub observations: Option<AgentHost>,
}

impl CurrentSource {
    pub fn new(
        capture: impl Fn(RuntimeEpoch, CancellationToken) -> BoxFuture<'static, Result<ThreadCurrent>>
        + Send
        + Sync
        + 'static,
        finish: impl Fn(RuntimeEpoch) -> BoxFuture<'static, Result<ThreadCurrent>>
        + Send
        + Sync
        + 'static,
    ) -> Self {
        Self {
            capture: Arc::new(capture),
            finish: Arc::new(finish),
            observations: None,
        }
    }

    /// Binds a `start_current`/`restore_current` owner without attaching a checkpoint store.
    /// Closing reads the owner's final producer handoff only after its real resource close.
    pub fn from_thread(handle: AgentHost) -> Self {
        let capture = handle.clone();
        let finish = handle.clone();
        let mut source = Self::new(
            move |epoch, cancellation| {
                let handle = capture.clone();
                Box::pin(async move {
                    validate_owner(&handle, epoch)?;
                    handle
                        .execution_checkpoint(cancellation)
                        .context("capture Core current")
                })
            },
            move |epoch| {
                let handle = finish.clone();
                Box::pin(async move {
                    validate_owner(&handle, epoch)?;
                    match handle.close().await {
                        Ok(()) => {}
                        Err(any_agent::thread::ThreadError::Closed)
                            if handle.snapshot().lifecycle
                                == any_agent::thread::ThreadLifecycle::Closed => {}
                        Err(error) => return Err(error).context("close Core current owner"),
                    }
                    let cancellation = CancellationToken::new();
                    let _cancel = cancellation.clone().drop_guard();
                    // The Session may already have joined this physical owner. In either case,
                    // only Core's actual final_current proves a successful handoff; a closed
                    // mailbox or lifecycle snapshot alone cannot stand in for it.
                    handle
                        .execution_checkpoint(cancellation)
                        .context("read final Core current handoff")
                })
            },
        );
        source.observations = Some(handle);
        source
    }
}

fn validate_owner(handle: &AgentHost, epoch: RuntimeEpoch) -> Result<()> {
    ensure!(
        handle.runtime_epoch() == epoch,
        "Core current source belongs to another runtime epoch"
    );
    // Schema 25 deliberately allows the independent current owner to observe a Core owner that
    // also has the append-only history sink attached. The two writers never share a transaction.
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CurrentSaveReceipt {
    pub runtime_epoch: RuntimeEpoch,
    pub snapshot_revision: u64,
}

/// A minimum Current revision observed by one writer in one runtime epoch.
#[derive(Debug, Clone)]
pub struct CurrentWriteTarget {
    owner: std::sync::Weak<Shared>,
    epoch: RuntimeEpoch,
    revision: Option<u64>,
}

impl CurrentWriteTarget {
    pub fn runtime_epoch(&self) -> RuntimeEpoch {
        self.epoch
    }

    pub fn revision(&self) -> u64 {
        self.revision.unwrap_or(0)
    }
}

#[derive(Debug, thiserror::Error)]
pub enum CurrentWriteTargetError {
    #[error("current target belongs to another writer")]
    WrongOwner,
    #[error("current runtime epoch is stale or not admitted")]
    StaleEpoch,
}

/// Cloneable only to publish the same underlying failure to all close waiters and observers.
#[derive(Debug, Clone)]
pub struct CurrentFailure(Arc<anyhow::Error>);

impl fmt::Display for CurrentFailure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:#}", self.0)
    }
}
impl std::error::Error for CurrentFailure {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(self.0.as_ref().as_ref())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CurrentLifecycle {
    Unbound,
    Open,
    Closing,
    Closed,
}

#[derive(Debug, Clone)]
pub struct CurrentSaveState {
    /// Changes only when the observable persistence material changes.
    pub queue_revision: u64,
    pub queue_updated_at: i64,
    pub failure_revision: u64,
    pub first_failed_at: Option<i64>,
    pub runtime_epoch: Option<RuntimeEpoch>,
    pub lifecycle: CurrentLifecycle,
    pub dirty: bool,
    pub in_flight: bool,
    /// Latest coalesced dirty notification, never a history watermark.
    pub observed_revision: Option<u64>,
    /// A retained subscription task, including a completed one until its real join.
    pub observer_registered: bool,
    pub error: Option<CurrentFailure>,
    commit_unconfirmed: bool,
    pub receipt: Option<CurrentSaveReceipt>,
    pub last_successful_save_at: Option<i64>,
    pub last_successful_capture_at: Option<i64>,
}

pub type CurrentHealth = (u64, Option<i64>, Option<CurrentFailure>);

impl CurrentSaveState {
    #[cfg(feature = "test-support")]
    pub fn is_commit_unconfirmed_for_test(&self) -> bool {
        self.commit_unconfirmed
    }

    pub fn health(&self) -> CurrentHealth {
        (
            self.failure_revision,
            self.first_failed_at,
            self.error.clone(),
        )
    }

    fn has_same_queue_material(&self, other: &Self) -> bool {
        self.runtime_epoch == other.runtime_epoch
            && self.dirty == other.dirty
            && self.in_flight == other.in_flight
            && self.receipt == other.receipt
            && self.last_successful_save_at == other.last_successful_save_at
            && self.last_successful_capture_at == other.last_successful_capture_at
    }

    fn has_same_failure(&self, other: &Self) -> bool {
        match (&self.error, &other.error) {
            (None, None) => true,
            (Some(left), Some(right)) => {
                Arc::ptr_eq(&left.0, &right.0) || left.to_string() == right.to_string()
            }
            _ => false,
        }
    }

    pub fn persistence_snapshot(&self, observed_at_millis: i64) -> CurrentPersistenceSnapshot {
        CurrentPersistenceSnapshot {
            runtime_epoch: self.runtime_epoch.map(|epoch| epoch.to_string()),
            dirty: self.dirty,
            in_flight: self.in_flight,
            saved_runtime_epoch: self
                .receipt
                .as_ref()
                .map(|receipt| receipt.runtime_epoch.to_string()),
            saved_revision: self
                .receipt
                .as_ref()
                .map(|receipt| receipt.snapshot_revision),
            last_successful_save_at: self.last_successful_save_at,
            last_successful_capture_at: self.last_successful_capture_at,
            snapshot_age_millis: self.last_successful_capture_at.map(|captured| {
                u64::try_from(observed_at_millis.saturating_sub(captured)).unwrap_or(0)
            }),
            last_error: self.error.as_ref().map(ToString::to_string),
        }
    }
}

struct State {
    view: CurrentSaveState,
    capture: Option<CancellationToken>,
    observer: Option<CancellationToken>,
    retry_at: Option<Instant>,
    close_result: Option<std::result::Result<(), CurrentFailure>>,
    close_purpose: Option<ClosePurpose>,
    final_current: Option<Arc<ThreadCurrent>>,
    /// The receipt of the final handoff save itself, retained only when that save succeeded.
    /// The business event receipts in `view` never stand in for it.
    final_receipt: Option<CurrentSaveReceipt>,
    joined: bool,
}

struct Shared {
    state: Mutex<State>,
    changed: watch::Sender<CurrentSaveState>,
    close: Notify,
    on_change: Box<dyn Fn() + Send + Sync>,
    on_saved: Box<dyn Fn(&str) + Send + Sync>,
}

impl Shared {
    fn update<T>(&self, update: impl FnOnce(&mut State) -> T) -> T {
        self.update_notifying(|state| (update(state), true))
    }

    fn update_notifying<T>(&self, update: impl FnOnce(&mut State) -> (T, bool)) -> T {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let (result, notify) = update(&mut state);
        let previous = self.changed.borrow();
        let failure_changed = !state.view.has_same_failure(&previous);
        let queue_changed = failure_changed || !state.view.has_same_queue_material(&previous);
        drop(previous);
        if queue_changed {
            state.view.queue_revision = state.view.queue_revision.saturating_add(1);
            state.view.queue_updated_at = utc_millis();
        }
        if failure_changed {
            state.view.failure_revision = state.view.failure_revision.saturating_add(1);
            state.view.first_failed_at = state.view.error.as_ref().map(|_| {
                state
                    .view
                    .first_failed_at
                    .unwrap_or(state.view.queue_updated_at / 1000)
            });
        }
        // Publish under the same narrow lock so concurrent dirty/close updates cannot reorder views.
        self.changed.send_replace(state.view.clone());
        drop(state);
        // The coordinator reads this writer while holding its own registry lock. Never call it
        // under the writer lock, and coalesce token-only changes while dirty is already true.
        if notify || queue_changed {
            (self.on_change)();
        }
        result
    }
    fn read<T>(&self, read: impl FnOnce(&State) -> T) -> T {
        read(
            &self
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
        )
    }

    fn mark_dirty(&self, epoch: RuntimeEpoch, observed_revision: Option<u64>) {
        self.update_notifying(|state| {
            let mut notify = false;
            if state.view.lifecycle == CurrentLifecycle::Open
                && state.view.runtime_epoch == Some(epoch)
            {
                notify = !state.view.dirty;
                state.view.dirty = true;
                state.view.observed_revision = state.view.observed_revision.max(observed_revision);
            }
            ((), notify)
        });
    }
}

enum Command {
    Activate {
        previous: Option<RuntimeEpoch>,
        epoch: RuntimeEpoch,
        source: Box<CurrentSource>,
        reply: oneshot::Sender<Result<()>>,
    },
    Flush {
        epoch: RuntimeEpoch,
        minimum_revision: Option<u64>,
        reuse_receipt: bool,
        reply: oneshot::Sender<Result<CurrentSaveReceipt>>,
    },
    ProcessObservation {
        save: ProcessObservationSave,
        reply: oneshot::Sender<ProcessSaveResult>,
    },
}

type ProcessSaveResult = Result<(), Arc<ColdStoreError>>;

fn execution_save_error(error: anyhow::Error) -> Arc<ColdStoreError> {
    Arc::new(ColdStoreError {
        source: error.into(),
    })
}

/// The coordinator's existing Thread slot retains this owner until close has actually joined it.
pub struct CurrentWriter {
    file: CurrentFile,
    shared: Arc<Shared>,
    commands: mpsc::Sender<Command>,
    task: tokio::sync::Mutex<Option<JoinHandle<()>>>,
}

impl fmt::Debug for CurrentWriter {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CurrentWriter")
            .field("file", &self.file)
            .field("state", &self.snapshot())
            .finish_non_exhaustive()
    }
}

impl CurrentWriter {
    #[cfg(test)]
    pub(super) fn new(
        file: CurrentFile,
        on_change: impl Fn() + Send + Sync + 'static,
    ) -> Arc<Self> {
        Self::with_saved_hook(file, on_change, |_| {})
    }

    pub fn with_saved_hook(
        file: CurrentFile,
        on_change: impl Fn() + Send + Sync + 'static,
        on_saved: impl Fn(&str) + Send + Sync + 'static,
    ) -> Arc<Self> {
        let view = CurrentSaveState {
            queue_revision: 0,
            queue_updated_at: 0,
            failure_revision: 0,
            first_failed_at: None,
            runtime_epoch: None,
            lifecycle: CurrentLifecycle::Unbound,
            dirty: false,
            in_flight: false,
            observed_revision: None,
            observer_registered: false,
            error: None,
            commit_unconfirmed: false,
            receipt: None,
            last_successful_save_at: None,
            last_successful_capture_at: None,
        };
        let (changed, _) = watch::channel(view.clone());
        let shared = Arc::new(Shared {
            state: Mutex::new(State {
                view,
                capture: None,
                observer: None,
                retry_at: None,
                close_result: None,
                close_purpose: None,
                final_current: None,
                final_receipt: None,
                joined: false,
            }),
            changed,
            close: Notify::new(),
            on_change: Box::new(on_change),
            on_saved: Box::new(on_saved),
        });
        // This queue holds control requests, never tokens or snapshots. Dirty is a single bit.
        let (commands, receiver) = mpsc::channel(16);
        let task = tokio::spawn(run(
            file.clone(),
            shared.clone(),
            receiver,
            commands.downgrade(),
        ));
        Arc::new(Self {
            file,
            shared,
            commands,
            task: tokio::sync::Mutex::new(Some(task)),
        })
    }

    pub fn directory(&self) -> &std::path::Path {
        self.file.directory()
    }
    pub fn is_joined(&self) -> bool {
        self.shared.read(|s| s.joined)
    }

    /// The worker really joined after closing an empty registration, not after a task
    /// failure or a failed save from an admitted source.
    pub fn joined_without_source(&self) -> bool {
        self.shared.read(|state| {
            state.joined
                && state.view.runtime_epoch.is_none()
                && matches!(
                    &state.close_result,
                    Some(Err(failure)) if failure.0.is::<NoCurrentSource>()
                )
        })
    }

    /// The receipt this writer retained from its own final handoff save for `epoch`. It exists
    /// only after that save succeeded, its worker joined and the close was not a deletion. `close`
    /// returning only says the worker stopped: an owner that never admitted a source, or whose
    /// final save failed, has no such receipt, a normal save never produces one, and another
    /// epoch's receipt never acknowledges this one.
    pub fn closed_receipt(&self, epoch: RuntimeEpoch) -> Option<CurrentSaveReceipt> {
        self.shared.read(|state| {
            if !state.joined || state.close_purpose == Some(ClosePurpose::Delete) {
                return None;
            }
            state
                .final_receipt
                .as_ref()
                .filter(|receipt| receipt.runtime_epoch == epoch)
                .cloned()
        })
    }
    pub fn health(&self) -> CurrentHealth {
        self.shared.changed.borrow().health()
    }

    #[cfg(feature = "test-support")]
    pub fn subscribe_for_test(&self) -> watch::Receiver<CurrentSaveState> {
        self.shared.changed.subscribe()
    }

    #[cfg(feature = "test-support")]
    pub fn observer_cancel_for_test(&self) -> Option<CancellationToken> {
        self.shared.read(|state| state.observer.clone())
    }

    pub fn snapshot(&self) -> CurrentSaveState {
        self.shared.read(|s| s.view.clone())
    }

    /// Keep the writer's verdict pending while allowing an individual waiter to retry.
    /// The operation may drop its receipt waiter. The serialized writer still owns the save.
    pub async fn wait_with_confirmed_current<T>(
        &self,
        epoch: RuntimeEpoch,
        operation: impl Future<Output = T>,
    ) -> Result<T, CurrentFailure> {
        let mut changed = self.shared.changed.subscribe();
        tokio::select! {
            biased;
            failure = changed.wait_for(|state| {
                state.runtime_epoch == Some(epoch) && state.commit_unconfirmed
            }) => Err(failure.expect("Current writer owns the watch sender")
                .error.clone().expect("unconfirmed Current has a failure")),
            result = operation => Ok(result),
        }
    }

    /// Compare-and-replace admission prevents a delayed old owner's offer from reviving its epoch.
    /// The writer processes this only after the previous capture/encode/file operation has ended.
    pub async fn activate(
        &self,
        previous: Option<RuntimeEpoch>,
        epoch: RuntimeEpoch,
        source: CurrentSource,
    ) -> Result<()> {
        let (reply, result) = oneshot::channel();
        self.commands
            .send(Command::Activate {
                previous,
                epoch,
                source: Box::new(source),
                reply,
            })
            .await
            .context("current writer stopped")?;
        result
            .await
            .context("current writer stopped before epoch admission")?
    }

    /// Freeze the revision under the existing epoch/dirty-state lock. A caller-provided
    /// minimum can name an already-settled Core revision whose notification is still in flight.
    pub fn freeze_write_target(
        &self,
        epoch: RuntimeEpoch,
        minimum_revision: Option<u64>,
    ) -> std::result::Result<CurrentWriteTarget, CurrentWriteTargetError> {
        self.shared.read(|state| {
            if state.view.runtime_epoch != Some(epoch) {
                return Err(CurrentWriteTargetError::StaleEpoch);
            }
            Ok(self.target_from_state(state, epoch, minimum_revision))
        })
    }

    pub(crate) fn freeze_admitted_prefix(&self) -> Option<CurrentWriteTarget> {
        self.shared.read(|state| {
            state
                .view
                .runtime_epoch
                .map(|epoch| self.target_from_state(state, epoch, None))
        })
    }

    fn target_from_state(
        &self,
        state: &State,
        epoch: RuntimeEpoch,
        minimum_revision: Option<u64>,
    ) -> CurrentWriteTarget {
        CurrentWriteTarget {
            owner: Arc::downgrade(&self.shared),
            epoch,
            revision: state.view.observed_revision.max(minimum_revision),
        }
    }

    /// A successful atomic Current save at or beyond this target. This is not a
    /// final handoff or join receipt; use the existing close/closed_receipt for those.
    pub async fn flush_write_target(
        &self,
        target: &CurrentWriteTarget,
    ) -> Result<CurrentSaveReceipt> {
        ensure!(
            target.owner.ptr_eq(&Arc::downgrade(&self.shared)),
            CurrentWriteTargetError::WrongOwner
        );
        let receipt = self.shared.read(|state| {
            ensure!(
                state.view.runtime_epoch == Some(target.epoch),
                CurrentWriteTargetError::StaleEpoch
            );
            Ok(current_covering_receipt(
                state,
                target.epoch,
                target.revision,
            ))
        })?;
        if let Some(receipt) = receipt {
            return Ok(receipt);
        }
        let error = match self
            .request_flush(target.epoch, target.revision, true)
            .await
        {
            Ok(receipt) => return Ok(receipt),
            Err(error) => error,
        };
        // Preserve can cancel a capture or drop a queued flush. Its final handoff
        // can still satisfy this exact prefix, even if the waiter lost its reply.
        if !self.shared.read(|state| {
            state.close_purpose == Some(ClosePurpose::Preserve)
                && state.view.runtime_epoch == Some(target.epoch)
        }) {
            return Err(error);
        }
        let mut changed = self.shared.changed.subscribe();
        let failure = changed
            .wait_for(|state| {
                state.lifecycle == CurrentLifecycle::Closed || state.commit_unconfirmed
            })
            .await
            .expect("Current writer owns the watch sender")
            .error
            .clone();
        if let Some(failure) = failure {
            return Err(failure.into());
        }
        self.shared
            .read(|state| current_covering_receipt(state, target.epoch, target.revision))
            .ok_or(error)
    }

    pub async fn flush(&self, epoch: RuntimeEpoch) -> Result<CurrentSaveReceipt> {
        self.flush_at_revision(epoch, None).await
    }

    pub async fn flush_at_revision(
        &self,
        epoch: RuntimeEpoch,
        minimum_revision: Option<u64>,
    ) -> Result<CurrentSaveReceipt> {
        self.request_flush(epoch, minimum_revision, false).await
    }

    async fn request_flush(
        &self,
        epoch: RuntimeEpoch,
        minimum_revision: Option<u64>,
        reuse_receipt: bool,
    ) -> Result<CurrentSaveReceipt> {
        self.wait_with_confirmed_current(epoch, async {
            let (reply, result) = oneshot::channel();
            self.commands
                .send(Command::Flush {
                    epoch,
                    minimum_revision,
                    reuse_receipt,
                    reply,
                })
                .await
                .context("current writer stopped")?;
            result
                .await
                .context("current writer stopped before flush receipt")?
        })
        .await?
    }

    /// Closing is writer-owned, including when a caller drops its waiting future. The join handle
    /// remains in its owner slot across await; a cancelled waiter cannot detach the writer.
    pub async fn close(&self, epoch: RuntimeEpoch, purpose: ClosePurpose) -> Result<()> {
        self.shared.update(|state| -> Result<()> {
            ensure!(
                state.view.runtime_epoch.is_none()
                    || state.view.runtime_epoch.as_ref() == Some(&epoch),
                "stale current runtime epoch"
            );
            if state.close_purpose.is_none() || purpose == ClosePurpose::Delete {
                state.close_purpose = Some(purpose);
            }
            if matches!(
                state.view.lifecycle,
                CurrentLifecycle::Unbound | CurrentLifecycle::Open
            ) {
                state.view.lifecycle = CurrentLifecycle::Closing;
                if let Some(capture) = &state.capture {
                    capture.cancel();
                }
                if let Some(observer) = &state.observer {
                    observer.cancel();
                }
            }
            Ok(())
        })?;
        self.shared.close.notify_one();
        self.wait_with_confirmed_current(epoch, self.join_after_close())
            .await?
    }

    async fn join_after_close(&self) -> Result<()> {
        let mut task = self.task.lock().await;
        if task.is_none() {
            let retry = self.shared.update(|state| {
                if state.close_purpose == Some(ClosePurpose::Delete) {
                    state.final_current = None;
                    return None;
                }
                let current = state.final_current.clone()?;
                if !matches!(state.close_result, Some(Err(_))) {
                    return None;
                }
                state.view.lifecycle = CurrentLifecycle::Closing;
                state.joined = false;
                Some(current)
            });
            if let Some(current) = retry {
                let file = self.file.clone();
                let shared = self.shared.clone();
                // The original producer is already joined. Retry only its retained final data,
                // under this writer's lease and owned join slot, even if this waiter is dropped.
                *task = Some(tokio::spawn(async move {
                    let result =
                        save_final(&file, &shared, current, &mut VerifiedResources::new()).await;
                    shared.update(|state| state.final_receipt = result.as_ref().ok().cloned());
                    record_close(&shared, result.map(|_| ()));
                }));
            }
        }
        if let Some(handle) = task.as_mut() {
            let outcome = handle.await;
            *task = None;
            self.shared.update(|state| {
                state.joined = true;
                if let Err(error) = outcome {
                    let failure =
                        CurrentFailure(Arc::new(anyhow!(error).context("join current writer")));
                    state.view.lifecycle = CurrentLifecycle::Closed;
                    state.view.in_flight = false;
                    state.view.error = Some(failure.clone());
                    state.view.commit_unconfirmed = false;
                    state.close_result = Some(Err(failure));
                    state.final_current = None;
                }
            });
        }
        self.shared
            .read(|s| s.close_result.clone())
            .context("current writer ended without a close result")?
            .map_err(Into::into)
    }
}

struct Active {
    epoch: RuntimeEpoch,
    source: CurrentSource,
    observer: Option<CurrentObserver>,
    verified_resources: VerifiedResources,
}

struct CurrentObserver {
    cancellation: CancellationToken,
    task: JoinHandle<()>,
}

impl CurrentObserver {
    fn start(
        mut subscription: watch::Receiver<u64>,
        mut revision: u64,
        epoch: RuntimeEpoch,
        shared: Arc<Shared>,
        cancellation: CancellationToken,
    ) -> Self {
        let stopped = cancellation.clone();
        let task = tokio::spawn(async move {
            loop {
                tokio::select! {
                    biased;
                    () = stopped.cancelled() => break,
                    changed = subscription.changed() => {
                        if changed.is_err() { break; }
                        let next = *subscription.borrow_and_update();
                        if next != revision {
                            revision = next;
                            shared.mark_dirty(epoch, Some(revision));
                        }
                    }
                }
            }
        });
        Self { cancellation, task }
    }
}

impl Active {
    async fn stop_observer(&mut self, shared: &Shared) -> Result<()> {
        let Some(observer) = self.observer.as_mut() else {
            return Ok(());
        };
        observer.cancellation.cancel();
        let result = (&mut observer.task).await;
        self.observer = None;
        shared.update(|state| {
            state.observer = None;
            state.view.observer_registered = false;
        });
        result.context("join Core current observer")
    }
}

fn validate_admission(
    state: &State,
    previous: Option<RuntimeEpoch>,
    epoch: RuntimeEpoch,
) -> Result<()> {
    ensure!(
        matches!(
            state.view.lifecycle,
            CurrentLifecycle::Unbound | CurrentLifecycle::Open
        ),
        "current writer is closing"
    );
    ensure!(
        state.view.runtime_epoch == previous,
        "current epoch offer superseded"
    );
    ensure!(
        previous != Some(epoch),
        "new current owner must use a new runtime epoch"
    );
    Ok(())
}

async fn activate_source(
    shared: &Arc<Shared>,
    active: &mut Option<Active>,
    previous: Option<RuntimeEpoch>,
    epoch: RuntimeEpoch,
    source: CurrentSource,
    commands: &mpsc::WeakSender<Command>,
) -> Result<()> {
    shared.read(|state| validate_admission(state, previous, epoch))?;
    if let Some(handle) = &source.observations {
        validate_owner(handle, epoch)?;
        let commands = commands.clone();
        let dispatch = commands.clone();
        let registered = handle
            .attach_execution_persistence(ExecutionPersistence::new(
                move |revision| {
                    let commands = dispatch.clone();
                    async move {
                        let (reply, result) = oneshot::channel();
                        commands
                            .upgrade()
                            .context("current writer stopped")
                            .map_err(execution_save_error)?
                            .send(Command::Flush {
                                epoch,
                                minimum_revision: Some(revision),
                                reuse_receipt: true,
                                reply,
                            })
                            .await
                            .map_err(|_| execution_save_error(anyhow!("current writer stopped")))?;
                        result
                            .await
                            .context("writer stopped before tool dispatch")
                            .map_err(execution_save_error)?
                            .map(|_| ())
                            .map_err(execution_save_error)
                    }
                },
                move |save| {
                    let commands = commands.clone();
                    async move {
                        let sender = commands
                            .upgrade()
                            .context("current writer stopped")
                            .map_err(execution_save_error)?;
                        let (reply, result) = oneshot::channel();
                        sender
                            .send(Command::ProcessObservation { save, reply })
                            .await
                            .map_err(|_| execution_save_error(anyhow!("current writer stopped")))?;
                        drop(sender);
                        result
                            .await
                            .context("current writer stopped before saving process observation")
                            .map_err(execution_save_error)?
                    }
                },
            ))
            .await;
        match registered {
            Ok(()) => {}
            // Initialization recovery can bind a closed producer for its final handoff.
            Err(ThreadError::Closed) if handle.snapshot().lifecycle == ThreadLifecycle::Closed => {}
            Err(error) => return Err(error.into()),
        }
    }
    if let Some(owner) = active.as_mut() {
        owner.stop_observer(shared).await?;
    }
    let mut observation = match &source.observations {
        Some(handle) => {
            let mut subscription = handle.subscribe_current_dirty();
            let initial = *subscription.borrow_and_update();
            Some((subscription, initial, CancellationToken::new()))
        }
        None => None,
    };
    shared.update(|state| -> Result<()> {
        // close may have sealed admission while the previous observer was joining.
        validate_admission(state, previous, epoch)?;
        state.view.runtime_epoch = Some(epoch);
        state.view.lifecycle = CurrentLifecycle::Open;
        state.view.dirty = state.retry_at.is_some()
            || observation
                .as_ref()
                .is_some_and(|(_, revision, _)| *revision > 0);
        state.view.observed_revision = observation.as_ref().map(|(_, revision, _)| *revision);
        state.view.observer_registered = observation.is_some();
        state.observer = observation
            .as_ref()
            .map(|(_, _, cancellation)| cancellation.clone());
        // Owner replacement does not acknowledge a publication failure or shorten its backoff.
        Ok(())
    })?;
    let observer = observation
        .take()
        .map(|(subscription, revision, cancellation)| {
            CurrentObserver::start(subscription, revision, epoch, shared.clone(), cancellation)
        });
    *active = Some(Active {
        epoch,
        source,
        observer,
        verified_resources: VerifiedResources::new(),
    });
    Ok(())
}

async fn run(
    file: CurrentFile,
    shared: Arc<Shared>,
    mut commands: mpsc::Receiver<Command>,
    sender: mpsc::WeakSender<Command>,
) {
    let mut changes = shared.changed.subscribe();
    let mut active: Option<Active> = None;
    loop {
        if shared.read(|s| s.view.lifecycle == CurrentLifecycle::Closing) {
            // Reject queued saves before joining the source. Its owner may still be
            // waiting for a queued process observation to receive a verdict.
            commands.close();
            while commands.recv().await.is_some() {}
            let result = match active.as_mut() {
                Some(owner) => {
                    let stopped = owner.stop_observer(&shared).await;
                    let saved =
                        if shared.read(|state| state.close_purpose) == Some(ClosePurpose::Delete) {
                            // The resource owner still closes and joins, but explicit deletion neither
                            // retries a failed save nor publishes new persistence evidence.
                            (owner.source.finish)(owner.epoch).await.map(|_| ())
                        } else {
                            finish(&file, &shared, owner).await.map(|_| ())
                        };
                    match (stopped, saved) {
                        (Ok(()), result) => result,
                        (Err(error), Ok(_)) => {
                            shared.update(|state| state.final_current = None);
                            Err(error)
                        }
                        (Err(error), Err(save)) => {
                            shared.update(|state| state.final_current = None);
                            Err(error.context(format!("final current also failed: {save:#}")))
                        }
                    }
                }
                None => Err(NoCurrentSource.into()),
            };
            record_close(&shared, result);
            break;
        }
        // A new business revision wakes the writer. Changes during I/O collapse
        // into one following commit. Only failures have a retry deadline.
        let dirty = changes.borrow_and_update().dirty;
        let retry_at = shared.read(|s| s.retry_at);
        tokio::select! {
            biased;
            _ = shared.close.notified() => {}
            command = commands.recv() => {
                let Some(command) = command else { break; };
                match command {
                    Command::Activate { previous, epoch, source, reply } => {
                        let result = activate_source(&shared, &mut active, previous, epoch, *source, &sender).await;
                        let _ = reply.send(result);
                    }
                    Command::Flush { epoch, minimum_revision, reuse_receipt, reply } => {
                        if reply.is_closed() { continue; }
                        let (admitted, saved) = shared.read(|s| (
                            s.view.lifecycle == CurrentLifecycle::Open && s.view.runtime_epoch == Some(epoch),
                            reuse_receipt.then(|| current_covering_receipt(s, epoch, minimum_revision)).flatten(),
                        ));
                        let result = if let Some(saved) = saved {
                            Ok(saved)
                        } else if admitted {
                            save(&file, &shared, active.as_mut().expect("open writer source"), minimum_revision, None).await
                        } else if reuse_receipt {
                            Err(CurrentWriteTargetError::StaleEpoch.into())
                        } else {
                            Err(anyhow!("stale current runtime epoch or closing writer"))
                        };
                        let _ = reply.send(result);
                    }
                    Command::ProcessObservation { save: observation, reply } => {
                        let result = match active.as_mut().filter(|owner| owner.epoch == observation.epoch()) {
                            Some(owner) => save_process_observation(&file, &shared, owner, observation).await,
                            None => Err(execution_save_error(anyhow!("stale current runtime epoch or closing writer"))),
                        };
                        let _ = reply.send(result);
                    }
                }
            }
            _ = retry_ready(retry_at) => {
                if let Some(owner) = &mut active { let _ = save(&file, &shared, owner, None, None).await; }
            }
            _ = changes.changed() => {}
            _ = std::future::ready(()), if dirty && retry_at.is_none() && active.is_some() => {
                let ready = shared.read(|s| s.view.dirty && s.retry_at.is_none() && s.view.lifecycle == CurrentLifecycle::Open);
                if ready && let Some(owner) = &mut active { let _ = save(&file, &shared, owner, None, None).await; }
            }
        }
    }
    if let Some(owner) = active.as_mut()
        && let Err(error) = owner.stop_observer(&shared).await
    {
        shared.update(|state| state.view.error = Some(CurrentFailure(Arc::new(error))));
    }
    commands.close();
    // Rejected queued controls get channel closure, never a false save/admission receipt.
}

#[derive(Debug, thiserror::Error)]
#[error("current writer has no source for final handoff")]
struct NoCurrentSource;

fn record_close(shared: &Shared, result: Result<()>) {
    shared.update(|state| {
        state.view.lifecycle = CurrentLifecycle::Closed;
        state.close_result = Some(result.map_err(|error| CurrentFailure(Arc::new(error))));
        state.view.in_flight = false;
        if matches!(state.close_result, Some(Ok(())))
            || state.close_purpose == Some(ClosePurpose::Delete)
        {
            state.final_current = None;
        }
        if let Some(Err(error)) = &state.close_result
            && (state.close_purpose != Some(ClosePurpose::Delete) || state.view.error.is_none())
        {
            state.view.error = Some(error.clone());
        }
    });
}

async fn retry_ready(deadline: Option<Instant>) {
    match deadline {
        Some(deadline) => tokio::time::sleep_until(deadline).await,
        None => std::future::pending().await,
    }
}

#[derive(Debug, thiserror::Error)]
#[error("process observation was withdrawn before persistence")]
struct ProcessObservationWithdrawn;

async fn save_process_observation(
    file: &CurrentFile,
    shared: &Shared,
    owner: &mut Active,
    observation: ProcessObservationSave,
) -> ProcessSaveResult {
    let handle = owner
        .source
        .observations
        .clone()
        .context("process observation has no Core source")
        .map_err(execution_save_error)?;
    let result = save(
        file,
        shared,
        owner,
        Some(observation.revision()),
        Some(&observation),
    )
    .await
    .map(|_| ())
    .map_err(execution_save_error);
    // Settle this token before the serialized writer can capture another Current.
    handle
        .finish_process_observation_save(observation, result.clone())
        .await
        .context("settle persisted process observation")
        .map_err(execution_save_error)?;
    result
}

fn current_covering_receipt(
    state: &State,
    epoch: RuntimeEpoch,
    minimum_revision: Option<u64>,
) -> Option<CurrentSaveReceipt> {
    if state.view.runtime_epoch != Some(epoch) || state.close_purpose == Some(ClosePurpose::Delete)
    {
        return None;
    }
    state
        .view
        .receipt
        .as_ref()
        .filter(|receipt| {
            receipt.runtime_epoch == epoch
                && minimum_revision.is_none_or(|revision| receipt.snapshot_revision >= revision)
        })
        .cloned()
}

async fn save(
    file: &CurrentFile,
    shared: &Shared,
    owner: &mut Active,
    minimum_revision: Option<u64>,
    observation: Option<&ProcessObservationSave>,
) -> Result<CurrentSaveReceipt> {
    let cancellation = CancellationToken::new();
    let started_revision = shared.update(|state| -> Result<Option<u64>> {
        ensure!(
            state.view.lifecycle == CurrentLifecycle::Open
                && state.view.runtime_epoch.as_ref() == Some(&owner.epoch),
            "current writer is closing or superseded"
        );
        state.view.dirty = false;
        state.view.in_flight = true;
        state.capture = Some(cancellation.clone());
        Ok(state.view.observed_revision.max(minimum_revision))
    })?;
    let _cancel = cancellation.clone().drop_guard();
    let result = async {
        let mut current = tokio::select! {
            biased;
            _ = cancellation.cancelled() => return Err(anyhow!("current capture cancelled")),
            result = (owner.source.capture)(owner.epoch, cancellation.clone()) => result?,
        };
        ensure!(
            minimum_revision.is_none_or(|revision| current.snapshot_revision >= revision),
            "current capture predates the required dispatch intent"
        );
        // Only acknowledge the revision known at admission. Later changes remain dirty
        // even when the coalesced publication already includes them.
        if let Some(revision) = started_revision {
            current.snapshot_revision = revision;
        }
        if let Some(minimum_revision) = minimum_revision {
            shared.update(|state| {
                state.view.observed_revision =
                    state.view.observed_revision.max(Some(minimum_revision));
            });
        }
        // This denotes completed capture, not a prediction of successful writing.
        current.saved_at = utc_millis();
        let captured = std::time::Instant::now();
        let result = async {
            ensure!(!cancellation.is_cancelled(), "current capture cancelled");
            file.validate(&current, Some(&owner.epoch))?;
            file.verify_resources(
                &current,
                &mut owner.verified_resources,
                cancellation.clone(),
            )
            .await?;
            ensure!(!cancellation.is_cancelled(), "current capture cancelled");
            if let Some(observation) = observation {
                let handle = owner
                    .source
                    .observations
                    .as_ref()
                    .context("process observation has no Core source")?;
                current.apply_process_observation_save(observation)?;
                if !handle
                    .admit_process_observation_save(observation.clone())
                    .await?
                {
                    return Err(ProcessObservationWithdrawn.into());
                }
            }
            publish(file, shared, Arc::new(current), observation.is_some()).await
        }
        .await;
        tracing::debug!(target: "current_work",
            thread_id = file.thread_id(),
            current_save_ms = captured.elapsed().as_secs_f64() * 1000.0,
            success = result.is_ok(),
            "current save finished"
        );
        result
    }
    .await;
    if result
        .as_ref()
        .is_err_and(|error| error.is::<ProcessObservationWithdrawn>())
    {
        shared.update(|state| {
            state.capture = None;
            state.view.in_flight = false;
            state.view.dirty = true;
        });
        return result;
    }
    complete_attempt(shared, result)
}

async fn finish(
    file: &CurrentFile,
    shared: &Shared,
    owner: &mut Active,
) -> Result<CurrentSaveReceipt> {
    shared.update(|state| {
        state.view.in_flight = true;
        state.view.dirty = false;
    });
    // A failed handoff has no snapshot to retry; keep its original failure. A successful handoff
    // remains owned here across filesystem failures without recapturing a destroyed producer.
    let current = match (owner.source.finish)(owner.epoch)
        .await
        .context("final current handoff")
    {
        Ok(mut current) => {
            current.saved_at = utc_millis();
            Arc::new(current)
        }
        Err(error) => return complete_attempt(shared, Err(error)),
    };
    let captured = std::time::Instant::now();
    shared.update(|state| state.final_current = Some(current.clone()));
    let result = save_final(file, shared, current, &mut owner.verified_resources).await;
    shared.update(|state| state.final_receipt = result.as_ref().ok().cloned());
    tracing::debug!(target: "current_work",
        thread_id = file.thread_id(),
        current_save_ms = captured.elapsed().as_secs_f64() * 1000.0,
        success = result.is_ok(),
        final_save = true,
        "current save finished"
    );
    result
}

async fn save_final(
    file: &CurrentFile,
    shared: &Shared,
    current: Arc<ThreadCurrent>,
    resources: &mut VerifiedResources,
) -> Result<CurrentSaveReceipt> {
    shared.update(|state| {
        state.view.in_flight = true;
        state.view.dirty = false;
    });
    let result = async {
        let epoch = shared
            .read(|state| state.view.runtime_epoch)
            .context("final Current owner is absent")?;
        file.validate(&current, Some(&epoch))?;
        file.verify_resources(&current, resources, CancellationToken::new())
            .await?;
        publish(file, shared, current, false).await
    }
    .await;
    complete_attempt(shared, result)
}

async fn publish(
    file: &CurrentFile,
    shared: &Shared,
    current: Arc<ThreadCurrent>,
    confirm_observation: bool,
) -> Result<CurrentSaveReceipt> {
    let receipt = CurrentSaveReceipt {
        runtime_epoch: current.saved_runtime_epoch,
        snapshot_revision: current.snapshot_revision,
    };
    let captured_at = current.saved_at;
    ensure!(
        shared.read(|state| state
            .view
            .receipt
            .as_ref()
            .is_none_or(|previous| previous.runtime_epoch != receipt.runtime_epoch
                || previous.snapshot_revision <= receipt.snapshot_revision)),
        "current capture regressed its saved revision"
    );
    let thread_id = current.thread_id.clone();
    let includes_new_observation =
        current
            .last_process_observation_revision()
            .is_some_and(|revision| {
                shared.read(|state| {
                    state.view.receipt.as_ref().is_none_or(|saved| {
                        saved.runtime_epoch != current.saved_runtime_epoch
                            || saved.snapshot_revision < revision
                    })
                })
            });
    // A failed COMMIT can be ambiguous. Re-submit the same sealed state while
    // retaining the writer lease. Content-addressed inserts and the singleton
    // head upsert are idempotent. No live path reads the journal for a verdict.
    let sealed = (confirm_observation || includes_new_observation).then(|| current.clone());
    if let Err(error) = file.save(current).await {
        let Some(sealed) = sealed.filter(|_| error.is::<crate::current_file::CommitUncertain>())
        else {
            return Err(error);
        };
        while let Err(retry) = file.save(sealed.clone()).await {
            let failure = CurrentFailure(Arc::new(retry.context(format!(
                "retry sealed checkpoint after uncertain commit: {error:#}"
            ))));
            shared.update(|state| {
                state.view.commit_unconfirmed = true;
                state.view.error = Some(failure);
            });
            tokio::time::sleep(RETRY_DELAY).await;
        }
    }
    tracing::debug!(target: "current_work",
        thread_id = file.thread_id(),
        current_snapshot_age_ms = utc_millis().saturating_sub(captured_at).max(0),
        "current capture saved"
    );
    (shared.on_saved)(&thread_id);
    shared.update(|state| {
        state.view.receipt = Some(receipt.clone());
        state.view.last_successful_capture_at = Some(captured_at);
        state.view.last_successful_save_at = Some(utc_millis());
        state.view.error = None;
        state.view.commit_unconfirmed = false;
        state.retry_at = None;
    });
    Ok(receipt)
}

fn complete_attempt(
    shared: &Shared,
    result: Result<CurrentSaveReceipt>,
) -> Result<CurrentSaveReceipt> {
    let result = result.map_err(|error| CurrentFailure(Arc::new(error)));
    shared.update(|state| {
        state.capture = None;
        state.view.in_flight = false;
        state.view.commit_unconfirmed = false;
        if let Err(error) = &result {
            state.view.dirty = true;
            state.view.error = Some(error.clone());
            state.retry_at = Some(Instant::now() + RETRY_DELAY);
        }
    });
    result.map_err(Into::into)
}

fn utc_millis() -> i64 {
    match SystemTime::now().duration_since(UNIX_EPOCH) {
        Ok(duration) => i64::try_from(duration.as_millis()).unwrap_or(i64::MAX),
        Err(error) => -i64::try_from(error.duration().as_millis()).unwrap_or(i64::MAX),
    }
}

#[cfg(test)]
mod tests;
