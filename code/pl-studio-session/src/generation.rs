//! The one registry and retained close task of a Session generation.

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use futures::FutureExt;
use tokio::sync::Notify;

use crate::{
    CloseAdmission, CloseLife, SessionId, SessionPhase, ThreadAssemblyError,
    shutdown::{ShutdownResources, close_generation},
};

pub type SessionCloseReport = Arc<Vec<(String, Arc<ThreadAssemblyError>)>>;

/// Physical resources of one backend-composed generation. Both operations are synchronous:
/// sealing runs under the registry lock, and fallback cancellation only in its final drop.
pub trait GenerationResources: Default + Send + 'static {
    fn seal(&mut self);
    fn cancel_on_drop(&mut self);
}

/// Owns one session identity, its single member/activation transaction lock, and its single
/// shared close completion. None of these can be recreated by a suspended waiter or an observer.
#[derive(Debug)]
pub struct GenerationRegistry<S: GenerationResources> {
    id: SessionId,
    state: Mutex<S>,
    pub changed: Notify,
    life: Mutex<CloseLife<SessionCloseReport>>,
}

impl<S: GenerationResources> GenerationRegistry<S> {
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

    fn life(&self) -> MutexGuard<'_, CloseLife<SessionCloseReport>> {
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

impl<S: GenerationResources> GenerationRegistry<S> {
    /// Admit or join the real generation close. A cancelled observer leaves the task and
    /// original report with this registry; a completed failure permits another attempt.
    pub async fn close_session(
        self: &Arc<Self>,
        resources: impl ShutdownResources<Error = ThreadAssemblyError> + Send + Sync + 'static,
    ) -> SessionCloseReport {
        let completion = {
            let mut life = self.life();
            match life.admit() {
                CloseAdmission::Running(completion) => completion,
                CloseAdmission::Closed(report) => return report,
                CloseAdmission::Start => {
                    self.state().seal();
                    let owner = Arc::clone(self);
                    let task = tokio::spawn(async move {
                        let report: SessionCloseReport = Arc::new(
                            close_generation(&resources)
                                .await
                                .into_iter()
                                .map(|(id, error)| (id, Arc::new(error)))
                                .collect(),
                        );
                        // Publish normal terminal state even if every waiter left.
                        owner.life().publish(report.clone(), report.is_empty());
                        report
                    });
                    let registry = Arc::downgrade(self);
                    let id = self.id.as_str().to_owned();
                    let completion = async move {
                        let report = match task.await {
                            Ok(report) => report,
                            Err(source) => Arc::new(vec![(
                                id,
                                Arc::new(ThreadAssemblyError::Resource {
                                    operation: "join session close task",
                                    source: Box::new(source),
                                }),
                            )]),
                        };
                        if let Some(registry) = registry.upgrade() {
                            registry.life().publish(report.clone(), report.is_empty());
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

impl<S: GenerationResources> Drop for GenerationRegistry<S> {
    fn drop(&mut self) {
        self.state().cancel_on_drop();
    }
}
