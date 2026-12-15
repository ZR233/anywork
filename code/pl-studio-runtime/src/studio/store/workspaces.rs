#[cfg(test)]
use pl_studio_storage::workspaces::{WorkspaceEntry, WorkspaceStore};

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;
    use anyhow::Result;
    use pl_studio_config::toml_schema::{self, DocumentMigrationFailed};
    use pl_studio_migration::workspaces::schema;
    use pl_studio_protocol::WorkspaceKind;
    use pl_studio_storage::studio_store::directory::{
        DirectoryDelta, ProjectDirectoryRecord, ProjectRemoval,
    };
    use pl_studio_storage::workspaces::WorkspacesDocument;

    fn current_entry() -> WorkspaceEntry {
        WorkspaceEntry {
            id: "project-a".into(),
            kind: WorkspaceKind::Project,
            name: "A".into(),
            path: "/tmp/a".into(),
            ssh_alias: Some("host".into()),
            created_at: 1,
            updated_at: 2,
            last_opened_at: Some(3),
            closed: false,
        }
    }

    fn project_upsert(id: &str, kind: WorkspaceKind) -> ProjectDirectoryRecord {
        ProjectDirectoryRecord {
            id: id.into(),
            kind,
            name: id.into(),
            path: format!("/workspaces/{id}"),
            ssh_alias: None,
            created_at: 1,
            updated_at: 2,
            last_opened_at: None,
            closed: false,
        }
    }

    fn empty_store_bytes(revision: u64) -> String {
        toml_schema::encode(
            &WorkspacesDocument {
                revision,
                workspaces: Vec::new(),
            },
            schema::SCHEMA_KEY,
        )
        .expect("encode empty workspaces")
    }

    #[tokio::test]
    async fn current_bytes_are_not_rewritten() {
        let dir = tempfile::tempdir().expect("temp");
        let path = dir.path().join("workspaces.toml");
        let document = WorkspacesDocument {
            revision: 5,
            workspaces: vec![current_entry()],
        };
        let encoded = toml_schema::encode(&document, schema::SCHEMA_KEY).expect("encode");
        tokio::fs::write(&path, &encoded).await.expect("write");
        let store = WorkspaceStore::load(path.clone(), schema::load_document)
            .await
            .expect("load current");
        assert_eq!(store.revision_for_test(), 5);
        assert_eq!(
            tokio::fs::read_to_string(&path).await.expect("read"),
            encoded
        );
    }

    #[tokio::test]
    async fn incomplete_identity_leaves_original_bytes() {
        let dir = tempfile::tempdir().expect("temp");
        let path = dir.path().join("workspaces.toml");
        let raw = "schemaVersion = 1\nrevision = 1\n\n[[workspaces]]\nid = \"\"\nname = \"A\"\npath = \"/tmp/a\"\ncreatedAt = 1\nupdatedAt = 1\n";
        tokio::fs::write(&path, raw).await.expect("write");
        let error = WorkspaceStore::load(path.clone(), schema::load_document)
            .await
            .err()
            .expect("invalid identity");
        assert!(error.is::<DocumentMigrationFailed>());
        assert_eq!(
            tokio::fs::read_to_string(&path).await.expect("unchanged"),
            raw
        );
    }

    #[tokio::test]
    async fn workspace_schema_one_migrates_all_fields_and_is_idempotent() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let path = temp.path().join("workspaces.toml");
        let old = r#"
schemaVersion = 1
revision = 17

[[workspaces]]
id = "open"
name = "保留项目"
path = "/projects/kept"
createdAt = 3
updatedAt = 8
lastOpenedAt = 7
closed = false

