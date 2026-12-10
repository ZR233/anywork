//! Host orchestration for the Storage-owned preparation records.
use anyhow::{Result, ensure};
use pl_studio_storage::thread_preparation::PreparationStorageError;

use super::StudioStore;
use crate::studio::{
    session_data_error::SessionDataError, worktree::worktree_lease::WorkspaceIdentity,
};

pub(crate) use pl_studio_storage::thread_preparation::{
    PreparationBinding, PreparationDisposition, PreparationIdentity, PreparationRemovalProgress,
    PreparationSave, ThreadPreparationRecord,
};

pub(super) fn adapt_preparation_error(error: anyhow::Error) -> anyhow::Error {
    match error.downcast::<PreparationStorageError>() {
        Ok(error) => SessionDataError::PreparationStorage(error.0).into(),
        Err(error) => error,
    }
}

impl StudioStore {
    pub(crate) async fn thread_preparation(
        &self,
        id: &str,
    ) -> Result<Option<ThreadPreparationRecord>> {
        self.product
            .thread_preparation(id)
            .await
            .map_err(adapt_preparation_error)
    }

    pub(crate) async fn thread_preparation_for_deletion(
        &self,
        id: &str,
    ) -> Result<Option<ThreadPreparationRecord>> {
        self.product.thread_preparation_for_deletion(id).await
    }

    pub(in crate::studio) async fn begin_deletion_preparation(
        &self,
        identity: PreparationIdentity,
        published: bool,
    ) -> Result<()> {
        self.product
            .begin_deletion_preparation(identity, published)
            .await
            .map_err(adapt_preparation_error)
    }

    pub(crate) async fn thread_preparations(&self) -> Result<Vec<ThreadPreparationRecord>> {
        self.product.thread_preparations().await
    }

    pub(in crate::studio) async fn thread_preparations_for_deletion(
        &self,
    ) -> Result<Vec<ThreadPreparationRecord>> {
        self.product.thread_preparations_for_deletion().await
    }

    pub(crate) async fn begin_thread_preparation(
        &self,
        identity: PreparationIdentity,
    ) -> Result<()> {
        if let Some(previous) = self.thread_preparation(&identity.thread_id).await? {
            ensure!(
                previous.identity == identity,
                "preparation original owner changed"
            );
            return Ok(());
        }
        // Existing root restoration already has reliable history. Never relabel it as a
        // never-attached private creation merely because this activation has not attached yet.
        let published_root = identity.parent_id.is_none()
            && self
                .state_for(&identity.workspace_id, &identity.thread_id)?
                .load_current()
                .await?
                .is_some();
        self.record_thread_preparation(identity, published_root)
            .await
    }

    pub(in crate::studio) async fn record_thread_preparation(
        &self,
        identity: PreparationIdentity,
        published: bool,
    ) -> Result<()> {
        self.product
            .record_thread_preparation(identity, published)
            .await
            .map_err(adapt_preparation_error)
    }

    pub(crate) async fn bind_thread_preparation(
        &self,
        id: &str,
        identity: &WorkspaceIdentity,
    ) -> Result<()> {
        self.product
            .bind_thread_preparation(id, identity)
            .await
            .map_err(adapt_preparation_error)
    }

    pub(crate) async fn require_preparation_save(
        &self,
        id: &str,
        incarnation: &str,
        through: u64,
    ) -> Result<()> {
        self.product
            .require_preparation_save(id, incarnation, through)
            .await
            .map_err(adapt_preparation_error)
    }

    pub(crate) async fn target_preparation_save(
        &self,
        id: &str,
        incarnation: &str,
        through: u64,
    ) -> Result<()> {
        self.product
            .target_preparation_save(id, incarnation, through)
            .await
            .map_err(adapt_preparation_error)
    }

    pub(crate) async fn confirm_preparation_save(
        &self,
        id: &str,
        incarnation: &str,
        through: u64,
    ) -> Result<()> {
        self.product
            .confirm_preparation_save(id, incarnation, through)
            .await
            .map_err(adapt_preparation_error)
    }

    pub(crate) async fn revoke_preparation_save(&self, id: &str, incarnation: &str) -> Result<()> {
        self.product
            .revoke_preparation_save(id, incarnation)
            .await
            .map_err(adapt_preparation_error)
    }

    pub(crate) async fn set_preparation_disposition(
        &self,
        id: &str,
        disposition: PreparationDisposition,
    ) -> Result<()> {
        self.product
            .set_preparation_disposition(id, disposition)
            .await
            .map_err(adapt_preparation_error)
    }

    pub(crate) async fn confirm_preparation_temp_cleanup(
        &self,
        identity: &PreparationIdentity,
        binding: &PreparationBinding,
    ) -> Result<()> {
        self.product
            .confirm_preparation_temp_cleanup(identity, binding)
            .await
            .map_err(adapt_preparation_error)
    }

    pub(crate) async fn confirm_preparation_stop(&self, id: &str) -> Result<()> {
        self.product
            .confirm_preparation_stop(id)
            .await
            .map_err(adapt_preparation_error)
    }

    pub(crate) async fn require_preparation_deletion(
        &self,
        record: &ThreadPreparationRecord,
    ) -> Result<()> {
        self.product.require_preparation_deletion(record).await
    }

    pub(crate) async fn confirm_preparation_stop_for_deletion(&self, id: &str) -> Result<()> {
        self.product
            .confirm_preparation_stop_for_deletion(id)
            .await
            .map_err(adapt_preparation_error)
    }

    pub(crate) async fn confirm_preparation_retirement(&self, id: &str) -> Result<()> {
        self.product
            .confirm_preparation_retirement(id)
            .await
            .map_err(adapt_preparation_error)
    }

    pub(in crate::studio) async fn preparation_workspace_cleanup(
        &self,
        id: &str,
        identity: &WorkspaceIdentity,
    ) -> Result<Option<PreparationRemovalProgress>> {
        self.product
            .preparation_workspace_cleanup(id, identity)
            .await
            .map_err(adapt_preparation_error)
    }

    pub(in crate::studio) async fn begin_preparation_workspace_removal(
        &self,
        id: &str,
        identity: &WorkspaceIdentity,
    ) -> Result<()> {
        self.product
            .begin_preparation_workspace_removal(id, identity)
            .await
            .map_err(adapt_preparation_error)
    }

    pub(in crate::studio) async fn confirm_preparation_workspace_cleanup(
        &self,
        id: &str,
        identity: &WorkspaceIdentity,
    ) -> Result<()> {
        self.product
            .confirm_preparation_workspace_cleanup(id, identity)
            .await
            .map_err(adapt_preparation_error)
    }

    pub(crate) async fn publish_preparation(&self, id: &str) -> Result<()> {
        self.product
            .publish_preparation(id)
            .await
            .map_err(adapt_preparation_error)
    }
}
