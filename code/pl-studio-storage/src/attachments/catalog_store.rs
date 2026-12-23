//! `attachments.toml` 的读取、校验、原子替换、发布与回滚事务。
//!
//! 每个 Thread 一把读写门，门表属于 [`AttachmentCatalogStore`] 并在其克隆之间共享。
//! 发布在门内读取上一版、合并新记录、校验并原子替换；替换后的目录同步失败时在同一
//! 把门内重新读取以判定已安装内容：仍是上一版就直接返回写入错误，已是新版则恢复
//! 上一版，无法确认时报告 [`AttachmentPublicationUncertain`]，由调用者保留尚未结算的
//! 对象。
//!
//! 宿主只提供目录位置、会话身份与旧版升级边界；授权条目的类型、签发与原件读取留在
//! 宿主。

use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    path::{Path, PathBuf},
    sync::{Arc, Mutex, Weak},
};

use anyhow::{Context, Result, ensure};
use pl_studio_config::toml_schema;
use pl_studio_protocol::StudioAttachmentModality;
use serde::{Serialize, de::DeserializeOwned};
use tokio::sync::OwnedMutexGuard;

use super::catalog::{
    ATTACHMENT_CATALOG_SCHEMA_VERSION, AttachmentCatalog, ENTITY, VERSION_KEY, decode, encode,
};
use crate::records::{AttachmentRecord, AttachmentStorage};
use crate::resource_store::{prepare_resource_directory, resource_key};
use crate::toml_store;

/// 有界展示预览的字节上限；清单校验与预览生成共用同一上限。
pub const MAX_PREVIEW_BYTES: usize = 512 * 1024;

pub fn is_common_image_media_type(media_type: &str) -> bool {
    matches!(
        media_type,
        "image/png" | "image/jpeg" | "image/webp" | "image/gif"
    )
}

/// 清单所在会话的物理位置，由宿主按登记的会话布局解析。
#[derive(Debug, Clone)]
pub struct AttachmentCatalogLocation {
    /// 清单所属 Thread；清单身份必须与它一致。
    pub thread_id: String,
    /// 会话私有目录；替换清单前确保它存在。
    pub root: PathBuf,
    /// `attachments.toml`。
    pub path: PathBuf,
    /// 会话 `resources/`，用于解析清单引用的资源。
    pub resources: PathBuf,
    /// 数据根；清单与资源路径都必须位于其下。
    pub data_home: PathBuf,
}

/// 一次清单事务需要的宿主事实。路径与会话归属都在读写门内按需解析：等待门期间
/// 登记可能变化，不提前快照。
pub trait AttachmentCatalogHost: Send + Sync {
    /// 按登记的会话布局给出清单位置。
    fn catalog_location(&self, thread_id: &str) -> Result<AttachmentCatalogLocation>;
    /// 该 Thread 当前登记归属的会话；未登记即拒绝。
    fn catalog_session_id(&self, thread_id: &str) -> Result<String>;
}

/// 清单完整性校验需要的授权条目归属事实；只读，不做 IO。
pub trait AttachmentAuthorization {
    fn thread_id(&self) -> &str;
    fn session_id(&self) -> &str;
    fn attachment_id(&self) -> &str;
    fn authorization_id(&self) -> &str;
    fn path(&self) -> &Path;
}

/// 旧版清单的显式升级边界：返回升级后的现行清单，非旧版返回 `Ok(None)`。升级本身
/// 不改写文件；原件备份与现行格式的发布由本模块在同一次读取内完成。
pub type LegacyUpgrade<'a, A> =
    &'a (dyn Fn(&Path, &str, &Path) -> Result<Option<AttachmentCatalog<A>>> + Sync);

/// 一个代次内各 Thread 的附件清单读写门。
#[derive(Clone, Default)]
pub struct AttachmentCatalogStore {
    gates: Arc<CatalogGates>,
}

#[derive(Default)]
struct CatalogGates {
    by_thread: Mutex<HashMap<String, Weak<tokio::sync::Mutex<()>>>>,
    #[cfg(feature = "test-support")]
    writes: test_support::WriteControls,
}

