//! Instance-scoped successful model observations; independent of persisted settings.
use std::{
    collections::BTreeMap,
    fs,
    io::Read,
    path::{Path, PathBuf},
};

use pl_model::{
    config::{AccountConfig, AccountId},
    model::CatalogModel,
    protocol::discovery::{ModelCatalogQuery, ModelCatalogQueryError},
};
use pl_studio_protocol::{
    StudioModelCatalogCacheWarning as CacheWarning, StudioModelCatalogError as CatalogError,
    StudioModelCatalogSource as Source, StudioModelCatalogStatus as Status,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio_util::sync::CancellationToken;

use crate::desired::StudioConfig;
use pl_protocol::{PureError, Result};

const CACHE_BYTES_LIMIT: usize = 8 * 1024 * 1024;
const NORMALIZATION_REVISION: u32 = 8;
/// 当前快照绑定供应商协议，目录成员保存原生声明或经迁移的历史记录。
const CACHE_SCHEMA: u32 = 5;
/// A legacy import claim is a few hundred bytes; bound the read like every other cache document.
const CLAIM_BYTES_LIMIT: usize = 4096;
const CLAIM_FILE: &str = "legacy-import-claim.json";
const CLAIM_VERSION: u32 = 1;

/// 新观察只写原生声明和顺序。旧快照无法还原原始报文，单独标记到下一次完整刷新。
#[derive(Serialize, Deserialize)]
#[serde(tag = "source", rename_all = "camelCase", deny_unknown_fields)]
enum CachedModel {
    Native {
        model_id: String,
        declarations: Vec<pl_model::model::NativeDeclaration>,
        observation: pl_model::model::ModelObservation,
    },
    Historical {
        model: Box<CatalogModel>,
    },
}

#[derive(Clone)]
pub struct Observation {
    pub identity: Option<String>,
    pub generation: u64,
    pub cancellation: CancellationToken,
    pub cache: Option<SuccessCache>,
    pub status: Status,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SuccessCache {
    schema: u32,
    protocol: pl_model::protocol::ProtocolId,
    #[serde(default)]
    normalization_revision: u32,
    /// 快照是否由记录的查询身份完整响应验证过。
    verification: CacheVerification,
    identity: String,
    pub success_at: i64,
    pub checked_at: i64,
    pub etag: Option<String>,
    #[serde(skip)]
    pub models: Vec<CatalogModel>,
}

/// 成功快照的来源。旧查询身份（v1）的 `model.json` 从未记录厂商协议，因此这类快照只能作为
/// 展示与失败回退的历史事实，不能冒充当前协议的新观察。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
enum CacheVerification {
    /// 由该文件记录身份的完整响应解码并验证。
    Verified,
    /// 从退役查询身份认领的快照；在完整响应重新验证前不得参与解码继承或条件请求。
    LegacyMigrated,
}

impl SuccessCache {
    pub fn new(
        account: &AccountId,
        query: &ModelCatalogQuery,
        etag: Option<String>,
        models: Vec<CatalogModel>,
        success_at: i64,
    ) -> Self {
        Self {
            schema: CACHE_SCHEMA,
            protocol: query.protocol().clone(),
            normalization_revision: NORMALIZATION_REVISION,
            verification: CacheVerification::Verified,
            identity: full_identity(account, query.identity()),
            success_at,
            checked_at: success_at,
            etag,
            models,
        }
    }
    /// 只有当前查询身份完整验证过的快照可以作为解码器的前次声明或条件请求来源。
    pub fn is_verified(&self) -> bool {
        self.verification == CacheVerification::Verified
    }
    pub fn query_etag(&self) -> Option<&str> {
        // A previous normalization cannot be upgraded from a bodyless 304. Keep
        // its snapshot for failures but fetch the body under the current rules.
        (self.is_verified() && self.normalization_revision == NORMALIZATION_REVISION)
            .then_some(self.etag.as_deref())
            .flatten()
    }
    pub fn not_modified(&self, etag: Option<String>, checked_at: i64) -> Self {
        Self {
            checked_at,
            etag,
            ..self.clone()
        }
    }
    pub fn persist(&self, directory: &Path, account: &AccountId, identity: &str) -> Result<()> {
        if self.identity != full_identity(account, identity) {
            return Err(PureError::ConfigError(
                "model cache identity mismatch".into(),
            ));
        }
        let path = cache_path(directory, account, identity);
        let mut document = serde_json::to_value(self)
            .map_err(|_| PureError::ConfigError("could not encode catalog".into()))?;
        let rows = self
            .models
            .iter()
            .map(|model| match &model.observation {
                Some(observation) if !model.declarations.is_empty() => CachedModel::Native {
                    model_id: model.spec.metadata.model_id.clone(),
                    declarations: model.declarations.clone(),
                    observation: observation.clone(),
                },
                _ => CachedModel::Historical {
                    model: Box::new(model.clone()),
                },
            })
            .collect::<Vec<_>>();
        document["models"] = serde_json::to_value(rows)
            .map_err(|_| PureError::ConfigError("could not encode catalog rows".into()))?;
        let bytes = serde_json::to_vec(&document)
            .map_err(|_| PureError::ConfigError("could not encode model observation".into()))?;
        if bytes.len() > CACHE_BYTES_LIMIT {
            return Err(PureError::ConfigError(
                "model observation exceeds cache size limit".into(),
            ));
        }
        write_bytes_atomically(&path, &bytes)
    }
}

/// Single-file atomic replacement for cache documents outside the canonical config payload.
fn write_bytes_atomically(path: &Path, bytes: &[u8]) -> Result<()> {
    let parent = path
        .parent()
        .ok_or_else(|| std::io::Error::other("model cache path has no parent"))?;
    fs::create_dir_all(parent)?;
    // On Windows canonicalization supplies the verbatim path prefix needed
    // by the atomic writer's native move, including its longer temporary name.
    let path = parent.canonicalize()?.join(
        path.file_name()
            .ok_or_else(|| std::io::Error::other("model cache path has no filename"))?,
    );
    pl_tool::workspace::write_file_atomically(&path, bytes)?;
    Ok(())
}

/// 结合已有观察与磁盘缓存重算每个账号的目录观察。
///
/// 调用方持有 Settings 命令的串行锁，或在发布任何 canonical 状态之前调用，因此同一账号的旧缓存
/// 认领与快照写入不会并发；缓存故障只记录在该账号的观察上，不中断其它账号。
/// Legacy declaration decoding is supplied by the product's historical format owner.
pub type LegacyModelUpgrade = fn(serde_json::Value) -> anyhow::Result<serde_json::Value>;

pub fn reconcile(
    directory: Option<&Path>,
    desired: &StudioConfig,
    old: &BTreeMap<AccountId, Observation>,
    generation: u64,
    migrate_model: LegacyModelUpgrade,
) -> Result<BTreeMap<AccountId, Observation>> {
    let mut next = BTreeMap::new();
    for (id, account) in &desired.models.accounts {
        let supported = directory.is_some() && account.discovery_profile()?.is_some();
        let query = if supported {
            match ModelCatalogQuery::for_account(account) {
                Ok(query) => Some(query),
                Err(ModelCatalogQueryError::Definition(error)) => return Err(error.into()),
                Err(_) => None,
            }
        } else {
            None
        };
        let identity = query.as_ref().map(|query| query.identity().to_owned());
        if let Some(previous) = old.get(id)
            && previous.identity == identity
            && previous.status.supported == supported
        {
            next.insert(id.clone(), previous.clone());
            continue;
        }
        let mut observation = Observation {
            identity: identity.clone(),
            generation,
            cancellation: CancellationToken::new(),
            cache: None,
            status: Status {
                query_generation: generation,
                operation_id: None,
                supported,
                source: Source::Default,
                probing: false,
                last_success_at: None,
                checked_at: None,
                error: None,
                cache_warning: None,
            },
        };
        if let (Some(query), Some(directory)) = (&query, directory) {
            // 当前查询身份已有成功文件时先验证并使用它，不再回看退役身份的旧快照。
            let cached = match read_cache(directory, id, query.identity(), account, migrate_model) {
                Ok(Some(cache)) => Ok(Some(cache)),
                Ok(None) if !query.uses_chatgpt_subscription() => {
                    import_legacy_cache(directory, id, query, account, migrate_model)
                }
                Ok(None) => Ok(None),
                Err(warning) => Err(warning),
            };
            match cached {
                Ok(Some(cache)) => adopt_cached(&mut observation, cache),
                Ok(None) => {}
                Err(warning) => observation.status.cache_warning = Some(warning),
            }
        }
        next.insert(id.clone(), observation);
    }
    Ok(next)
}

fn adopt_cached(observation: &mut Observation, cache: SuccessCache) {
    observation.status.source = Source::Cached;
    observation.status.last_success_at = Some(cache.success_at);
    observation.status.checked_at = Some(cache.checked_at);
    observation.cache = Some(cache);
}

/// Prepare effective declarations without changing existing SIWC bindings.
pub(crate) fn stage_effective<'a>(
    desired: &StudioConfig,
    observations: &BTreeMap<AccountId, Observation>,
    retain_subscription: impl Fn(&AccountId) -> Option<&'a AccountConfig>,
) -> Result<StudioConfig> {
    let mut config = desired.clone();
    for (id, account) in &mut config.models.accounts {
        if account.uses_chatgpt_subscription()
            && let Some(retained) = retain_subscription(id)
        {
            // Carry the previously published declaration without reviving an admission
            // invalidated by a failing query while unrelated settings are being edited.
            *account = retained.clone();
        } else {
            stage_overlay(account, observations.get(id))?;
        }
    }
    config.models.reconcile_model_catalog()?;
    Ok(config)
}

/// A probe changes one account. In particular, do not stage (and later republish) other
/// subscriptions' old snapshots when their live grants may already have been invalidated.
pub(crate) fn stage_catalog_update(
    current: &StudioConfig,
    id: &AccountId,
    observation: &Observation,
) -> Result<StudioConfig> {
    let mut config = current.clone();
    let account = config
        .models
        .accounts
        .get_mut(id)
        .ok_or_else(|| PureError::ConfigError("model observation account is missing".into()))?;
    stage_overlay(account, Some(observation))?;
    config.models.reconcile_model_catalog()?;
    Ok(config)
}

fn stage_overlay(account: &mut AccountConfig, observation: Option<&Observation>) -> Result<()> {
    account.clear_model_catalog_overlay();
    if let Some(observation) = observation
        && let Some(cache) = &observation.cache
    {
        if account.uses_chatgpt_subscription() {
            let identity = observation.identity.as_deref().ok_or_else(|| {
                PureError::ConfigError("ChatGPT catalog observation has no query identity".into())
            })?;
            account.set_chatgpt_catalog_overlay(identity, cache.models.clone())?;
        } else {
            account.set_model_catalog_overlay(cache.models.clone())?;
        }
    }
    Ok(())
}

/// 校验完成后将旧缓存按当前格式写回，保留原有成员与时间。
fn read_cache(
    directory: &Path,
    account_id: &AccountId,
    identity: &str,
    account: &AccountConfig,
    migrate_model: LegacyModelUpgrade,
) -> std::result::Result<Option<SuccessCache>, CacheWarning> {
    let path = cache_path(directory, account_id, identity);
    let Some(file) = read_cache_file(
        &path,
        &full_identity(account_id, identity),
        account.uses_chatgpt_subscription().then_some(identity),
        account,
        migrate_model,
    )?
    else {
        return Ok(None);
    };
    if file.converted {
        file.cache
            .persist(directory, account_id, identity)
            .map_err(|_| CacheWarning::Read)?;
    }
    Ok(Some(file.cache))
}

/// 一个 `model.json`：按文件所在身份目录声明的语义解码，并保留原始字节摘要。
struct CachedFile {
    cache: SuccessCache,
    /// 原始文件字节，用于在认领时证明来源未被外部改写。
    bytes: Vec<u8>,
    /// 文件使用了较早的 schema，仅在内存中规范化为当前结构。
    converted: bool,
}

impl CachedFile {
    fn source_hash(&self) -> String {
        hex::encode(Sha256::digest(&self.bytes))
    }
}

/// 同一旧查询身份只认领一个当前查询身份。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct LegacyImportClaim {
    version: u32,
    source_identity: String,
    source_hash: String,
    target_identity: String,
    phase: LegacyImportPhase,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
enum LegacyImportPhase {
    /// 认领已记录、快照尚未提交；同目标重启可续接。
    Prepared,
    /// 快照已提交到目标身份。
    Complete,
}

/// 读取并校验一个缓存文件。缺少验证字段的旧 schema 按当前身份语义规范化；旧查询身份的快照由
/// [`import_legacy_cache`] 覆盖成显式的历史快照，那里是唯一的判断点。
fn read_cache_file(
    path: &Path,
    expected_identity: &str,
    subscription_identity: Option<&str>,
    account: &AccountConfig,
    migrate_model: LegacyModelUpgrade,
) -> std::result::Result<Option<CachedFile>, CacheWarning> {
    let file = match fs::File::open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err(CacheWarning::Read),
    };
    let mut bytes = Vec::new();
    file.take(CACHE_BYTES_LIMIT as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| CacheWarning::Read)?;
    if bytes.len() > CACHE_BYTES_LIMIT {
        return Err(CacheWarning::Schema);
    }
    let mut value: serde_json::Value =
        serde_json::from_slice(&bytes).map_err(|_| CacheWarning::Schema)?;
    if value.is_null() && subscription_identity.is_some() {
        // A durable invalidation has no reusable inventory or ETag.
        return Ok(None);
    }
    let schema = value
        .get("schema")
        .and_then(serde_json::Value::as_u64)
        .ok_or(CacheWarning::Schema)?;
    if schema == 1 {
        let models = value
            .get_mut("models")
            .and_then(serde_json::Value::as_array_mut)
            .ok_or(CacheWarning::Schema)?;
        for model in models {
            let object = model.as_object_mut().ok_or(CacheWarning::Schema)?;
            if let Some(legacy) = object.remove("slug") {
                if object
                    .get("model_id")
                    .is_some_and(|current| current != &legacy)
                {
                    return Err(CacheWarning::Declaration);
                }
                object.insert("model_id".into(), legacy);
            }
            // Legacy normalized values survive, but cannot claim field presence or recency.
            object.remove("observation");
        }
        value["normalizationRevision"] = 1.into();
    }
    if !(1..=u64::from(CACHE_SCHEMA)).contains(&schema) {
        return Err(CacheWarning::Schema);
    }
    let saved = value
        .as_object_mut()
        .and_then(|obj| obj.remove("models"))
        .ok_or(CacheWarning::Schema)?;
    if schema < 3 {
        value["verification"] =
            serde_json::to_value(CacheVerification::Verified).map_err(|_| CacheWarning::Schema)?;
    }
    let query = ModelCatalogQuery::for_account(account).map_err(|_| CacheWarning::Identity)?;
    if schema < 5 {
        value["protocol"] =
            serde_json::to_value(query.protocol()).map_err(|_| CacheWarning::Schema)?;
    }
    value["schema"] = CACHE_SCHEMA.into();
    let mut cache: SuccessCache =
        serde_json::from_value(value).map_err(|_| CacheWarning::Schema)?;
    if cache.normalization_revision > NORMALIZATION_REVISION
        || cache.success_at <= 0
        || cache.checked_at < cache.success_at
    {
        return Err(CacheWarning::Schema);
    }
    if cache.identity != expected_identity || &cache.protocol != query.protocol() {
        return Err(CacheWarning::Identity);
    }
    if cache
        .etag
        .as_ref()
        .is_some_and(|etag| etag.len() > 1024 || etag.bytes().any(|byte| byte < 32 || byte == 127))
    {
        return Err(CacheWarning::Declaration);
    }
    cache.models = if schema < 5 {
        cache.etag = None;
        cache.normalization_revision = 0;
        let rows: Vec<serde_json::Value> =
            serde_json::from_value(saved).map_err(|_| CacheWarning::Schema)?;
        rows.into_iter()
            .map(|row| {
                serde_json::from_value(migrate_model(row).map_err(|_| CacheWarning::Declaration)?)
                    .map_err(|_| CacheWarning::Declaration)
            })
            .collect::<std::result::Result<_, _>>()?
    } else {
        let rows: Vec<CachedModel> =
            serde_json::from_value(saved).map_err(|_| CacheWarning::Schema)?;
        rows.into_iter()
            .map(|row| match row {
                CachedModel::Native {
                    model_id,
                    declarations,
                    observation,
                } => query
                    .restore(&model_id, declarations, observation)
                    .map_err(|_| CacheWarning::Declaration),
                CachedModel::Historical { model } => Ok(*model),
            })
            .collect::<std::result::Result<_, _>>()?
    };
    if let Some(identity) = subscription_identity {
        if !cache.is_verified() {
            return Err(CacheWarning::Identity);
        }
        // The prior SIWC profile was Responses HTTP-only. Accept exactly that legacy
        // observation only inside the current-registration cache identity; arbitrary
        // narrowed or malformed profiles remain invalid below.
        normalize_legacy_subscription_transport(&mut cache.models);
        account
            .validate_chatgpt_catalog_overlay(identity, &cache.models)
            .map_err(|_| CacheWarning::Declaration)?;
    } else {
        let mut checked = account.clone();
        checked
            .set_model_catalog_overlay(cache.models.clone())
            .map_err(|_| CacheWarning::Declaration)?;
    }
    Ok(Some(CachedFile {
        cache,
        bytes,
        converted: schema != u64::from(CACHE_SCHEMA),
    }))
}

