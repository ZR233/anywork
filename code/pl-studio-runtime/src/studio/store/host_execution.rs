//! Allocation authority for a host execution root, independent of guessed session paths.
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio_util::sync::CancellationToken;

use super::{
    StudioStore,
    object::{PersistedStudioObject, checked_bump_revision, load_object, put_object},
    thread_preparation::PreparationIdentity,
};
use pl_tool::workspace::path_safety;

const OWNERSHIP_FILE: &str = ".anywork-allocation.json";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Ownership {
    identity: PreparationIdentity,
    allocation_id: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(in crate::studio) struct HostExecutionAllocation {
    pub identity: PreparationIdentity,
    pub root: PathBuf,
    pub allocation_id: String,
    pub revision: u64,
    pub allocated: bool,
    pub removal_started: bool,
    pub removed: bool,
    /// None is a legacy owner without evidence about earlier temp removal rounds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub temp_removals: Option<BTreeMap<String, HostTempRemovalState>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(in crate::studio) enum HostTempRemovalState {
    Pending,
    Settled,
}

impl HostExecutionAllocation {
    fn ownership(&self) -> Ownership {
        Ownership {
            identity: self.identity.clone(),
            allocation_id: self.allocation_id.clone(),
        }
    }
}

impl PersistedStudioObject for HostExecutionAllocation {
    type PersistenceDto = Self;
    const OWNER_KIND: &'static str = "thread";
    const OBJECT_KIND: &'static str = "hostExecutionAllocation";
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
    fn validate_owner(&self, owner: &str) -> Result<()> {
        ensure!(
            self.identity.thread_id == owner
                && !self.identity.workspace_id.is_empty()
                && !self.identity.root_id.is_empty()
                && !self.allocation_id.is_empty()
                && self.root.is_absolute(),
            "host allocation owner is incomplete"
        );
        Ok(())
    }
}

/// A missing root is an observation, never an allocation or deletion grant.
pub(in crate::studio) async fn directory_exists(home: &Path, root: &Path) -> Result<bool> {
    path_safety::validate_path_for_write_async(home, root).await?;
    match tokio::fs::symlink_metadata(root).await {
        Ok(meta) => {
            ensure!(
                meta.is_dir() && !path_safety::is_link_or_reparse(&meta),
                "host allocation root is not a real directory"
            );
            Ok(true)
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error.into()),
    }
}

pub(in crate::studio) async fn remove_directory(
    home: &Path,
    target: &Path,
) -> Result<(), path_safety::PathSafetyError> {
    match path_safety::remove_dir_all_no_follow_async(home, target).await {
        Err(path_safety::PathSafetyError::Io { source, .. })
            if source.kind() == std::io::ErrorKind::NotFound =>
        {
            Ok(())
        }
        result => result,
    }
}

pub(in crate::studio) fn removal_may_have_started(error: &path_safety::PathSafetyError) -> bool {
    matches!(
        error,
        path_safety::PathSafetyError::Io {
            removal_started: true,
            ..
        }
    )
}

async fn verify_marker(home: &Path, allocation: &HostExecutionAllocation) -> Result<()> {
    let marker = allocation.root.join(OWNERSHIP_FILE);
    path_safety::validate_existing_path_async(home, &marker).await?;
    let metadata = tokio::fs::symlink_metadata(&marker).await?;
    ensure!(
        metadata.is_file()
            && !path_safety::is_link_or_reparse(&metadata)
            && metadata.len() <= 16 * 1024,
        "host allocation ownership evidence is invalid"
    );
    let mut bytes = Vec::new();
    tokio::fs::File::open(&marker)
        .await?
        .take(16 * 1024 + 1)
        .read_to_end(&mut bytes)
        .await?;
    ensure!(
        bytes.len() <= 16 * 1024,
        "host allocation ownership evidence is too large"
    );
    let owner: Ownership = serde_json::from_slice(&bytes)?;
    ensure!(
        owner == allocation.ownership(),
        "host allocation ownership evidence changed"
    );
    Ok(())
}

impl StudioStore {
    pub(in crate::studio) async fn host_execution_allocation(
        &self,
        id: &str,
    ) -> Result<Option<HostExecutionAllocation>> {
        load_object(self.database(), id).await
    }

    async fn host_removal_owner(
        &self,
        id: &str,
        allocation_id: &str,
    ) -> Result<HostExecutionAllocation> {
        let owner = self
            .host_execution_allocation(id)
            .await?
            .context("host removal lost its allocation owner")?;
        ensure!(
            owner.allocation_id == allocation_id,
            "host removal allocation identity changed"
        );
        Ok(owner)
    }

    pub(in crate::studio) async fn host_temp_removals(
        &self,
        id: &str,
        allocation_id: &str,
    ) -> Result<BTreeMap<String, HostTempRemovalState>> {
        self.host_removal_owner(id, allocation_id)
            .await?
            .temp_removals
            .context("legacy host allocation has no durable temp operation ledger; preserved")
    }

    pub(in crate::studio) async fn retain_host_temp_removal(
        &self,
        id: &str,
        allocation_id: &str,
        operation_id: &str,
    ) -> Result<()> {
        let mut owner = self.host_removal_owner(id, allocation_id).await?;
        let ledger = owner
            .temp_removals
            .as_mut()
            .context("legacy host allocation has no durable temp operation ledger; preserved")?;
        if ledger.contains_key(operation_id) {
            return Ok(());
        }
        ledger.insert(operation_id.into(), HostTempRemovalState::Pending);
        checked_bump_revision(&mut owner.revision, "host temp operation")?;
        self.save_host_allocation(&owner).await
    }

    pub(in crate::studio) async fn begin_host_temp_removal(
        &self,
        id: &str,
        allocation_id: &str,
        operation_id: &str,
    ) -> Result<()> {
        let mut owner = self.host_removal_owner(id, allocation_id).await?;
        ensure!(
            !owner.removed && !owner.removal_started,
            "host root removal already started"
        );
        let ledger = owner
            .temp_removals
            .as_mut()
            .context("legacy host allocation has no durable temp operation ledger; preserved")?;
        ensure!(
            !ledger
                .values()
                .any(|state| *state == HostTempRemovalState::Pending)
                && !ledger.contains_key(operation_id)
                && !operation_id.is_empty(),
            "an original host temp operation is unresolved; existing temp preserved"
        );
        ledger.insert(operation_id.into(), HostTempRemovalState::Pending);
        checked_bump_revision(&mut owner.revision, "host temp operation")?;
        self.save_host_allocation(&owner).await
    }

    pub(in crate::studio) async fn finish_host_temp_removal(
        &self,
        id: &str,
        allocation_id: &str,
        operation_id: &str,
    ) -> Result<()> {
        let mut owner = self.host_removal_owner(id, allocation_id).await?;
        let state = owner
            .temp_removals
            .as_mut()
            .context("legacy host allocation has no durable temp operation ledger; preserved")?
            .get_mut(operation_id)
            .context("host temp operation identity is unknown")?;
        if *state == HostTempRemovalState::Settled {
            return Ok(());
        }
        *state = HostTempRemovalState::Settled;
        checked_bump_revision(&mut owner.revision, "host temp operation")?;
        self.save_host_allocation(&owner).await
    }

    /// Missing original journals do not erase these fences. Only observed absence of
    /// the original target can settle every still-pending operation on that target.
    pub(in crate::studio) async fn reconcile_absent_host_temp(
        &self,
        id: &str,
        allocation_id: &str,
    ) -> Result<()> {
        let owner = self.host_removal_owner(id, allocation_id).await?;
        let ledger = owner
            .temp_removals
            .as_ref()
            .context("legacy host allocation has no durable temp operation ledger; preserved")?;
        let pending = ledger
            .iter()
            .filter(|(_, state)| **state == HostTempRemovalState::Pending)
            .map(|(id, _)| id.clone())
            .collect::<Vec<_>>();
        if pending.is_empty() {
            return Ok(());
        }
        let exists = self
            .verify_host_execution_allocation(&owner.identity, &owner.root, Some(allocation_id))
            .await?;
        ensure!(
            !exists || !directory_exists(self.paths().home(), &owner.root.join("temp")).await?,
            "original host temp operation is unresolved; same-name target preserved"
        );
        for operation_id in pending {
            self.finish_host_temp_removal(id, allocation_id, &operation_id)
                .await?;
        }
        Ok(())
    }

    pub(in crate::studio) async fn begin_host_root_removal(
        &self,
        id: &str,
        allocation_id: &str,
    ) -> Result<()> {
        let mut owner = self.host_removal_owner(id, allocation_id).await?;
        ensure!(
            !owner.removal_started && !owner.removed,
            "original host root removal is unresolved; existing replacement preserved"
        );
        ensure!(
            owner
                .temp_removals
                .as_ref()
                .context("host temp operation ledger is unknown")?
                .values()
                .all(|state| *state == HostTempRemovalState::Settled),
            "host root removal precedes an unsettled temp operation"
        );
        owner.removal_started = true;
        checked_bump_revision(&mut owner.revision, "host root removal")?;
        self.save_host_allocation(&owner).await
    }

    pub(in crate::studio) async fn confirm_host_root_removal(
        &self,
        id: &str,
        allocation_id: &str,
    ) -> Result<()> {
        let mut owner = self.host_removal_owner(id, allocation_id).await?;
        if owner.removed {
            return Ok(());
        }
        ensure!(
            !directory_exists(self.paths().home(), &owner.root).await?,
            "host root removal acknowledgement found an existing replacement; preserved"
        );
        owner.removed = true;
        checked_bump_revision(&mut owner.revision, "host root removal")?;
        self.save_host_allocation(&owner).await
    }

    async fn save_host_allocation(&self, value: &HostExecutionAllocation) -> Result<()> {
        use sea_orm::TransactionTrait;
        let tx = self.database().begin().await?;
        let previous: Option<HostExecutionAllocation> =
            load_object(&tx, &value.identity.thread_id).await?;
        if previous.is_none() {
            let preparation: super::thread_preparation::ThreadPreparationRecord =
                load_object(&tx, &value.identity.thread_id)
                    .await?
                    .context("host allocation lost its preparation owner before intent")?;
            ensure!(
                preparation.identity == value.identity
                    && !preparation.deletion_stopped
                    && (!preparation.stopped || preparation.published),
                "host allocation preparation stopped before intent"
            );
        }
        ensure!(
            previous
                .as_ref()
                .map_or(value.revision == 1, |old| old.identity == value.identity
                    && old.root == value.root
                    && old.allocation_id == value.allocation_id
                    && old.revision.checked_add(1) == Some(value.revision)),
            "host allocation original owner or revision changed"
        );
        value.validate_owner(&value.identity.thread_id)?;
        put_object(
            &tx,
            &value.identity.thread_id,
            value,
            crate::studio::unix_seconds(),
        )
        .await?;
        tx.commit().await?;
        Ok(())
    }

    /// The preparation owner records intent before acquiring an absent root. Existing roots
    /// can only be reused with this same durable owner and its on-disk allocation evidence.
    pub(in crate::studio) async fn prepare_host_execution_workspace(
        &self,
        identity: &PreparationIdentity,
        cancellation: &CancellationToken,
    ) -> Result<PathBuf> {
        ensure!(!cancellation.is_cancelled(), "host allocation cancelled");
        let preparation = self
            .thread_preparation(&identity.thread_id)
            .await?
            .context("host allocation has no preparation owner")?;
        ensure!(
            preparation.identity == *identity
                && !preparation.deletion_stopped
                && (!preparation.stopped || preparation.published),
            "host allocation preparation owner changed"
        );
        let root = self
            .paths()
            .host_execution_workspace(&identity.workspace_id, &identity.thread_id)?;
        let mut allocation = match self.host_execution_allocation(&identity.thread_id).await? {
            Some(mut allocation) => {
                ensure!(
                    allocation.identity == *identity
                        && allocation.root == root
                        && !allocation.removal_started
                        && !allocation.removed,
                    "host allocation intent changed or is being removed"
                );
                if directory_exists(self.paths().home(), &root).await? {
                    self.verify_host_execution_allocation(
                        identity,
                        &root,
                        Some(&allocation.allocation_id),
                    )
                    .await?;
                    ensure!(
                        allocation
                            .temp_removals
                            .as_ref()
                            .context("legacy host temp operation ledger is unknown; preserved")?
                            .values()
                            .all(|state| *state == HostTempRemovalState::Settled),
                        "host temp has an unsettled original operation; preserved"
                    );
                    if !allocation.allocated {
                        allocation.allocated = true;
                        checked_bump_revision(&mut allocation.revision, "host allocation")?;
                        self.save_host_allocation(&allocation).await?;
                    }
                    return Ok(root);
                }
                ensure!(
                    !allocation.allocated,
                    "allocated host root disappeared; original allocation is preserved"
                );
                // Resume only the original unfulfilled, durable allocation intent.
                allocation
            }
            None => {
                ensure!(
                    !directory_exists(self.paths().home(), &root).await?,
                    "pre-existing host execution root has no allocation owner; preserved"
                );
                let allocation = HostExecutionAllocation {
                    identity: identity.clone(),
                    root: root.clone(),
                    allocation_id: crate::studio::new_id("host-allocation"),
                    revision: 1,
                    allocated: false,
                    removal_started: false,
                    removed: false,
                    temp_removals: Some(BTreeMap::new()),
                };
                self.save_host_allocation(&allocation).await?;
                allocation
            }
        };
        ensure!(
            !cancellation.is_cancelled(),
            "host allocation cancelled after durable intent"
        );
        let parent = root
            .parent()
            .context("host allocation root has no parent")?;
        tokio::fs::create_dir_all(parent).await?;
        path_safety::validate_existing_path_async(self.paths().home(), parent).await?;
        // Exclusive creation refuses a root that appeared after the absent-path observation.
        tokio::fs::create_dir(&root).await?;
        let marker = root.join(OWNERSHIP_FILE);
        let mut file = tokio::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&marker)
            .await?;
        file.write_all(&serde_json::to_vec(&allocation.ownership())?)
            .await?;
        file.sync_all().await?;
        verify_marker(self.paths().home(), &allocation).await?;
        allocation.allocated = true;
        checked_bump_revision(&mut allocation.revision, "host allocation")?;
        self.save_host_allocation(&allocation).await?;
        ensure!(
            !cancellation.is_cancelled(),
            "host allocation cancelled after allocation"
        );
        Ok(root)
    }

    /// All destructive consumers consult the actual allocation owner. A journal's root,
    /// SSH membership or newly computed hash never supplies missing authority.
    pub(in crate::studio) async fn verify_host_execution_allocation(
        &self,
        identity: &PreparationIdentity,
        root: &Path,
        allocation_id: Option<&str>,
    ) -> Result<bool> {
        ensure!(
            root == self
                .paths()
                .host_execution_workspace(&identity.workspace_id, &identity.thread_id)?,
            "host execution root differs from original identity"
        );
        if !directory_exists(self.paths().home(), root).await? {
            return Ok(false);
        }
        let allocation = self
            .host_execution_allocation(&identity.thread_id)
            .await?
            .context("host execution root has no durable allocation owner; preserved")?;
        ensure!(
            allocation.identity == *identity
                && allocation.root == root
                && allocation_id == Some(allocation.allocation_id.as_str())
                && !allocation.removed,
            "host execution root allocation is unconfirmed; preserved"
        );
        ensure!(
            !allocation.removal_started,
            "previous host allocation removal is unresolved; preserved"
        );
        verify_marker(self.paths().home(), &allocation).await?;
        Ok(true)
    }

    /// Ordinary unpublished failure cleanup belongs to this original owner. A failed or
    /// cancelled waiter cannot replace its durable removal fence with fresh deletion rights.
    pub(in crate::studio) async fn remove_unpublished_host_execution(
        &self,
        id: &str,
    ) -> Result<()> {
        let Some(mut allocation) = self.host_execution_allocation(id).await? else {
            return Ok(());
        };
        let preparation = self
            .thread_preparation(id)
            .await?
            .context("missing host preparation owner")?;
        ensure!(
            preparation.identity == allocation.identity
                && !preparation.published
                && preparation.stopped,
            "host allocation cleanup has no unpublished stopped owner"
        );
        ensure!(
            preparation.disposition == super::thread_preparation::PreparationDisposition::Remove
                && !preparation.deletion_stopped,
            "host allocation belongs to the archive or deletion owner"
        );
        ensure!(
            allocation.root
                == self.paths().host_execution_workspace(
                    &allocation.identity.workspace_id,
                    &allocation.identity.thread_id,
                )?,
            "host allocation original path changed"
        );
        if allocation.removed {
            return Ok(());
        }
        self.reconcile_absent_host_temp(id, &allocation.allocation_id)
            .await?;
        // Reconciliation can advance the owner revision.
        allocation = self
            .host_removal_owner(id, &allocation.allocation_id)
            .await?;
        if directory_exists(self.paths().home(), &allocation.root).await? {
            self.verify_host_execution_allocation(
                &allocation.identity,
                &allocation.root,
                Some(&allocation.allocation_id),
            )
            .await?;
            allocation.removal_started = true;
            checked_bump_revision(&mut allocation.revision, "host allocation")?;
            self.save_host_allocation(&allocation).await?;
            if let Err(error) = remove_directory(self.paths().home(), &allocation.root).await {
                if !removal_may_have_started(&error) {
                    allocation.removal_started = false;
                    checked_bump_revision(&mut allocation.revision, "host allocation")?;
                    self.save_host_allocation(&allocation).await?;
                }
                return Err(error.into());
            }
        }
        allocation.removed = true;
        checked_bump_revision(&mut allocation.revision, "host allocation")?;
        self.save_host_allocation(&allocation).await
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
            store.save_host_allocation(&allocation).await?;
            tokio::fs::create_dir_all(&root).await?;
            tokio::fs::write(root.join("sentinel"), b"interrupted allocation").await?;
            if let Some(bytes) = marker {
                tokio::fs::write(root.join(OWNERSHIP_FILE), bytes).await?;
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
            store.close().await?;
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
        checked_bump_revision(&mut allocation.revision, "legacy fixture")?;
        store.save_host_allocation(&allocation).await?;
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
        store.close().await?;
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
        store.close().await?;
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
        store.close().await?;
        Ok(())
    }
}
