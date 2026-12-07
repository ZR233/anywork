//! Retained completion for host background tasks, independent of shutdown waiters.

use std::sync::Arc;
use std::time::Duration;

use pl_lifecycle::TaskCompletion;
use tokio::sync::Mutex;
use tokio::task::{JoinError, JoinHandle};

pub(super) type BackgroundTaskSlot = Arc<Mutex<Option<Arc<BackgroundTask>>>>;

/// Upper bound for taking a slot lock while broadcasting cancellation. The slot is only ever held
/// for a short clone/take, so this is normally instant; the bound exists so a contended slot can
/// never stall the cancel broadcast to the other independent owners.
const CANCEL_SIGNAL_LOCK_LIMIT: Duration = Duration::from_millis(100);

pub(super) struct BackgroundTask {
    completion: TaskCompletion<()>,
}

impl BackgroundTask {
    pub(super) fn new(task: JoinHandle<()>) -> Arc<Self> {
        Arc::new(Self {
            completion: TaskCompletion::from_join_handle(task),
        })
    }

    pub(super) fn is_finished(&self) -> bool {
        self.completion.is_finished()
    }

    /// Signals the task to stop without waiting for its completion.
    pub(super) fn signal(&self) {
        self.completion.abort();
    }
}

impl Drop for BackgroundTask {
    fn drop(&mut self) {
        // This is the existing background owner's policy, not TaskCompletion's Drop policy.
        self.completion.abort();
    }
}

pub(super) async fn stop(slot: &BackgroundTaskSlot) -> Result<(), Arc<JoinError>> {
    let task = slot.lock().await.clone();
    let Some(task) = task else {
        return Ok(());
    };
    task.signal();
    // The slot retains this same future if the caller drops its shutdown future.
    match task.completion.join().await {
        Ok(_) => Ok(()),
        Err(error) if error.is_cancelled() => Ok(()),
        Err(error) => Err(error),
    }
}

/// Aborts a retained background task without waiting for it to finish.
///
/// Used to broadcast cancellation to every independent background owner before the bounded joins
/// begin, so a later budget shortage cannot leave an owner running un-signalled. The slot lock is
/// bounded: a contended slot must not block the cancel broadcast to the remaining owners.
pub(super) async fn signal(slot: &BackgroundTaskSlot) {
    match tokio::time::timeout(CANCEL_SIGNAL_LOCK_LIMIT, slot.lock()).await {
        Ok(guard) => {
            if let Some(task) = guard.clone() {
                task.signal();
            }
        }
        Err(_) => {
            tracing::warn!(
                "background task slot was contended during cancel broadcast; skipping this owner"
            );
        }
    }
}

/// Joins a cooperatively stopped task without aborting an in-flight resource transfer.
pub(super) async fn finish(slot: &BackgroundTaskSlot) -> Result<(), Arc<JoinError>> {
    let task = slot.lock().await.clone();
    match task {
        Some(task) => task.completion.join().await.map(|_| ()),
        None => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use tokio::sync::oneshot;

    use super::*;

    #[tokio::test]
    async fn cancelled_finish_waiter_keeps_the_same_task_for_concurrent_finish() {
        let (release, released) = oneshot::channel();
        let task = BackgroundTask::new(tokio::spawn(async move {
            released.await.unwrap();
        }));
        let slot = Arc::new(Mutex::new(Some(task.clone())));
        let mut leaving = Box::pin(finish(&slot));
        assert!(futures::poll!(&mut leaving).is_pending());
        drop(leaving);
        assert!(Arc::ptr_eq(slot.lock().await.as_ref().unwrap(), &task));
        assert!(
            !task.is_finished(),
            "leaving a waiter must not abort the worker"
        );
        let mut second = Box::pin(finish(&slot));
        assert!(futures::poll!(&mut second).is_pending());
        release.send(()).unwrap();
        let (a, b) = tokio::join!(second, finish(&slot));
        a.unwrap();
        b.unwrap();
        assert!(task.is_finished());
    }

    #[tokio::test]
    async fn stop_normalizes_abort_but_finish_replays_the_original_error() {
        let task = BackgroundTask::new(tokio::spawn(std::future::pending::<()>()));
        let slot = Arc::new(Mutex::new(Some(task.clone())));
        stop(&slot).await.unwrap();
        stop(&slot).await.unwrap();
        let first = finish(&slot).await.unwrap_err();
        let again = finish(&slot).await.unwrap_err();
        assert!(first.is_cancelled());
        assert!(Arc::ptr_eq(&first, &again));
        assert!(task.is_finished());
    }

    #[tokio::test]
    async fn stop_does_not_normalize_a_panic_observed_by_finish() {
        let slot = Arc::new(Mutex::new(Some(BackgroundTask::new(tokio::spawn(async {
            panic!("original background panic")
        })))));
        let first = finish(&slot).await.unwrap_err();
        let again = stop(&slot).await.unwrap_err();
        assert!(first.is_panic());
        assert!(Arc::ptr_eq(&first, &again));
    }

    #[tokio::test]
    async fn last_background_owner_still_aborts_its_worker() {
        // Removing the final BackgroundTask owner must still abort even though TaskCompletion
        // itself deliberately has no Drop-abort policy.
        struct OnDrop(Option<oneshot::Sender<()>>);
        impl Drop for OnDrop {
            fn drop(&mut self) {
                let _ = self.0.take().unwrap().send(());
            }
        }
        let (dropped, notice) = oneshot::channel();
        let guard = OnDrop(Some(dropped));
        let background = BackgroundTask::new(tokio::spawn(async move {
            let _guard = guard;
            std::future::pending::<()>().await;
        }));
        drop(background);
        tokio::time::timeout(Duration::from_secs(1), notice)
            .await
            .expect("background owner Drop did not abort")
            .unwrap();
    }
}