fn normalize_legacy_subscription_transport(models: &mut [pl_model::model::CatalogModel]) {
    let legacy = pl_model::model::ModelTransportProfile::responses_http();
    for model in models {
        if model.spec.binding.transport() == legacy {
            pl_model::protocol::chatgpt::bind_model(model);
        }
    }
}

/// 在明确的缓存升级边界为当前查询身份认领退役查询身份的快照。
///
/// 顺序是认领 → 快照 → 完成：认领先落盘，因此中断后同目标可续接，而切换厂商协议后的另一
/// 查询身份不会再导入同一份无厂商来源的旧快照。原始 `model.json` 只读，永不改写或删除。
fn import_legacy_cache(
    directory: &Path,
    account_id: &AccountId,
    query: &ModelCatalogQuery,
    account: &AccountConfig,
    migrate_model: LegacyModelUpgrade,
) -> std::result::Result<Option<SuccessCache>, CacheWarning> {
    if query.uses_chatgpt_subscription() {
        return Ok(None);
    }
    let legacy = query.legacy_v1_identity_for_migration();
    let legacy_path = cache_path(directory, account_id, legacy);
    let source_identity = full_identity(account_id, legacy);
    let Some(source) =
        read_cache_file(&legacy_path, &source_identity, None, account, migrate_model)?
    else {
        return Ok(None);
    };
    let target_identity = query.identity();
    let claim_path = legacy_path.with_file_name(CLAIM_FILE);
    let source_hash = source.source_hash();
    let claim = match read_claim(&claim_path)? {
        Some(claim) => {
            if claim.source_identity != source_identity || claim.source_hash != source_hash {
                // 认领之后旧文件被外部改写：不覆盖已记录目标，也不静默改用新内容。
                return Err(CacheWarning::Identity);
            }
            if claim.target_identity != target_identity {
                return Ok(None);
            }
            claim
        }
        None => {
            let claim = LegacyImportClaim {
                version: CLAIM_VERSION,
                source_identity,
                source_hash,
                target_identity: target_identity.to_owned(),
                phase: LegacyImportPhase::Prepared,
            };
            write_claim(&claim_path, &claim)?;
            claim
        }
    };
    let migrated = SuccessCache {
        // 快照在新的查询身份目录下保存，因此身份字段随之改写到当前身份。
        identity: full_identity(account_id, target_identity),
        verification: CacheVerification::LegacyMigrated,
        ..source.cache
    };
    migrated
        .persist(directory, account_id, target_identity)
        .map_err(|_| CacheWarning::Read)?;
    if claim.phase == LegacyImportPhase::Prepared {
        write_claim(
            &claim_path,
            &LegacyImportClaim {
                phase: LegacyImportPhase::Complete,
                ..claim
            },
        )?;
    }
    Ok(Some(migrated))
}

