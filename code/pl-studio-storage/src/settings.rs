//! `settings.toml`: 产品设置键值对象的 canonical TOML 存储。
//!
//! 旧 `app_settings` 表属于旧会话版本，v2 不导入；普通启动与运行期只读写本文件。
//! 根 `schemaVersion` 由 version-migrate 类型化链管理（1→2 见 `migration`）：只有源为
//! 旧版时才原子持久化一次，当前版本读取是纯 no-op。每个 mutation 使用同一把锁完成
//! 读取-修改-原子替换，`revision` 单调递增并提供幂等 no-op。
//!
//! 已知 `observed:accountUsage:v2` key 的 value 结构由 `payload` 定义；读取与写入
//! 边界只接受当前 payload，不再承担历史格式分派。

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, ensure};

use crate::toml_store::{self, RevisionedTomlStore};
use pl_studio_config::toml_schema::{self, LoadedDocument};
pub mod payload;

use version_migrate::{IntoDomain, Versioned};

use crate::toml_store::RevisionedDocument;

pub const ENTITY: &str = "settings";
pub const VERSION_KEY: &str = "schemaVersion";

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SettingEntry {
    pub key: String,
    pub value: String,
    pub updated_at: i64,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize, Versioned)]
#[versioned(version = "2.0.0")]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SettingsDocument {
    pub revision: u64,
    pub entries: Vec<SettingEntry>,
}

pub fn current_version() -> anyhow::Result<u32> {
    toml_schema::integer_version(SettingsDocument::VERSION)
}

impl IntoDomain<SettingsDocument> for SettingsDocument {
    fn into_domain(self) -> SettingsDocument {
        self
    }
}

impl RevisionedDocument for SettingsDocument {
    const KIND: &'static str = "Studio settings";
    const VERSION_KEY: &'static str = VERSION_KEY;

    fn revision_mut(&mut self) -> &mut u64 {
        &mut self.revision
    }
}

#[derive(Clone)]
pub struct SettingsStore {
    store: RevisionedTomlStore<SettingsDocument>,
}

impl SettingsStore {
    pub async fn load(
        path: PathBuf,
        decode: fn(&Path, &str) -> Result<LoadedDocument<SettingsDocument>>,
    ) -> Result<Self> {
        let document = toml_store::load_document(
            path.clone(),
            || SettingsDocument {
                revision: 1,
                entries: Vec::new(),
            },
            |path, content| async move {
                let loaded = decode(&path, &content)?;
                validate(
                    &path,
                    &loaded.document,
                    loaded.source_version,
                    current_version()?,
                )?;
                toml_store::persist_migrated(&path, loaded).await
            },
        )
        .await?;
        Ok(Self {
            store: RevisionedTomlStore::new(path, document),
        })
    }

    pub fn get(&self, key: &str) -> Option<String> {
        self.store
            .lock()
            .entries
            .iter()
            .find(|entry| entry.key == key)
            .map(|entry| entry.value.clone())
    }

    pub async fn put(&self, key: &str, value: &str) -> Result<()> {
        ensure!(!key.trim().is_empty(), "setting key must not be empty");
        if key == payload::KEY {
            payload::parse_current(value).with_context(|| {
                format!("setting {key} must hold the current account usage payload")
            })?;
        }
        let key = key.to_string();
        let value = value.to_string();
        self.mutate(move |document| {
            let updated_at = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_secs() as i64;
            match document.entries.iter_mut().find(|entry| entry.key == key) {
                Some(existing) if existing.value == value => false,
                Some(existing) => {
                    existing.value = value;
                    existing.updated_at = updated_at;
                    true
                }
                None => {
                    document.entries.push(SettingEntry {
                        key,
                        value,
                        updated_at,
                    });
                    true
                }
            }
        })
        .await
    }

    /// 把当前内存文档写入 canonical 文件；文件已存在时不覆盖。
    ///
    /// 只有全新安装的初始化使用，用来在任何 mutation 之前落盘完整空文档；正常运行
    /// 写入都经 [`Self::put`]，历史版本的升级持久化发生在 [`Self::load`] 内。
    pub async fn persist_if_absent(&self) -> Result<()> {
        self.store.persist_if_absent().await
    }

    async fn mutate(
        &self,
        change: impl FnOnce(&mut SettingsDocument) -> bool + Send + 'static,
    ) -> Result<()> {
        self.store.mutate(|document| Ok(change(document))).await
    }
}

fn validate(path: &Path, document: &SettingsDocument, source: u32, target: u32) -> Result<()> {
    let invalid = |error: anyhow::Error| {
        toml_schema::migration_error(path, ENTITY, Some(source), target, "validate", error)
    };
    if document.revision < 1 {
        return Err(invalid(anyhow::anyhow!(
            "Studio settings revision is invalid"
        )));
    }
    let mut seen = std::collections::BTreeSet::new();
    for entry in &document.entries {
        if entry.key.trim().is_empty() {
            return Err(invalid(anyhow::anyhow!("Studio settings key is empty")));
        }
        if !seen.insert(entry.key.as_str()) {
            return Err(invalid(anyhow::anyhow!(
                "Studio settings contain a duplicate key"
            )));
        }
        if entry.key == payload::KEY {
            payload::parse_current(&entry.value).map_err(invalid)?;
        }
    }
    Ok(())
}
