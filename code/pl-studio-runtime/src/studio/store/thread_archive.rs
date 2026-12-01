//! Durable responsibility for disposable files; canonical archive facts remain in the catalog.
use std::path::PathBuf;

use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};

use super::thread_preparation::{
    PreparationBinding, PreparationIdentity, PreparationRemovalProgress, PreparationSave,
};
use super::{
    StudioStore,
    object::{PersistedStudioObject, checked_bump_revision, list_objects, load_object, put_object},
};
use crate::studio::worktree::worktree_lease::WorkspaceIdentity;
use crate::studio::worktree::worktree_lease::WorktreeLease;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(in crate::studio) struct ArchiveWorktree {
    pub lease: WorktreeLease,
    pub identity: WorkspaceIdentity,
    pub common_dir: Option<String>,
    pub removal_started: bool,
    /// Responsibility settled. Permanent deletion may preserve an unregistered path while
    /// releasing its stale association; archive requires physical removal.
    pub cleaned: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    content = "id",
    rename_all = "camelCase",
    deny_unknown_fields
)]
pub(in crate::studio) enum ArchiveScope {
    Thread(String),
    Workspace(String),
}

impl ArchiveScope {
    pub(in crate::studio) fn key(&self) -> String {
        match self {
            Self::Thread(id) => format!("thread:{id}"),
            Self::Workspace(id) => format!("workspace:{id}"),
        }
    }
}

/// Independent cleanup of the local execution root used by Native SSH Threads.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(in crate::studio) struct HostExecutionCleanup {
    pub root: PathBuf,
    /// Legacy journals carry no allocation grant. An existing root must then be preserved.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub allocation_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub temp_operation_id: Option<String>,
    pub removal_started: bool,
    pub cleaned: bool,
    /// A prior archive temp removal must settle before a larger permanent deletion.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub archive_temp_intent: Option<HostTempRemovalIntent>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(in crate::studio) struct HostTempRemovalIntent {
    pub removal_started: bool,
    pub cleaned: bool,
}

impl HostExecutionCleanup {
    pub fn from_allocation(allocation: &super::host_execution::HostExecutionAllocation) -> Self {
        let pending = allocation
            .temp_removals
            .as_ref()
            .and_then(|ledger| {
                ledger.iter().find(|(_, state)| {
                    **state == super::host_execution::HostTempRemovalState::Pending
                })
            })
            .map(|(id, _)| id.clone());
        Self {
            root: allocation.root.clone(),
            allocation_id: Some(allocation.allocation_id.clone()),
            removal_started: pending.is_some(),
            cleaned: false,
            archive_temp_intent: None,
            temp_operation_id: pending,
        }
    }

    pub fn for_delete(&self) -> Self {
        // Entries restored from an existing delete already describe the whole root.
        // Do not reset its fence when the auxiliary archive is frozen again.
        if self.archive_temp_intent.is_some() {
            return self.clone();
        }
        Self {
            root: self.root.clone(),
            allocation_id: self.allocation_id.clone(),
            temp_operation_id: self.temp_operation_id.clone(),
            removal_started: false,
            cleaned: false,
            archive_temp_intent: Some(HostTempRemovalIntent {
                removal_started: self.removal_started,
                cleaned: self.cleaned,
            }),
        }
    }

    pub fn retain_allocation_temp_fences(
        &mut self,
        allocation: &super::host_execution::HostExecutionAllocation,
    ) {
        if self.allocation_id.as_deref() != Some(allocation.allocation_id.as_str()) {
            return;
        }
        if let Some((id, _)) = allocation.temp_removals.as_ref().and_then(|ledger| {
            ledger
                .iter()
                .find(|(_, state)| **state == super::host_execution::HostTempRemovalState::Pending)
        }) {
            self.temp_operation_id = Some(id.clone());
            if let Some(temp) = &mut self.archive_temp_intent {
                temp.removal_started = true;
                temp.cleaned = false;
            } else {
                self.removal_started = true;
                self.cleaned = false;
            }
        }
    }

