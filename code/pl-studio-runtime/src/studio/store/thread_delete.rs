//! A permanent deletion owns its frozen scope until the canonical directory commit.
use anyhow::{Context, Result, ensure};

use super::thread_archive::{RuntimeArchiveJournalEntry, RuntimeArchiveValidator};
use super::{StudioStore, object::PersistedStudioObject};
use pl_studio_session::archive::journal::ArchiveLeaseValidator;

pub(in crate::studio) use pl_studio_storage::thread_delete::{
    DeleteMember, DeletePhase, ThreadDeleteOperation,
};

impl StudioStore {
    /// Transfers only this root's original archive responsibility with the deletion seal.
    /// No cancellation or physical removal may precede this transaction's commit.
    pub(in crate::studio) async fn save_thread_removal_scope(
        &self,
        archive: &super::thread_archive::ThreadArchiveOperation,
        deletion: &ThreadDeleteOperation,
    ) -> Result<()> {
        use super::thread_archive::ArchiveScope;
        archive.validate(
            &archive.scope.key(),
            RuntimeArchiveValidator::validate_lease,
        )?;
        deletion.validate_owner(&deletion.root_id)?;
        ensure!(
            archive.scope == ArchiveScope::Thread(deletion.root_id.clone()),
            "delete archive scope mismatch"
        );
        let actual = archive
            .thread_ids()
            .into_iter()
            .collect::<std::collections::BTreeSet<_>>();
        ensure!(
            actual == deletion.thread_ids.iter().cloned().collect(),
            "delete archive member mismatch"
        );
        let workspace = &deletion
            .members
            .first()
            .context("delete scope is empty")?
            .identity
            .workspace_id;
        ensure!(
            deletion
                .members
                .iter()
                .all(|member| &member.identity.workspace_id == workspace),
            "delete scope crosses workspaces"
        );
        let scope = ArchiveScope::Workspace(workspace.clone());
        let tx = self.product().begin_thread_removal().await?;
        if let Some(entry) = tx
            .load_deletion_archive::<RuntimeArchiveJournalEntry>(&scope.key())
            .await?
        {
            let mut source = entry.operation;
            let before = source.thread_ids();
            source
                .members
                .retain(|member| member.root_id != deletion.root_id);
            source
                .private_members
                .retain(|member| member.identity.root_id != deletion.root_id);
            let remaining = source.thread_ids();
            let transferred = before
                .iter()
                .filter(|id| !remaining.contains(id))
                .collect::<Vec<_>>();
            ensure!(
                transferred
                    .iter()
                    .all(|id| deletion.thread_ids.contains(id)),
                "delete transfer lost an original archive member"
            );
            if !transferred.is_empty() {
                source
                    .worktrees
                    .retain(|entry| !transferred.contains(&&entry.lease.owner_thread_id));
                source.changed()?;
                source.validate(&scope.key(), RuntimeArchiveValidator::validate_lease)?;
                tx.save_archive(&scope.key(), &RuntimeArchiveJournalEntry::new(source))
                    .await?;
            }
        }
        let original = tx
            .has_archive::<RuntimeArchiveJournalEntry>(&archive.scope.key())
            .await?;
        let writable = !original
            || tx
                .load_deletion_archive::<RuntimeArchiveJournalEntry>(&archive.scope.key())
                .await?
                .is_some();
        if writable {
            tx.save_archive(
                &archive.scope.key(),
                &RuntimeArchiveJournalEntry::new(archive.clone()),
            )
            .await?;
        } else {
            // Unknown auxiliary bytes remain untouched. A known worktree requires its own
            // durable removal fence, which cannot be written over an undecodable owner.
            ensure!(
                archive.worktrees.is_empty(),
                "deletion worktree progress has no writable original owner"
            );
        }
        tx.save_deletion(deletion).await?;
        tx.commit().await?;
        Ok(())
    }

    pub(in crate::studio) async fn delete_thread_product_data(
        &self,
        operation: &ThreadDeleteOperation,
    ) -> Result<()> {
        ensure!(
            operation
                .members
                .iter()
                .all(|member| member.execution_deleted
                    && member.host_deleted
                    && member
                        .host_execution
                        .as_ref()
                        .is_none_or(|entry| entry.cleaned)),
            "delete phase precedes independent execution cleanup"
        );
        let tx = self.product().begin_thread_removal().await?;
        // A deletion already in Removing when this build starts may predate the
        // transfer transaction. Its published project projection still needs retirement.
        if let Some(member) = operation.members.first() {
            use super::thread_archive::{ArchivePhase, ArchiveScope};
            let scope = ArchiveScope::Workspace(member.identity.workspace_id.clone());
            if let Some(entry) = tx
                .load_deletion_archive::<RuntimeArchiveJournalEntry>(&scope.key())
                .await?
            {
                let mut source = entry.operation;
                let before = source.thread_ids().len();
                source
                    .members
                    .retain(|member| !operation.thread_ids.contains(&member.thread_id));
                source
                    .private_members
                    .retain(|member| !operation.thread_ids.contains(&member.identity.thread_id));
                if source.thread_ids().len() != before {
                    ensure!(
                        source.phase == ArchivePhase::Published,
                        "未完成的项目归档尚未转交原删除责任"
                    );
                    source.worktrees.retain(|entry| {
                        !operation.thread_ids.contains(&entry.lease.owner_thread_id)
                    });
                    source.changed()?;
                    source.validate(&scope.key(), RuntimeArchiveValidator::validate_lease)?;
                    tx.save_archive(&scope.key(), &RuntimeArchiveJournalEntry::new(source))
                        .await?;
                }
            }
        }
        tx.retire_thread_product_facts(operation).await?;
        tx.commit().await?;
        Ok(())
    }
}
