//! Canonical deletion scope read by the preparation ACK; archive transfer remains coordinated by the host.
use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};

use crate::{
    host_execution::HostExecutionCleanup,
    product_database::ProductDatabase,
    studio_objects::{PersistedStudioObject, checked_bump_revision, load_validated_object},
    thread_preparation::{PreparationBinding, PreparationIdentity},
};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DeleteMember {
    #[serde(default)]
    pub association_only: bool,
    pub identity: PreparationIdentity,
    pub host_session: std::path::PathBuf,
    pub execution: PreparationBinding,
    pub execution_deleted: bool,
    pub host_deleted: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host_execution: Option<HostExecutionCleanup>,
    // A record written before these fences existed cannot prove non-execution. Sealed records
    // can establish Unstarted before Removing commits; already-Removing records stay unknown.
    #[serde(default = "unresolved_removal")]
    pub execution_removal_started: bool,
    #[serde(default = "unresolved_removal")]
    pub host_removal_started: bool,
}

fn unresolved_removal() -> bool {
    true
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum DeletePhase {
    Sealed,
    Removing,
    DataDeleted,
    Published,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ThreadDeleteOperation {
    pub root_id: String,
    pub thread_ids: Vec<String>,
    pub revision: u64,
    pub phase: DeletePhase,
    pub members: Vec<DeleteMember>,
}

impl ThreadDeleteOperation {
    pub fn changed(&mut self) -> Result<()> {
        checked_bump_revision(&mut self.revision, "delete")
    }
}

impl PersistedStudioObject for ThreadDeleteOperation {
    type PersistenceDto = Self;
    const OWNER_KIND: &'static str = "deletion";
    const OBJECT_KIND: &'static str = "threadDelete";
    const SCHEMA_VERSION: i64 = 1;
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
            self.root_id == owner_id && self.thread_ids.contains(&self.root_id),
            "delete root identity mismatch"
        );
        let ids = self
            .thread_ids
            .iter()
            .collect::<std::collections::BTreeSet<_>>();
        ensure!(
            ids.len() == self.thread_ids.len(),
            "duplicate delete member"
        );
        for member in &self.members {
            ensure!(
                ids.contains(&member.identity.thread_id)
                    && member.identity.root_id == self.root_id
                    && member.host_session.is_absolute(),
                "delete binding identity mismatch"
            );
        }
        ensure!(
            self.phase != DeletePhase::Published || self.members.is_empty(),
            "completed deletion may retain identities only"
        );
        Ok(())
    }
}

impl ProductDatabase {
    pub async fn thread_delete(&self, root: &str) -> Result<Option<ThreadDeleteOperation>> {
        load_validated_object(self.connection(), root).await
    }
}
