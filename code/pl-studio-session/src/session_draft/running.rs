//! Owns the one in-flight first input per Thread until publication actually ends.
use super::DraftStart;
use crate::composer_staging::AttachmentStaging;
use anyhow::{Context, Result, ensure};
use pl_protocol::ThreadId;
use pl_studio_protocol::{AcpBusinessFailure, DraftStartRequest, StudioError, StudioErrorCode};
use std::{
    future::Future,
    sync::{Arc, Mutex, PoisonError},
};

#[derive(Clone, Default)]
pub struct RunningStarts(Arc<Mutex<std::collections::HashMap<ThreadId, Arc<DraftStart>>>>);

pub(super) type StartOutcome = Result<Box<dyn std::any::Any + Send + Sync>, Arc<anyhow::Error>>;

fn shared_start_error(error: Arc<anyhow::Error>) -> anyhow::Error {
    if let Some(error) = error.downcast_ref::<AcpBusinessFailure>() {
        return error.clone().into();
    }
    if let Some(error) = error.downcast_ref::<StudioError>() {
        return error.clone().into();
    }
    crate::error::shared_session_error(error)
}

pub enum StartClaim {
    New(RunningStart),
    Existing(Arc<DraftStart>),
}

pub struct RunningStart {
    running: RunningStarts,
    start: Arc<DraftStart>,
}

impl Drop for RunningStart {
    fn drop(&mut self) {
        self.running
            .0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&self.start.request().thread_id);
        self.start.finished.cancel();
    }
}

impl RunningStarts {
    pub fn active(&self, id: &ThreadId) -> Option<Arc<DraftStart>> {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(id)
            .cloned()
    }

    pub fn is_active(&self, id: &ThreadId) -> bool {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .contains_key(id)
    }

    pub fn ensure_first_input_admission(
        &self,
        thread_id: &str,
        first: Option<&DraftStart>,
    ) -> Result<()> {
        let running = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        ensure!(
            !running
                .values()
                .find(|start| start.request().thread_id.as_str() == thread_id)
                .is_some_and(|start| {
                    !first.is_some_and(|first| std::ptr::eq(first, start.as_ref()))
                }),
            StudioError::new(
                StudioErrorCode::Busy,
                "first input is being submitted",
                true
            )
        );
        Ok(())
    }

    pub fn cancel(&self, request: &DraftStartRequest) -> bool {
        let running = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let Some(start) = running
            .get(&request.thread_id)
            .filter(|start| start.request() == request)
        else {
            return false;
        };
        start.cancellation().cancel();
        true
    }

    pub fn claim(&self, start: Arc<DraftStart>) -> Result<StartClaim> {
        use std::collections::hash_map::Entry;
        let mut running = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        match running.entry(start.request().thread_id.clone()) {
            Entry::Occupied(entry) => {
                let current = entry.get();
                ensure!(
                    current.request() == start.request(),
                    StudioError::new(
                        StudioErrorCode::Busy,
                        "another first input is running",
                        true,
                    )
                );
                ensure!(
                    current.fingerprint == start.fingerprint,
                    StudioError::new(
                        StudioErrorCode::Conflict,
                        "first input request content changed",
                        false,
                    )
                );
                Ok(StartClaim::Existing(current.clone()))
            }
            Entry::Vacant(entry) => {
                entry.insert(start.clone());
                Ok(StartClaim::New(RunningStart {
                    running: self.clone(),
                    start,
                }))
            }
        }
    }
}

impl StartClaim {
    pub async fn run<T: Clone + Send + Sync + 'static>(
        self,
        staging: &AttachmentStaging,
        command: impl Future<Output = Result<T>> + Send + 'static,
    ) -> Result<T> {
        match self {
            StartClaim::New(owner) => {
                staging
                    // Keep the tracked future's inline frame small; TaskTracker wraps this
                    // future before polling it, and the first-input owner captures large state.
                    .spawn_publication(Box::pin(async move {
                        match command.await {
                            Ok(value) => {
                                let shared: Box<dyn std::any::Any + Send + Sync> =
                                    Box::new(value.clone());
                                let _ = owner.start.outcome.set(Ok(shared));
                                Ok(value)
                            }
                            Err(error) => {
                                let error = Arc::new(error);
                                let _ = owner.start.outcome.set(Err(error.clone()));
                                Err(shared_start_error(error))
                            }
                        }
                    }))?
                    .await?
            }
            StartClaim::Existing(attempt) => {
                attempt.finished.cancelled().await;
                match attempt
                    .outcome
                    .get()
                    .context("first input owner stopped before returning its result")?
                {
                    Ok(value) => value
                        .downcast_ref::<T>()
                        .cloned()
                        .context("first input result type changed"),
                    Err(error) => Err(shared_start_error(error.clone())),
                }
            }
        }
    }
}
