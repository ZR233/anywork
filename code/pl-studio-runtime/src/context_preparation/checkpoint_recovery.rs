//! Read only authoritative before/after pairs from the current Thread incarnation.

use any_agent::{
    context::{ContextContent, ContextRecord, ContextSnapshot},
    model::{ModelError, ModelFailureKind},
    thread::{ContextReplacement, ContextReplacementReason},
};
use std::sync::{PoisonError, Weak};

use crate::session::NativeResources;

fn is_checkpoint(record: &ContextRecord) -> bool {
    record.content.iter().any(|content| {
        matches!(content, ContextContent::Opaque { payload } if payload.format() == "pl.model.compaction")
    })
}

pub(crate) fn contains_checkpoint(context: &ContextSnapshot) -> bool {
    context.records.iter().any(is_checkpoint)
}

fn matching_pair<'a>(
    active: &ContextSnapshot,
    history: impl Iterator<Item = &'a ContextReplacement>,
) -> Option<(ContextSnapshot, ContextSnapshot)> {
    let mut checkpoints = active.records.iter().filter(|record| is_checkpoint(record));
    let checkpoint = checkpoints.next()?;
    if checkpoints.next().is_some() {
        return None;
    }
    let mut candidates = history.filter(|pair| {
        pair.reason == ContextReplacementReason::Compaction
            && pair.current.revision <= active.revision
            && pair
                .current
                .records
                .iter()
                .any(|record| record == checkpoint)
    });
    let pair = candidates.next()?;
    candidates
        .next()
        .is_none()
        .then(|| (pair.previous.clone(), pair.current.clone()))
}

pub(super) async fn retained_pair(
    resources: &Weak<NativeResources>,
    active: &ContextSnapshot,
) -> Option<(ContextSnapshot, ContextSnapshot)> {
    let scope = resources.upgrade()?;
    let thread = scope
        .observations
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .last()?
        .thread()
        .clone();
    let effects = thread.effects().await.ok()?;
    // A journal's detached paths do not prove which two revisions formed a
    // compaction. Never guess a predecessor or reconstruct one from visible text.
    matching_pair(
        active,
        effects.iter().flat_map(|batch| batch.replacements.iter()),
    )
}

#[derive(Debug, thiserror::Error)]
#[error(
    "ChatGPT could not rebuild the old checkpoint. Original context preserved; start a new session or restore context manually."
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

#[cfg(test)]
mod tests {
    use super::*;
    use any_agent::context::{ContextSource, OpaquePayload};

    fn context(revision: u64, content: ContextContent) -> ContextSnapshot {
        ContextSnapshot {
            revision,
            records: vec![ContextRecord {
                id: "record".into(),
                turn_id: None,
                source: ContextSource::Runtime {
                    source_id: "model.compaction".into(),
                },
                content: vec![content],
                tool_calls: Default::default(),
                tool_data: Default::default(),
            }]
            .into(),
        }
    }

    #[test]
    fn only_the_committed_pair_carrying_the_active_checkpoint_is_selected() {
        let before = context(
            2,
            ContextContent::Text {
                text: "prior context".into(),
            },
        );
        let checkpoint = |content| ContextContent::Opaque {
            payload: OpaquePayload::new("pl.model.compaction", 1, content).unwrap(),
        };
        let after = context(3, checkpoint("retained-checkpoint-fixture"));
        let active = ContextSnapshot {
            revision: 4,
            records: after.records.clone(),
        };
        let mut unrelated = ContextReplacement {
            reason: ContextReplacementReason::Compaction,
            previous: before.clone(),
            current: context(3, checkpoint("other-checkpoint-fixture")),
            previous_private_context: None,
        };
        let pair = ContextReplacement {
            current: after,
            ..unrelated.clone()
        };
        let (retained_before, retained_after) =
            matching_pair(&active, [&unrelated, &pair].into_iter()).unwrap();
        assert_eq!(retained_before.revision, 2);
        assert_eq!(retained_after.revision, 3);
        assert_eq!(retained_after.records, active.records);
        assert!(matching_pair(&active, [&unrelated].into_iter()).is_none());
        assert!(matching_pair(&active, [&pair, &pair].into_iter()).is_none());
        unrelated.current = pair.current.clone();
        unrelated.reason = ContextReplacementReason::Rebuild;
        assert!(matching_pair(&active, [&unrelated].into_iter()).is_none());
    }
}
