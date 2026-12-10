//! The one registry and retained close task of a Session generation.

use std::{
    future::Future,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
};

use futures::FutureExt;
use tokio::{sync::Notify, task::JoinError};

use crate::{CloseAdmission, CloseLife, SessionId, SessionPhase};

/// Physical resources of one backend-composed generation. Both operations are synchronous:
/// sealing runs under the registry lock, and fallback cancellation only in its final drop.
pub trait GenerationResources: Default + Send + 'static {
    fn seal(&mut self);
    fn cancel_on_drop(&mut self);
}

/// Owns one session identity, its single member/activation transaction lock, and its single
/// shared close completion. None of these can be recreated by a suspended waiter or an observer.
#[derive(Debug)]
pub struct GenerationRegistry<S: GenerationResources, R> {
    id: SessionId,
    state: Mutex<S>,
    pub changed: Notify,
    life: Mutex<CloseLife<R>>,
}

impl<S: GenerationResources, R> GenerationRegistry<S, R> {
    pub fn open(id: SessionId) -> Self {
        Self {
            id,
            state: Mutex::new(S::default()),
            changed: Notify::new(),
            life: Mutex::new(CloseLife::open()),
        }
    }

    pub fn id(&self) -> &SessionId {
        &self.id
    }

    pub fn state(&self) -> MutexGuard<'_, S> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn life(&self) -> MutexGuard<'_, CloseLife<R>> {
        self.life.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn phase(&self) -> SessionPhase {
        self.life().phase()
    }

    #[doc(hidden)]
    pub fn enter_closing(&self) {
        self.life().enter_closing();
    }
}

impl<S, R> GenerationRegistry<S, R>
where
    S: GenerationResources,
    R: Clone + Send + Sync + 'static,
{
    /// Admit or join the existing close task. The first caller seals admission and starts the
    /// cleanup. Dropping any wait does not stop it; a failed task must really finish before retry.
    pub async fn join_close<F>(
        self: &Arc<Self>,
        run: impl FnOnce() -> F + Send + 'static,
        join_failed: impl FnOnce(String, JoinError) -> R + Send + 'static,
        succeeded: fn(&R) -> bool,
    ) -> R
    where
        F: Future<Output = R> + Send + 'static,
    {
        let completion = {
            let mut life = self.life();
            match life.admit() {
                CloseAdmission::Running(completion) => completion,
                CloseAdmission::Closed(report) => return report,
                CloseAdmission::Start => {
                    self.state().seal();
                    let owner = Arc::clone(self);
                    let task = tokio::spawn(async move {
                        let report = run().await;
                        // Publish normal terminal state even if every waiter left.
                        owner.life().publish(report.clone(), succeeded(&report));
                        report
                    });
                    let registry = Arc::downgrade(self);
                    let id = self.id.as_str().to_owned();
                    let completion = async move {
                        let report = match task.await {
                            Ok(report) => report,
                            Err(source) => join_failed(id, source),
                        };
                        if let Some(registry) = registry.upgrade() {
                            registry.life().publish(report.clone(), succeeded(&report));
                        }
                        report
                    }
                    .boxed()
                    .shared();
                    life.install(completion.clone());
                    completion
                }
            }
        };
        completion.await
    }
}

impl<S: GenerationResources, R> Drop for GenerationRegistry<S, R> {
    fn drop(&mut self) {
        self.state().cancel_on_drop();
    }
}
