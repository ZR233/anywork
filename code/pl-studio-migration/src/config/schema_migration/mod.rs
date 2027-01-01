//! 配置 schema 迁移的可恢复操作。
//!
//! 中断后必须先接续同一操作：磁盘文件既不是原件也不是候选说明被外部改写，此时明确报错而
//! 不覆盖；只要仍是原件就继续替换，已是候选则跳过。全部资源确认到达候选后才清理操作目录。
//! 迁移失败保留原件、原件副本和操作记录，重新启动可继续，不通过重置或默认值绕过。

use std::fs;
use std::path::{Path, PathBuf};

use serde::Serialize;
use sha2::{Digest, Sha256};

use pl_protocol::{PureError, Result};
use pl_studio_config::{
    STUDIO_CONFIG_FILE_NAME, StudioConfig, agent_profile::validate_user_agent_profile_id,
    credential::CredentialStore, ports::AgentDefinitionCatalog, store::ConfigPaths,
};

mod account_names;
mod resources;

pub fn resume_for_startup(
    paths: &ConfigPaths,
    credentials: &dyn CredentialStore,
    agents: &dyn AgentDefinitionCatalog,
) -> anyhow::Result<()> {
    let journal_path = operation_dir(paths).join(JOURNAL_FILE_NAME);
    let bytes = match fs::read(&journal_path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error.into()),
    };
    #[derive(serde::Deserialize)]
    struct Header {
        version: u32,
    }
    let header: Header = serde_json::from_slice(&bytes)?;
    anyhow::ensure!(
        header.version == resources::VERSION,
        "unsupported configuration migration journal version"
    );
    resources::resume(paths, credentials, &bytes, agents)?;
    Ok(())
}

pub fn prepare_for_startup(
    paths: &ConfigPaths,
    credentials: &dyn CredentialStore,
    original: Option<&[u8]>,
    write: ResourceWriter<'_>,
    agents: &dyn AgentDefinitionCatalog,
) -> anyhow::Result<StudioConfig> {
    let config = resources::prepare(paths, credentials, original, write, agents)?;
    account_names::prepare(paths, config, write, agents)
}

use pl_studio_config::store::{
    SCHEMA_MIGRATION_DIR as JOURNAL_DIR_NAME, SCHEMA_MIGRATION_JOURNAL as JOURNAL_FILE_NAME,
};
const ORIGINAL_DIR_NAME: &str = "original";
const CANDIDATE_DIR_NAME: &str = "candidate";

struct ResourcePlan {
    relative_path: String,
    original: Vec<u8>,
    candidate: Vec<u8>,
}

impl ResourcePlan {
    fn original_hash(&self) -> String {
        digest(&self.original)
    }

    fn candidate_hash(&self) -> String {
        digest(&self.candidate)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
enum MigrationPhase {
    Prepared,
    Credentials,
    Committing,
}

type ResourceWriter<'a> = &'a dyn Fn(&Path, &[u8]) -> Result<()>;

fn atomic_write(path: &Path, content: &[u8]) -> Result<()> {
    pl_tool::workspace::write_file_atomically(path, content).map_err(Into::into)
}

/// 迁移 journal 中用户 Profile 资源的唯一合法形状：`agents/<profile_id>.toml`。
fn validate_profile_resource_path(
    relative_path: &str,
    agents: &dyn AgentDefinitionCatalog,
) -> Result<()> {
    let rejected = || {
        PureError::ConfigError(format!(
            "Studio config migration resource `{relative_path}` is not a user Agent Profile; existing files preserved"
        ))
    };
    let Some(rest) = relative_path.strip_prefix("agents/") else {
        return Err(rejected());
    };
    let Some(profile_id) = rest.strip_suffix(".toml") else {
        return Err(rejected());
    };
    if profile_id.is_empty() || profile_id.contains('/') || profile_id.contains('\\') {
        return Err(rejected());
    }
    validate_user_agent_profile_id(profile_id, agents).map_err(|_| rejected())?;
    Ok(())
}

fn write_protected(
    directory: &Path,
    kind: &str,
    plan: &ResourcePlan,
    content: &[u8],
) -> Result<()> {
    let path = directory.join(kind).join(&plan.relative_path);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::write(&path, content)?;
    Ok(())
}

pub fn operation_dir(paths: &ConfigPaths) -> PathBuf {
    paths.config_dir().join(JOURNAL_DIR_NAME)
}

fn config_resource_path(paths: &ConfigPaths, relative_path: &str) -> PathBuf {
    if relative_path == STUDIO_CONFIG_FILE_NAME {
        return paths.config_file().to_path_buf();
    }
    paths.config_dir().join(relative_path)
}

fn digest(content: &[u8]) -> String {
    hex::encode(Sha256::digest(content))
}