#[cfg(feature = "test-support")]
pub use test_support::AttachmentWriteFault;

#[cfg(feature = "test-support")]
mod test_support;

/// 保留清单的读写门，直到 actor 受理本次输入或回滚结束。
#[must_use = "retain the publication until the actor receipt or rollback"]
pub struct AttachmentPublication<'a, A> {
    store: &'a AttachmentCatalogStore,
    host: &'a dyn AttachmentCatalogHost,
    previous: AttachmentCatalog<A>,
    _gate: OwnedMutexGuard<()>,
}

/// 清单可能仍含本次尝试发布的内容。调用者必须保留其对象。
#[derive(Debug, thiserror::Error)]
#[error("attachment catalog write failed and restoration could not be confirmed")]
pub struct AttachmentPublicationUncertain {
    #[source]
    write: anyhow::Error,
    recovery: anyhow::Error,
}

impl<A> AttachmentPublication<'_, A>
where
    A: AttachmentAuthorization + Clone + Serialize,
{
    /// 用发布前的清单覆盖当前文件；失败时清单可能仍含本次发布的内容。
    pub async fn rollback(self) -> Result<()> {
        self.store.save(self.host, &self.previous).await
    }
}

impl AttachmentCatalogStore {
    /// 取得该 Thread 清单的读写门；最后一个持有者释放后门被回收。
    async fn lock(&self, thread_id: &str) -> OwnedMutexGuard<()> {
        let gate = {
            let mut locks = self
                .gates
                .by_thread
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if let Some(gate) = locks.get(thread_id).and_then(Weak::upgrade) {
                gate
            } else {
                locks.retain(|_, lock| lock.strong_count() != 0);
                let gate = Arc::new(tokio::sync::Mutex::new(()));
                locks.insert(thread_id.to_owned(), Arc::downgrade(&gate));
                gate
            }
        };
        gate.lock_owned().await
    }

    /// 读取现行清单，并持有该 Thread 的读写门直到返回。文件缺失时返回空清单；旧版在
    /// 升级边界解码后保留原件，并在同一把门内发布现行格式。完整性失败的错误带文档
    /// 迁移诊断，阶段为 `validate`。
    pub async fn load<A>(
        &self,
        host: &dyn AttachmentCatalogHost,
        thread_id: &str,
        legacy: LegacyUpgrade<'_, A>,
    ) -> Result<AttachmentCatalog<A>>
    where
        A: AttachmentAuthorization + Clone + Serialize + DeserializeOwned,
    {
        let _gate = self.lock(thread_id).await;
        load_locked(host, thread_id, legacy).await
    }

