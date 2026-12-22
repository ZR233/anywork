//! Generation-keyed ownership for retained background tasks.
//!
//! Replacing the active generation keeps the previous task registered by ID.
//! The admitting owner signals replacement; closing signals every generation
//! and returns the original completions to the caller.

use std::borrow::Borrow;
use std::collections::BTreeMap;
use std::sync::Arc;

use pl_lifecycle::TaskCompletion;
use tokio::task::{JoinError, JoinHandle};
use tokio_util::sync::CancellationToken;

pub(super) struct Registered<P, T: Send + Sync + 'static> {
    pub payload: P,
    pub cancel: CancellationToken,
    pub task: Arc<TaskCompletion<T>>,
}

impl<P, T: Send + Sync + 'static> std::ops::Deref for Registered<P, T> {
    type Target = P;

    fn deref(&self) -> &P {
        &self.payload
    }
}

impl<P, T: Send + Sync + 'static> std::ops::DerefMut for Registered<P, T> {
    fn deref_mut(&mut self) -> &mut P {
        &mut self.payload
    }
}

pub(super) struct RetainedTaskRegistry<K, P, T: Send + Sync + 'static = anyhow::Result<()>> {
    closing: bool,
    next_id: u64,
    active: BTreeMap<K, u64>,
    by_id: BTreeMap<u64, Registered<P, T>>,
}

impl<K, P, T: Send + Sync + 'static> Default for RetainedTaskRegistry<K, P, T> {
    fn default() -> Self {
        Self {
            closing: false,
            next_id: 0,
            active: BTreeMap::new(),
            by_id: BTreeMap::new(),
        }
    }
}

impl<K, P, T: Send + Sync + 'static> RetainedTaskRegistry<K, P, T>
where
    K: Clone + Ord,
{
    pub(super) fn is_closing(&self) -> bool {
        self.closing
    }

    pub(super) fn len(&self) -> usize {
        self.by_id.len()
    }

    #[cfg(test)]
    pub(super) fn is_empty(&self) -> bool {
        self.by_id.is_empty()
    }

    pub(super) fn get<Q>(&self, key: &Q) -> Option<&Registered<P, T>>
    where
        K: Borrow<Q>,
        Q: Ord + ?Sized,
    {
        let id = self.active.get(key)?;
        self.by_id.get(id)
    }

    pub(super) fn get_mut<Q>(&mut self, key: &Q) -> Option<&mut Registered<P, T>>
    where
        K: Borrow<Q>,
        Q: Ord + ?Sized,
    {
        let id = *self.active.get(key)?;
        self.by_id.get_mut(&id)
    }

    pub(super) fn values(&self) -> impl Iterator<Item = &Registered<P, T>> {
        self.by_id.values()
    }

    pub(super) fn values_mut(&mut self) -> impl Iterator<Item = &mut Registered<P, T>> {
        self.by_id.values_mut()
    }

    pub(super) fn keys(&self) -> impl Iterator<Item = &K> {
        self.active.keys()
    }

    pub(super) fn active_pairs(&self) -> impl Iterator<Item = (&K, &Registered<P, T>)> {
        self.active
            .iter()
            .filter_map(|(key, id)| self.by_id.get(id).map(|registered| (key, registered)))
    }

    pub(super) fn finished_ids(&self) -> Vec<u64> {
        self.by_id
            .iter()
            .filter(|(_, registered)| registered.task.is_finished())
            .map(|(id, _)| *id)
            .collect()
    }

    pub(super) fn task(&self, id: u64) -> Option<Arc<TaskCompletion<T>>> {
        self.by_id
            .get(&id)
            .map(|registered| Arc::clone(&registered.task))
    }

    pub(super) fn payload(&self, id: u64) -> Option<&P> {
        self.by_id.get(&id).map(|registered| &registered.payload)
    }

    pub(super) fn remove(&mut self, id: u64) -> bool {
        if self.by_id.remove(&id).is_none() {
            return false;
        }
        self.active.retain(|_, active| *active != id);
        true
    }

    pub(super) fn clear(&mut self) {
        self.active.clear();
        self.by_id.clear();
    }

    /// Mark closed and cancel every token without removing any generation.
    pub(super) fn begin_close(&mut self) -> Vec<Arc<TaskCompletion<T>>> {
        self.closing = true;
        for registered in self.by_id.values() {
            registered.cancel.cancel();
        }
        self.by_id
            .values()
            .map(|registered| Arc::clone(&registered.task))
            .collect()
    }

    pub(super) fn allocate_id(&mut self) -> Option<u64> {
        if self.closing {
            return None;
        }
        let id = self.next_id.checked_add(1)?;
        self.next_id = id;
        Some(id)
    }

    /// Store an already allocated generation. The handle is retained even if `key`
    /// already names an older generation; that older handle stays in `by_id`.
    pub(super) fn retain(
        &mut self,
        id: u64,
        key: K,
        payload: P,
        cancel: CancellationToken,
        handle: JoinHandle<T>,
    ) -> Arc<TaskCompletion<T>> {
        assert!(!self.closing, "task admission is closed");
        assert!(
            !self.by_id.contains_key(&id),
            "task ID is already registered"
        );
        let task = Arc::new(TaskCompletion::from_join_handle(handle));
        self.by_id.insert(
            id,
            Registered {
                payload,
                cancel,
                task: Arc::clone(&task),
            },
        );
        self.active.insert(key, id);
        task
    }
}

