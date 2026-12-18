use super::StudioStorage;
use crate::{
    thread_preparation::{
        PreparationBinding, PreparationDisposition, PreparationIdentity,
        PreparationRemovalProgress, ThreadPreparationRecord,
    },
    workspace_identity::WorkspaceIdentity,
};
use anyhow::Result;
impl StudioStorage {
    pub async fn thread_preparation(&self, id: &str) -> Result<Option<ThreadPreparationRecord>> {
        self.db.thread_preparation(id).await
    }

    pub async fn thread_preparation_for_deletion(
        &self,
        id: &str,
    ) -> Result<Option<ThreadPreparationRecord>> {
        self.db.thread_preparation_for_deletion(id).await
    }

    pub async fn begin_deletion_preparation(
        &self,
        identity: PreparationIdentity,
        published: bool,
    ) -> Result<()> {
        self.db
            .begin_deletion_preparation(identity, published)
            .await
    }

    pub async fn thread_preparations(&self) -> Result<Vec<ThreadPreparationRecord>> {
        self.db.thread_preparations().await
    }

    pub async fn thread_preparations_for_deletion(&self) -> Result<Vec<ThreadPreparationRecord>> {
        self.db.thread_preparations_for_deletion().await
    }

    pub async fn record_thread_preparation(
        &self,
        identity: PreparationIdentity,
        published: bool,
    ) -> Result<()> {
        self.db.record_thread_preparation(identity, published).await
    }

    pub async fn bind_thread_preparation(
        &self,
        id: &str,
        identity: &WorkspaceIdentity,
    ) -> Result<()> {
        self.db.bind_thread_preparation(id, identity).await
    }

    /// Moves one preparation's frozen physical binding onto the checkout it now describes.
    pub async fn relocate_thread_preparation_binding(
        &self,
        id: &str,
        from: &WorkspaceIdentity,
        to: &WorkspaceIdentity,
    ) -> Result<()> {
        self.db
            .relocate_thread_preparation_binding(id, from, to)
            .await
    }

    pub async fn require_preparation_save(
        &self,
        id: &str,
        incarnation: &str,
        through: u64,
    ) -> Result<()> {
        self.db
            .require_preparation_save(id, incarnation, through)
            .await
    }

    pub async fn target_preparation_save(
        &self,
        id: &str,
        incarnation: &str,
        through: u64,
    ) -> Result<()> {
        self.db
            .target_preparation_save(id, incarnation, through)
            .await
    }

    pub async fn confirm_preparation_save(
        &self,
        id: &str,
        incarnation: &str,
        through: u64,
    ) -> Result<()> {
        self.db
            .confirm_preparation_save(id, incarnation, through)
            .await
    }

    pub async fn revoke_preparation_save(&self, id: &str, incarnation: &str) -> Result<()> {
        self.db.revoke_preparation_save(id, incarnation).await
    }

    pub async fn set_preparation_disposition(
        &self,
        id: &str,
        disposition: PreparationDisposition,
    ) -> Result<()> {
        self.db.set_preparation_disposition(id, disposition).await
    }

    pub async fn confirm_preparation_temp_cleanup(
        &self,
        identity: &PreparationIdentity,
        binding: &PreparationBinding,
    ) -> Result<()> {
        self.db
            .confirm_preparation_temp_cleanup(identity, binding)
            .await
    }

    pub async fn confirm_preparation_stop(&self, id: &str) -> Result<()> {
        self.db.confirm_preparation_stop(id).await
    }

    pub async fn require_preparation_deletion(
        &self,
        record: &ThreadPreparationRecord,
    ) -> Result<()> {
        self.db.require_preparation_deletion(record).await
    }

    pub async fn confirm_preparation_stop_for_deletion(&self, id: &str) -> Result<()> {
        self.db.confirm_preparation_stop_for_deletion(id).await
    }

    pub async fn confirm_preparation_retirement(&self, id: &str) -> Result<()> {
        self.db.confirm_preparation_retirement(id).await
    }

    pub async fn preparation_workspace_cleanup(
        &self,
        id: &str,
        identity: &WorkspaceIdentity,
    ) -> Result<Option<PreparationRemovalProgress>> {
        self.db.preparation_workspace_cleanup(id, identity).await
    }

    pub async fn begin_preparation_workspace_removal(
        &self,
        id: &str,
        identity: &WorkspaceIdentity,
    ) -> Result<()> {
        self.db
            .begin_preparation_workspace_removal(id, identity)
            .await
    }

    pub async fn confirm_preparation_workspace_cleanup(
        &self,
        id: &str,
        identity: &WorkspaceIdentity,
    ) -> Result<()> {
        self.db
            .confirm_preparation_workspace_cleanup(id, identity)
            .await
    }

    pub async fn publish_preparation(&self, id: &str) -> Result<()> {
        self.db.publish_preparation(id).await
    }
}
