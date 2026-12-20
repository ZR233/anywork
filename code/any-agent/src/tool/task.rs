//! Execution ownership shared by runtime owners, without Turn, history or delivery facts.
use futures::FutureExt;
use std::{
    collections::BTreeMap,
    future::Future,
    pin::Pin,
    sync::{Arc, Mutex},
};
use tokio::sync::watch;
use tokio_util::{sync::CancellationToken, task::TaskTracker};

/// A cancellation request is distinct from an execution's actual completion.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum TaskCancellationReceipt {
    Requested,
    AlreadyRequested,
    AlreadyFinished,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ExecutionIdentity {
    pub task_id: String,
    pub call_id: String,
    pub tool_id: String,
}

impl ExecutionIdentity {
    /// Uses the actual owner's call identity, never a transport request or capture filename.
    pub fn new(call_id: String, tool_id: String) -> Self {
        Self {
            task_id: format!("task:{call_id}"),
            call_id,
            tool_id,
        }
    }
}

#[derive(Debug, Clone, thiserror::Error)]
pub enum ExecutionError {
    #[error("execution owner is closed")]
    Closed,
    #[error("unknown execution task: {0}")]
    NotFound(String),
    #[error("duplicate execution identity")]
    Duplicate,
    #[error("execution future panicked")]
    Panicked,
    #[error("task observation cancelled")]
    Cancelled,
    #[error("invalid task wait deadline")]
    Deadline,
}

type Completion<R> = Result<Arc<R>, ExecutionError>;

/// Observation of one accepted execution. Dropping this handle never drops its business future.
pub struct ExecutionLease<R> {
    result: watch::Receiver<Option<Completion<R>>>,
}
impl<R> Clone for ExecutionLease<R> {
    fn clone(&self) -> Self {
        Self {
            result: self.result.clone(),
        }
    }
}
impl<R> ExecutionLease<R> {
    pub async fn wait(&self) -> Completion<R> {
        let mut result = self.result.clone();
        loop {
            if let Some(value) = result.borrow_and_update().clone() {
                return value;
            }
            result.changed().await.map_err(|_| ExecutionError::Closed)?;
        }
    }
}

struct Entry<R> {
    cancellation: CancellationToken,
    result: watch::Sender<Option<Completion<R>>>,
}
struct State<R> {
    closed: bool,
    entries: BTreeMap<String, Entry<R>>,
}

/// Typestate RAII handle for an admitted, not-yet-spawned execution.
///
/// Dropping without calling [`Self::spawn`] automatically removes the unspawned entry from
/// [`ExecutionTasks`], making unspawned-entry leaks structurally impossible on any early error
/// or panic path.
pub(crate) struct PreparedExecution<R> {
    state: Arc<Mutex<State<R>>>,
    changes: watch::Sender<()>,
    id: String,
    work: Option<Pin<Box<dyn Future<Output = ()> + Send + 'static>>>,
}

impl<R> PreparedExecution<R> {
    /// Consumes this reservation, disarms rollback, and spawns the tracked future onto Tokio.
    pub(crate) fn spawn(mut self) {
        if let Some(work) = self.work.take() {
            tokio::spawn(work);
        }
    }
}

impl<R> Drop for PreparedExecution<R> {
    fn drop(&mut self) {
        if self.work.is_some() {
            // Never spawned: atomically remove the entry so Turn/Close checks never see a ghost task.
            let mut state = self
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if state
                .entries
                .get(&self.id)
                .is_some_and(|entry| entry.result.borrow().is_none())
            {
                state.entries.remove(&self.id);
            }
            drop(state);
            self.changes.send_replace(());
        }
    }
}

/// A real runtime owner's admitted futures, cancellation and immutable completions.
/// Native attaches committed TaskRecords and persistence outside this execution-only boundary.
pub struct ExecutionTasks<R> {
    state: Arc<Mutex<State<R>>>,
    changes: watch::Sender<()>,
    tracker: TaskTracker,
}
impl<R> Default for ExecutionTasks<R> {
    fn default() -> Self {
        Self {
            state: Arc::new(Mutex::new(State {
                closed: false,
                entries: BTreeMap::new(),
            })),
            changes: watch::channel(()).0,
            tracker: TaskTracker::new(),
        }
    }
}
impl<R> std::fmt::Debug for ExecutionTasks<R> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        f.debug_struct("ExecutionTasks")
            .field("closed", &state.closed)
            .field("tasks", &state.entries.len())
            .finish()
    }
}

