//! 用户 Agent Profile 文档的实际读取与提交服务。
//!
//! `agents/` 目录与保留 ID 判定由宿主注入；当前文档解码、字段校验、规范化内容修订、
//! 比较后写入与离线修复规则都在本模块。目录扫描与目录快照发布不属于文档存储。

use std::path::{Path, PathBuf};

use pl_protocol::PureError;
use sha2::{Digest, Sha256};

use super::profile::{
    ENTITY, UserAgentProfile, profile_from_current, profile_schema_version, validate_user_profile,
    validate_user_profile_fields,
};
use super::{LegacyDocument, decode_profile};
use crate::acp_resource::AcpDefinitionsSnapshot;
use crate::desired::StudioConfig;
use crate::fs_util::{DocumentReadError, read_regular_file};
use crate::toml_schema;

/// 一次读取所得的已校验用户 Profile 及其规范化内容修订。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UserProfileDocument {
    pub profile: UserAgentProfile,
    pub revision: String,
}

/// 目标文件相对已打开修订的提交方式。
#[derive(Clone, Copy)]
pub enum ProfileSave<'a> {
    /// 核对已打开文档的修订；`None` 要求目标文件缺失。
    Checked(Option<&'a str>),
    /// 离线设置可在没有已发布修订的情况下替换格式损坏的 TOML。
    OfflineRepair,
}

