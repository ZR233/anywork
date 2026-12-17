#[cfg(test)]
mod migration_tests {
    use super::super::AgentCloseRecord;
    use any_agent::context::content_hash;
    use anyhow::Context;
    use anyhow::Result;
    use pl_studio_storage::studio_objects::{decode_object, studio_object};
    use sea_orm::{
        ActiveModelTrait, ColumnTrait, ConnectionTrait, EntityTrait, IntoActiveModel, QueryFilter,
        QueryOrder,
    };
    use sea_orm::{Database, DatabaseBackend, DatabaseConnection, Statement};
    use serde_json::{Value, json};
    use std::path::Path;

    const STEP: &str = "m20261027_000005_agent_close_binding";

    const LEASE_POOL_STEP: &str = "m20261217_000009_worktree_home_pool";

    /// A lease persisted before schema 7 gains its optional archive and move fields with their
    /// defaults; a retired close journal names its original location without claiming a move.
    fn seal_lease_schema_seven(lease: &mut serde_json::Map<String, Value>) {
        for field in [
            "baseRef",
            "headCommit",
            "branchName",
            "snapshotRef",
            "snapshotCommit",
            "legacyPath",
        ] {
            lease.insert(field.into(), Value::Null);
        }
        lease.insert("migrationState".into(), "none".into());
    }

