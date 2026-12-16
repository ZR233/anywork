use super::{CurrentError, RuntimeEpoch, ThreadCurrent};
use crate::thread::{AgentHost, LoopEvent, ThreadError, cold::ColdStoreError};
use futures::future::BoxFuture;
use std::{fmt, future::Future, sync::Arc};
use tokio::sync::oneshot;

/// Host port to the serialized Current writer. The callback should capture a weak writer handle.
/// The first callback must acknowledge the published call batch before dispatch.
/// The second handles process receipts independently of any individual Process waiter.
/// The writer reports the definitive outcome through `AgentHost::finish_process_observation_save`
/// before starting another write. The callback can be dropped once the owner has that outcome.
#[derive(Clone)]
pub struct ExecutionPersistence {
    dispatch: Arc<dyn Fn(u64) -> SaveFuture + Send + Sync>,
    save: Arc<dyn Fn(ProcessObservationSave) -> SaveFuture + Send + Sync>,
}

type SaveFuture = BoxFuture<'static, Result<(), Arc<ColdStoreError>>>;

impl ExecutionPersistence {
    pub fn new<F, Fut, D, Ack>(dispatch: D, callback: F) -> Self
    where
        D: Fn(u64) -> Ack + Send + Sync + 'static,
        Ack: Future<Output = Result<(), Arc<ColdStoreError>>> + Send + 'static,
        F: Fn(ProcessObservationSave) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Result<(), Arc<ColdStoreError>>> + Send + 'static,
    {
        Self {
            dispatch: Arc::new(move |revision| Box::pin(dispatch(revision))),
            save: Arc::new(move |save| Box::pin(callback(save))),
        }
    }

    pub(in crate::thread) fn before_dispatch(&self, revision: u64) -> SaveFuture {
        (self.dispatch)(revision)
    }

    pub(in crate::thread) async fn save(
        &self,
        token: ProcessObservationSave,
    ) -> Result<(), Arc<ColdStoreError>> {
        (self.save)(token).await
    }
}

impl fmt::Debug for ExecutionPersistence {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ExecutionPersistence")
            .finish_non_exhaustive()
    }
}

/// In-memory authority to prepare one Process observation with its original notice intact.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProcessObservationSave {
    pub(in crate::thread) epoch: RuntimeEpoch,
    pub(in crate::thread) revision: u64,
    pub(in crate::thread) pid: String,
    pub(in crate::thread) nonce: u64,
    pub(in crate::thread) receiver: Option<ProcessReceiver>,
}

/// Identifies the particular installed return. Its enclosing notice holds the original
/// Process Task (including the reliable result's call ID).
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(in crate::thread) struct ProcessReceiver {
    pub(in crate::thread) program: String,
    pub(in crate::thread) wait: u64,
}

impl ProcessObservationSave {
    pub fn epoch(&self) -> RuntimeEpoch {
        self.epoch
    }

    pub fn revision(&self) -> u64 {
        self.revision
    }

    pub fn pid(&self) -> &str {
        &self.pid
    }

    pub fn nonce(&self) -> u64 {
        self.nonce
    }
}

impl ThreadCurrent {
    /// Builds the writer's private replacement. Ordinary concurrent captures retain
    /// the original notice until this exact replacement has been confirmed.
    pub fn apply_process_observation_save(
        &mut self,
        save: &ProcessObservationSave,
    ) -> Result<(), CurrentError> {
        self.validate_process_observation_save(save)?;
        if let Some(receiver) = &save.receiver {
            let notice = self
                .state
                .pending_process_notices
                .iter_mut()
                .find(|notice| notice.task.id == save.pid())
                .ok_or(CurrentError::InvalidIdentity)?;
            notice.received_by = Some(receiver.clone());
        }
        Ok(())
    }

    /// This owner's latest dirty revision that retired a notice received by a live waiter.
    /// The writer confirms a replacement error until its saved revision covers this change.
    pub fn last_process_observation_revision(&self) -> Option<u64> {
        self.state.last_process_observation_revision
    }

    /// Verifies the preparation snapshot. Until a waiter receives the successful verdict,
    /// cold recovery must be able to deliver this exact notice even after atomic replacement.
    pub fn validate_process_observation_save(
        &self,
        save: &ProcessObservationSave,
    ) -> Result<(), CurrentError> {
        if self.saved_runtime_epoch != save.epoch
            || self.snapshot_revision < save.revision
            || self.state.process_observation_saves.get(save.pid()) != Some(save)
            || !self
                .state
                .pending_process_notices
                .iter()
                .any(|notice| notice.task.id == save.pid())
        {
            return Err(CurrentError::InvalidIdentity);
        }
        Ok(())
    }
}

impl AgentHost {
    /// Installs the Current writer port once for this physical owner.
    /// Attach before starting Programs so their observations use the writer.
    pub async fn attach_execution_persistence(
        &self,
        persistence: ExecutionPersistence,
    ) -> Result<(), ThreadError> {
        let (reply, response) = oneshot::channel();
        self.events
            .send(LoopEvent::AttachExecutionPersistence { persistence, reply })
            .await
            .map_err(|_| ThreadError::Closed)?;
        response.await.map_err(|_| ThreadError::Closed)?
    }

    /// Seals one save after capture and verification, immediately before the atomic write.
    /// A false receipt means the writer must discard the prepared copy.
    pub async fn admit_process_observation_save(
        &self,
        save: ProcessObservationSave,
    ) -> Result<bool, ThreadError> {
        if save.epoch != self.runtime_epoch || self.final_current.borrow().is_some() {
            return Ok(false);
        }
        let (reply, response) = oneshot::channel();
        if self
            .events
            .send(LoopEvent::AdmitProcessObservationSave { save, reply })
            .await
            .is_ok()
            && let Ok(result) = response.await
        {
            return result;
        }
        if self.final_current.borrow().is_some() {
            Ok(false)
        } else {
            Err(ThreadError::Closed)
        }
    }

    /// Records the definitive write outcome before the writer handles another save.
    /// A successful outcome requires a previously sealed token. A failure preserves the notice
    /// and may be reported before sealing. Completed or stale tokens are ignored.
    pub async fn finish_process_observation_save(
        &self,
        save: ProcessObservationSave,
        result: Result<(), Arc<ColdStoreError>>,
    ) -> Result<(), ThreadError> {
        if save.epoch != self.runtime_epoch || self.final_current.borrow().is_some() {
            return Ok(());
        }
        let (reply, response) = oneshot::channel();
        if self
            .events
            .send(LoopEvent::FinishProcessObservationSave {
                save,
                result,
                reply,
            })
            .await
            .is_ok()
            && let Ok(result) = response.await
        {
            return result;
        }
        if self.final_current.borrow().is_some() {
            Ok(())
        } else {
            Err(ThreadError::Closed)
        }
    }
}
