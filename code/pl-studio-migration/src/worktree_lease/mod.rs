//! Explicit legacy decoder for worktree leases. Storage owns the DB transaction.
use anyhow::Result;
use pl_studio_storage::studio_objects::{PersistedStudioObject, studio_object};

#[cfg(feature = "product-state-migration")]
mod legacy;

pub fn normalize_historical_row<T: PersistedStudioObject>(
    row: studio_object::Model,
) -> Result<studio_object::Model> {
    #[cfg(feature = "product-state-migration")]
    {
        legacy::normalize_historical_row::<T>(row)
    }
    #[cfg(not(feature = "product-state-migration"))]
    {
        if matches!(row.schema_version, 2..=6) {
            anyhow::bail!(
                "worktree lease {} requires product state maintenance (schema {})",
                row.owner_id,
                row.schema_version,
            );
        }
        Ok(row)
    }
}

#[cfg(feature = "product-state-migration")]
pub(crate) fn add_git_phase(value: &mut serde_json::Value) -> Result<()> {
    let phase = match value.get("state").and_then(serde_json::Value::as_str) {
        Some("active") => "bound",
        Some("cleaned") => "removed",
        Some("prepared" | "preserved" | "cleanupRequested") => "legacyUnknown",
        _ => anyhow::bail!("unknown historical lease state"),
    };
    anyhow::ensure!(
        value.get("gitPhase").is_none(),
        "conflicting historical lease phase"
    );
    value["gitPhase"] = phase.into();
    Ok(())
}

#[cfg(all(test, feature = "product-state-migration"))]
mod tests {
    use super::*;
    use any_agent::context::content_hash;
    use pl_studio_storage::studio_objects::{decode_object, studio_object};
    use pl_studio_storage::worktree_lease::{WorktreeLease, WorktreeMigrationState};

    fn row(payload: &serde_json::Value, schema_version: i64) -> studio_object::Model {
        let payload_json = serde_json::to_string(payload).unwrap();
        studio_object::Model {
            owner_kind: WorktreeLease::OWNER_KIND.into(),
            owner_id: "thread-1".into(),
            object_kind: WorktreeLease::OBJECT_KIND.into(),
            revision: 3,
            schema_version,
            payload_hash: content_hash(payload_json.as_bytes()),
            payload_json,
            updated_at: 7,
        }
    }

    fn payload(
        state: &str,
        git_phase: Option<serde_json::Value>,
        ssh_alias: Option<&str>,
        repository_root: &str,
        path: &str,
    ) -> serde_json::Value {
        let mut value = serde_json::json!({
            "revision": 3,
            "state": state,
            "ownerKind": "session",
            "ownerThreadId": "thread-1",
            "rootThreadId": "thread-1",
            "workspaceId": "workspace-1",
            "sshAlias": ssh_alias,
            "repositoryRoot": repository_root,
            "path": path,
            "baseCommit": "a".repeat(40),
        });
        if let Some(git_phase) = git_phase {
            value["gitPhase"] = git_phase;
        }
        value
    }

    fn upgrade(payload: serde_json::Value, schema_version: i64) -> WorktreeLease {
        let upgraded =
            normalize_historical_row::<WorktreeLease>(row(&payload, schema_version)).unwrap();
        assert_eq!(upgraded.schema_version, WorktreeLease::SCHEMA_VERSION);
        assert_eq!(upgraded.schema_version, 7);
        decode_object::<WorktreeLease>(upgraded).unwrap()
    }

    #[test]
    fn local_legacy_pool_lease_is_marked_for_a_local_move() {
        let lease = upgrade(
            payload(
                "active",
                Some(serde_json::json!("bound")),
                None,
                "/repo",
                "/repo/.anywork/worktrees/thread-1/repo",
            ),
            6,
        );
        assert_eq!(
            lease.migration_state,
            WorktreeMigrationState::PendingLocalMove
        );
        assert_eq!(
            lease.legacy_path.as_deref(),
            Some("/repo/.anywork/worktrees/thread-1/repo")
        );
        assert!(lease.is_legacy_pool_path());
        assert_eq!(lease.base_ref, None);
        assert_eq!(lease.head_commit, None);
        assert_eq!(lease.branch_name, None);
        assert_eq!(lease.snapshot_ref, None);
        assert_eq!(lease.snapshot_commit, None);
    }

    #[test]
    fn ssh_legacy_pool_lease_is_marked_for_a_remote_move() {
        let lease = upgrade(
            payload(
                "active",
                Some(serde_json::json!("bound")),
                Some("studio"),
                "/home/user/repo",
                "/home/user/repo/.anywork/worktrees/thread-1/repo",
            ),
            6,
        );
        assert_eq!(
            lease.migration_state,
            WorktreeMigrationState::PendingRemoteMove
        );
        assert_eq!(
            lease.legacy_path.as_deref(),
            Some("/home/user/repo/.anywork/worktrees/thread-1/repo")
        );
    }

    #[test]
    fn cleaned_legacy_pool_lease_needs_no_move() {
        let lease = upgrade(
            payload(
                "cleaned",
                Some(serde_json::json!("removed")),
                None,
                "/repo",
                "/repo/.anywork/worktrees/thread-1/repo",
            ),
            6,
        );
        assert_eq!(lease.migration_state, WorktreeMigrationState::None);
        assert_eq!(lease.legacy_path, None);
        assert!(lease.is_legacy_pool_path());
    }

    #[test]
    fn a_lease_outside_the_legacy_pool_needs_no_move() {
        let lease = upgrade(
            payload(
                "preserved",
                Some(serde_json::json!("legacyUnknown")),
                None,
                "/repo",
                "/home/user/.anywork/worktrees/thread-slot/repo",
            ),
            6,
        );
        assert_eq!(lease.migration_state, WorktreeMigrationState::None);
        assert_eq!(lease.legacy_path, None);
        assert!(!lease.is_legacy_pool_path());
    }

    #[test]
    fn schema_5_leases_follow_the_same_chain_into_schema_7() {
        let lease = upgrade(
            payload(
                "active",
                None,
                None,
                "/repo",
                "/repo/.anywork/worktrees/thread-1/repo",
            ),
            5,
        );
        assert_eq!(
            lease.migration_state,
            WorktreeMigrationState::PendingLocalMove
        );
        assert_eq!(lease.revision, 3);
        assert_eq!(
            lease.state,
            pl_studio_storage::worktree_lease::WorktreeLeaseState::Active
        );
        assert_eq!(
            lease.git_phase,
            pl_studio_storage::worktree_lease::LeaseGitPhase::Bound
        );
    }
}