[[workspaces]]
id = "closed"
name = "Remote"
path = "/srv/kept"
sshAlias = "remote"
createdAt = 4
updatedAt = 11
lastOpenedAt = 9
closed = true
"#;
        tokio::fs::write(&path, old).await?;
        let store = WorkspaceStore::load(path.clone(), schema::load_document).await?;
        assert_eq!(store.revision_for_test(), 17);
        assert_eq!(store.entries().len(), 2);
        let entries = store.entries();
        assert_eq!(entries[0].kind, WorkspaceKind::Project);
        assert_eq!(entries[0].id, "open");
        assert_eq!(entries[0].name, "保留项目");
        assert_eq!(entries[0].path, "/projects/kept");
        assert_eq!(entries[0].created_at, 3);
        assert_eq!(entries[0].updated_at, 8);
        assert_eq!(entries[0].last_opened_at, Some(7));
        assert!(!entries[0].closed);
        assert_eq!(entries[1].kind, WorkspaceKind::Project);
        assert_eq!(entries[1].ssh_alias.as_deref(), Some("remote"));
        assert_eq!(entries[1].last_opened_at, Some(9));
        assert!(entries[1].closed);
        let migrated_bytes = tokio::fs::read(&path).await?;
        let migrated_text = std::str::from_utf8(&migrated_bytes)?;
        let migrated: toml::Table = toml::from_str(migrated_text)?;
        assert_eq!(migrated["schemaVersion"].as_integer(), Some(2));
        assert_eq!(migrated["revision"].as_integer(), Some(17));
        let mut expected: toml::Table = toml::from_str(old)?;
        expected.insert("schemaVersion".into(), toml::Value::Integer(2));
        for entry in expected["workspaces"].as_array_mut().expect("workspaces") {
            entry
                .as_table_mut()
                .expect("workspace entry")
                .insert("kind".into(), toml::Value::String("project".into()));
        }
        assert_eq!(migrated, expected);
        let reopened = WorkspaceStore::load(path.clone(), schema::load_document).await?;
        assert_eq!(reopened.entries(), entries);
        assert_eq!(tokio::fs::read(&path).await?, migrated_bytes);
        Ok(())
    }

    async fn apply_workspace_delta(store: &WorkspaceStore, delta: DirectoryDelta) -> Result<()> {
        store
            .apply_delta(
                delta
                    .project_upserts
                    .into_iter()
                    .map(|row| WorkspaceEntry {
                        id: row.id,
                        kind: row.kind,
                        name: row.name,
                        path: row.path,
                        ssh_alias: row.ssh_alias,
                        created_at: row.created_at,
                        updated_at: row.updated_at,
                        last_opened_at: row.last_opened_at,
                        closed: row.closed,
                    })
                    .collect(),
                delta
                    .project_removals
                    .into_iter()
                    .map(|row| (row.workspace_id, row.closed_at))
                    .collect(),
            )
            .await
    }

    #[tokio::test]
    async fn apply_delta_rejects_invalid_candidates_without_publishing() -> Result<()> {
        let cases = [
            DirectoryDelta {
                project_upserts: vec![
                    project_upsert("standalone-a", WorkspaceKind::Standalone),
                    project_upsert("standalone-b", WorkspaceKind::Standalone),
                ],
                ..Default::default()
            },
            DirectoryDelta {
                project_upserts: vec![
                    project_upsert("same-id", WorkspaceKind::Project),
                    project_upsert("same-id", WorkspaceKind::Standalone),
                ],
                ..Default::default()
            },
            DirectoryDelta {
                project_upserts: vec![project_upsert(
                    "created-standalone",
                    WorkspaceKind::Standalone,
                )],
                project_removals: vec![ProjectRemoval {
                    workspace_id: "created-standalone".into(),
                    session_ids: Vec::new(),
                    closed_at: 3,
                }],
                ..Default::default()
            },
        ];

        for delta in cases {
            let dir = tempfile::tempdir()?;
            let path = dir.path().join("workspaces.toml");
            let original = empty_store_bytes(9);
            tokio::fs::write(&path, &original).await?;
            let store = WorkspaceStore::load(path.clone(), schema::load_document).await?;

            assert!(apply_workspace_delta(&store, delta).await.is_err());
            assert!(store.entries().is_empty());
            assert_eq!(store.revision_for_test(), 9);
            assert_eq!(tokio::fs::read_to_string(path).await?, original);
        }
        Ok(())
    }

    #[tokio::test]
    async fn concurrent_standalone_upserts_commit_at_most_one_owner() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("workspaces.toml");
        tokio::fs::write(&path, empty_store_bytes(1)).await?;
        let store = WorkspaceStore::load(path.clone(), schema::load_document).await?;
        let barrier = Arc::new(tokio::sync::Barrier::new(3));

        let first = {
            let store = store.clone();
            let barrier = barrier.clone();
            tokio::spawn(async move {
                barrier.wait().await;
                apply_workspace_delta(
                    &store,
                    DirectoryDelta {
                        project_upserts: vec![project_upsert(
                            "standalone-a",
                            WorkspaceKind::Standalone,
                        )],
                        ..Default::default()
                    },
                )
                .await
            })
        };
        let second = {
            let store = store.clone();
            let barrier = barrier.clone();
            tokio::spawn(async move {
                barrier.wait().await;
                apply_workspace_delta(
                    &store,
                    DirectoryDelta {
                        project_upserts: vec![project_upsert(
                            "standalone-b",
                            WorkspaceKind::Standalone,
                        )],
                        ..Default::default()
                    },
                )
                .await
            })
        };

        barrier.wait().await;
        let results = [first.await?, second.await?];
        assert_eq!(results.iter().filter(|result| result.is_ok()).count(), 1);
        let entries = store.entries();
        assert_eq!(
            entries
                .iter()
                .filter(|entry| entry.kind == WorkspaceKind::Standalone)
                .count(),
            1
        );
        let reopened = WorkspaceStore::load(path.clone(), schema::load_document).await?;
        assert_eq!(reopened.entries(), entries);
        Ok(())
    }
}
