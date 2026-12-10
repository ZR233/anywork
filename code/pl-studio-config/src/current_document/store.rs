//! 当前主配置文档的实际读取服务。
//!
//! 迁移日志闸门、当前格式解码与文件读取都在本 crate：运行时借用同一服务，不保留第二份
//! 读取实现。历史格式解码仍由迁移持有，本模块只把 `LegacyDocument` 作为维护要求交回调用方。

use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use super::{MainDocument, decode_main};

pub const SCHEMA_MIGRATION_DIR: &str = "schema-migration";
pub const SCHEMA_MIGRATION_JOURNAL: &str = "journal.json";

/// 读取当前主文档的失败分类；调用方据此区分维护要求、必需文档与普通路径错误。
#[derive(Debug, thiserror::Error)]
pub enum DocumentReadError {
    #[error("pending configuration migration journal at {}", .0.display())]
    PendingMigrationJournal(PathBuf),
    #[error("required configuration document is unreadable: {source}")]
    Required { source: std::io::Error },
    #[error(transparent)]
    Io(#[from] std::io::Error),
    #[error(transparent)]
    Decode(#[from] anyhow::Error),
}

/// 存在待处理的 schema 迁移日志：普通读取必须拒绝，由启动维护处理。
pub fn ensure_no_pending_migration_journal(config_dir: &Path) -> Result<(), DocumentReadError> {
    let journal = config_dir
        .join(SCHEMA_MIGRATION_DIR)
        .join(SCHEMA_MIGRATION_JOURNAL);
    match fs::symlink_metadata(&journal) {
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(()),
        Err(error) => Err(DocumentReadError::Io(error)),
        Ok(_) => Err(DocumentReadError::PendingMigrationJournal(journal)),
    }
}

/// 读取并解码当前主文档；`allow_missing` 时缺失返回 `None`。
pub fn read_current_main(
    config_file: &Path,
    allow_missing: bool,
    require_existing: bool,
) -> Result<Option<MainDocument>, DocumentReadError> {
    if allow_missing {
        match fs::symlink_metadata(config_file) {
            Ok(_) => {}
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(DocumentReadError::Io(error)),
        }
    }
    let content = fs::read_to_string(config_file).map_err(|source| {
        if require_existing {
            DocumentReadError::Required { source }
        } else {
            DocumentReadError::Io(source)
        }
    })?;
    Ok(Some(decode_main(config_file, &content)?))
}
