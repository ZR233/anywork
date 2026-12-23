use anyhow::Result;
pub(in crate::studio) use pl_studio_storage::attachments::{ENTITY, VERSION_KEY, decode_v5_table};
#[cfg(test)]
pub(in crate::studio) use pl_studio_storage::attachments::{decode, encode};

use super::{ATTACHMENT_CATALOG_SCHEMA_VERSION, AttachmentCatalog};

/// Upgrade under the catalog reader/writer gate; only the current decoder is used afterward.
pub(super) fn prepare_legacy(
    path: &std::path::Path,
    content: &str,
    root: &std::path::Path,
) -> Result<Option<AttachmentCatalog>> {
    use anyhow::{Context, ensure};
    let mut table = pl_studio_config::toml_schema::parse(
        path,
        content,
        ENTITY,
        ATTACHMENT_CATALOG_SCHEMA_VERSION,
    )?;
    match pl_studio_config::toml_schema::integer_header(&table, VERSION_KEY) {
        Some(4) => {
            // V4 external locations remain external. Never fetch files on upgrade.
            table.insert(
                VERSION_KEY.into(),
                i64::from(ATTACHMENT_CATALOG_SCHEMA_VERSION).into(),
            );
            let catalog = decode_v5_table(path, table)?;
            ensure!(
                catalog
                    .records
                    .iter()
                    .all(|r| !matches!(r.storage, crate::AttachmentStorage::Retained { .. })),
                "invalid V4 attachment"
            );
            return Ok(Some(catalog));
        }
        Some(3) => {}
        _ => return Ok(None),
    }
    let mut archive_paths = std::collections::BTreeMap::new();
    let records = table
        .get_mut("records")
        .and_then(toml::Value::as_array_mut)
        .context("legacy attachment catalog has no records")?;
    for record in records {
        let storage = record
            .get_mut("storage")
            .and_then(toml::Value::as_table_mut)
            .context("legacy attachment has no storage")?;
        let snapshot = match storage.get("kind").and_then(toml::Value::as_str) {
            Some("snapshot") => storage,
            Some("location") => match storage.get_mut("preview") {
                None => continue,
                Some(preview) => preview.as_table_mut().context("invalid legacy preview")?,
            },
            _ => anyhow::bail!("unknown legacy attachment storage"),
        };
        let digest = snapshot
            .remove("contentSha256")
            .and_then(|value| value.as_str().map(str::to_owned))
            .context("legacy attachment has no digest")?;
        let stored = snapshot
            .remove("storagePath")
            .context("legacy attachment has no path")?;
        ensure!(
            stored.as_str() == Some(&format!("resources/{digest}")),
            "legacy attachment path differs from digest"
        );
        let len = snapshot
            .get("byteSize")
            .and_then(toml::Value::as_integer)
            .and_then(|len| u64::try_from(len).ok())
            .context("invalid legacy attachment length")?;
        let id = pl_studio_migration::resource::materialize(root, &digest, len)?;
        let key = pl_studio_storage::resource_store::resource_key(&id)?;
        archive_paths.insert(root.join(digest), root.join(key));
        snapshot.insert("resourceId".into(), id.into());
    }
    table.insert(
        VERSION_KEY.into(),
        i64::from(ATTACHMENT_CATALOG_SCHEMA_VERSION).into(),
    );
    let mut catalog: AttachmentCatalog = decode_v5_table(path, table)?;
    for authority in &mut catalog.host_authorizations {
        if let Some(path) = archive_paths.get(&authority.path) {
            authority.path = path.clone();
        }
    }
    Ok(Some(catalog))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn catalog() -> AttachmentCatalog {
        AttachmentCatalog {
            schema_version: 1,
            host_authorizations: Vec::new(),
            thread_id: "thread-a".into(),
            records: vec![crate::studio::records::AttachmentRecord {
                id: "attachment-a".into(),
                thread_id: "thread-a".into(),
                modality: crate::StudioAttachmentModality::Image,
                media_type: "image/png".into(),
                filename: Some("image.png".into()),
                storage: crate::AttachmentStorage::Snapshot {
                    resource_id: "pl.studio.resource:0196a3b4-c5d6-7e8f-9a0b-1c2d3e4f5a6b".into(),
                    byte_size: 4,
                },
                width: Some(2),
                height: Some(2),
                created_at: 7,
            }],
        }
    }

    #[test]
    fn current_catalog_persists_records_with_an_integer_version() -> Result<()> {
        let expected = catalog();
        let encoded = encode(&expected)?;
        let table: toml::Table = toml::from_str(&encoded)?;
        assert_eq!(table[VERSION_KEY].as_integer(), Some(5));
        let loaded = decode::<crate::HostAttachmentAuthorization>(
            std::path::Path::new("attachments.toml"),
            &encoded,
        )?;
        assert_eq!(loaded.thread_id, expected.thread_id);
        assert_eq!(loaded.records, expected.records);
        Ok(())
    }

    #[tokio::test]
    async fn upgrades_catalog_v3_snapshot_and_preserves_originals() -> Result<()> {
        use crate::studio::StudioStore;

        let store = StudioStore::open_memory().await?;
        let mut thread = crate::Thread::placeholder("catalog-v3-thread");
        thread.workspace_id = "project-test".into();
        thread.agent_path = thread.id.clone();
        crate::test_support::storage::register_test_thread(&store, &thread).await?;
        let session = store.product().registered_session_paths(&thread.id)?;
        let resources = session.resources_dir();
        std::fs::create_dir_all(&resources)?;
        let bytes = b"version three attachment";
        let digest = any_agent::context::content_hash(bytes);
        let key = digest.strip_prefix("sha256:").unwrap();
        let legacy_file = resources.join(key);
        std::fs::write(&legacy_file, bytes)?;
        let original = format!(
            r#"schemaVersion = 3
threadId = "{}"
[[records]]
id = "snapshot"
threadId = "{}"
modality = "file"
mediaType = "text/plain"
createdAt = 1
[records.storage]
kind = "snapshot"
storagePath = "resources/{key}"
contentSha256 = "{key}"
byteSize = {}
"#,
            thread.id,
            thread.id,
            bytes.len()
        );
        let path = session.attachments_catalog();
        std::fs::write(&path, &original)?;

        let (actual, media_type) = store.read_attachment_bytes(&thread.id, "snapshot").await?;
        assert_eq!(actual, bytes);
        assert_eq!(media_type, "text/plain");
        let upgraded = std::fs::read_to_string(&path)?;
        let catalog = decode::<crate::HostAttachmentAuthorization>(&path, &upgraded)?;
        assert_eq!(catalog.schema_version, 5);
        let crate::AttachmentStorage::Snapshot { resource_id, .. } = &catalog.records[0].storage
        else {
            anyhow::bail!("upgraded record is not a snapshot");
        };
        let key = pl_studio_storage::resource_store::resource_key(resource_id)?;
        assert_eq!(uuid::Uuid::parse_str(key)?.get_version_num(), 5);
        assert_eq!(std::fs::read(legacy_file)?, bytes);
        assert_eq!(
            std::fs::read_to_string(
                session
                    .root()
                    .join("migration-backups/attachment-catalog-v3/attachments.original.toml")
            )?,
            original,
        );
        store.product().close().await?;
        Ok(())
    }

    #[tokio::test]
    async fn upgrades_v4_without_reading_external_files_or_overwriting_v3_backup() -> Result<()> {
        use crate::studio::StudioStore;
        let store = StudioStore::open_memory().await?;
        let mut thread = crate::Thread::placeholder("catalog-v4-thread");
        thread.workspace_id = "project-test".into();
        thread.agent_path = thread.id.clone();
        crate::test_support::storage::register_test_thread(&store, &thread).await?;
        let session = store.product().registered_session_paths(&thread.id)?;
        let mut old = catalog();
        old.thread_id.clone_from(&thread.id);
        old.records[0].thread_id.clone_from(&thread.id);
        let text = encode(&old)?.replace("schemaVersion = 5", "schemaVersion = 4");
        let path = session.attachments_catalog();
        std::fs::write(&path, &text)?;
        assert_eq!(
            store.list_thread_attachments(&thread.id).await?,
            old.records
        );
        assert_eq!(
            std::fs::read_to_string(
                session
                    .root()
                    .join("migration-backups/attachment-catalog-v4/attachments.original.toml")
            )?,
            text
        );
        let saved = std::fs::read_to_string(path)?;
        assert_eq!(
            decode::<crate::HostAttachmentAuthorization>(
                std::path::Path::new("attachments.toml"),
                &saved
            )?
            .schema_version,
            5
        );
        store.product().close().await?;
        Ok(())
    }

    #[test]
    fn future_and_missing_catalog_versions_are_typed_document_failures() {
        for input in [
            "schemaVersion = 99\nthreadId = 'thread-a'\nrecords = []\n",
            "threadId = 'thread-a'\nrecords = []\n",
        ] {
            let error = decode::<crate::HostAttachmentAuthorization>(
                std::path::Path::new("attachments.toml"),
                input,
            )
            .expect_err("must reject");
            assert!(error.chain().any(|cause| {
                cause
                    .downcast_ref::<pl_studio_config::toml_schema::DocumentMigrationFailed>()
                    .is_some()
            }));
        }
    }
}
