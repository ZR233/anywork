use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
};

use anyhow::{Context, Result, ensure};
use tokio_util::{sync::CancellationToken, task::TaskTracker};

use crate::{ComposerAttachmentSource, StudioError, StudioRuntime};

const MAX_STAGED_OPERATIONS: usize = 64;
pub const MAX_COMPOSER_ATTACHMENTS: usize = 256;

#[derive(Clone, Default)]
pub(in crate::studio::runtime) struct AttachmentStaging {
    operations: Arc<Mutex<HashMap<String, Stage>>>,
    publications: TaskTracker,
}

#[derive(Default)]
struct Stage {
    lease: Option<Arc<()>>,
    submitting: bool,
    cancellation: CancellationToken,
    acp_admission: Option<pl_acp::session::UserPromptAdmission>,
}

impl Stage {
    fn cancel(&self) -> bool {
        if let Some(admission) = &self.acp_admission {
            return admission.cancel();
        }
        self.cancellation.cancel();
        true
    }
}

pub(in crate::studio::runtime) struct Operation {
    staging: AttachmentStaging,
    id: String,
    lease: Arc<()>,
    pub(in crate::studio::runtime) cancellation: CancellationToken,
}

impl Operation {
    fn owns(&self, stage: &Stage) -> bool {
        stage
            .lease
            .as_ref()
            .is_some_and(|lease| Arc::ptr_eq(lease, &self.lease))
    }

    pub(in crate::studio::runtime) fn start(
        &self,
        inputs: &[ComposerAttachmentSource],
    ) -> Result<()> {
        let mut stages = self.staging.operations.lock().unwrap();
        ensure!(
            !self.cancellation.is_cancelled(),
            any_agent::thread::ThreadError::Cancelled
        );
        let stage = stages
            .get_mut(&self.id)
            .filter(|stage| self.owns(stage))
            .context("ACP Composer reservation is no longer active")?;
        validate_attachment_count(inputs)?;
        stage.submitting = true;
        Ok(())
    }
}

impl Drop for Operation {
    fn drop(&mut self) {
        self.cancellation.cancel();
        let mut stages = self.staging.operations.lock().unwrap();
        let removed = if stages.get(&self.id).is_some_and(|stage| self.owns(stage)) {
            stages.remove(&self.id)
        } else {
            None
        };
        drop(stages);
        drop(removed);
    }
}

impl AttachmentStaging {
    pub(in crate::studio::runtime) fn begin(
        &self,
        id: &str,
        inputs: &[ComposerAttachmentSource],
    ) -> Result<Operation> {
        self.begin_operation(id, Some(inputs), |_| ())
            .map(|(operation, ())| operation)
    }

    pub(in crate::studio::runtime) fn begin_acp(
        &self,
        id: &str,
        inputs: Option<&[ComposerAttachmentSource]>,
    ) -> Result<(Operation, pl_acp::session::UserPromptAdmission)> {
        self.begin_operation(id, inputs, |stage| {
            let admission = pl_acp::session::UserPromptAdmission::new(stage.cancellation.clone());
            stage.acp_admission = Some(admission.clone());
            admission
        })
    }

    fn begin_operation<T>(
        &self,
        id: &str,
        inputs: Option<&[ComposerAttachmentSource]>,
        attach: impl FnOnce(&mut Stage) -> T,
    ) -> Result<(Operation, T)> {
        validate_operation_id(id)?;
        let mut stages = self.operations.lock().unwrap();
        ensure!(!self.publications.is_closed(), "Studio is shutting down");
        ensure!(
            !stages.contains_key(id) && stages.len() < MAX_STAGED_OPERATIONS,
            StudioError::invalid_argument(if stages.contains_key(id) {
                "该附件操作正在提交。"
            } else {
                "暂存操作已达到上限。"
            })
        );
        if let Some(inputs) = inputs {
            validate_attachment_count(inputs)?;
        }
        let stage = stages.entry(id.to_owned()).or_default();
        let lease = Arc::new(());
        stage.lease = Some(lease.clone());
        stage.submitting = inputs.is_some();
        let admission = attach(stage);
        Ok((
            Operation {
                staging: self.clone(),
                id: id.to_owned(),
                lease,
                cancellation: stage.cancellation.clone(),
            },
            admission,
        ))
    }

    fn cancel(&self, id: &str) -> bool {
        if validate_operation_id(id).is_err() {
            return false;
        }
        let mut stages = self.operations.lock().unwrap();
        let Some(stage) = stages.get(id) else {
            return false;
        };
        if !stage.cancel() {
            return false;
        }
        let removed = if stage.submitting {
            None
        } else {
            stages.remove(id)
        };
        drop(stages);
        drop(removed);
        true
    }

    pub(in crate::studio::runtime) fn close(&self) {
        let mut stages = self.operations.lock().unwrap();
        self.publications.close();
        for stage in stages.values() {
            stage.cancel();
        }
        // In-flight submissions retain ownership until their preparation or commit finishes.
        let idle: Vec<_> = stages
            .iter()
            .filter(|(_, stage)| !stage.submitting)
            .map(|(id, _)| id.clone())
            .collect();
        let removed: Vec<_> = idle.iter().filter_map(|id| stages.remove(id)).collect();
        drop(stages);
        drop(removed);
    }

    /// Once registered, publication owns the catalog write, the actor receipt and any rollback.
    /// Dropping the RPC waiter cannot strand a catalog transaction halfway through.
    pub(in crate::studio::runtime) fn spawn_publication<T: Send + 'static>(
        &self,
        operation: impl Future<Output = Result<T>> + Send + 'static,
    ) -> Result<tokio::task::JoinHandle<Result<T>>> {
        let _admission = self.operations.lock().unwrap();
        ensure!(!self.publications.is_closed(), "Studio is shutting down");
        Ok(self.publications.spawn(operation))
    }

    pub(in crate::studio::runtime) async fn close_and_wait_for_publications(&self) {
        self.close();
        self.publications.wait().await;
    }
}

fn validate_attachment_count(inputs: &[ComposerAttachmentSource]) -> Result<()> {
    ensure!(
        inputs.len() <= MAX_COMPOSER_ATTACHMENTS,
        StudioError::invalid_argument("该操作的附件数超出限制。")
    );
    Ok(())
}

impl StudioRuntime {
    /// Cancels a Composer operation already registered by this runtime.
    pub fn cancel_composer_operation(&self, operation_id: &str) -> bool {
        self.composer_staging.cancel(operation_id)
    }
}

pub(in crate::studio::runtime) fn validate_operation_id(id: &str) -> Result<()> {
    ensure!(
        !id.trim().is_empty() && id.len() <= 256 && !id.chars().any(char::is_control),
        StudioError::invalid_argument("附件操作标识无效。")
    );
    Ok(())
}
