//! Retained collaboration jobs backed by Tokio's structured [`TaskTracker`].
//!
//! Admissions (`start` / `run`) only take a short synchronous mutex — never an async mutex —
//! so a task running inside the dispatcher can never self-deadlock against [`ReviewDispatcher::close`].

use anyhow::{Context, Result, ensure};
use std::{
    collections::{BTreeMap, BTreeSet},
    future::Future,
    sync::{Arc, Mutex, MutexGuard},
};
use tokio::{
    sync::{Notify, oneshot},
    task::{AbortHandle, JoinError},
};
use tokio_util::task::TaskTracker;

#[derive(Debug, Default)]
struct Jobs {
    closing: bool,
    next_id: u64,
    active: BTreeMap<u64, (OperationIdentity, AbortHandle)>,
    failure: BTreeMap<OperationIdentity, Arc<JoinError>>,
    background_failure: BTreeMap<OperationIdentity, Arc<ServiceError>>,
    deleting: BTreeSet<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct OperationIdentity {
    caller: String,
    key: OperationKey,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
enum OperationKey {
    Call(String),
    Review(String),
}

#[derive(Debug, Default)]
struct Shared {
    jobs: Mutex<Jobs>,
    tracker: TaskTracker,
    changed: Notify,
}

impl Shared {
    fn jobs(&self) -> MutexGuard<'_, Jobs> {
        self.jobs
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

impl Drop for Shared {
    fn drop(&mut self) {
        // Ordinary shutdown cooperatively joins every job via `close()` first; Drop aborts
        // any remaining detached tasks as a last-resort safety net (matching JoinSet).
        for (_, abort) in self
            .jobs
            .get_mut()
            .unwrap_or_else(|e| e.into_inner())
            .active
            .values()
        {
            abort.abort();
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct ReviewDispatcher(Arc<Shared>);

impl ReviewDispatcher {
    pub fn begin_deletion(&self, caller: &str) {
        self.0.jobs().deleting.insert(caller.into());
        self.0.changed.notify_waiters();
    }

    pub fn is_deleting(&self, caller: &str) -> bool {
        self.0.jobs().deleting.contains(caller)
    }

    pub async fn deletion_requested(&self, caller: &str) {
        loop {
            let changed = self.0.changed.notified();
            tokio::pin!(changed);
            changed.as_mut().enable();
            if self.is_deleting(caller) {
                return;
            }
            changed.await;
        }
    }

    pub fn terminal_blocked(&self, caller: &str, producer: &str) -> bool {
        self.0
            .jobs()
            .background_failure
            .contains_key(&OperationIdentity {
                caller: caller.into(),
                key: OperationKey::Review(producer.into()),
            })
    }

    pub fn resume_terminal(&self, caller: &str, producer: &str) {
        self.0.jobs().background_failure.remove(&OperationIdentity {
            caller: caller.into(),
            key: OperationKey::Review(producer.into()),
        });
        self.0.changed.notify_waiters();
    }

    pub fn block_terminal(
        &self,
        caller: &str,
        producer: &str,
        error: &anyhow::Error,
        first: &mut Option<Vec<String>>,
    ) {
        let current = error
            .chain()
            .take(4)
            .map(|error| error.to_string().chars().take(512).collect::<String>())
            .collect::<Vec<_>>();
        let initial = first.get_or_insert_with(|| current.clone());
        let diagnostic = if initial == &current {
            current.join(": ")
        } else {
            initial
                .iter()
                .chain(&current)
                .take(8)
                .cloned()
                .collect::<Vec<_>>()
                .join(": ")
        };
        let identity = OperationIdentity {
            caller: caller.into(),
            key: OperationKey::Review(producer.into()),
        };
        self.0.jobs().background_failure.insert(
            identity,
            Arc::new(ServiceError(anyhow::anyhow!(diagnostic))),
        );
        self.0.changed.notify_waiters();
    }

    pub fn has_failed_producer(&self, caller: &str) -> bool {
        let jobs = self.0.jobs();
        jobs.background_failure
            .keys()
            .chain(jobs.failure.keys())
            .any(|identity| {
                identity.caller == caller && matches!(identity.key, OperationKey::Review(_))
            })
    }

    /// Register a host producer without making the projection wait for its own later effects.
    /// `TaskTracker` owns shutdown joins and panic capture; a failed producer blocks joins.
    pub async fn start(
        &self,
        caller: String,
        producer: String,
        admit: impl FnOnce() -> Result<()>,
        operation: impl Future<Output = Result<()>> + Send + 'static,
    ) -> Result<()> {
        let mut jobs = self.0.jobs();
        ensure!(!jobs.closing, "collaboration operation owner is closing");
        let identity = OperationIdentity {
            caller,
            key: OperationKey::Review(producer),
        };
        if jobs
            .active
            .values()
            .any(|(running, _)| running == &identity)
        {
            jobs.background_failure.remove(&identity);
            drop(jobs);
            self.0.changed.notify_waiters();
            return Ok(());
        }
        admit()?;
        let task_id = jobs.next_id;
        jobs.next_id = jobs.next_id.saturating_add(1);

        let owner = Arc::downgrade(&self.0);
        let result_identity = identity.clone();
        let inner = tokio::spawn(async move {
            let result = operation.await;
            if let Some(owner) = owner.upgrade() {
                let mut jobs = owner.jobs();
                match result {
                    Err(error) => {
                        jobs.background_failure
                            .insert(result_identity, Arc::new(ServiceError(error)));
                    }
                    Ok(()) => {
                        jobs.background_failure.remove(&result_identity);
                        jobs.failure.remove(&result_identity);
                    }
                }
                drop(jobs);
                owner.changed.notify_waiters();
            }
        });
        jobs.active
            .insert(task_id, (identity.clone(), inner.abort_handle()));
        let supervisor_owner = Arc::downgrade(&self.0);
        self.0.tracker.spawn(async move {
            let joined = inner.await;
            if let Some(owner) = supervisor_owner.upgrade() {
                let mut jobs = owner.jobs();
                if let Err(error) = joined {
                    tracing::error!(%error, "collaboration operation task failed");
                    jobs.failure.insert(identity, Arc::new(error));
                }
                jobs.active.remove(&task_id);
                drop(jobs);
                owner.changed.notify_waiters();
            }
        });
        drop(jobs);
        Ok(())
    }

    /// Register under the same boundary as the final admission check. Dropping a caller's wait
    /// cannot remove the job, its operation permits, or the retained transaction conclusion.
    pub async fn run<T>(
        &self,
        caller: String,
        operation_id: String,
        admit: impl FnOnce() -> Result<()>,
        operation: impl Future<Output = Result<T>> + Send + 'static,
    ) -> Result<T>
    where
        T: Send + 'static,
    {
        let (publication, result) = oneshot::channel();
        {
            let mut jobs = self.0.jobs();
            ensure!(!jobs.closing, "collaboration operation owner is closing");
            let identity = OperationIdentity {
                caller,
                key: OperationKey::Call(operation_id),
            };
            admit()?;
            let task_id = jobs.next_id;
            jobs.next_id = jobs.next_id.saturating_add(1);

            let completed_identity = identity.clone();
            let retained_owner = Arc::downgrade(&self.0);
            let inner = tokio::spawn(async move {
                let outcome = operation
                    .await
                    .map_err(|error| Arc::new(ServiceError(error)));
                if outcome.is_ok()
                    && let Some(owner) = retained_owner.upgrade()
                {
                    owner.jobs().failure.remove(&completed_identity);
                }
                let _ = publication.send(outcome);
            });
            jobs.active
                .insert(task_id, (identity.clone(), inner.abort_handle()));
            let supervisor_owner = Arc::downgrade(&self.0);
            self.0.tracker.spawn(async move {
                let joined = inner.await;
                if let Some(owner) = supervisor_owner.upgrade() {
                    let mut jobs = owner.jobs();
                    if let Err(error) = joined {
                        tracing::error!(%error, "collaboration operation task failed");
                        jobs.failure.insert(identity, Arc::new(error));
                    }
                    jobs.active.remove(&task_id);
                    drop(jobs);
                    owner.changed.notify_waiters();
                }
            });
        }
        result
            .await
            .context("collaboration worker stopped without a conclusion")?
            .map_err(anyhow::Error::new)
    }

    pub async fn join_root(&self, root: &str) -> Result<()> {
        loop {
            let changed = self.0.changed.notified();
            tokio::pin!(changed);
            changed.as_mut().enable();
            {
                let mut jobs = self.0.jobs();
                let deleting = jobs.deleting.contains(root);
                if let Some(error) = jobs
                    .background_failure
                    .iter()
                    .find(|(identity, _)| !deleting && identity.caller == root)
                    .map(|(_, error)| error.clone())
                {
                    return Err(anyhow::Error::new(error));
                }
                if !jobs
                    .active
                    .values()
                    .any(|(identity, _)| identity.caller == root)
                {
                    if deleting {
                        jobs.background_failure
                            .retain(|identity, _| identity.caller != root);
                        jobs.failure.retain(|identity, _| {
                            identity.caller != root
                                || !matches!(identity.key, OperationKey::Review(_))
                        });
                    }
                    if let Some(error) = jobs
                        .background_failure
                        .iter()
                        .find(|(identity, _)| identity.caller == root)
                        .map(|(_, error)| error.clone())
                    {
                        return Err(anyhow::Error::new(error));
                    }
                    return match jobs
                        .failure
                        .iter()
                        .find(|(identity, _)| identity.caller == root)
                        .map(|(_, error)| error.clone())
                    {
                        Some(error) => Err(anyhow::Error::new(error)),
                        None => Ok(()),
                    };
                }
            }
            changed.await;
        }
    }

    /// Cooperatively joins every admitted task. Cancellation-safe and retryable: cancelling a
    /// shutdown waiter leaves all tracked tasks owned by `TaskTracker`.
    pub async fn close(&self) -> Result<()> {
        {
            let mut jobs = self.0.jobs();
            jobs.closing = true;
            self.0.tracker.close();
        }
        loop {
            let changed = self.0.changed.notified();
            tokio::pin!(changed);
            changed.as_mut().enable();
            if let Some(error) = self.0.jobs().background_failure.values().next().cloned() {
                return Err(anyhow::Error::new(error));
            }
            tokio::select! {
                () = self.0.tracker.wait() => break,
                () = &mut changed => {},
            }
        }
        if let Some(error) = self.0.jobs().background_failure.values().next().cloned() {
            return Err(anyhow::Error::new(error));
        }
        match self.0.jobs().failure.values().next().cloned() {
            Some(error) => Err(anyhow::Error::new(error)),
            None => Ok(()),
        }
    }
}

#[derive(Debug, thiserror::Error)]
#[error("Agent service failed: {0}")]
pub struct ServiceError(#[source] pub anyhow::Error);

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::sync::Barrier;

    #[tokio::test]
    async fn close_does_not_deadlock_when_running_task_attempts_nested_run_or_start() {
        let dispatcher = ReviewDispatcher::default();
        let entered = Arc::new(Barrier::new(2));
        let proceed = Arc::new(Barrier::new(2));

        let nested_dispatcher = dispatcher.clone();
        let entered_clone = Arc::clone(&entered);
        let proceed_clone = Arc::clone(&proceed);

        let outer = tokio::spawn({
            let dispatcher = dispatcher.clone();
            async move {
                dispatcher
                    .run("root".into(), "outer".into(), || Ok(()), async move {
                        entered_clone.wait().await;
                        proceed_clone.wait().await;
                        // Simulates `agent_once` calling `host.close()` -> `dispatcher.run()`
                        // after `ReviewDispatcher::close()` has already started draining.
                        let nested_run = nested_dispatcher
                            .run("root".into(), "inner".into(), || Ok(()), async { Ok(()) })
                            .await;
                        assert!(nested_run.is_err());
                        let nested_start = nested_dispatcher
                            .start("root".into(), "prod".into(), || Ok(()), async { Ok(()) })
                            .await;
                        assert!(nested_start.is_err());
                        Ok(())
                    })
                    .await
            }
        });

        entered.wait().await;
        let closer = tokio::spawn({
            let dispatcher = dispatcher.clone();
            async move { dispatcher.close().await }
        });
        tokio::task::yield_now().await;
        proceed.wait().await;

        tokio::time::timeout(std::time::Duration::from_secs(2), async {
            outer.await.unwrap().unwrap();
            closer.await.unwrap().unwrap();
        })
        .await
        .expect("ReviewDispatcher::close must not self-deadlock on nested run/start");
    }
}
