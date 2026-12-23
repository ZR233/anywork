//! The active extension pins paths in the same Thread journal as the live context.
//! A failed candidate may leave unreferenced nodes, never an active source pointer.
use super::compaction::receipt_error;
use any_agent::thread::current::RuntimeEpoch;
use any_agent::{
    context::{ContextSnapshot, OpaquePayload, ReplaceContext},
    model::{ModelError, ModelFailureKind},
    thread::extensions::{ExtensionMutation, ExtensionRecord},
};
use anyhow::Context;
use pl_model::runtime::ThreadModel;
use pl_studio_session::conversation_store::ConversationRegistry;
use pl_studio_storage::{current_file::CompactionPaths, current_writer::CurrentWriter};
use std::sync::Arc;

pub(super) const CHECKPOINT_SOURCE: &str = "studio.compaction.source";
const FORMAT: &str = "pl.studio.compaction.source";

#[derive(Clone, Default)]
pub(crate) struct CheckpointHistory(Option<(ConversationRegistry, String)>);

pub(crate) fn contains_checkpoint(context: &ContextSnapshot) -> bool {
    context
        .records
        .iter()
        .any(ThreadModel::is_native_checkpoint)
}

fn paths(source: &ExtensionRecord) -> anyhow::Result<Vec<CompactionPaths>> {
    let payload = &source.payload;
    anyhow::ensure!(
        payload.format() == FORMAT && payload.version() == 1,
        "unsupported compaction source"
    );
    Ok(serde_json::from_str(payload.content())?)
}

impl CheckpointHistory {
    pub(crate) fn new(owner: &ConversationRegistry, id: &str) -> Self {
        Self(Some((owner.clone(), id.to_owned())))
    }

    async fn writer(&self, epoch: RuntimeEpoch) -> Result<Arc<CurrentWriter>, ModelError> {
        let (registry, id) = self.0.as_ref().ok_or_else(missing_pair)?;
        registry
            .resident(id)
            .ok_or_else(missing_pair)?
            .registered_current_writer_for(epoch)
            .await
            .ok_or_else(missing_pair)
    }

    pub(super) async fn stage(
        &self,
        epoch: RuntimeEpoch,
        source: Option<&ExtensionRecord>,
        before: &ContextSnapshot,
        replacement: &ReplaceContext,
    ) -> Result<Option<ExtensionMutation>, ModelError> {
        if !replacement
            .records
            .iter()
            .any(ThreadModel::is_native_checkpoint)
        {
            return Ok(source.map(|entry| ExtensionMutation::Delete {
                id: CHECKPOINT_SOURCE.into(),
                expected_revision: entry.revision,
            }));
        }
        if self.0.is_none() {
            return Ok(None);
        }
        let writer = self.writer(epoch).await?;
        let mut chain = if contains_checkpoint(before) {
            source
                .map(paths)
                .transpose()
                .map_err(|_| missing_pair())?
                .unwrap_or_default()
        } else {
            Vec::new()
        };
        let after = ContextSnapshot {
            revision: before.revision.checked_add(1).ok_or_else(missing_pair)?,
            records: replacement.records.clone().into(),
        };
        let pair = writer
            .retain_compaction(before.clone(), after)
            .await
            .context("could not retain the original conversation before compaction")
            .map_err(|e| receipt_error(std::io::Error::other(e)))?;
        chain.push(pair);
        let payload = OpaquePayload::new(
            FORMAT,
            1,
            serde_json::to_string(&chain).map_err(receipt_error)?,
        )
        .map_err(receipt_error)?;
        Ok(Some(ExtensionMutation::Put {
            id: CHECKPOINT_SOURCE.into(),
            expected_revision: source.map(|entry| entry.revision),
            payload,
        }))
    }

    pub(super) async fn load(
        &self,
        epoch: RuntimeEpoch,
        source: Option<&ExtensionRecord>,
    ) -> Result<Vec<(ContextSnapshot, ContextSnapshot)>, ModelError> {
        let writer = self.writer(epoch).await?;
        let chain = paths(source.ok_or_else(missing_pair)?).map_err(|_| missing_pair())?;
        writer
            .restore_compactions(&chain)
            .await
            .map_err(|_| missing_pair())
    }
}

#[derive(Debug, thiserror::Error)]
#[error(
    "Could not rebuild the compressed conversation for the selected model. Original context preserved. Switch back to the original model, start a new session or restore context manually."
)]
struct RebuildError {
    #[source]
    cause: Option<Box<dyn std::error::Error + Send + Sync>>,
}

pub(super) fn missing_pair() -> ModelError {
    ModelError {
        context_recovery: None,
        kind: ModelFailureKind::IncompatibleContext,
        details: None,
        usage: Default::default(),
        source: Some(Box::new(RebuildError { cause: None })),
    }
}

pub(super) fn preserve_with_advice(mut error: ModelError) -> ModelError {
    // Keep classification and accounting, including cancellation. Only add advice
    // for an actual failed rebuild, not a user-requested cancellation.
    if error.kind != ModelFailureKind::Cancelled {
        error.source = Some(Box::new(RebuildError {
            cause: error.source.take(),
        }));
    }
    error
}
