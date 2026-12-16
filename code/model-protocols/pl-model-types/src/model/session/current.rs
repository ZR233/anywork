//! One published draft per attempt. Reading it never polls or wakes the network future.
use super::{ModelError, ModelStepOutput};
use crate::context::OpaquePayload;
use std::sync::{Arc, OnceLock, RwLock};
use tokio::sync::watch;

#[derive(Debug)]
pub struct ModelCallExit {
    pub result: Result<ModelStepOutput, ModelError>,
    pub current: Option<OpaquePayload>,
}

type ReadDraft = dyn Fn() -> Result<OpaquePayload, ModelError> + Send + Sync;

struct Published {
    attempt: String,
    read: RwLock<Box<ReadDraft>>,
    dirty: OnceLock<watch::Sender<u64>>,
}

#[derive(Clone)]
pub struct ModelDraft(Arc<Published>);
pub struct DraftPublisher(Arc<Published>);

impl std::fmt::Debug for ModelDraft {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("ModelDraft").field(&self.0.attempt).finish()
    }
}

impl ModelDraft {
    pub fn channel(attempt: &str, initial: OpaquePayload) -> (Self, DraftPublisher) {
        let shared = Arc::new(Published {
            attempt: attempt.to_owned(),
            read: RwLock::new(Box::new(move || Ok(initial.clone()))),
            dirty: OnceLock::new(),
        });
        (Self(shared.clone()), DraftPublisher(shared))
    }

    pub fn bind_dirty(&self, dirty: watch::Sender<u64>) {
        self.0
            .dirty
            .set(dirty)
            .expect("draft belongs to one model invocation");
    }

    pub fn read(&self, attempt: &str) -> Result<OpaquePayload, ModelError> {
        if self.0.attempt != attempt {
            return Err(ModelError {
                context_recovery: None,
                kind: super::ModelFailureKind::InvalidResponse,
                details: None,
                usage: Box::default(),
                source: Some(Box::new(std::io::Error::other(
                    "draft belongs to another attempt",
                ))),
            });
        }
        self.0
            .read
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)()
    }
}

impl DraftPublisher {
    pub fn publish(&self, value: OpaquePayload) {
        self.publish_reader(move || Ok(value.clone()));
    }

    /// The reader sees only local, already accepted state. It must not wait on model I/O.
    pub fn publish_reader(
        &self,
        read: impl Fn() -> Result<OpaquePayload, ModelError> + Send + Sync + 'static,
    ) {
        *self
            .0
            .read
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Box::new(read);
        self.mark_dirty();
    }

    pub fn mark_dirty(&self) {
        if let Some(dirty) = self.0.dirty.get() {
            dirty.send_modify(|revision| {
                *revision = revision.checked_add(1).expect("draft revision exhausted")
            });
        }
    }
}