/// 用户 Profile 文档读取或提交失败；宿主按原类别映射到运行时错误。
#[derive(Debug, thiserror::Error)]
pub enum ProfileStoreError {
    #[error("Agent Profile {0} changed since it was opened")]
    Conflict(String),
    #[error("Agent Profile must be a regular file: {}", .0.display())]
    NotRegularFile(PathBuf),
    /// 历史版本或未版本化文档：普通读写拒绝，交由启动维护。
    #[error(transparent)]
    Legacy(#[from] LegacyDocument),
    /// 当前文档的 UTF-8、TOML 解码或按当前 schema 的字段校验失败。
    #[error(transparent)]
    Decode(#[from] anyhow::Error),
    #[error(transparent)]
    Invalid(#[from] PureError),
    #[error(transparent)]
    Io(#[from] std::io::Error),
}

/// `save_profile` 的失败：文档存储错误，或落盘前的宿主准备错误；两者原样交回，互不改写。
#[derive(Debug, thiserror::Error)]
pub enum SaveProfileError<E> {
    #[error(transparent)]
    Store(#[from] ProfileStoreError),
    #[error(transparent)]
    Prepare(E),
}

/// 一次保存的目标：宿主注入的 `agents/` 目录与调用方给定的原始 Profile ID。
///
/// ID 先按原样校验，成功后才拼出 `<agents_dir>/<id>.toml`；不从路径反推 ID。
#[derive(Debug, Clone, Copy)]
pub struct ProfileTarget<'a> {
    pub agents_dir: &'a Path,
    pub profile_id: &'a str,
}

impl ProfileTarget<'_> {
    fn path(self) -> PathBuf {
        self.agents_dir.join(format!("{}.toml", self.profile_id))
    }
}

/// 读取并按当前 schema 校验一份用户 Profile；缺失返回 `None`。
///
/// 文件名即 Profile ID。`validate_id` 由宿主提供，在字段校验前排除内置与根等保留 ID。
pub fn read_user_profile(
    path: &Path,
    validate_id: &dyn Fn(&str) -> pl_protocol::Result<()>,
) -> std::result::Result<Option<UserProfileDocument>, ProfileStoreError> {
    let bytes = match read_regular_file(path) {
        Ok(bytes) => bytes,
        Err(DocumentReadError::NotFound(_)) => return Ok(None),
        Err(DocumentReadError::Io(error)) => return Err(error.into()),
        Err(_) => return Err(ProfileStoreError::NotRegularFile(path.to_owned())),
    };
    let target = profile_schema_version()?;
    let schema_error = |source: Option<u32>, stage: &'static str, error: anyhow::Error| {
        ProfileStoreError::Decode(toml_schema::migration_error(
            path, ENTITY, source, target, stage, error,
        ))
    };
    let text =
        std::str::from_utf8(&bytes).map_err(|error| schema_error(None, "UTF-8", error.into()))?;
    let document =
        decode_profile(path, text).map_err(|error| match error.downcast::<LegacyDocument>() {
            Ok(legacy) => ProfileStoreError::Legacy(legacy),
            Err(error) => ProfileStoreError::Decode(error),
        })?;
    let profile = document
        .into_profile()
        .map_err(|error| schema_error(Some(target), "validate", error))?;
    let id = profile_file_id(path)
        .map_err(|error| schema_error(Some(target), "validate", error.into()))?;
    validate_id(id)
        .and_then(|()| validate_user_profile_fields(id, &profile))
        .map_err(|error| schema_error(Some(target), "validate", error.into()))?;
    let revision = profile_revision(&profile)?;
    Ok(Some(UserProfileDocument { profile, revision }))
}

/// 原子创建或替换一份用户 Profile 文档，返回宿主准备结果的已提交值。
///
/// 先对调用方给定的原始 `profile_id` 调用 `validate_id`，成功后才拼出目标路径；内容
/// 与现有文件相同返回 `None`，不触碰文件。`Checked` 先核对已打开修订；`OfflineRepair`
/// 允许替换无法按当前 schema 解码的文件。确认有修改并完成校验、编码与修订生成后、
/// 原子写入前调用 `prepare`（目标路径与本次已提交文档）：准备失败不落盘，其错误原样
/// 交回，不并入文档存储错误。
pub fn save_profile<P, E>(
    target: ProfileTarget<'_>,
    profile: &UserAgentProfile,
    config: &StudioConfig,
    acp: &AcpDefinitionsSnapshot,
    save: ProfileSave<'_>,
    validate_id: &dyn Fn(&str) -> pl_protocol::Result<()>,
    prepare: impl FnOnce(&Path, UserProfileDocument) -> std::result::Result<P, E>,
) -> std::result::Result<Option<P>, SaveProfileError<E>> {
    let profile_id = target.profile_id;
    validate_id(profile_id).map_err(ProfileStoreError::Invalid)?;
    let path = target.path();
    let existing = match read_user_profile(&path, validate_id) {
        Err(ProfileStoreError::Decode(_) | ProfileStoreError::Legacy(_))
            if matches!(save, ProfileSave::OfflineRepair) =>
        {
            None
        }
        result => result?,
    };
    if let ProfileSave::Checked(expected) = save
        && existing.as_ref().map(|document| document.revision.as_str()) != expected
    {
        return Err(ProfileStoreError::Conflict(profile_id.to_owned()).into());
    }
    if existing
        .as_ref()
        .is_some_and(|document| document.profile == *profile)
    {
        return Ok(None);
    }
    validate_user_profile(profile_id, profile, config, acp).map_err(ProfileStoreError::Invalid)?;
    let content = profile_from_current(profile)
        .and_then(|document| document.encode())
        .map_err(|error| {
            ProfileStoreError::Invalid(PureError::ConfigError(format!(
                "failed to serialize Agent Profile: {error}"
            )))
        })?;
    let revision = profile_revision(profile).map_err(ProfileStoreError::Invalid)?;
    // 落盘前准备：宿主先确认本次已提交文档可用，失败则不写文件。
    let prepared = prepare(
        &path,
        UserProfileDocument {
            profile: profile.clone(),
            revision,
        },
    )
    .map_err(SaveProfileError::Prepare)?;
    pl_tool::workspace::write_file_atomically(&path, content.as_bytes())
        .map_err(ProfileStoreError::Io)?;
    Ok(Some(prepared))
}

/// 规范化内容修订：领域 Profile TOML 序列化的 `sha256:` 摘要。
///
/// 该值作为 `AgentDefinitionSnapshot::revision` 发布并随指令快照持久化比较；同一内容
/// 必须始终得到同一修订，序列化布局与摘要格式不得随实现改变。
fn profile_revision(profile: &UserAgentProfile) -> pl_protocol::Result<String> {
    let content = toml::to_string(profile).map_err(|error| {
        PureError::ConfigError(format!("failed to serialize Profile revision: {error}"))
    })?;
    Ok(format!(
        "sha256:{}",
        hex::encode(Sha256::digest(content.as_bytes()))
    ))
}

fn profile_file_id(path: &Path) -> pl_protocol::Result<&str> {
    path.file_stem()
        .and_then(|name| name.to_str())
        .ok_or_else(|| PureError::ConfigError("Agent Profile filename is not UTF-8".into()))
}
