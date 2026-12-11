//! Host composition for Storage-owned allocation and removal.
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use anyhow::Result;
use pl_studio_storage::host_execution::HostExecutionStore;
use tokio_util::sync::CancellationToken;

use super::{
    StudioStore,
    thread_preparation::{PreparationIdentity, adapt_preparation_error},
};

pub(in crate::studio) use pl_studio_storage::host_execution::{
    HostExecutionAllocation, HostTempRemovalState, directory_exists, removal_may_have_started,
    remove_directory,
};

impl StudioStore {
    fn host_execution(&self) -> HostExecutionStore<'_> {
        self.product.host_execution()
    }

    pub(in crate::studio) async fn host_execution_allocation(
        &self,
        id: &str,
    ) -> Result<Option<HostExecutionAllocation>> {
        self.host_execution().host_execution_allocation(id).await
    }

    pub(in crate::studio) async fn host_temp_removals(
        &self,
        id: &str,
        allocation_id: &str,
    ) -> Result<BTreeMap<String, HostTempRemovalState>> {
        self.host_execution()
            .host_temp_removals(id, allocation_id)
            .await
    }

    pub(in crate::studio) async fn retain_host_temp_removal(
        &self,
        id: &str,
        allocation_id: &str,
        operation_id: &str,
    ) -> Result<()> {
        self.host_execution()
            .retain_host_temp_removal(id, allocation_id, operation_id)
            .await
    }

    pub(in crate::studio) async fn begin_host_temp_removal(
        &self,
        id: &str,
        allocation_id: &str,
        operation_id: &str,
    ) -> Result<()> {
        self.host_execution()
            .begin_host_temp_removal(id, allocation_id, operation_id)
            .await
    }

    pub(in crate::studio) async fn finish_host_temp_removal(
        &self,
        id: &str,
        allocation_id: &str,
        operation_id: &str,
    ) -> Result<()> {
        self.host_execution()
            .finish_host_temp_removal(id, allocation_id, operation_id)
            .await
    }

    pub(in crate::studio) async fn reconcile_absent_host_temp(
        &self,
        id: &str,
        allocation_id: &str,
    ) -> Result<()> {
        self.host_execution()
            .reconcile_absent_host_temp(id, allocation_id)
            .await
    }

    pub(in crate::studio) async fn begin_host_root_removal(
        &self,
        id: &str,
        allocation_id: &str,
    ) -> Result<()> {
        self.host_execution()
            .begin_host_root_removal(id, allocation_id)
            .await
    }

    pub(in crate::studio) async fn confirm_host_root_removal(
        &self,
        id: &str,
        allocation_id: &str,
    ) -> Result<()> {
        self.host_execution()
            .confirm_host_root_removal(id, allocation_id)
            .await
    }

    pub(in crate::studio) async fn prepare_host_execution_workspace(
        &self,
        identity: &PreparationIdentity,
        cancellation: &CancellationToken,
    ) -> Result<PathBuf> {
        self.host_execution()
            .prepare_host_execution_workspace(identity, cancellation, || {
                crate::studio::new_id("host-allocation")
            })
            .await
            .map_err(adapt_preparation_error)
    }

    pub(in crate::studio) async fn verify_host_execution_allocation(
        &self,
        identity: &PreparationIdentity,
        root: &Path,
        allocation_id: Option<&str>,
    ) -> Result<bool> {
        self.host_execution()
            .verify_host_execution_allocation(identity, root, allocation_id)
            .await
    }

    pub(in crate::studio) async fn remove_unpublished_host_execution(
        &self,
        id: &str,
    ) -> Result<()> {
        self.host_execution()
            .remove_unpublished_host_execution(id)
            .await
            .map_err(adapt_preparation_error)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sea_orm::ConnectionTrait;

    fn identity(id: &str) -> PreparationIdentity {
        PreparationIdentity {
            thread_id: id.into(),
            workspace_id: "allocation-workspace".into(),
            parent_id: None,
            root_id: id.into(),
        }
    }

    #[tokio::test]
    async fn incomplete_allocation_marker_keeps_the_original_owner_and_root() -> Result<()> {
        use super::super::thread_preparation::PreparationDisposition;
        for marker in [None, Some(b"{incomplete".as_slice())] {
            let store = StudioStore::open_memory().await?;
            let owner = identity("incomplete-host-marker");
            store
                .record_thread_preparation(owner.clone(), false)
                .await?;
            let root = store
                .product()
                .paths()
                .host_execution_workspace(&owner.workspace_id, &owner.thread_id)?;
            let allocation = HostExecutionAllocation {
                identity: owner.clone(),
                root: root.clone(),
                allocation_id: "original-intent".into(),
                revision: 1,
                allocated: false,
                removal_started: false,
                removed: false,
                temp_removals: Some(BTreeMap::new()),
            };
            store
                .host_execution()
                .save_host_allocation_for_test(&allocation)
                .await?;
            tokio::fs::create_dir_all(&root).await?;
            tokio::fs::write(root.join("sentinel"), b"interrupted allocation").await?;
            if let Some(bytes) = marker {
                tokio::fs::write(
                    root.join(pl_studio_storage::host_execution::HOST_OWNERSHIP_FILE_FOR_TEST),
                    bytes,
                )
                .await?;
            }
            assert!(
                store
                    .prepare_host_execution_workspace(&owner, &CancellationToken::new())
                    .await
                    .is_err()
            );
            store.confirm_preparation_stop(&owner.thread_id).await?;
            store
                .set_preparation_disposition(&owner.thread_id, PreparationDisposition::Remove)
                .await?;
            assert!(
                store
                    .remove_unpublished_host_execution(&owner.thread_id)
                    .await
                    .is_err()
            );
            assert!(
                store
                    .confirm_preparation_retirement(&owner.thread_id)
                    .await
                    .is_err()
            );
            let retained = store
                .host_execution_allocation(&owner.thread_id)
                .await?
                .unwrap();
            assert!(!retained.allocated && !retained.removal_started && !retained.removed);
            assert_eq!(
                tokio::fs::read(root.join("sentinel")).await?,
                b"interrupted allocation"
            );
            store.product().close().await?;
        }
        Ok(())
    }

    #[tokio::test]
    async fn legacy_allocation_without_temp_ledger_preserves_existing_targets() -> Result<()> {
        use super::super::thread_preparation::PreparationDisposition;
        let store = StudioStore::open_memory().await?;
        let owner = identity("legacy-host-ledger");
        store
            .record_thread_preparation(owner.clone(), false)
            .await?;
        let root = store
            .prepare_host_execution_workspace(&owner, &CancellationToken::new())
            .await?;
        tokio::fs::create_dir(root.join("temp")).await?;
        tokio::fs::write(root.join("temp/sentinel"), b"unproven original").await?;
        let mut allocation = store
            .host_execution_allocation(&owner.thread_id)
            .await?
            .unwrap();
        allocation.temp_removals = None;
        pl_studio_storage::studio_objects::checked_bump_revision(
            &mut allocation.revision,
            "legacy fixture",
        )?;
        store
            .host_execution()
            .save_host_allocation_for_test(&allocation)
            .await?;
        let error = store
            .prepare_host_execution_workspace(&owner, &CancellationToken::new())
            .await
            .expect_err("missing ledger cannot authorize reuse");
        assert!(format!("{error:#}").contains("temp operation ledger"));
        store.confirm_preparation_stop(&owner.thread_id).await?;
        store
            .set_preparation_disposition(&owner.thread_id, PreparationDisposition::Remove)
            .await?;
        let error = store
            .remove_unpublished_host_execution(&owner.thread_id)
            .await
            .expect_err("missing ledger cannot authorize removal");
        assert!(format!("{error:#}").contains("temp operation ledger"));
        assert_eq!(
            tokio::fs::read(root.join("temp/sentinel")).await?,
            b"unproven original"
        );
        assert!(
            store
                .confirm_preparation_retirement(&owner.thread_id)
                .await
                .is_err()
        );
        store.product().close().await?;
        Ok(())
    }

    #[tokio::test]
    async fn preexisting_host_root_and_legacy_journal_never_acquire_deletion_authority()
    -> Result<()> {
        let store = StudioStore::open_memory().await?;
        let owner = identity("unowned-host-root");
        store
            .record_thread_preparation(owner.clone(), false)
            .await?;
        let root = store
            .product()
            .paths()
            .host_execution_workspace(&owner.workspace_id, &owner.thread_id)?;
        tokio::fs::create_dir_all(root.join("temp")).await?;
        tokio::fs::write(root.join("temp/sentinel"), b"unowned original").await?;
        assert!(
            store
                .prepare_host_execution_workspace(&owner, &CancellationToken::new())
                .await
                .is_err()
        );
        assert!(
            store
                .host_execution_allocation(&owner.thread_id)
                .await?
                .is_none()
        );
        let legacy: super::super::thread_archive::HostExecutionCleanup =
            serde_json::from_value(serde_json::json!({
                "root":root, "removalStarted":false, "cleaned":false
            }))?;
        assert!(legacy.allocation_id.is_none());
        assert!(
            store
                .verify_host_execution_allocation(
                    &owner,
                    &legacy.root,
                    legacy.allocation_id.as_deref()
                )
                .await
                .is_err()
        );
        assert_eq!(
            tokio::fs::read(root.join("temp/sentinel")).await?,
            b"unowned original"
        );
        store.product().close().await?;
        Ok(())
    }

    #[tokio::test]
    async fn allocation_requires_durable_intent_and_cleans_a_failed_completion_by_its_owner()
    -> Result<()> {
        use super::super::thread_preparation::PreparationDisposition;
        let store = StudioStore::open_memory().await?;
        let owner = identity("failed-host-allocation");
        store
            .record_thread_preparation(owner.clone(), false)
            .await?;
        let root = store
            .product()
            .paths()
            .host_execution_workspace(&owner.workspace_id, &owner.thread_id)?;
        store
            .database()
            .execute_unprepared(
                "CREATE TRIGGER reject_host_intent BEFORE INSERT ON studio_objects
             WHEN NEW.object_kind='hostExecutionAllocation'
             BEGIN SELECT RAISE(ABORT,'intent unavailable'); END",
            )
            .await?;
        assert!(
            store
                .prepare_host_execution_workspace(&owner, &CancellationToken::new())
                .await
                .is_err()
        );
        assert!(
            !root.exists(),
            "physical allocation preceded its durable owner"
        );
        store
            .database()
            .execute_unprepared("DROP TRIGGER reject_host_intent")
            .await?;
        store
            .database()
            .execute_unprepared(
                "CREATE TRIGGER reject_host_allocated BEFORE UPDATE ON studio_objects
             WHEN NEW.object_kind='hostExecutionAllocation'
              AND json_extract(NEW.payload_json,'$.allocated')=1
             BEGIN SELECT RAISE(ABORT,'allocation ACK unavailable'); END",
            )
            .await?;
        assert!(
            store
                .prepare_host_execution_workspace(&owner, &CancellationToken::new())
                .await
                .is_err()
        );
        assert!(root.is_dir());
        let allocation = store
            .host_execution_allocation(&owner.thread_id)
            .await?
            .unwrap();
        assert!(!allocation.allocated);
        assert!(
            store
                .verify_host_execution_allocation(&owner, &root, Some(&allocation.allocation_id))
                .await?
        );
        assert!(
            store
                .verify_host_execution_allocation(&owner, &root, None)
                .await
                .is_err(),
            "an old journal without allocation evidence adopted an existing allocation"
        );
        store
            .database()
            .execute_unprepared("DROP TRIGGER reject_host_allocated")
            .await?;
        store.confirm_preparation_stop(&owner.thread_id).await?;
        assert!(
            store
                .confirm_preparation_retirement(&owner.thread_id)
                .await
                .is_err(),
            "generic close retired an outstanding allocation in Pending disposition"
        );
        store
            .set_preparation_disposition(&owner.thread_id, PreparationDisposition::Remove)
            .await?;
        assert!(
            store
                .confirm_preparation_retirement(&owner.thread_id)
                .await
                .is_err()
        );
        store
            .remove_unpublished_host_execution(&owner.thread_id)
            .await?;
        store
            .confirm_preparation_retirement(&owner.thread_id)
            .await?;
        assert!(!root.exists());
        assert!(
            store
                .thread_preparation(&owner.thread_id)
                .await?
                .unwrap()
                .retired
        );
        store.product().close().await?;
        Ok(())
    }
}
