//! Original archive journal: no new rows, version or physical authority.
use anyhow::{Result, ensure};
use pl_studio_storage::{
    studio_objects::{PersistedStudioObject, checked_bump_revision},
    thread_preparation::{
        PreparationBinding, PreparationIdentity, PreparationRemovalProgress, PreparationSave,
    },
    workspace_identity::WorkspaceIdentity,
    worktree_lease::WorktreeLease,
};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ArchiveWorktree {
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
pub enum ArchiveScope {
    Thread(String),
    Workspace(String),
}

impl ArchiveScope {
    pub fn key(&self) -> String {
        match self {
            Self::Thread(id) => format!("thread:{id}"),
            Self::Workspace(id) => format!("workspace:{id}"),
        }
    }
}

pub use pl_studio_storage::host_execution::{HostExecutionCleanup, HostTempRemovalIntent};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ArchiveMember {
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
pub struct PrivateArchiveMember {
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
pub enum ArchivePhase {
    Sealed,
    Saved,
    Cleaned,
    Published,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ThreadArchiveOperation {
    pub scope: ArchiveScope,
    pub revision: u64,
    pub members: Vec<ArchiveMember>,
    pub private_members: Vec<PrivateArchiveMember>,
    #[serde(default)]
    pub worktrees: Vec<ArchiveWorktree>,
    pub phase: ArchivePhase,
}

impl ThreadArchiveOperation {
    pub fn thread_ids(&self) -> Vec<String> {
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
    pub fn changed(&mut self) -> Result<()> {
        checked_bump_revision(&mut self.revision, "archive")
    }
}

/// The journal codec is shared; lexical physical identity is checked by the existing host policy.
pub trait ArchiveLeaseValidator: Send + Sync + 'static {
    fn validate_lease(lease: &WorktreeLease) -> Result<()>;
}

pub struct ArchiveJournalEntry<V> {
    pub operation: ThreadArchiveOperation,
    validator: std::marker::PhantomData<V>,
}

impl<V> ArchiveJournalEntry<V> {
    pub fn new(operation: ThreadArchiveOperation) -> Self {
        Self {
            operation,
            validator: std::marker::PhantomData,
        }
    }
}

impl<V: ArchiveLeaseValidator> PersistedStudioObject for ArchiveJournalEntry<V> {
    type PersistenceDto = ThreadArchiveOperation;
    const OWNER_KIND: &'static str = "archive";
    const OBJECT_KIND: &'static str = "threadArchive";
    const SCHEMA_VERSION: i64 = 2;

    fn revision(&self) -> u64 {
        self.operation.revision
    }
    fn to_persistence_dto(&self) -> ThreadArchiveOperation {
        self.operation.clone()
    }
    fn from_persistence_dto(dto: ThreadArchiveOperation) -> Result<Self> {
        Ok(Self::new(dto))
    }
    fn validate_owner(&self, owner_id: &str) -> Result<()> {
        self.operation.validate(owner_id, V::validate_lease)
    }
}

impl ThreadArchiveOperation {
    pub fn validate(
        &self,
        owner_id: &str,
        validate_lease: fn(&WorktreeLease) -> Result<()>,
    ) -> Result<()> {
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
            validate_lease(&worktree.lease)?;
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
