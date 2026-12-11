//! The explicit execution seal and one original owned-worktree binding, not a history source.
//!
//! The durable record and its codec live in `pl_studio_storage::agent_close`; the physical identity
//! of an embedded lease stays with the runtime worktree owner and is applied inside the same
//! storage transaction.
use super::StudioStore;
use crate::studio::worktree::worktree_lease::WorktreeLeasePhysical;
use anyhow::Result;
#[cfg(test)]
mod migration;

pub(crate) use pl_studio_storage::agent_close::{
    AgentCloseGitGrant, AgentCloseRecord, OwnedWorktreeBinding,
};

pub(super) async fn upgrade_bindings(db: &impl sea_orm::ConnectionTrait) -> Result<()> {
    pl_studio_migration::agent_close::upgrade_bindings(db, validate_lease).await
}

pub(in crate::studio) fn validate_lease(
    lease: &pl_studio_storage::worktree_lease::WorktreeLease,
) -> Result<()> {
    Ok(lease.validate_identity()?)
}

impl StudioStore {
    pub(crate) async fn agent_close(&self, id: &str) -> Result<Option<AgentCloseRecord>> {
        self.product()
            .agent_close(id, validate_lease)
            .await
            .map_err(crate::studio::startup::input_error)
    }

    pub(crate) async fn agent_closes(&self) -> Result<Vec<AgentCloseRecord>> {
        self.product()
            .agent_closes(validate_lease)
            .await
            .map_err(crate::studio::startup::input_error)
    }

    /// The domain job owns this transaction even when its original caller stops waiting.
    pub(crate) async fn save_agent_close(&self, record: &AgentCloseRecord) -> Result<()> {
        self.product()
            .save_agent_close(record, validate_lease)
            .await
            .map_err(crate::studio::startup::input_error)
    }
}