impl<R: Send + Sync + 'static> ExecutionTasks<R> {
    /// Admits work to this registry and returns a typestate [`PreparedExecution`] guard that
    /// rolls back automatically if dropped before [`PreparedExecution::spawn`].
    pub(crate) fn prepare(
        &self,
        identity: ExecutionIdentity,
        cancellation: CancellationToken,
        future: impl Future<Output = R> + Send + 'static,
    ) -> Result<(ExecutionLease<R>, PreparedExecution<R>), ExecutionError> {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if state.closed {
            return Err(ExecutionError::Closed);
        }
        if state.entries.contains_key(&identity.task_id) {
            return Err(ExecutionError::Duplicate);
        }
        let id = identity.task_id;
        let (result, receiver) = watch::channel(None);
        state.entries.insert(
            id.clone(),
            Entry {
                cancellation,
                result: result.clone(),
            },
        );
        let changes = self.changes.clone();
        let work = self.tracker.track_future(async move {
            let output = std::panic::AssertUnwindSafe(future)
                .catch_unwind()
                .await
                .map(Arc::new)
                .map_err(|_| ExecutionError::Panicked);
            result.send_replace(Some(output));
            changes.send_replace(());
        });
        self.changes.send_replace(());
        Ok((
            ExecutionLease { result: receiver },
            PreparedExecution {
                state: Arc::clone(&self.state),
                changes: self.changes.clone(),
                id,
                work: Some(Box::pin(work)),
            },
        ))
    }

    pub fn token(&self, id: &str) -> Option<CancellationToken> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .entries
            .get(id)
            .map(|entry| entry.cancellation.clone())
    }

    pub fn keys(&self) -> Vec<String> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .entries
            .keys()
            .cloned()
            .collect()
    }

    /// Release only after the adapter has transferred the completion to its original result owner.
    pub fn forget(&self, id: &str) {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if state
            .entries
            .get(id)
            .is_some_and(|entry| entry.result.borrow().is_some())
        {
            state.entries.remove(id);
        }
    }

    pub fn stop_admission(&self) {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .closed = true;
        self.tracker.close();
        self.changes.send_replace(());
    }

    /// Cancellation of this observer leaves all tracked futures owned and progressing.
    ///
    /// Once every tracked task has physically exited, clears retained completion entries so
    /// no completed payload (such as tool executor leases) can outlive `JoinTasks`.
    pub async fn join(&self) {
        self.tracker.wait().await;
        let drained: Vec<Entry<R>> = {
            let mut state = self
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if state.closed {
                std::mem::take(&mut state.entries).into_values().collect()
            } else {
                Vec::new()
            }
        };
        drop(drained);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn dropping_unspawned_prepared_execution_rolls_back_entry() {
        let tasks = ExecutionTasks::<u32>::default();
        let identity = ExecutionIdentity::new("rollback-call".into(), "command".into());
        let id = identity.task_id.clone();
        let (_lease, prepared) = tasks
            .prepare(identity.clone(), CancellationToken::new(), async { 7 })
            .unwrap();
        assert!(tasks.token(&id).is_some());

        drop(prepared);

        assert!(tasks.token(&id).is_none());
        assert!(tasks.keys().is_empty());

        // Same identity can be cleanly re-prepared and spawned after rollback.
        let (lease, prepared) = tasks
            .prepare(identity, CancellationToken::new(), async { 42 })
            .unwrap();
        prepared.spawn();
        assert_eq!(*lease.wait().await.unwrap(), 42);
        tasks.forget(&id);
        assert!(tasks.keys().is_empty());
        tasks.stop_admission();
        tasks.join().await;
    }

    #[tokio::test]
    async fn join_after_stop_admission_releases_completed_payloads() {
        let tasks = ExecutionTasks::<Arc<()>>::default();
        let payload = Arc::new(());
        let weak = Arc::downgrade(&payload);
        let identity = ExecutionIdentity::new("lease-call".into(), "command".into());
        let (lease, prepared) = tasks
            .prepare(identity, CancellationToken::new(), async move { payload })
            .unwrap();
        prepared.spawn();
        let _ = lease.wait().await.unwrap();
        drop(lease);
        // Even if forget() was skipped due to an earlier error, close+join releases the payload.
        tasks.stop_admission();
        tasks.join().await;
        assert!(weak.upgrade().is_none());
        assert!(tasks.keys().is_empty());
    }
}