fn read_claim(path: &Path) -> std::result::Result<Option<LegacyImportClaim>, CacheWarning> {
    let file = match fs::File::open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err(CacheWarning::Read),
    };
    let mut bytes = Vec::new();
    file.take(CLAIM_BYTES_LIMIT as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| CacheWarning::Read)?;
    if bytes.len() > CLAIM_BYTES_LIMIT {
        return Err(CacheWarning::Schema);
    }
    let claim: LegacyImportClaim =
        serde_json::from_slice(&bytes).map_err(|_| CacheWarning::Schema)?;
    if claim.version != CLAIM_VERSION {
        return Err(CacheWarning::Schema);
    }
    Ok(Some(claim))
}

fn write_claim(path: &Path, claim: &LegacyImportClaim) -> std::result::Result<(), CacheWarning> {
    let bytes = serde_json::to_vec(claim).map_err(|_| CacheWarning::Schema)?;
    write_bytes_atomically(path, &bytes).map_err(|_| CacheWarning::Read)
}

fn full_identity(account: &AccountId, query: &str) -> String {
    let mut digest = Sha256::new();
    for part in [
        b"studio-model-catalog-v1".as_slice(),
        account.as_str().as_bytes(),
        query.as_bytes(),
    ] {
        digest.update((part.len() as u64).to_be_bytes());
        digest.update(part);
    }
    hex::encode(digest.finalize())
}
fn cache_path(directory: &Path, account: &AccountId, query: &str) -> PathBuf {
    directory
        .join(hex::encode(Sha256::digest(account.as_str().as_bytes())))
        .join(full_identity(account, query))
        .join("model.json")
}

