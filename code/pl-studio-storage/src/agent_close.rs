//! The durable explicit child-close fact: one execution seal plus its original owned-worktree
//! binding. It is a saved product fact, never a history source.
//!
//! The physical identity of an embedded lease belongs to the runtime worktree owner, so
//! [`validate_embedded_lease`] applies that one rule to a decoded record. Reads validate right after
//! decoding, without a transaction, exactly like the single-row and list reads they replace; saves
//! validate before the write transaction opens, in the same order as `validate_owner`. The schema
//! migration applies the same function inside its own transaction.

use anyhow::{Result, ensure};
use pl_protocol::StateError;
use pl_tool::collaboration::control::{AgentCloseResult, AgentWorktreeCleanup};
use sea_orm::TransactionTrait;
use serde::{Deserialize, Serialize};

use crate::studio_objects::{PersistedStudioObject, checked_bump_revision, decode_object};
use crate::studio_store::StudioStorage;
use crate::workspace_identity::{WorkspaceEndpoint, WorkspaceIdentity};
use crate::worktree_lease::{WorktreeLease, WorktreeLeaseOwnerKind};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct OwnedWorktreeBinding {
    pub lease: WorktreeLease,
    pub identity: WorkspaceIdentity,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AgentCloseGitGrant {
    pub delivery: WorkspaceIdentity,
    pub expected_head: String,
    pub expected_common_dir: String,
    /// An interrupted remove must never replay its authority against a replacement path.
    pub phase: RemovalPhase,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expected_site: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum RemovalPhase {
    Preflight,
    LegacyUnknown,
    CheckoutRequested,
    Complete,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AgentCloseStatus {
    Closing,
    CloseFailed,
    Closed,
}

impl AgentCloseStatus {
    pub fn thread_status(self) -> pl_studio_protocol::ThreadStatus {
        match self {
            Self::Closing => pl_studio_protocol::ThreadStatus::Closing,
            Self::CloseFailed => pl_studio_protocol::ThreadStatus::CloseFailed,
            Self::Closed => pl_studio_protocol::ThreadStatus::Closed,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AgentCloseRecord {
    pub agent_id: String,
    pub parent_id: String,
    pub root_id: String,
    pub workspace_id: String,
    pub revision: u64,
    pub force: bool,
    pub worktree: Option<OwnedWorktreeBinding>,
    pub git: Option<AgentCloseGitGrant>,
    pub execution_closed: bool,
    pub worktree_cleanup: AgentWorktreeCleanup,
    pub error: Option<StateError>,
}

impl AgentCloseRecord {
    pub fn changed(&mut self) -> Result<()> {
        checked_bump_revision(&mut self.revision, "agent close")
    }

    pub fn result(&self) -> AgentCloseResult {
        AgentCloseResult {
            agent_id: self.agent_id.clone(),
            execution_closed: self.execution_closed,
            worktree_cleanup: self.worktree_cleanup.clone(),
        }
    }

    pub fn lifecycle_status(&self) -> AgentCloseStatus {
        if self.error.is_some()
            || matches!(self.worktree_cleanup, AgentWorktreeCleanup::Failed { .. })
        {
            AgentCloseStatus::CloseFailed
        } else if self.execution_closed && self.worktree_cleanup.is_terminal() {
            AgentCloseStatus::Closed
        } else {
            AgentCloseStatus::Closing
        }
    }
}

impl PersistedStudioObject for AgentCloseRecord {
    type PersistenceDto = Self;
    const OWNER_KIND: &'static str = "thread";
    const OBJECT_KIND: &'static str = "agentClose";
    const SCHEMA_VERSION: i64 = 4;

    fn revision(&self) -> u64 {
        self.revision
    }
    fn to_persistence_dto(&self) -> Self {
        self.clone()
    }
    fn from_persistence_dto(dto: Self) -> Result<Self> {
        Ok(dto)
    }
    fn validate_owner(&self, owner: &str) -> Result<()> {
        ensure!(
            self.agent_id == owner && self.parent_id != owner && self.root_id != owner,
            "agent close owner identity mismatch"
        );
        if let Some(binding) = &self.worktree {
            let lease = &binding.lease;
            ensure!(
                lease.owner_kind == WorktreeLeaseOwnerKind::Child
                    && lease.owner_thread_id == owner
                    && lease.root_thread_id == self.root_id
                    && lease.workspace_id == self.workspace_id
                    && binding.identity.matches_root(&lease.path),
                "agent close worktree ownership mismatch"
            );
            ensure!(
                matches!(binding.identity.endpoint, WorkspaceEndpoint::Ssh { .. })
                    == lease.ssh_alias.is_some(),
                "close endpoint differs from the original lease transport"
            );
            WorkspaceIdentity::canonical(
                binding.identity.endpoint.clone(),
                binding.identity.root.clone(),
            )?;
            match &self.worktree_cleanup {
                AgentWorktreeCleanup::Removed { path }
                | AgentWorktreeCleanup::NotPresent { path, .. } => ensure!(
                    *path == lease.path,
                    "close result path differs from its ownership binding"
                ),
                AgentWorktreeCleanup::NotApplicable => {
                    anyhow::bail!("owned worktree cannot have a not-applicable result")
                }
                AgentWorktreeCleanup::Pending | AgentWorktreeCleanup::Failed { .. } => {}
            }
            if let Some(grant) = &self.git {
                ensure!(
                    grant.delivery.endpoint == binding.identity.endpoint
                        && grant.delivery != binding.identity
                        && !grant.expected_common_dir.is_empty()
                        && matches!(grant.expected_head.len(), 40 | 64)
                        && grant
                            .expected_head
                            .bytes()
                            .all(|byte| byte.is_ascii_hexdigit()),
                    "invalid exact child close Git grant"
                );
                WorkspaceIdentity::canonical(
                    grant.delivery.endpoint.clone(),
                    grant.delivery.root.clone(),
                )?;
            }
        } else {
            ensure!(
                self.git.is_none(),
                "close without an owned worktree has a Git grant"
            );
            ensure!(
                !matches!(
                    self.worktree_cleanup,
                    AgentWorktreeCleanup::Removed { .. } | AgentWorktreeCleanup::NotPresent { .. }
                ),
                "close without ownership cannot report worktree removal"
            );
        }
        ensure!(
            self.execution_closed || self.worktree_cleanup == AgentWorktreeCleanup::Pending,
            "worktree result precedes real execution closure"
        );
        Ok(())
    }
}

/// Applies the host's physical lease rule to one decoded close record.
///
/// Reads, saves and the named schema migration all use this function, so no path can accept an
/// embedded lease whose managed leaf no longer matches its ownership.
pub fn validate_embedded_lease(
    record: &AgentCloseRecord,
    validate_lease: fn(&WorktreeLease) -> Result<()>,
) -> Result<()> {
    match &record.worktree {
        Some(binding) => validate_lease(&binding.lease),
        None => Ok(()),
    }
}

impl StudioStorage {
    pub async fn agent_close(
        &self,
        id: &str,
        validate_lease: fn(&WorktreeLease) -> Result<()>,
    ) -> Result<Option<AgentCloseRecord>> {
        let record =
            crate::studio_objects::load_object_row::<AgentCloseRecord>(self.database(), id)
                .await?
                .map(decode_object::<AgentCloseRecord>)
                .transpose()?;
        if let Some(record) = &record {
            validate_embedded_lease(record, validate_lease)?;
        }
        Ok(record)
    }

    pub async fn agent_closes(
        &self,
        validate_lease: fn(&WorktreeLease) -> Result<()>,
    ) -> Result<Vec<AgentCloseRecord>> {
        let records =
            crate::studio_objects::list_objects::<AgentCloseRecord>(self.database()).await?;
        for record in &records {
            validate_embedded_lease(record, validate_lease)?;
        }
        Ok(records)
    }

    /// The domain job owns this transaction even when its original caller stops waiting.
    pub async fn save_agent_close(
        &self,
        record: &AgentCloseRecord,
        validate_lease: fn(&WorktreeLease) -> Result<()>,
    ) -> Result<()> {
        record.validate_owner(&record.agent_id)?;
        validate_embedded_lease(record, validate_lease)?;
        let transaction = self.database().begin().await?;
        crate::studio_objects::put_object(
            &transaction,
            &record.agent_id,
            record,
            crate::unix_seconds(),
        )
        .await?;
        transaction.commit().await?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::worktree_lease::{LeaseGitPhase, WorktreeLeaseState, WorktreeMigrationState};

    const ROOT: &str = "/home/user/.anywork/worktrees/root/child/repo";

    fn binding() -> OwnedWorktreeBinding {
        OwnedWorktreeBinding {
            lease: WorktreeLease {
                revision: 2,
                state: WorktreeLeaseState::Active,
                owner_kind: WorktreeLeaseOwnerKind::Child,
                owner_thread_id: "child".into(),
                root_thread_id: "root".into(),
                workspace_id: "workspace".into(),
                ssh_alias: Some("studio".into()),
                repository_root: "/home/user/repo".into(),
                path: ROOT.into(),
                base_commit: "a".repeat(40),
                git_phase: LeaseGitPhase::Bound,
                base_ref: Some("main".into()),
                head_commit: Some("b".repeat(40)),
                branch_name: Some("work".into()),
                snapshot_ref: Some("refs/anywork/snapshots/child".into()),
                snapshot_commit: Some("c".repeat(40)),
                migration_state: WorktreeMigrationState::PendingRemoteMove,
                legacy_path: Some("/home/user/repo/.anywork/worktrees/root/child/repo".into()),
            },
            identity: WorkspaceIdentity::canonical(
                WorkspaceEndpoint::Ssh {
                    host: "example.org".into(),
                    port: 22,
                    username: "user".into(),
                },
                ROOT.into(),
            )
            .unwrap(),
        }
    }

    /// A schema 4 close record was persisted before worktree leases gained schema 7 fields.
    /// Its embedded lease must keep decoding, without inventing a migration obligation.
    #[test]
    fn close_payloads_saved_before_the_lease_archive_fields_still_decode() {
        let record = AgentCloseRecord {
            agent_id: "child".into(),
            parent_id: "root".into(),
            root_id: "root".into(),
            workspace_id: "workspace".into(),
            revision: 1,
            force: false,
            worktree: Some(binding()),
            git: None,
            execution_closed: true,
            worktree_cleanup: AgentWorktreeCleanup::NotPresent {
                path: ROOT.into(),
                registration_present: false,
            },
            error: None,
        };
        record.validate_owner("child").unwrap();
        let mut value = serde_json::to_value(&record).unwrap();
        let embedded = value["worktree"]["lease"].as_object_mut().unwrap();
        for field in [
            "baseRef",
            "headCommit",
            "branchName",
            "snapshotRef",
            "snapshotCommit",
            "migrationState",
            "legacyPath",
        ] {
            assert!(
                embedded.remove(field).is_some(),
                "{field} must be serialized by the current record"
            );
        }

        let decoded: AgentCloseRecord = serde_json::from_value(value).unwrap();
        decoded.validate_owner("child").unwrap();
        let lease = decoded.worktree.unwrap().lease;
        assert_eq!(lease.path, ROOT);
        assert_eq!(lease.migration_state, WorktreeMigrationState::None);
        assert_eq!(lease.legacy_path, None);
        assert_eq!(lease.base_ref, None);
        assert_eq!(lease.head_commit, None);
        assert_eq!(lease.branch_name, None);
        assert_eq!(lease.snapshot_ref, None);
        assert_eq!(lease.snapshot_commit, None);
    }
}
