//! One published draft per attempt. Reading it never polls or wakes the network future.
use super::{ModelError, ModelStepOutput};
use crate::context::OpaquePayload;
use std::sync::{Arc, RwLock};

#[derive(Debug)]
pub struct ModelCallExit {
    pub result: Result<ModelStepOutput, ModelError>,
    pub current: Option<OpaquePayload>,
}

type ReadDraft = dyn Fn() -> Result<OpaquePayload, ModelError> + Send + Sync;

struct Published {
    attempt: String,
    read: RwLock<Box<ReadDraft>>,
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
        });
        (Self(shared.clone()), DraftPublisher(shared))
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
    }
}
