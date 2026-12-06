use anyhow::Result;
use serde::{Deserialize, Serialize};
use version_migrate::{IntoDomain, MigratesTo, Migrator, Versioned};

use super::{ATTACHMENT_CATALOG_SCHEMA_VERSION, AttachmentCatalog};

const ENTITY: &str = "attachment-catalog";
const VERSION_KEY: &str = "schemaVersion";

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
enum AttachmentModalityV1 {
    Image,
    Video,
    File,
}

impl From<AttachmentModalityV1> for crate::StudioAttachmentModality {
    fn from(value: AttachmentModalityV1) -> Self {
        match value {
            AttachmentModalityV1::Image => Self::Image,
            AttachmentModalityV1::Video => Self::Video,
            AttachmentModalityV1::File => Self::File,
        }
    }
}

#[derive(Debug, Serialize, Deserialize, Versioned)]
#[versioned(version = "1.0.0")]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(in crate::studio) struct AttachmentRecordV1 {
    pub(in crate::studio) id: String,
    pub(in crate::studio) thread_id: String,
    modality: AttachmentModalityV1,
    media_type: String,
    filename: Option<String>,
    #[serde(rename = "storagePath")]
    pub(in crate::studio) blob_relative_path: String,
    pub(in crate::studio) byte_size: u64,
    pub(in crate::studio) content_sha256: String,
    width: Option<u32>,
    height: Option<u32>,
    created_at: i64,
}

#[derive(Debug, Serialize, Deserialize, Versioned)]
#[versioned(version = "1.0.0")]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct AttachmentCatalogV1 {
    pub(in crate::studio) thread_id: String,
    pub(in crate::studio) records: Vec<AttachmentRecordV1>,
}

impl IntoDomain<AttachmentRecordV1> for AttachmentRecordV1 {
    fn into_domain(self) -> AttachmentRecordV1 {
        self
    }
}

impl IntoDomain<AttachmentCatalogV1> for AttachmentCatalogV1 {
    fn into_domain(self) -> AttachmentCatalogV1 {
        self
    }
}

#[derive(Debug, Serialize, Deserialize, Versioned)]
#[versioned(version = "2.0.0")]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(in crate::studio) struct AttachmentCatalogV2 {
    pub(in crate::studio) thread_id: String,
    pub(in crate::studio) records: Vec<AttachmentRecordV1>,
}
impl MigratesTo<AttachmentCatalogV2> for AttachmentCatalogV1 {
    fn migrate(self) -> AttachmentCatalogV2 {
        AttachmentCatalogV2 {
            thread_id: self.thread_id,
            records: self.records,
        }
    }
}
impl IntoDomain<AttachmentCatalogV2> for AttachmentCatalogV2 {
    fn into_domain(self) -> Self {
        self
    }
}
impl AttachmentRecordV1 {
    pub(in crate::studio) fn into_record(self, resource_id: String) -> crate::AttachmentRecord {
        crate::AttachmentRecord {
            id: self.id,
            thread_id: self.thread_id,
            modality: self.modality.into(),
            media_type: self.media_type,
            filename: self.filename,
            storage: crate::AttachmentStorage::Snapshot {
                resource_id,
                byte_size: self.byte_size,
            },
            width: self.width,
            height: self.height,
            created_at: self.created_at,
        }
    }
}

fn migrator() -> Result<&'static Migrator> {
    static MIGRATOR: std::sync::OnceLock<Migrator> = std::sync::OnceLock::new();
    if let Some(migrator) = MIGRATOR.get() {
        return Ok(migrator);
    }
    let mut migrator = Migrator::new();
    migrator
        .register(
            Migrator::define(ENTITY)
                .with_keys(VERSION_KEY, "data")
                .from::<AttachmentCatalogV1>()
                .step::<AttachmentCatalogV2>()
                .into::<AttachmentCatalogV2>(),
        )
        .map_err(|error| crate::toml_schema::chain_error(ENTITY, error))?;
    Ok(MIGRATOR.get_or_init(|| migrator))
}

pub(in crate::studio) fn decode_v2(
    path: &std::path::Path,
    content: &str,
) -> Result<AttachmentCatalogV2> {
    let loaded = crate::toml_schema::load::<AttachmentCatalogV1, AttachmentCatalogV2>(
        path,
        content,
        migrator()?,
        ENTITY,
        VERSION_KEY,
    )?;
    Ok(loaded.document)
}

#[derive(Debug, Serialize, Deserialize, Versioned)]
#[versioned(version = "4.0.0")]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct AttachmentCatalogV4 {
    pub(in crate::studio) thread_id: String,
    records: Vec<crate::AttachmentRecord>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    host_authorizations: Vec<crate::HostAttachmentAuthorization>,
}

