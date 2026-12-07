//! Startup-exclusive lease maintenance: normalize schemas 2–4, then decode current rows.
use any_agent::context::content_hash;
use anyhow::{Context, Result, ensure};
use sea_orm::{
    ActiveModelTrait, ActiveValue::Set, ColumnTrait, DatabaseConnection, EntityTrait,
    IntoActiveModel, QueryFilter, QueryOrder, TransactionTrait,
};
use serde::Deserialize;

use super::{WorktreeLease, WorktreeLeaseOwnerKind, WorktreeLeaseState};
use crate::studio::store::object::studio_object;
use crate::studio::store::object::{PersistedStudioObject, decode_object};

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct LegacyLease {
    revision: u64,
    state: WorktreeLeaseState,
    owner_kind: WorktreeLeaseOwnerKind,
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
    fn upgrade(self) -> Result<WorktreeLease> {
        ensure!(
            !self.branch.trim().is_empty(),
            "legacy lease branch is empty"
        );
        let _retired_grant = self.restore_authorized_at;
        Ok(WorktreeLease {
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
    state: WorktreeLeaseState,
    owner_kind: WorktreeLeaseOwnerKind,
    owner_thread_id: String,
    root_thread_id: String,
    project_id: String,
    ssh_alias: Option<String>,
    repository_root: String,
    path: String,
    base_commit: String,
}

impl From<LeaseV4> for WorktreeLease {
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
fn normalize_historical_row(mut row: studio_object::Model) -> Result<studio_object::Model> {
    if !matches!(row.schema_version, 2..=4) {
        return Ok(row);
    }
    ensure!(
        content_hash(row.payload_json.as_bytes()) == row.payload_hash,
        "worktree lease {} hash mismatch before migration",
        row.owner_id
    );
    let payload: serde_json::Value =
        serde_json::from_str(&row.payload_json).context("decode historical worktree lease")?;
    let lease = if row.schema_version == 4 {
        WorktreeLease::from(
            serde_json::from_value::<LeaseV4>(payload)
                .context("decode frozen schema 4 worktree lease")?,
        )
    } else {
        ensure!(
            row.schema_version == 2 || payload.get("restoreAuthorizedAt").is_none(),
            "worktree lease contains a retired schema 2 field"
        );
        let legacy: LegacyLease =
            serde_json::from_value(payload).context("decode historical worktree lease fields")?;
        legacy.upgrade()?
    };
    // Current decoding normalizes SSH paths. Do that before sealing so the persisted bytes match
    // the decoded lease without a second serialization/hash pass. Envelope checks remain below.
    let lease = WorktreeLease::from_persistence_dto(lease)?;
    row.payload_json = serde_json::to_string(&lease)?;
    row.payload_hash = content_hash(row.payload_json.as_bytes());
    row.schema_version = WorktreeLease::SCHEMA_VERSION;
    Ok(row)
}

pub(super) async fn load(db: &DatabaseConnection) -> Result<Vec<WorktreeLease>> {
    let tx = db.begin().await?;
    let rows = studio_object::Entity::find()
        .filter(studio_object::Column::OwnerKind.eq(WorktreeLease::OWNER_KIND))
        .filter(studio_object::Column::ObjectKind.eq(WorktreeLease::OBJECT_KIND))
        .order_by_asc(studio_object::Column::OwnerId)
        .all(&tx)
        .await?;
    let mut leases = Vec::with_capacity(rows.len());
    for row in rows {
        let original_schema = row.schema_version;
        let row = normalize_historical_row(row)?;
        let upgrade = (row.schema_version != original_schema).then(|| studio_object::ActiveModel {
            schema_version: Set(row.schema_version),
            payload_hash: Set(row.payload_hash.clone()),
            payload_json: Set(row.payload_json.clone()),
            ..row.clone().into_active_model()
        });
        // All rows use the current decoder, including owner, identity, revision and hash checks.
        // A corrupt later record rolls back every preceding upgrade in this same transaction.
        let decoded = decode_object::<WorktreeLease>(row)?;
        if let Some(active) = upgrade {
            active.update(&tx).await?;
        }
        leases.push(decoded);
    }
    tx.commit().await?;
    Ok(leases)
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn insert(
        db: &DatabaseConnection,
        owner: &str,
        state: &str,
        corrupt: bool,
    ) -> Result<()> {
        let payload = serde_json::json!({
            "revision": 17, "state": state, "ownerKind": "child", "ownerThreadId": owner,
            "rootThreadId": "root", "projectId": "project", "sshAlias": null,
            "repositoryRoot": "/repo", "path": format!("/repo/.anywork/worktrees/root/{owner}"),
            "branch": format!("pure-agent-{owner}"), "baseCommit": "frozen-base",
            "restoreAuthorizedAt": 123456
        })
        .to_string();
        studio_object::ActiveModel {
            owner_kind: Set("agent".into()),
            owner_id: Set(owner.into()),
            object_kind: Set("worktreeLease".into()),
            revision: Set(17),
            schema_version: Set(2),
            payload_hash: Set(if corrupt {
                "broken".into()
            } else {
                content_hash(payload.as_bytes())
            }),
            payload_json: Set(payload),
            updated_at: Set(42),
        }
        .insert(db)
        .await?;
        Ok(())
    }

    #[tokio::test]
    async fn upgrade_retires_grants_preserving_identity_revision_and_state() -> Result<()> {
        let store = crate::studio::StudioStore::open_memory().await?;
        let db = store.database().clone();
        insert(&db, "active-child", "active", false).await?;
        insert(&db, "cleaned-child", "cleaned", false).await?;
        insert(&db, "cleanup-requested-child", "cleanupRequested", false).await?;
        let schema_three = studio_object::Entity::find_by_id((
            "agent".to_owned(),
            "cleaned-child".to_owned(),
            "worktreeLease".to_owned(),
        ))
        .one(&db)
        .await?
        .context("schema 3 lease")?;
        let mut payload: serde_json::Value = serde_json::from_str(&schema_three.payload_json)?;
        payload
            .as_object_mut()
            .context("schema 3 payload")?
            .remove("restoreAuthorizedAt");
        let payload = payload.to_string();
        let mut schema_three = schema_three.into_active_model();
        schema_three.payload_hash = Set(content_hash(payload.as_bytes()));
        schema_three.payload_json = Set(payload);
        schema_three.schema_version = Set(3);
        schema_three.update(&db).await?;
        let before = studio_object::Entity::find().all(&db).await?;
        let leases = load(&db).await?;
        assert_eq!(leases.len(), 3);
        let after = studio_object::Entity::find().all(&db).await?;
        for old in before {
            let new = after
                .iter()
                .find(|row| row.owner_id == old.owner_id)
                .context("retained owner")?;
            let mut old_payload: serde_json::Value = serde_json::from_str(&old.payload_json)?;
            old_payload
                .as_object_mut()
                .context("lease object")?
                .remove("restoreAuthorizedAt");
            old_payload
                .as_object_mut()
                .context("lease object")?
                .remove("branch");
            let owner = old_payload
                .as_object_mut()
                .context("old lease")?
                .remove("projectId")
                .context("old owner")?;
            old_payload["workspaceId"] = owner;
            assert_eq!(
                serde_json::from_str::<serde_json::Value>(&new.payload_json)?,
                old_payload
            );
            assert_eq!(new.revision, old.revision);
            assert_eq!(new.updated_at, old.updated_at);
            assert_eq!(new.schema_version, 5);
            assert_eq!(new.payload_hash, content_hash(new.payload_json.as_bytes()));
        }
        assert_eq!(load(&db).await?, leases, "upgrade is idempotent");
        store.close().await?;
        Ok(())
    }

    #[tokio::test]
    async fn latest_v2_schema_four_owners_upgrade_without_losing_states_or_revisions() -> Result<()>
    {
        let store = crate::studio::StudioStore::open_memory().await?;
        let db = store.database();
        for state in [
            "prepared",
            "active",
            "preserved",
            "cleanupRequested",
            "cleaned",
        ] {
            insert(db, state, state, false).await?;
            let row = studio_object::Entity::find_by_id((
                "agent".to_owned(),
                state.to_owned(),
                "worktreeLease".to_owned(),
            ))
            .one(db)
            .await?
            .context("old schema 4 row")?;
            let mut payload: serde_json::Value = serde_json::from_str(&row.payload_json)?;
            let object = payload.as_object_mut().context("old payload")?;
            object.remove("branch");
            object.remove("restoreAuthorizedAt");
            assert_eq!(object["projectId"], "project");
            assert!(!object.contains_key("workspaceId"));
            let payload = payload.to_string();
            let mut active = row.into_active_model();
            active.schema_version = Set(4);
            active.payload_hash = Set(content_hash(payload.as_bytes()));
            active.payload_json = Set(payload);
            active.update(db).await?;
        }
        let before = studio_object::Entity::find().all(db).await?;
        let leases = load(db).await?;
        assert_eq!(leases.len(), 5);
        for original in before {
            let migrated = studio_object::Entity::find_by_id((
                original.owner_kind.clone(),
                original.owner_id.clone(),
                original.object_kind.clone(),
            ))
            .one(db)
            .await?
            .context("upgraded owner")?;
            let mut expected: serde_json::Value = serde_json::from_str(&original.payload_json)?;
            let owner = expected
                .as_object_mut()
                .context("old object")?
                .remove("projectId")
                .context("frozen owner")?;
            expected["workspaceId"] = owner;
            assert_eq!(
                serde_json::from_str::<serde_json::Value>(&migrated.payload_json)?,
                expected
            );
            assert_eq!(migrated.schema_version, 5);
            assert_eq!(migrated.revision, original.revision);
            assert_eq!(migrated.updated_at, original.updated_at);
            assert_eq!(
                migrated.payload_hash,
                content_hash(migrated.payload_json.as_bytes())
            );
        }
        assert_eq!(load(db).await?, leases);
        store.close().await?;
        Ok(())
    }

    #[tokio::test]
    async fn ssh_upgrades_seal_canonical_bytes_and_leave_current_rows_untouched() -> Result<()> {
        let store = crate::studio::StudioStore::open_memory().await?;
        let db = store.database();
        for version in 2..=5 {
            let owner = format!("ssh-{version}");
            insert(db, &owner, "preserved", false).await?;
            let row = studio_object::Entity::find_by_id((
                "agent".to_owned(),
                owner.clone(),
                "worktreeLease".to_owned(),
            ))
            .one(db)
            .await?
            .context("SSH lease")?;
            let mut payload: serde_json::Value = serde_json::from_str(&row.payload_json)?;
            let object = payload.as_object_mut().context("SSH payload")?;
            object.insert("sshAlias".into(), "saved-endpoint".into());
            object.insert("repositoryRoot".into(), r"\repo\.".into());
            object.insert(
                "path".into(),
                format!(r"\repo\.anywork\worktrees\root\{owner}\.").into(),
            );
            if version >= 3 {
                object.remove("restoreAuthorizedAt");
            }
            if version >= 4 {
                object.remove("branch");
            }
            if version == 5 {
                let workspace = object.remove("projectId").context("old owner")?;
                object.insert("workspaceId".into(), workspace);
            }
            let payload = payload.to_string();
            let mut active = row.into_active_model();
            active.schema_version = Set(version);
            active.payload_hash = Set(content_hash(payload.as_bytes()));
            active.payload_json = Set(payload);
            active.update(db).await?;
        }
        let before = studio_object::Entity::find().all(db).await?;
        let leases = load(db).await?;
        assert_eq!(leases.len(), 4);
        for lease in &leases {
            assert_eq!(lease.ssh_alias.as_deref(), Some("saved-endpoint"));
            assert_eq!(lease.repository_root, "/repo");
            assert_eq!(
                lease.path,
                format!("/repo/.anywork/worktrees/root/{}", lease.owner_thread_id)
            );
        }
        for row in studio_object::Entity::find().all(db).await? {
            let old = before
                .iter()
                .find(|old| old.owner_id == row.owner_id)
                .context("original SSH row")?;
            if old.schema_version == 5 {
                assert_eq!(&row, old, "current payload bytes must not be rewritten");
                continue;
            }
            let owner = &row.owner_id;
            let expected = format!(
                r#"{{"revision":17,"state":"preserved","ownerKind":"child","ownerThreadId":"{owner}","rootThreadId":"root","workspaceId":"project","sshAlias":"saved-endpoint","repositoryRoot":"/repo","path":"/repo/.anywork/worktrees/root/{owner}","baseCommit":"frozen-base"}}"#
            );
            assert_eq!(row.payload_json, expected, "canonical schema 5 bytes");
            assert_eq!(row.payload_hash, content_hash(expected.as_bytes()));
            assert_eq!(row.schema_version, 5);
            assert_eq!(row.revision, old.revision);
            assert_eq!(row.updated_at, old.updated_at);
        }
        assert_eq!(load(db).await?, leases, "mixed-version load is idempotent");
        store.close().await?;
        Ok(())
    }

    #[tokio::test]
    async fn corrupt_lease_rolls_back_the_entire_upgrade() -> Result<()> {
        for fault in [
            "hash",
            "unknown-schema",
            "unpublished-close-draft",
            "revision",
            "owner",
            "path",
            "retired-grant",
            "current-hash",
            "current-revision",
        ] {
            let store = crate::studio::StudioStore::open_memory().await?;
            let db = store.database().clone();
            insert(&db, "a-valid", "preserved", false).await?;
            insert(&db, "z-corrupt", "cleaned", fault == "hash").await?;
            if fault != "hash" {
                let row = studio_object::Entity::find_by_id((
                    "agent".to_owned(),
                    "z-corrupt".to_owned(),
                    "worktreeLease".to_owned(),
                ))
                .one(&db)
                .await?
                .context("invalid-format lease")?;
                let mut payload: serde_json::Value = serde_json::from_str(&row.payload_json)?;
                if fault == "unpublished-close-draft" {
                    let object = payload.as_object_mut().context("draft object")?;
                    object.remove("branch");
                    object.remove("restoreAuthorizedAt");
                    object.insert("closeDisposition".into(), "cleanup".into());
                }
                let schema = match fault {
                    "unknown-schema" => 99,
                    "unpublished-close-draft" => 4,
                    "retired-grant" => 3,
                    "current-hash" | "current-revision" => {
                        let object = payload.as_object_mut().context("current object")?;
                        object.remove("branch");
                        object.remove("restoreAuthorizedAt");
                        let workspace = object.remove("projectId").context("old owner")?;
                        object.insert("workspaceId".into(), workspace);
                        5
                    }
                    _ => 2,
                };
                match fault {
                    "owner" => {
                        payload["ownerThreadId"] = "another-child".into();
                        payload["path"] = "/repo/.anywork/worktrees/root/another-child".into();
                    }
                    "path" => payload["path"] = "/repo/foreign".into(),
                    _ => {}
                }
                let payload = payload.to_string();
                let mut row = row.into_active_model();
                row.schema_version = Set(schema);
                row.payload_hash = Set(if fault == "current-hash" {
                    "broken".into()
                } else {
                    content_hash(payload.as_bytes())
                });
                if matches!(fault, "revision" | "current-revision") {
                    row.revision = Set(18);
                }
                row.payload_json = Set(payload);
                row.update(&db).await?;
            }
            let before = studio_object::Entity::find().all(&db).await?;
            assert!(load(&db).await.is_err(), "{fault} must not be migrated");
            assert_eq!(
                studio_object::Entity::find().all(&db).await?,
                before,
                "{fault} must roll back the preceding valid upgrade"
            );
            store.close().await?;
        }
        Ok(())
    }
}