    /// 登记新记录与授权。没有新内容时不取门，直接返回 `None`。
    ///
    /// 发布在同一把门内完成：读取上一版、合并、校验、原子替换。替换失败时重新读取
    /// 以判定已安装内容：仍是上一版则返回写入错误；已是新版则恢复上一版后返回写入
    /// 错误；两者都无法确认时返回 [`AttachmentPublicationUncertain`]。回执以同一个
    /// `'a` 绑定本 store 与宿主：两者必须来自同一个调用方的借用。
    pub async fn publish<'a, A>(
        &'a self,
        host: &'a dyn AttachmentCatalogHost,
        thread_id: &str,
        legacy: LegacyUpgrade<'_, A>,
        records: Vec<AttachmentRecord>,
        authorizations: Vec<A>,
    ) -> Result<Option<AttachmentPublication<'a, A>>>
    where
        A: AttachmentAuthorization + Clone + PartialEq + Serialize + DeserializeOwned,
    {
        if records.is_empty() && authorizations.is_empty() {
            return Ok(None);
        }
        let gate = self.lock(thread_id).await;
        let previous = load_locked(host, thread_id, legacy).await?;
        #[cfg(feature = "test-support")]
        self.gates.writes.reach(thread_id).await;
        let mut catalog = previous.clone();
        catalog.records.extend(records);
        catalog.host_authorizations.extend(authorizations);
        if let Err(write) = self.save(host, &catalog).await {
            // A directory sync error can follow replacement. Resolve the installed contents
            // under this same gate before the caller releases any of the new objects.
            let recovery = match load_locked(host, thread_id, legacy).await {
                Ok(observed) if observed == previous => return Err(write),
                Ok(observed) if observed == catalog => match self.save(host, &previous).await {
                    Ok(()) => return Err(write),
                    Err(restore) => restore.context("restore previous attachment catalog"),
                },
                Ok(_) => anyhow::anyhow!("attachment catalog changed outside the publication"),
                Err(observe) => observe.context("verify installed attachment catalog"),
            };
            let error = AttachmentPublicationUncertain { write, recovery };
            tracing::error!(
                %thread_id,
                write = %format_args!("{:#}", error.write),
                recovery = %format_args!("{:#}", error.recovery),
                "Attachment catalog write could not be settled"
            );
            return Err(error.into());
        }
        Ok(Some(AttachmentPublication {
            store: self,
            host,
            previous,
            _gate: gate,
        }))
    }

    /// 校验后原子替换清单。校验失败原样返回，不附加文档迁移诊断。
    async fn save<A>(
        &self,
        host: &dyn AttachmentCatalogHost,
        catalog: &AttachmentCatalog<A>,
    ) -> Result<()>
    where
        A: AttachmentAuthorization + Clone + Serialize,
    {
        let location = host.catalog_location(&catalog.thread_id)?;
        validate(host, &location, catalog).await?;
        tokio::fs::create_dir_all(&location.root).await?;
        #[cfg(feature = "test-support")]
        let fault = self.gates.writes.take_fault(&catalog.thread_id);
        #[cfg(feature = "test-support")]
        if matches!(fault, Some(AttachmentWriteFault::BeforeReplace)) {
            return Err(std::io::Error::new(
                std::io::ErrorKind::StorageFull,
                "injected attachment catalog failure before replace",
            )
            .into());
        }
        write(&location.path, catalog).await?;
        #[cfg(feature = "test-support")]
        if matches!(fault, Some(AttachmentWriteFault::AfterReplace { .. })) {
            anyhow::bail!("injected attachment catalog directory sync failure");
        }
        Ok(())
    }
}

/// 不取门的读取：调用者已持有该 Thread 的读写门，发布失败后的复核也在同一把门内。
async fn load_locked<A>(
    host: &dyn AttachmentCatalogHost,
    thread_id: &str,
    legacy: LegacyUpgrade<'_, A>,
) -> Result<AttachmentCatalog<A>>
where
    A: AttachmentAuthorization + Clone + Serialize + DeserializeOwned,
{
    let location = host.catalog_location(thread_id)?;
    safe_path(&location.data_home, &location.path).await?;
    let content = match tokio::fs::read_to_string(&location.path).await {
        Ok(content) => content,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Ok(AttachmentCatalog {
                schema_version: ATTACHMENT_CATALOG_SCHEMA_VERSION,
                thread_id: thread_id.into(),
                records: Vec::new(),
                host_authorizations: Vec::new(),
            });
        }
        Err(error) => return Err(error.into()),
    };
    let upgraded = legacy(&location.path, &content, &location.resources)?;
    let catalog = match &upgraded {
        Some(catalog) => catalog.clone(),
        None => decode(&location.path, &content)?,
    };
    validate(host, &location, &catalog).await.map_err(|error| {
        toml_schema::migration_error(
            &location.path,
            ENTITY,
            Some(catalog.schema_version),
            ATTACHMENT_CATALOG_SCHEMA_VERSION,
            "validate",
            error,
        )
    })?;
    if upgraded.is_some() {
        backup_legacy_original(&location.path, &content)?;
        write(&location.path, &catalog).await?;
    }
    Ok(catalog)
}

/// 现行清单经阻塞写入边界原子替换；目录同步失败在替换之后才返回。
async fn write<A>(path: &Path, catalog: &AttachmentCatalog<A>) -> Result<()>
where
    A: Serialize + Clone,
{
    toml_store::write_file_atomically_async(path.to_path_buf(), encode(catalog)?).await
}