pub(super) fn decode(path: &std::path::Path, content: &str) -> Result<AttachmentCatalog> {
    let target = ATTACHMENT_CATALOG_SCHEMA_VERSION;
    let table = crate::toml_schema::parse(path, content, ENTITY, target)?;
    match crate::toml_schema::integer_header(&table, VERSION_KEY) {
        Some(version) if version == target => {
            let document: AttachmentCatalogV4 =
                crate::toml_schema::decode_current_table(path, table, ENTITY, VERSION_KEY)?;
            Ok(AttachmentCatalog {
                schema_version: target,
                thread_id: document.thread_id,
                records: document.records,
                host_authorizations: document.host_authorizations,
            })
        }
        version => Err(crate::toml_schema::migration_error(
            path,
            ENTITY,
            version,
            target,
            "preflight",
            anyhow::anyhow!("unsupported attachment catalog schema"),
        )),
    }
}

/// Upgrade under the catalog reader/writer gate; only the current decoder is used afterward.
pub(super) fn prepare_v3(
    path: &std::path::Path,
    content: &str,
    root: &std::path::Path,
) -> Result<Option<AttachmentCatalog>> {
    use anyhow::{Context, ensure};
    let mut table =
        crate::toml_schema::parse(path, content, ENTITY, ATTACHMENT_CATALOG_SCHEMA_VERSION)?;
    if crate::toml_schema::integer_header(&table, VERSION_KEY) != Some(3) {
        return Ok(None);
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
        let id = crate::resource_migration::materialize(root, &digest, len)?;
        let key = crate::resource_store::resource_key(&id)?;
        archive_paths.insert(root.join(digest), root.join(key));
        snapshot.insert("resourceId".into(), id.into());
    }
    table.insert(
        VERSION_KEY.into(),
        i64::from(ATTACHMENT_CATALOG_SCHEMA_VERSION).into(),
    );
    let document: AttachmentCatalogV4 =
        crate::toml_schema::decode_current_table(path, table, ENTITY, VERSION_KEY)?;
    let mut catalog = AttachmentCatalog {
        schema_version: ATTACHMENT_CATALOG_SCHEMA_VERSION,
        thread_id: document.thread_id,
        records: document.records,
        host_authorizations: document.host_authorizations,
    };
    for authority in &mut catalog.host_authorizations {
        if let Some(path) = archive_paths.get(&authority.path) {
            authority.path = path.clone();
        }
    }
    Ok(Some(catalog))
}

pub(super) fn backup_v3(path: &std::path::Path, bytes: &[u8]) -> Result<()> {
    let backup = path
        .with_file_name("migration-backups")
        .join("attachment-catalog-v3");
    crate::resource_store::prepare_resource_directory(&backup)?;
    let backup = backup.join("attachments.original.toml");
    if backup.try_exists()? {
        anyhow::ensure!(
            std::fs::read(backup)? == bytes,
            "attachment catalog backup differs from source"
        );
    } else {
        pl_tool::workspace::write_file_atomically(&backup, bytes)?;
    }
    Ok(())
}

pub(super) fn encode(document: &AttachmentCatalog) -> Result<String> {
    crate::toml_schema::encode(
        &AttachmentCatalogV4 {
            thread_id: document.thread_id.clone(),
            records: document.records.clone(),
            host_authorizations: document.host_authorizations.clone(),
        },
        VERSION_KEY,
    )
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
        assert_eq!(table[VERSION_KEY].as_integer(), Some(4));
        let loaded = decode(std::path::Path::new("attachments.toml"), &encoded)?;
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
        let session = store.registered_session_paths(&thread.id)?;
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
        let catalog = decode(&path, &upgraded)?;
        assert_eq!(catalog.schema_version, 4);
        let crate::AttachmentStorage::Snapshot { resource_id, .. } = &catalog.records[0].storage
        else {
            anyhow::bail!("upgraded record is not a snapshot");
        };
        let key = crate::resource_store::resource_key(resource_id)?;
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
        store.close().await?;
        Ok(())
    }

    #[test]
    fn future_and_missing_catalog_versions_are_typed_document_failures() {
        for input in [
            "schemaVersion = 99\nthreadId = 'thread-a'\nrecords = []\n",
            "threadId = 'thread-a'\nrecords = []\n",
        ] {
            let error =
                decode(std::path::Path::new("attachments.toml"), input).expect_err("must reject");
            assert!(error.chain().any(|cause| {
                cause
                    .downcast_ref::<crate::toml_schema::DocumentMigrationFailed>()
                    .is_some()
            }));
        }
    }
}