    pub fn require_root(&self, expected: &std::path::Path) -> Result<()> {
        ensure!(
            self.root == expected && self.root.is_absolute(),
            "host execution workspace identity changed"
        );
        Ok(())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(in crate::studio) struct ArchiveMember {
    /// Older journals contain only Native members. ACP owns no local transcript files.
    #[serde(default)]
    pub association_only: bool,
    pub thread_id: String,
    pub workspace_id: String,
    pub parent_id: Option<String>,
    pub root_id: String,
    pub host_session: PathBuf,
    pub host_temp: PathBuf,
    pub execution: WorkspaceIdentity,
    pub host_cleaned: bool,
    pub execution_cleaned: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host_execution: Option<HostExecutionCleanup>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(in crate::studio) struct PrivateArchiveMember {
    pub identity: PreparationIdentity,
    pub host_session: PathBuf,
    pub host_temp: PathBuf,
    pub binding: PreparationBinding,
    /// Original whole-session cleanup, independent of this archive's temp ACK.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_cleanup: Option<PreparationRemovalProgress>,
    pub stopped: bool,
    pub save: PreparationSave,
    pub retired: bool,
    pub host_cleaned: bool,
    pub execution_cleaned: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host_execution: Option<HostExecutionCleanup>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(in crate::studio) enum ArchivePhase {
    Sealed,
    Saved,
    Cleaned,
    Published,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(in crate::studio) struct ThreadArchiveOperation {
    pub scope: ArchiveScope,
    pub revision: u64,
    pub members: Vec<ArchiveMember>,
    pub private_members: Vec<PrivateArchiveMember>,
    #[serde(default)]
    pub worktrees: Vec<ArchiveWorktree>,
    pub phase: ArchivePhase,
}

impl ThreadArchiveOperation {
    pub(in crate::studio) fn thread_ids(&self) -> Vec<String> {
        self.members
            .iter()
            .map(|member| member.thread_id.clone())
            .chain(
                self.private_members
                    .iter()
                    .map(|member| member.identity.thread_id.clone()),
            )
            .collect()
    }
    pub(in crate::studio) fn changed(&mut self) -> Result<()> {
        checked_bump_revision(&mut self.revision, "archive")
    }
}

impl PersistedStudioObject for ThreadArchiveOperation {
    type PersistenceDto = Self;
    const OWNER_KIND: &'static str = "archive";
    const OBJECT_KIND: &'static str = "threadArchive";
    const SCHEMA_VERSION: i64 = 2;

    fn revision(&self) -> u64 {
        self.revision
    }
    fn to_persistence_dto(&self) -> Self {
        self.clone()
    }
    fn from_persistence_dto(dto: Self) -> Result<Self> {
        Ok(dto)
    }
    fn validate_owner(&self, owner_id: &str) -> Result<()> {
        ensure!(
            self.scope.key() == owner_id,
            "archive scope identity mismatch"
        );
        let mut ids = std::collections::HashSet::new();
        for member in &self.members {
            ensure!(ids.insert(&member.thread_id), "duplicate archive member");
            ensure!(
                member.host_session.is_absolute()
                    && member.host_temp == member.host_session.join("temp"),
                "archive host temp is not a dedicated session directory"
            );
            WorkspaceIdentity::canonical(
                member.execution.endpoint.clone(),
                member.execution.root.clone(),
            )?;
        }
        for member in &self.private_members {
            ensure!(
                ids.insert(&member.identity.thread_id),
                "duplicate private archive member"
            );
            ensure!(
                !member.identity.workspace_id.is_empty() && !member.identity.root_id.is_empty(),
                "private archive identity is incomplete"
            );
            ensure!(
                member.host_session.is_absolute()
                    && member.host_temp == member.host_session.join("temp"),
                "private archive temp is not a dedicated session directory"
            );
            if let PreparationBinding::Bound { identity } = &member.binding {
                WorkspaceIdentity::canonical(identity.endpoint.clone(), identity.root.clone())?;
            }
            if self.phase != ArchivePhase::Sealed {
                ensure!(
                    member.stopped && member.retired && member.save != PreparationSave::Required,
                    "private preparation has no stop/save/resource ACK"
                );
            }
        }
        let mut worktree_owners = std::collections::HashSet::new();
        for worktree in &self.worktrees {
            ensure!(
                ids.contains(&worktree.lease.owner_thread_id)
                    && worktree_owners.insert(&worktree.lease.owner_thread_id),
                "archive worktree has no unique member owner"
            );
            worktree.lease.validate_identity()?;
            ensure!(
                worktree.identity.matches_root(&worktree.lease.path),
                "archive worktree physical binding differs from lease"
            );
            let original = self
                .members
                .iter()
                .find(|member| member.thread_id == worktree.lease.owner_thread_id)
                .map(|member| &member.execution)
                .or_else(|| {
                    self.private_members
                        .iter()
                        .find(|member| member.identity.thread_id == worktree.lease.owner_thread_id)
                        .and_then(|member| match &member.binding {
                            PreparationBinding::Bound { identity } => Some(identity),
                            PreparationBinding::Unbound => None,
                        })
                });
            ensure!(
                original == Some(&worktree.identity),
                "archive worktree is not the member's original physical binding"
            );
        }
        if matches!(self.phase, ArchivePhase::Cleaned | ArchivePhase::Published) {
            ensure!(
                self.worktrees.iter().all(|worktree| worktree.cleaned),
                "archive worktree cleanup is unfinished"
            );
            ensure!(
                self.members.iter().all(|member| member.association_only
                    || (member.host_cleaned
                        && member.execution_cleaned
                        && member
                            .host_execution
                            .as_ref()
                            .is_none_or(|entry| entry.cleaned))),
                "archive phase precedes cleanup"
            );
            ensure!(
                self.private_members.iter().all(|member| member.host_cleaned
                    && member.execution_cleaned
                    && member
                        .host_execution
                        .as_ref()
                        .is_none_or(|entry| entry.cleaned)),
                "private archive cleanup is unfinished"
            );
        }
        Ok(())
    }
}

impl StudioStore {
    pub(in crate::studio) async fn thread_archive(
        &self,
        scope: &ArchiveScope,
    ) -> Result<Option<ThreadArchiveOperation>> {
        load_object(self.database(), &scope.key()).await
    }

    pub(in crate::studio) async fn save_thread_archive(
        &self,
        operation: &ThreadArchiveOperation,
    ) -> Result<()> {
        operation.validate_owner(&operation.scope.key())?;
        put_object(
            self.database(),
            &operation.scope.key(),
            operation,
            crate::studio::unix_seconds(),
        )
        .await
    }

    pub(in crate::studio) async fn thread_archives(&self) -> Result<Vec<ThreadArchiveOperation>> {
        list_objects(self.database()).await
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
