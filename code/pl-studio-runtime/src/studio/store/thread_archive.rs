//! Runtime's exact lexical Worktree check for the shared archive journal.
use super::StudioStore;
use crate::studio::worktree::worktree_lease::{WorktreeLease, WorktreeLeasePhysical};
use anyhow::Result;
use pl_studio_session::archive::journal::{ArchiveJournalEntry, ArchiveLeaseValidator};
pub(in crate::studio) use pl_studio_session::archive::journal::{
    ArchiveMember, ArchivePhase, ArchiveScope, HostExecutionCleanup, ThreadArchiveOperation,
};

pub(in crate::studio) struct RuntimeArchiveValidator;
impl ArchiveLeaseValidator for RuntimeArchiveValidator {
    fn validate_lease(lease: &WorktreeLease) -> Result<()> {
        Ok(lease.validate_identity()?)
    }
}

pub(in crate::studio) type RuntimeArchiveJournalEntry =
    ArchiveJournalEntry<RuntimeArchiveValidator>;

impl StudioStore {
    pub(in crate::studio) async fn thread_archive(
        &self,
        scope: &ArchiveScope,
    ) -> Result<Option<ThreadArchiveOperation>> {
        self.product()
            .load_product_object::<RuntimeArchiveJournalEntry>(&scope.key())
            .await
            .map(|entry| entry.map(|entry| entry.operation))
            .map_err(crate::studio::startup::input_error)
    }

    pub(in crate::studio) async fn save_thread_archive(
        &self,
        operation: &ThreadArchiveOperation,
    ) -> Result<()> {
        operation.validate(
            &operation.scope.key(),
            RuntimeArchiveValidator::validate_lease,
        )?;
        self.product()
            .save_product_object(
                &operation.scope.key(),
                &RuntimeArchiveJournalEntry::new(operation.clone()),
            )
            .await
    }

    #[cfg(test)]
    pub(in crate::studio) async fn thread_archives(&self) -> Result<Vec<ThreadArchiveOperation>> {
        Ok(self
            .product()
            .list_product_objects::<RuntimeArchiveJournalEntry>()
            .await?
            .into_iter()
            .map(|entry| entry.operation)
            .collect())
    }
}

#[cfg(test)]
mod host_intent_tests {
    use super::*;

    #[test]
    fn archive_conversion_and_repeated_delete_freeze_preserve_the_original_fences() -> Result<()> {
        let root = tempfile::tempdir()?;
        let archived: HostExecutionCleanup = serde_json::from_value(serde_json::json!({
            "root": root.path(), "allocationId": "original-allocation",
            "removalStarted": true, "cleaned": false
        }))?;
        let mut deletion = archived.for_delete();
        let temp = deletion.archive_temp_intent.as_ref().unwrap();
        assert!(temp.removal_started && !temp.cleaned);
        assert!(!deletion.removal_started && !deletion.cleaned);
        deletion.removal_started = true;
        let restored = deletion.for_delete();
        assert!(
            restored.removal_started && !restored.cleaned,
            "refreezing an existing delete reset its whole-root intent"
        );
        let temp = restored.archive_temp_intent.as_ref().unwrap();
        assert!(temp.removal_started && !temp.cleaned);
        assert_eq!(restored.allocation_id, archived.allocation_id);
        Ok(())
    }
}
