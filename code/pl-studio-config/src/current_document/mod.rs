//! Current-only persisted codecs. Startup/import migrations converge here, never the reverse.
pub mod main;
pub mod profile;
pub mod profile_store;
pub mod store;

pub use main::{MainDocument, decode_main, main_schema_version};
pub use profile::{
    ProfileAcp, ProfileBinding, ProfileDocument, UserAgentProfile, decode_profile,
    profile_from_current, profile_schema_version, validate_profile_id, validate_user_profile,
    validate_user_profile_fields,
};
pub use profile_store::{
    ProfileSave, ProfileStoreError, ProfileTarget, SaveProfileError, UserProfileDocument,
    read_user_profile, save_profile,
};

pub const VERSION_KEY: &str = "schema_version";

use std::collections::BTreeSet;

use anyhow::Result;
use serde::{Deserialize, Serialize};

/// Convert the explicitly shared persisted representation at the domain boundary.
pub fn into_current<W: Serialize, D: for<'de> Deserialize<'de>>(wire: &W) -> Result<D> {
    toml::Value::try_from(wire)?.try_into().map_err(Into::into)
}

/// A schema recognized by the official startup maintainer, not by an ordinary reader.
#[derive(Debug, thiserror::Error)]
#[error("{entity} at {path} has historical schema {source_version:?} (current {target_version})")]
pub struct LegacyDocument {
    path: std::path::PathBuf,
    entity: &'static str,
    /// `None` identifies the historical unversioned Profile import.
    source_version: Option<u32>,
    target_version: u32,
}

/// 当前主文档到配置事实的转换。
///
/// 保留 ID 判定来自内置 Agent 目录，由调用方注入；本 crate 不持有该目录。
pub trait MainDocumentExt {
    /// 把当前 wire 文档转换为已校验配置。
    fn into_config(
        self,
        system_profile_ids: impl Fn() -> pl_protocol::Result<BTreeSet<String>>,
    ) -> anyhow::Result<crate::desired::StudioConfig>;
}

impl MainDocumentExt for MainDocument {
    fn into_config(
        self,
        system_profile_ids: impl Fn() -> pl_protocol::Result<BTreeSet<String>>,
    ) -> anyhow::Result<crate::desired::StudioConfig> {
        self.into_desired_config(system_profile_ids)
    }
}

/// 当前文档读取失败的稳定分类：历史结构要求维护，其余按迁移失败处理。
pub fn read_error(error: anyhow::Error) -> crate::ConfigRuntimeError {
    if error.is::<LegacyDocument>() {
        crate::ConfigRuntimeError::MaintenanceRequired(error)
    } else {
        crate::ConfigRuntimeError::Migration(error)
    }
}