/// Replace the exact identity's snapshot with an empty record using the same durable writer.
pub(crate) fn invalidate_subscription_cache(
    directory: &Path,
    account: &AccountId,
    identity: &str,
) -> Result<()> {
    write_bytes_atomically(&cache_path(directory, account, identity), b"null")
}

pub fn query_error(error: ModelCatalogQueryError) -> Result<CatalogError> {
    Ok(match error {
        ModelCatalogQueryError::Definition(error) => return Err(error.into()),
        ModelCatalogQueryError::Unsupported => CatalogError::Unsupported,
        ModelCatalogQueryError::Configuration => CatalogError::Configuration,
        ModelCatalogQueryError::Authentication => CatalogError::Configuration,
        ModelCatalogQueryError::Timeout => CatalogError::Timeout,
        ModelCatalogQueryError::Transport { http_status, .. } => {
            CatalogError::Transport { http_status }
        }
        ModelCatalogQueryError::Http { status } => CatalogError::Http { status },
        ModelCatalogQueryError::TooLarge => CatalogError::TooLarge,
        ModelCatalogQueryError::Protocol => CatalogError::Protocol,
        ModelCatalogQueryError::CacheIdentity => CatalogError::CacheIdentity,
        ModelCatalogQueryError::UnexpectedNotModified => CatalogError::UnexpectedNotModified,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use pl_model::{config::ModelCatalogId, protocol::providers::openai};

    #[test]
    fn legacy_subscription_transport_normalization_is_exact() {
        let mut legacy = CatalogModel::compatible("legacy-http-only");
        legacy
            .spec
            .binding
            .set_transport(pl_model::model::ModelTransportProfile::responses_http());
        let mut forged = CatalogModel::compatible("forged-http-only");
        let mut profile = pl_model::protocol::chatgpt::transport_profile();
        profile.supported_connection_modes = vec![pl_model::protocol::ConnectionMode::Http];
        forged.spec.binding.set_transport(profile.clone());

        let mut models = [legacy, forged];
        normalize_legacy_subscription_transport(&mut models);
        assert_eq!(
            models[0].spec.binding.transport(),
            pl_model::protocol::chatgpt::transport_profile()
        );
        assert_eq!(models[1].spec.binding.transport(), profile);
    }

    #[test]
    fn native_cache_replays_open_values_without_inherited_prices_or_instructions() {
        use pl_model::model::{CatalogFormat, ModelObservation, NativeDeclaration};
        let account = AccountConfig::from_bundled_catalog(
            openai::endpoint(None),
            ModelCatalogId::new("openai").unwrap(),
            vec![],
        );
        let query = ModelCatalogQuery::for_account(&account).unwrap();
        let id = AccountId::new("test").unwrap();
        let directory = tempfile::tempdir().unwrap();
        let row = NativeDeclaration {
            format: CatalogFormat::Codex,
            fields: serde_json::from_value(serde_json::json!({
                "slug":"gpt-6-astra", "context_window":128000,
                "supported_reasoning_levels":[{"effort":"Ultra-vNext"}],
                "default_reasoning_level":"Ultra-vNext", "future_feature":{"version":"a1"},
                "model_messages":{"instructions_template":"private text"}, "api_key":"private key"
            }))
            .unwrap(),
        };
        let mut observed = query
            .restore("gpt-6-astra", vec![row], ModelObservation::default())
            .unwrap();
        observed.observation.as_mut().unwrap().commit(7);
        let snapshot = SuccessCache::new(&id, &query, Some("fresh".into()), vec![observed], 1);
        assert!(
            snapshot
                .persist(directory.path(), &id, "another-query")
                .is_err()
        );
        snapshot
            .persist(directory.path(), &id, query.identity())
            .unwrap();
        let text = fs::read_to_string(cache_path(directory.path(), &id, query.identity())).unwrap();
        assert!(
            !text.contains("private")
                && !text.contains("standard_tariffs")
                && !text.contains("account_pricing_source")
        );
        let cache = read_cache(directory.path(), &id, query.identity(), &account, Ok)
            .unwrap()
            .unwrap();
        assert_eq!(cache.query_etag(), Some("fresh"));
        let model = &cache.models[0];
        assert_eq!(model.default_effort().as_deref(), Some("Ultra-vNext"));
        assert_eq!(model.spec.metadata.context_window, Some(128000));
        assert_eq!(model.observation.as_ref().unwrap().latest_order(), 7);
        assert_eq!(
            model.declarations[0].fields["future_feature"]["version"],
            "a1"
        );
        assert!(!model.rates.standard_tariffs.is_empty());
        let mut wrong: serde_json::Value = serde_json::from_str(&text).unwrap();
        wrong["protocol"] = "gemini".into();
        fs::write(
            cache_path(directory.path(), &id, query.identity()),
            wrong.to_string(),
        )
        .unwrap();
        assert!(matches!(
            read_cache(directory.path(), &id, query.identity(), &account, Ok),
            Err(CacheWarning::Identity)
        ));
    }

    #[test]
    fn api_catalog_identity_upgrade_keeps_offline_models_without_reusing_etag() {
        let account = AccountConfig::from_bundled_catalog(
            openai::endpoint(None),
            ModelCatalogId::new("openai").unwrap(),
            Vec::new(),
        );
        let query = ModelCatalogQuery::for_account(&account).unwrap();
        let id = AccountId::new("test").unwrap();
        let mut model = CatalogModel::compatible("historical");
        model
            .spec
            .binding
            .set_transport(pl_model::model::ModelTransportProfile::responses_websocket());
        let directory = tempfile::tempdir().unwrap();
        let legacy = query.legacy_v1_identity_for_migration();
        let path = cache_path(directory.path(), &id, legacy);
        let old = serde_json::json!({
            "schema":4,"identity":full_identity(&id,legacy),"verification":"verified",
            "successAt":1,"checkedAt":1,"etag":"old","models":[model]
        });
        write_bytes_atomically(&path, &serde_json::to_vec(&old).unwrap()).unwrap();

        let imported = import_legacy_cache(directory.path(), &id, &query, &account, Ok)
            .unwrap()
            .unwrap();
        assert_eq!(imported.models[0].spec.metadata.model_id, "historical");
        assert!(!imported.is_verified());
        assert_eq!(imported.query_etag(), None);
        let reloaded = read_cache(directory.path(), &id, query.identity(), &account, |_| {
            panic!("already upgraded")
        })
        .unwrap()
        .unwrap();
        assert_eq!(reloaded.protocol, *query.protocol());
        assert_eq!(reloaded.models, imported.models);
        assert!(!reloaded.is_verified());
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(&fs::read(path).unwrap()).unwrap(),
            old
        );
    }
}