/// 清单与资源路径必须位于宿主数据根下，且不穿越链接。
async fn safe_path(data_home: &Path, candidate: &Path) -> Result<()> {
    pl_tool::workspace::path_safety::validate_path_for_write_async(data_home, candidate)
        .await
        .with_context(|| format!("unsafe storage path: {}", candidate.display()))
}

/// 升级旧版清单前保留原件；同一备份位置只接受与本次源一致的内容。
fn backup_legacy_original(path: &Path, content: &str) -> Result<()> {
    let version = toml_schema::integer_header(&toml::from_str(content)?, VERSION_KEY)
        .context("missing attachment catalog version")?;
    let bytes = content.as_bytes();
    let backup = path
        .with_file_name("migration-backups")
        .join(format!("attachment-catalog-v{version}"));
    prepare_resource_directory(&backup)?;
    let backup = backup.join("attachments.original.toml");
    if backup.try_exists()? {
        ensure!(
            std::fs::read(&backup)? == bytes,
            "attachment catalog backup differs from source"
        );
    } else {
        pl_tool::workspace::write_file_atomically(&backup, bytes)?;
    }
    Ok(())
}

async fn validate<A>(
    host: &dyn AttachmentCatalogHost,
    location: &AttachmentCatalogLocation,
    catalog: &AttachmentCatalog<A>,
) -> Result<()>
where
    A: AttachmentAuthorization,
{
    ensure!(
        catalog.thread_id == location.thread_id,
        "attachment catalog identity mismatch"
    );
    let session_id = host
        .catalog_session_id(&location.thread_id)
        .context("unknown Thread")?;
    let mut authorities = BTreeMap::new();
    for authority in &catalog.host_authorizations {
        ensure!(
            authority.thread_id() == catalog.thread_id
                && authority.session_id() == session_id
                && authority.path().is_absolute()
                && uuid::Uuid::parse_str(authority.authorization_id()).is_ok()
                && authorities
                    .insert(authority.authorization_id(), authority.attachment_id())
                    .is_none(),
            "attachment authorization identity mismatch"
        );
    }
    let mut ids = BTreeSet::new();
    for record in &catalog.records {
        ensure!(
            record.thread_id == catalog.thread_id && ids.insert(record.id.as_str()),
            "attachment identity mismatch"
        );
        let preview = match &record.storage {
            AttachmentStorage::Retained {
                original,
                normalized,
                preview,
                ..
            } => {
                original.validate()?;
                ensure!(
                    original.media_type() == record.media_type,
                    "original media type mismatch"
                );
                validate_resource(location, original.id()).await?;
                if let Some(image) = normalized {
                    image.validate()?;
                    ensure!(
                        record.modality == StudioAttachmentModality::Image
                            && is_common_image_media_type(image.media_type()),
                        "invalid normalized attachment"
                    );
                    validate_resource(location, image.id()).await?;
                }
                preview
            }
            AttachmentStorage::Snapshot { resource_id, .. } => {
                validate_resource(location, resource_id).await?;
                continue;
            }
            AttachmentStorage::Location {
                locator_id,
                preview,
                ..
            } => {
                ensure!(
                    authorities.get(locator_id.as_str()) == Some(&record.id.as_str()),
                    "attachment location authority is missing"
                );
                preview
            }
        };
        if let Some(preview) = preview {
            ensure!(
                record.modality == StudioAttachmentModality::Image
                    && preview.byte_size > 0
                    && preview.byte_size <= MAX_PREVIEW_BYTES as u64
                    && is_common_image_media_type(&preview.media_type),
                "invalid attachment preview metadata"
            );
            validate_resource(location, &preview.resource_id).await?;
        }
    }
    Ok(())
}

async fn validate_resource(location: &AttachmentCatalogLocation, resource_id: &str) -> Result<()> {
    let path = location.resources.join(resource_key(resource_id)?);
    safe_path(&location.data_home, &path).await
}
