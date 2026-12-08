use anyhow::Result;
use pl_studio_protocol::StudioAttachmentModality;
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use version_migrate::{IntoDomain, MigratesTo, Migrator, Versioned};

use super::{ATTACHMENT_CATALOG_SCHEMA_VERSION, AttachmentCatalog};
use crate::records::{AttachmentRecord, AttachmentStorage};

pub const ENTITY: &str = "attachment-catalog";
pub const VERSION_KEY: &str = "schemaVersion";

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
enum AttachmentModalityV1 {
    Image,
    Video,
    File,
}

impl From<AttachmentModalityV1> for StudioAttachmentModality {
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
pub struct AttachmentRecordV1 {
    pub id: String,
    pub thread_id: String,
    modality: AttachmentModalityV1,
    media_type: String,
    filename: Option<String>,
    #[serde(rename = "storagePath")]
    pub blob_relative_path: String,
    pub byte_size: u64,
    pub content_sha256: String,
    width: Option<u32>,
    height: Option<u32>,
    created_at: i64,
}

#[derive(Debug, Serialize, Deserialize, Versioned)]
#[versioned(version = "1.0.0")]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct AttachmentCatalogV1 {
    pub thread_id: String,
    pub records: Vec<AttachmentRecordV1>,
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
pub struct AttachmentCatalogV2 {
    pub thread_id: String,
    pub records: Vec<AttachmentRecordV1>,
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
    pub fn into_record(self, resource_id: String) -> AttachmentRecord {
        AttachmentRecord {
            id: self.id,
            thread_id: self.thread_id,
            modality: self.modality.into(),
            media_type: self.media_type,
            filename: self.filename,
            storage: AttachmentStorage::Snapshot {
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

pub fn decode_v2(path: &std::path::Path, content: &str) -> Result<AttachmentCatalogV2> {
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
pub struct AttachmentCatalogV4<A> {
    pub thread_id: String,
    pub records: Vec<AttachmentRecord>,
    #[serde(default = "Vec::new", skip_serializing_if = "Vec::is_empty")]
    pub host_authorizations: Vec<A>,
}

pub fn decode_v4_table<A: DeserializeOwned>(
    path: &std::path::Path,
    table: toml::Table,
) -> Result<AttachmentCatalog<A>> {
    let document: AttachmentCatalogV4<A> =
        crate::toml_schema::decode_current_table(path, table, ENTITY, VERSION_KEY)?;
    Ok(AttachmentCatalog {
        schema_version: ATTACHMENT_CATALOG_SCHEMA_VERSION,
        thread_id: document.thread_id,
        records: document.records,
        host_authorizations: document.host_authorizations,
    })
}

pub fn decode<A: DeserializeOwned>(
    path: &std::path::Path,
    content: &str,
) -> Result<AttachmentCatalog<A>> {
    let target = ATTACHMENT_CATALOG_SCHEMA_VERSION;
    let table = crate::toml_schema::parse(path, content, ENTITY, target)?;
    match crate::toml_schema::integer_header(&table, VERSION_KEY) {
        Some(version) if version == target => decode_v4_table(path, table),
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

pub fn encode<A: Serialize + Clone>(document: &AttachmentCatalog<A>) -> Result<String> {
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
    use crate::records::{AttachmentRecord, AttachmentStorage};
    use pl_studio_protocol::StudioAttachmentModality;

    fn catalog() -> AttachmentCatalog<()> {
        AttachmentCatalog {
            schema_version: 4,
            host_authorizations: Vec::new(),
            thread_id: "thread-a".into(),
            records: vec![AttachmentRecord {
                id: "attachment-a".into(),
                thread_id: "thread-a".into(),
                modality: StudioAttachmentModality::Image,
                media_type: "image/png".into(),
                filename: Some("image.png".into()),
                storage: AttachmentStorage::Snapshot {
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
        let loaded: AttachmentCatalog<()> =
            decode(std::path::Path::new("attachments.toml"), &encoded)?;
        assert_eq!(loaded.thread_id, expected.thread_id);
        assert_eq!(loaded.records, expected.records);
        Ok(())
    }

    #[test]
    fn future_and_missing_catalog_versions_are_typed_document_failures() {
        for input in [
            "schemaVersion = 99\nthreadId = 'thread-a'\nrecords = []\n",
            "threadId = 'thread-a'\nrecords = []\n",
        ] {
            let error = decode::<()>(std::path::Path::new("attachments.toml"), input)
                .expect_err("must reject");
            assert!(error.chain().any(|cause| {
                cause
                    .downcast_ref::<crate::toml_schema::DocumentMigrationFailed>()
                    .is_some()
            }));
        }
    }
}