    async fn product_25() -> Result<DatabaseConnection> {
        let db = Database::connect("sqlite::memory:").await?;
        db.execute_unprepared(include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../pl-studio-storage/src/studio_store/product_schema.sql"
        )))
        .await?;
        db.execute_unprepared(include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../pl-studio-storage/src/studio_store/agent_evaluations.sql"
        )))
        .await?;
        db.execute_unprepared("PRAGMA user_version=25").await?;
        Ok(db)
    }

    fn legacy_record(repository: &Path, agent: &str, owned: bool) -> Value {
        let path = crate::agent::worktree::WorktreeManager::legacy_allocate_path(
            repository,
            "root",
            &crate::agent::worktree::WorktreeOwnership::Child {
                child_id: agent.into(),
            },
        );
        let worktree = owned.then(|| {
            json!({
                "lease": {
                    "revision": 9, "state": "preserved", "ownerKind": "child",
                    "ownerThreadId": agent, "rootThreadId": "root", "projectId": "project",
                    "sshAlias": null, "repositoryRoot": repository, "path": path,
                    "branch": "pure-agent-original", "baseCommit": "a".repeat(40),
                    "restoreAuthorizedAt": 123,
                },
                "identity": {"endpoint": {"kind": "local"}, "root": path},
            })
        });
        let git = owned.then(|| {
            json!({
                "delivery": {"endpoint": {"kind": "local"}, "root": repository},
                "expectedHead": "b".repeat(40), "expectedCommonDir": repository.join(".git"),
                "removalStarted": true,
            })
        });
        let cleanup = if owned {
            json!({"kind": "removed", "path": path})
        } else {
            json!({"kind": "notApplicable"})
        };
        json!({
            "agentId": agent, "parentId": "parent", "rootId": "root", "projectId": "project",
            "revision": 7, "force": owned, "worktree": worktree, "git": git,
            "executionClosed": true, "worktreeCleanup": cleanup,
            "error": {"code": "originalCloseFailure", "message": "original bounded failure", "retryable": true},
        })
    }

    fn legacy_row(repository: &Path, agent: &str, owned: bool) -> Result<studio_object::Model> {
        let payload = serde_json::to_string(&legacy_record(repository, agent, owned))?;
        Ok(studio_object::Model {
            owner_kind: "thread".into(),
            owner_id: agent.into(),
            object_kind: "agentClose".into(),
            schema_version: 1,
            revision: 7,
            payload_hash: content_hash(payload.as_bytes()),
            payload_json: payload,
            updated_at: 123456,
        })
    }

    async fn close_rows(db: &DatabaseConnection) -> Result<Vec<studio_object::Model>> {
        Ok(studio_object::Entity::find()
            .filter(studio_object::Column::ObjectKind.eq("agentClose"))
            .order_by_asc(studio_object::Column::OwnerKind)
            .order_by_asc(studio_object::Column::OwnerId)
            .all(db)
            .await?)
    }

    async fn product_format(db: &DatabaseConnection) -> Result<i64> {
        Ok(db
            .query_one_raw(Statement::from_string(
                DatabaseBackend::Sqlite,
                "PRAGMA user_version",
            ))
            .await?
            .context("product format")?
            .try_get_by_index(0)?)
    }

    #[tokio::test]
    async fn named_upgrade_preserves_closed_facts_with_and_without_owned_worktrees() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let db = product_25().await?;
        let mut expected = Vec::new();
        for (agent, owned) in [("a-owned", true), ("b-review", false)] {
            let row = legacy_row(temp.path(), agent, owned)?;
            row.into_active_model().insert(&db).await?;
            let mut payload = legacy_record(temp.path(), agent, owned);
            if owned {
                let lease = payload["worktree"]["lease"]
                    .as_object_mut()
                    .context("frozen lease")?;
                lease.remove("branch");
                lease.remove("restoreAuthorizedAt");
                let owner = lease.remove("projectId").context("legacy lease owner")?;
                lease.insert("workspaceId".into(), owner);
                seal_lease_schema_seven(lease);
            }
            let owner = payload
                .as_object_mut()
                .context("legacy close")?
                .remove("projectId")
                .context("legacy owner")?;
            payload["workspaceId"] = owner;
            if owned {
                payload["worktree"]["lease"]["gitPhase"] = "legacyUnknown".into();
                payload["git"]
                    .as_object_mut()
                    .unwrap()
                    .remove("removalStarted");
                payload["git"]["phase"] = "complete".into();
            }
            expected.push(payload);
        }
        // A current representation is validated without a rewrite even when this step is pending.
        let mut current = legacy_row(temp.path(), "c-current", false)?;
        current.schema_version = 4;
        let mut payload: Value = serde_json::from_str(&current.payload_json)?;
        let owner = payload
            .as_object_mut()
            .context("current close")?
            .remove("projectId")
            .context("current owner")?;
        payload["workspaceId"] = owner;
        current.payload_json = serde_json::to_string(&payload)?;
        current.payload_hash = content_hash(current.payload_json.as_bytes());
        current.clone().into_active_model().insert(&db).await?;
        crate::studio::store::schema::migrate(&db).await?;
        let rows = close_rows(&db).await?;
        for (row, expected) in rows[..2].iter().zip(expected) {
            assert_eq!(row.schema_version, 4);
            assert_eq!(row.revision, 7);
            assert_eq!(row.updated_at, 123456);
            assert_eq!(row.payload_hash, content_hash(row.payload_json.as_bytes()));
            assert_eq!(
                serde_json::to_value(decode_object::<AgentCloseRecord>(row.clone())?)?,
                expected
            );
        }
        assert_eq!(rows[2], current);
        assert_eq!(product_format(&db).await?, 30);
        assert!(
            db.query_one_raw(Statement::from_sql_and_values(
                DatabaseBackend::Sqlite,
                "SELECT version FROM seaql_migrations WHERE version=?",
                [STEP.into()],
            ))
            .await?
            .is_some()
        );
        crate::studio::store::schema::migrate(&db).await?;
        assert_eq!(
            close_rows(&db).await?,
            rows,
            "current records must remain byte-identical"
        );
        db.close().await?;
        Ok(())
    }

    #[tokio::test]
    async fn latest_v2_close_schema_two_preserves_frozen_cleanup_and_authorization_facts()
    -> Result<()> {
        let temp = tempfile::tempdir()?;
        let db = product_25().await?;
        let mut expected = Vec::new();
        for (agent, owned) in [("a-schema-two-owned", true), ("b-schema-two-review", false)] {
            let mut row = legacy_row(temp.path(), agent, owned)?;
            let mut old = legacy_record(temp.path(), agent, owned);
            if owned {
                let lease = old["worktree"]["lease"]
                    .as_object_mut()
                    .context("v2 lease")?;
                lease.remove("branch");
                lease.remove("restoreAuthorizedAt");
            }
            assert!(old.get("projectId").is_some());
            assert!(old.get("workspaceId").is_none());
            row.schema_version = 2;
            row.payload_json = old.to_string();
            row.payload_hash = content_hash(row.payload_json.as_bytes());
            row.into_active_model().insert(&db).await?;
            let owner = old
                .as_object_mut()
                .context("close")?
                .remove("projectId")
                .context("owner")?;
            old["workspaceId"] = owner;
            if owned {
                let owner = old["worktree"]["lease"]
                    .as_object_mut()
                    .context("lease")?
                    .remove("projectId")
                    .context("lease owner")?;
                old["worktree"]["lease"]["workspaceId"] = owner;
            }
            if owned {
                old["worktree"]["lease"]["gitPhase"] = "legacyUnknown".into();
                seal_lease_schema_seven(old["worktree"]["lease"].as_object_mut().context("lease")?);
                old["git"].as_object_mut().unwrap().remove("removalStarted");
                old["git"]["phase"] = "complete".into();
            }
            expected.push(old);
        }
        crate::studio::store::schema::migrate(&db).await?;
        let rows = close_rows(&db).await?;
        for (row, expected) in rows.iter().zip(expected) {
            assert_eq!(row.schema_version, 4);
            assert_eq!(row.revision, 7);
            assert_eq!(row.updated_at, 123456);
            assert_eq!(
                serde_json::to_value(decode_object::<AgentCloseRecord>(row.clone())?)?,
                expected
            );
        }
        crate::studio::store::schema::migrate(&db).await?;
        assert_eq!(close_rows(&db).await?, rows);
        db.close().await?;
        Ok(())
    }

    #[tokio::test]
    async fn invalid_close_fact_rolls_back_every_binding_and_named_completion() -> Result<()> {
        let temp = tempfile::tempdir()?;
        for fault in [
            "version",
            "hash",
            "ownerKind",
            "ownerId",
            "revision",
            "binding",
            "physical-legacy",
            "physical-current",
        ] {
            let db = product_25().await?;
            legacy_row(temp.path(), "a-valid", true)?
                .into_active_model()
                .insert(&db)
                .await?;
            let mut invalid = legacy_row(temp.path(), "z-invalid", true)?;
            match fault {
                "version" => invalid.schema_version = 99,
                "hash" => invalid.payload_hash = "wrong-hash".into(),
                "ownerKind" => invalid.owner_kind = "z-not-thread".into(),
                "ownerId" => invalid.owner_id = "z-other-owner".into(),
                "revision" => invalid.revision += 1,
                "binding" => {
                    let mut payload: Value = serde_json::from_str(&invalid.payload_json)?;
                    payload["worktree"]["lease"]["rootThreadId"] = json!("wrong-root");
                    invalid.payload_json = serde_json::to_string(&payload)?;
                    invalid.payload_hash = content_hash(invalid.payload_json.as_bytes());
                }
                "physical-legacy" | "physical-current" => {
                    // Keep all persisted ownership fields consistent, but use a path
                    // the host would never allocate for this child's worktree.
                    let mut payload: Value = serde_json::from_str(&invalid.payload_json)?;
                    let wrong = json!(temp.path().join("not-an-owned-worktree"));
                    payload["worktree"]["lease"]["path"] = wrong.clone();
                    payload["worktree"]["identity"]["root"] = wrong.clone();
                    payload["worktreeCleanup"]["path"] = wrong;
                    if fault == "physical-current" {
                        let close = payload.as_object_mut().context("close")?;
                        let workspace = close.remove("projectId").context("workspace")?;
                        close.insert("workspaceId".into(), workspace);
                        let lease = payload["worktree"]["lease"]
                            .as_object_mut()
                            .context("lease")?;
                        let workspace = lease.remove("projectId").context("lease workspace")?;
                        lease.insert("workspaceId".into(), workspace);
                        lease.remove("branch");
                        lease.remove("restoreAuthorizedAt");
                        lease.insert("gitPhase".into(), "legacyUnknown".into());
                        payload["git"]
                            .as_object_mut()
                            .unwrap()
                            .remove("removalStarted");
                        payload["git"]["phase"] = "complete".into();
                        invalid.schema_version = 4;
                    }
                    invalid.payload_json = payload.to_string();
                    invalid.payload_hash = content_hash(invalid.payload_json.as_bytes());
                    if fault == "physical-current" {
                        // Rejecting this sample must come from the host rule, not the DTO codec.
                        let _ = decode_object::<AgentCloseRecord>(invalid.clone())?;
                    }
                }
                _ => unreachable!(),
            }
            invalid.into_active_model().insert(&db).await?;
            let original = close_rows(&db).await?;
            let error = crate::studio::store::schema::migrate(&db)
                .await
                .expect_err(fault);
            if fault.starts_with("physical-") {
                assert!(
                    format!("{error:#}").contains("path: lease differs from its owned leaf"),
                    "{fault}: {error:#}"
                );
            }
            assert_eq!(
                close_rows(&db).await?,
                original,
                "{fault}: no partial representation upgrade"
            );
            assert_eq!(
                product_format(&db).await?,
                25,
                "{fault}: product format must roll back"
            );
            assert!(
                db.query_one_raw(Statement::from_sql_and_values(
                    DatabaseBackend::Sqlite,
                    "SELECT version FROM seaql_migrations WHERE version=?",
                    [STEP.into()],
                ))
                .await?
                .is_none(),
                "{fault}: no false migration completion"
            );
            db.close().await?;
        }
        Ok(())
    }

    #[tokio::test]
    async fn schema_28_upgrades_started_grants_once_and_keeps_terminal_facts() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let db = product_25().await?;
        crate::studio::store::schema::migrate(&db).await?;
        db.execute_unprepared(
            "DELETE FROM seaql_migrations WHERE version IN ('m20261212_000008_embedded_git', 'm20261217_000009_worktree_home_pool'); \
             PRAGMA user_version=28",
        )
        .await?;
        for (agent, started, terminal) in [
            ("done", true, true),
            ("pending", true, false),
            ("ready", false, false),
        ] {
            let mut row = legacy_row(temp.path(), agent, true)?;
            let mut value = legacy_record(temp.path(), agent, true);
            let owner = value.as_object_mut().unwrap().remove("projectId").unwrap();
            value["workspaceId"] = owner.clone();
            let lease = value["worktree"]["lease"].as_object_mut().unwrap();
            lease.remove("projectId");
            lease.remove("branch");
            lease.remove("restoreAuthorizedAt");
            lease.insert("workspaceId".into(), owner);
            value["git"]["removalStarted"] = started.into();
            if !terminal {
                value["worktreeCleanup"] = json!({"kind":"pending"});
            }
            row.schema_version = 3;
            row.payload_json = value.to_string();
            row.payload_hash = content_hash(row.payload_json.as_bytes());
            row.into_active_model().insert(&db).await?;
        }
        crate::studio::store::schema::migrate(&db).await?;
        let rows = close_rows(&db).await?;
        assert_eq!(rows.len(), 3);
        for row in &rows {
            assert_eq!(row.schema_version, 4);
            let value: Value = serde_json::from_str(&row.payload_json)?;
            assert_eq!(
                value["git"]["phase"],
                match row.owner_id.as_str() {
                    "done" => "complete",
                    "pending" => "legacyUnknown",
                    "ready" => "preflight",
                    _ => unreachable!(),
                }
            );
            assert_eq!(value["worktree"]["lease"]["gitPhase"], "legacyUnknown");
            // A close journal keeps its original binding: the retired-pool move belongs to the
            // standalone lease fact, which this historical record never owns.
            assert_eq!(value["worktree"]["lease"]["migrationState"], "none");
            assert_eq!(value["worktree"]["lease"]["legacyPath"], Value::Null);
            decode_object::<AgentCloseRecord>(row.clone())?;
        }
        crate::studio::store::schema::migrate(&db).await?;
        assert_eq!(rows, close_rows(&db).await?);
        Ok(())
    }

    #[tokio::test]
    async fn schema_28_upgrade_marks_retired_pool_leases_for_their_controlled_move() -> Result<()> {
        use pl_studio_storage::worktree_lease::WorktreeLease;

        let db = product_25().await?;
        crate::studio::store::schema::migrate(&db).await?;
        db.execute_unprepared(
            "DELETE FROM seaql_migrations WHERE version IN ('m20261212_000008_embedded_git', 'm20261217_000009_worktree_home_pool'); \
             PRAGMA user_version=28",
        )
        .await?;
        for (owner, ssh_alias) in [("local-owner", None), ("remote-owner", Some("studio"))] {
            let payload = json!({
                "revision": 5,
                "state": "preserved",
                "ownerKind": "child",
                "ownerThreadId": owner,
                "rootThreadId": "root",
                "workspaceId": "project",
                "sshAlias": ssh_alias,
                "repositoryRoot": "/repo",
                "path": format!("/repo/.anywork/worktrees/root/{owner}"),
                "baseCommit": "a".repeat(40),
                "gitPhase": "bound",
            })
            .to_string();
            studio_object::Model {
                owner_kind: "agent".into(),
                owner_id: owner.into(),
                object_kind: "worktreeLease".into(),
                revision: 5,
                schema_version: 6,
                payload_hash: content_hash(payload.as_bytes()),
                payload_json: payload,
                updated_at: 42,
            }
            .into_active_model()
            .insert(&db)
            .await?;
        }
        crate::studio::store::schema::migrate(&db).await?;
        assert_eq!(product_format(&db).await?, 30);
        assert!(
            db.query_one_raw(Statement::from_sql_and_values(
                DatabaseBackend::Sqlite,
                "SELECT version FROM seaql_migrations WHERE version=?",
                [LEASE_POOL_STEP.into()],
            ))
            .await?
            .is_some(),
            "the worktree pool step must be recorded"
        );
        for (owner, pending) in [
            ("local-owner", "pendingLocalMove"),
            ("remote-owner", "pendingRemoteMove"),
        ] {
            let row = studio_object::Entity::find_by_id((
                "agent".to_owned(),
                owner.to_owned(),
                "worktreeLease".to_owned(),
            ))
            .one(&db)
            .await?
            .context("upgraded lease")?;
            assert_eq!(row.schema_version, 7);
            let lease = decode_object::<WorktreeLease>(row)?;
            let legacy = format!("/repo/.anywork/worktrees/root/{owner}");
            assert_eq!(lease.migration_state.label(), pending);
            assert_eq!(lease.legacy_path.as_deref(), Some(legacy.as_str()));
            assert_eq!(lease.path, legacy);
        }
        Ok(())
    }
}
