//! Frozen maintenance-only worktree lease schemas.
use any_agent::context::content_hash;
use anyhow::{Context, Result, ensure};
use pl_studio_storage::studio_objects::{PersistedStudioObject, studio_object};
use pl_studio_storage::worktree_lease::is_legacy_repository_pool_path;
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

/// The removal/capture phase introduced by schema 6.
#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
enum FrozenGitPhase {
    CreateRequested,
    Bound,
    RemovalRequested { site: Option<String> },
    Removed,
    LegacyUnknown,
}

/// Progress of the retired in-repository worktree pool migration, as persisted by schema 7.
#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
enum FrozenMigrationState {
    None,
    PendingLocalMove,
    PendingRemoteMove,
    MigrationFailed,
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

/// The latest released schema 6 lease: current ownership facts and `gitPhase`, without the
/// archive snapshot and home-pool migration fields introduced by schema 7.
#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct LeaseV6 {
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
    git_phase: FrozenGitPhase,
}

/// The ownership facts the retired-pool rule reads, after the stored paths were normalized.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct LeasePoolFacts {
    state: FrozenState,
    ssh_alias: Option<String>,
    repository_root: String,
    path: String,
}

/// A cleaned lease owns no directory, so it never needs a move; every other lease that still
/// points into `<repository_root>/.anywork/worktrees/` keeps its original location until the
/// controlled move runs, locally or on first activation of the SSH session.
fn home_pool_migration(facts: &LeasePoolFacts) -> (FrozenMigrationState, Option<String>) {
    let cleaned = matches!(facts.state, FrozenState::Cleaned);
    if cleaned || !is_legacy_repository_pool_path(&facts.repository_root, &facts.path) {
        return (FrozenMigrationState::None, None);
    }
    let state = if facts.ssh_alias.is_none() {
        FrozenMigrationState::PendingLocalMove
    } else {
        FrozenMigrationState::PendingRemoteMove
    };
    (state, Some(facts.path.clone()))
}

/// Verify the historical bytes before retiring fields; seal the canonical current payload once.
pub(super) fn normalize_historical_row<T>(
    mut row: studio_object::Model,
) -> Result<studio_object::Model>
where
    T: PersistedStudioObject,
{
    if !matches!(row.schema_version, 2..=6) {
        return Ok(row);
    }
    ensure!(
        content_hash(row.payload_json.as_bytes()) == row.payload_hash,
        "worktree lease {} hash mismatch before migration",
        row.owner_id
    );
    let payload: serde_json::Value =
        serde_json::from_str(&row.payload_json).context("decode historical worktree lease")?;
    let mut lease = match row.schema_version {
        // Schema 6 already carries the capture phase and every current ownership field.
        6 => serde_json::to_value(
            serde_json::from_value::<LeaseV6>(payload)
                .context("decode frozen schema 6 worktree lease")?,
        )?,
        5 => payload,
        4 => serde_json::to_value(LeaseCurrentShape::from(
            serde_json::from_value::<LeaseV4>(payload)
                .context("decode frozen schema 4 worktree lease")?,
        ))?,
        _ => {
            ensure!(
                row.schema_version == 2 || payload.get("restoreAuthorizedAt").is_none(),
                "worktree lease contains a retired schema 2 field"
            );
            let legacy: LegacyLease = serde_json::from_value(payload)
                .context("decode historical worktree lease fields")?;
            serde_json::to_value(legacy.upgrade()?)?
        }
    };
    if row.schema_version <= 5 {
        super::add_git_phase(&mut lease)?;
    }
    // Current decoding normalizes SSH paths. Do that before sealing so the persisted bytes match
    // the decoded lease without a second serialization/hash pass. Envelope checks remain below.
    let lease = T::from_persistence_dto(serde_json::from_value(lease)?)?;
    let mut lease = serde_json::to_value(lease.to_persistence_dto())?;
    // The home-pool rule reads the normalized paths, so it runs on the sealed current shape.
    let facts: LeasePoolFacts =
        serde_json::from_value(lease.clone()).context("decode upgraded worktree lease")?;
    let (migration_state, legacy_path) = home_pool_migration(&facts);
    let object = lease
        .as_object_mut()
        .context("upgraded worktree lease is not an object")?;
    object.insert(
        "migrationState".into(),
        serde_json::to_value(migration_state)?,
    );
    object.insert("legacyPath".into(), serde_json::to_value(legacy_path)?);
    row.payload_json = serde_json::to_string(&lease)?;
    row.payload_hash = content_hash(row.payload_json.as_bytes());
    row.schema_version = T::SCHEMA_VERSION;
    Ok(row)
}
