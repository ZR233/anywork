//! 现行（schema 4）附件目录的 DTO 与 TOML 编解码。
use std::path::Path;

use anyhow::Result;
use pl_studio_config::toml_schema;
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use version_migrate::Versioned;

use crate::records::AttachmentRecord;

pub const ATTACHMENT_CATALOG_SCHEMA_VERSION: u32 = 4;
pub const ENTITY: &str = "attachment-catalog";
pub const VERSION_KEY: &str = "schemaVersion";

/// 一个 Thread 的附件清单。`A` 是宿主签发并随目录持久化的位置授权条目。
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AttachmentCatalog<A> {
    pub schema_version: u32,
    pub thread_id: String,
    pub records: Vec<AttachmentRecord>,
    #[serde(default)]
    pub host_authorizations: Vec<A>,
}

/// 目录文件中的现行形状；根 `schemaVersion` 由 [`Versioned`] 声明。
#[derive(Debug, Serialize, Deserialize, Versioned)]
#[versioned(version = "4.0.0")]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AttachmentCatalogV4<A> {
    pub thread_id: String,
    pub records: Vec<AttachmentRecord>,
    #[serde(default = "Vec::new", skip_serializing_if = "Vec::is_empty")]
    pub host_authorizations: Vec<A>,
}

/// 解码已通过版本准入的现行表。旧版升级边界改写表后也从这里进入现行解码。
pub fn decode_v4_table<A: DeserializeOwned>(
    path: &Path,
    table: toml::Table,
) -> Result<AttachmentCatalog<A>> {
    let document: AttachmentCatalogV4<A> =
        toml_schema::decode_current_table(path, table, ENTITY, VERSION_KEY)?;
    Ok(AttachmentCatalog {
        schema_version: ATTACHMENT_CATALOG_SCHEMA_VERSION,
        thread_id: document.thread_id,
        records: document.records,
        host_authorizations: document.host_authorizations,
    })
}

/// 只接受现行版本；其余版本的错误与迁移边界使用同一文档失败类型。
pub fn decode<A: DeserializeOwned>(path: &Path, content: &str) -> Result<AttachmentCatalog<A>> {
    let target = ATTACHMENT_CATALOG_SCHEMA_VERSION;
    let table = toml_schema::parse(path, content, ENTITY, target)?;
    match toml_schema::integer_header(&table, VERSION_KEY) {
        Some(version) if version == target => decode_v4_table(path, table),
        version => Err(toml_schema::migration_error(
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
    toml_schema::encode(
        &AttachmentCatalogV4 {
            thread_id: document.thread_id.clone(),
            records: document.records.clone(),
            host_authorizations: document.host_authorizations.clone(),
        },
        VERSION_KEY,
    )
}