/// Adapt the two result layers to the runtime's error boundary without
/// consuming the shared output or flattening its original cause to a string.
pub(super) fn business_task_result<T: Copy + std::fmt::Debug + Send + Sync + 'static>(
    joined: Result<Arc<anyhow::Result<T>>, Arc<JoinError>>,
) -> anyhow::Result<T> {
    #[derive(Debug)]
    struct BusinessTaskError<T>(Arc<anyhow::Result<T>>);

    impl<T: std::fmt::Debug> BusinessTaskError<T> {
        fn original(&self) -> &anyhow::Error {
            self.0.as_ref().as_ref().expect_err("business task failed")
        }
    }

    impl<T: std::fmt::Debug> std::fmt::Display for BusinessTaskError<T> {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            std::fmt::Display::fmt(self.original(), f)
        }
    }

    impl<T: std::fmt::Debug> std::error::Error for BusinessTaskError<T> {
        fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
            Some(self.original().as_ref())
        }
    }

    let outcome = joined?;
    match outcome.as_ref() {
        Ok(value) => Ok(*value),
        Err(_) => Err(BusinessTaskError(outcome).into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;
    use tokio::sync::oneshot;

    #[tokio::test]
    async fn old_generations_are_retired_by_id_even_when_the_same_key_returns_to_a() {
        let mut registry = RetainedTaskRegistry::<&str, &str, &str>::default();
        let [a, b, latest] = ["A", "B", "A"].map(|payload| {
            if let Some(previous) = registry.get("account") {
                previous.cancel.cancel();
            }
            let id = registry.allocate_id().expect("id");
            let (release, held) = oneshot::channel();
            let cancel = CancellationToken::new();
            let completion = registry.retain(
                id,
                "account",
                payload,
                cancel.clone(),
                tokio::spawn(async move {
                    held.await.expect("release original worker");
                    payload
                }),
            );
            (id, cancel, completion, release)
        });
        let (a_id, a_cancel, a, release_a) = a;
        let (b_id, b_cancel, b, release_b) = b;
        let (latest_id, latest_cancel, latest, release_latest) = latest;
        assert!(a_cancel.is_cancelled() && b_cancel.is_cancelled());
        assert!(!latest_cancel.is_cancelled());
        assert_eq!(registry.len(), 3);

        release_b.send(()).unwrap();
        assert_eq!(*b.join().await.unwrap(), "B");
        assert_eq!(registry.finished_ids(), vec![b_id]);
        assert!(registry.remove(b_id));
        release_a.send(()).unwrap();
        assert_eq!(*a.join().await.unwrap(), "A");
        assert_eq!(registry.finished_ids(), vec![a_id]);
        assert!(registry.remove(a_id));
        assert!(!registry.remove(a_id));
        assert_eq!(registry.len(), 1);
        assert!(Arc::ptr_eq(&registry.get("account").unwrap().task, &latest));
        assert_eq!(registry.payload(latest_id), Some(&"A"));
        assert_eq!(registry.begin_close().len(), 1);
        assert!(latest_cancel.is_cancelled());
        release_latest.send(()).unwrap();
        assert_eq!(*latest.join().await.unwrap(), "A");
    }

    #[tokio::test]
    async fn close_fences_admission_and_keeps_every_generation_after_timeout() {
        let mut registry = RetainedTaskRegistry::<u64, (), ()>::default();
        let releases = [(); 2].map(|()| {
            let id = registry.allocate_id().expect("id");
            let (release, held) = oneshot::channel();
            let cancel = CancellationToken::new();
            registry.retain(
                id,
                1,
                (),
                cancel.clone(),
                tokio::spawn(async move { held.await.expect("release worker") }),
            );
            (cancel, release)
        });
        let closing = registry.begin_close();
        assert!(registry.is_closing());
        assert!(registry.allocate_id().is_none());
        assert_eq!(closing.len(), 2);
        assert!(
            closing[0]
                .join_until(tokio::time::Instant::now())
                .await
                .is_none()
        );
        assert_eq!(registry.len(), 2);
        let retry = registry.begin_close();
        assert_eq!(retry.len(), 2);
        for ((original, retry), (cancel, release)) in closing.iter().zip(retry).zip(releases) {
            assert!(cancel.is_cancelled());
            assert!(Arc::ptr_eq(original, &retry));
            release.send(()).unwrap();
            retry
                .join_until(tokio::time::Instant::now() + Duration::from_secs(2))
                .await
                .expect("retry joins the original worker")
                .unwrap();
        }
    }

    #[tokio::test]
    async fn request_and_close_read_the_same_business_failure() {
        #[derive(Debug, thiserror::Error)]
        #[error("sentinel business failure {0}")]
        struct Failure(u32);

        let mut registry = RetainedTaskRegistry::<u64, ()>::default();
        let id = registry.allocate_id().unwrap();
        let (release, held) = oneshot::channel();
        let request = registry.retain(
            id,
            1,
            (),
            CancellationToken::new(),
            tokio::spawn(async move {
                held.await.unwrap();
                Err(Failure(729).into())
            }),
        );
        let shutdown = registry.begin_close().pop().unwrap();
        release.send(()).unwrap();
        let (first, second) = tokio::join!(request.join(), shutdown.join());
        let first = first.unwrap();
        let second = second.unwrap();
        assert!(Arc::ptr_eq(&first, &second));
        assert_eq!(
            second
                .as_ref()
                .as_ref()
                .unwrap_err()
                .downcast_ref::<Failure>()
                .unwrap()
                .0,
            729
        );
        for outcome in [first, second] {
            let error = business_task_result(Ok(outcome)).unwrap_err();
            assert_eq!(
                error
                    .chain()
                    .find_map(|cause| cause.downcast_ref::<Failure>())
                    .unwrap()
                    .0,
                729
            );
        }
    }

    #[test]
    fn identity_exhaustion_does_not_overwrite_the_active_generation() {
        let mut registry = RetainedTaskRegistry::<u8, (), ()> {
            next_id: u64::MAX,
            ..Default::default()
        };
        assert!(registry.allocate_id().is_none());
        assert!(registry.is_empty());
    }
}
