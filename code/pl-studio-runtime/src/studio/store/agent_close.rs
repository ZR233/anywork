//! The explicit execution seal and one original owned-worktree binding, not a history source.
//!
//! The durable record and its codec live in `pl_studio_storage::agent_close`; the physical identity
//! of an embedded lease stays with the runtime worktree owner and is applied inside the same
//! storage transaction.
use super::StudioStore;
use crate::studio::worktree::worktree_lease::WorktreeLeasePhysical;
use anyhow::Result;
use pl_tool::collaboration::control::AgentWorktreeCleanup;
#[cfg(test)]
mod migration;

pub(crate) use pl_studio_storage::agent_close::{
    AgentCloseGitGrant, AgentCloseRecord, AgentCloseStatus, OwnedWorktreeBinding,
};

pub(super) async fn upgrade_bindings(db: &impl sea_orm::ConnectionTrait) -> Result<()> {
    pl_studio_migration::agent_close::upgrade_bindings::<AgentCloseRecord>(db).await
}

fn validate_lease(lease: &pl_studio_storage::worktree_lease::WorktreeLease) -> Result<()> {
    Ok(lease.validate_identity()?)
}

pub(in crate::studio) fn agent_close_recovery_issue(
    record: &AgentCloseRecord,
) -> Option<crate::StudioRecoveryIssue> {
    use crate::{
        StudioRecoveryImpact, StudioRecoveryIssue, StudioRecoveryIssueAction,
        StudioRecoveryIssueCategory, StudioRecoveryIssueScope,
    };
    let residual_registration = matches!(
        record.worktree_cleanup,
        AgentWorktreeCleanup::NotPresent {
            registration_present: true,
            ..
        }
    );
    if record.execution_closed
        && record.worktree_cleanup.is_terminal()
        && record.error.is_none()
        && !residual_registration
    {
        return None;
    }
    Some(StudioRecoveryIssue {
        id: format!("agent-close:{}", record.agent_id),
        scope: StudioRecoveryIssueScope::Thread,
        category: StudioRecoveryIssueCategory::Storage,
        impact: StudioRecoveryImpact::Advisory,
        action: if residual_registration && record.error.is_none() {
            StudioRecoveryIssueAction::None
        } else {
            StudioRecoveryIssueAction::Retry
        },
        workspace_id: Some(record.workspace_id.clone()),
        thread_id: Some(record.agent_id.clone()),
        message: record.error.as_ref().map_or_else(
            || {
                if residual_registration {
                    "Closed child path is absent; its exact Git registration was preserved without pruning".into()
                } else {
                    "Explicit child close has unfinished execution or owned-worktree cleanup".into()
                }
            },
            |error| error.message.clone(),
        ),
        worktree: None,
    })
}

impl StudioStore {
    pub(crate) async fn agent_close(&self, id: &str) -> Result<Option<AgentCloseRecord>> {
        std::ops::Deref::deref(self)
            .agent_close(id, validate_lease)
            .await
            .map_err(crate::studio::startup::input_error)
    }

    pub(crate) async fn agent_closes(&self) -> Result<Vec<AgentCloseRecord>> {
        std::ops::Deref::deref(self)
            .agent_closes(validate_lease)
            .await
            .map_err(crate::studio::startup::input_error)
    }

    /// The domain job owns this transaction even when its original caller stops waiting.
    pub(crate) async fn save_agent_close(&self, record: &AgentCloseRecord) -> Result<()> {
        std::ops::Deref::deref(self)
            .save_agent_close(record, validate_lease)
            .await
            .map_err(crate::studio::startup::input_error)
    }
}
