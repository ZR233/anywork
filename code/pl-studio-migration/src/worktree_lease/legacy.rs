//! Frozen maintenance-only worktree lease schemas.
use any_agent::context::content_hash;
use anyhow::{Context, Result, ensure};
use pl_studio_storage::studio_objects::{PersistedStudioObject, studio_object};
use serde::{Deserialize, Serialize};

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
enum FrozenState {
    Prepared,
    Active,
    Preserved,
    CleanupRequested,
    Cleaned,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
enum FrozenOwner {
    Session,
    Child,
}

// Wire shape only: current validation (including normalization and managed-path ownership)
// is performed by the real current record, never inferred from a historical grant.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct LeaseCurrentShape {
    revision: u64,
    state: FrozenState,
    owner_kind: FrozenOwner,
    owner_thread_id: String,
    root_thread_id: String,
    workspace_id: String,
    ssh_alias: Option<String>,
    repository_root: String,
    path: String,
    base_commit: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct LegacyLease {
    revision: u64,
    state: FrozenState,
    owner_kind: FrozenOwner,
    owner_thread_id: String,
    root_thread_id: String,
    project_id: String,
    ssh_alias: Option<String>,
    repository_root: String,
    path: String,
    branch: String,
    base_commit: String,
    #[serde(default)]
    restore_authorized_at: Option<i64>,
}

impl LegacyLease {
    fn upgrade(self) -> Result<LeaseCurrentShape> {
        ensure!(
            !self.branch.trim().is_empty(),
            "legacy lease branch is empty"
        );
        let _retired_grant = self.restore_authorized_at;
        Ok(LeaseCurrentShape {
            revision: self.revision,
            state: self.state,
            owner_kind: self.owner_kind,
            owner_thread_id: self.owner_thread_id,
            root_thread_id: self.root_thread_id,
            workspace_id: self.project_id,
            ssh_alias: self.ssh_alias,
            repository_root: self.repository_root,
            path: self.path,
            base_commit: self.base_commit,
        })
    }
}

/// The latest released v2 lease, independently frozen from the current runtime record.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct LeaseV4 {
    revision: u64,
    state: FrozenState,
    owner_kind: FrozenOwner,
    owner_thread_id: String,
    root_thread_id: String,
    project_id: String,
    ssh_alias: Option<String>,
    repository_root: String,
    path: String,
    base_commit: String,
}

impl From<LeaseV4> for LeaseCurrentShape {
    fn from(old: LeaseV4) -> Self {
        Self {
            revision: old.revision,
            state: old.state,
            owner_kind: old.owner_kind,
            owner_thread_id: old.owner_thread_id,
            root_thread_id: old.root_thread_id,
            workspace_id: old.project_id,
            ssh_alias: old.ssh_alias,
            repository_root: old.repository_root,
            path: old.path,
            base_commit: old.base_commit,
        }
    }
}

/// Verify the historical bytes before retiring fields; seal the canonical current payload once.
pub(super) fn normalize_historical_row<T>(
    mut row: studio_object::Model,
) -> Result<studio_object::Model>
where
    T: PersistedStudioObject,
{
    if !matches!(row.schema_version, 2..=5) {
        return Ok(row);
    }
    ensure!(
        content_hash(row.payload_json.as_bytes()) == row.payload_hash,
        "worktree lease {} hash mismatch before migration",
        row.owner_id
    );
    let payload: serde_json::Value =
        serde_json::from_str(&row.payload_json).context("decode historical worktree lease")?;
    let mut lease = if row.schema_version == 5 {
        payload
    } else if row.schema_version == 4 {
        serde_json::to_value(LeaseCurrentShape::from(
            serde_json::from_value::<LeaseV4>(payload)
                .context("decode frozen schema 4 worktree lease")?,
        ))?
    } else {
        ensure!(
            row.schema_version == 2 || payload.get("restoreAuthorizedAt").is_none(),
            "worktree lease contains a retired schema 2 field"
        );
        let legacy: LegacyLease =
            serde_json::from_value(payload).context("decode historical worktree lease fields")?;
        serde_json::to_value(legacy.upgrade()?)?
    };
    // Current decoding normalizes SSH paths. Do that before sealing so the persisted bytes match
    // the decoded lease without a second serialization/hash pass. Envelope checks remain below.
    super::add_git_phase(&mut lease)?;
    let lease = T::from_persistence_dto(serde_json::from_value(lease)?)?;
    row.payload_json = serde_json::to_string(&lease.to_persistence_dto())?;
    row.payload_hash = content_hash(row.payload_json.as_bytes());
    row.schema_version = T::SCHEMA_VERSION;
    Ok(row)
}
