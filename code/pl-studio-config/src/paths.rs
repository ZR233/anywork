//! 配置域自己的路径派生。
//!
//! 存储域的线程、工作区目录派生仍由 `pl-studio-storage` 持有；本模块只派生配置域
//! 自己拥有的目录（模型目录缓存、MCP 单文件根）所需的稳定键，不复制存储域布局。

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use sha2::{Digest, Sha256};

/// 当前用户主目录；空路径视为不可用。
pub fn user_home_dir() -> Result<PathBuf> {
    dirs::home_dir()
        .filter(|path| !path.as_os_str().is_empty())
        .context("could not resolve user home directory")
}

/// 配置域目录使用的稳定磁盘键：标识的 SHA-256 十六进制摘要。
pub fn storage_key(id: &str, kind: &str) -> Result<String> {
    anyhow::ensure!(!id.is_empty(), "{kind} identity must not be empty");
    Ok(hex::encode(Sha256::digest(id.as_bytes())))
}

/// 模型目录缓存目录：`<配置目录>/data/model-catalogs`。
pub fn model_catalogs_dir(config_dir: &Path) -> PathBuf {
    config_dir.join("data").join("model-catalogs")
}

/// 当前 Unix 秒；配置域的修订与目录观察使用同一时间基准。
pub fn unix_seconds() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_secs() as i64)
        .unwrap_or_default()
}
