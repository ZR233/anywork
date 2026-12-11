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

/// 备份写入失败分类：IO 错误与路径耗尽必须保持各自类别，调用方按原契约映射。
#[derive(Debug, thiserror::Error)]
pub enum BackupError {
    #[error(transparent)]
    Io(#[from] std::io::Error),
    #[error("could not allocate a unique Studio config backup path")]
    Exhausted,
}

/// 写入一份配置备份：`create_new` + 全量写入 + `sync_all`，失败即删除半成品。
///
/// 这是跨 crate 的低层文件原语，必须由持有原配置事务/维护流程的调用方在持锁时调用；
/// 本模块不提供绕过原事务的公共写入入口。
pub fn write_config_backup(
    config_path: &Path,
    content: &[u8],
    kind: &str,
) -> Result<PathBuf, BackupError> {
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or_default();
    write_config_backup_at(config_path, content, kind, stamp)
}

fn write_config_backup_at(
    config_path: &Path,
    content: &[u8],
    kind: &str,
    stamp: u128,
) -> Result<PathBuf, BackupError> {
    use std::io::Write as _;
    for collision in 0..u32::MAX {
        let backup_path = config_backup_path(config_path, kind, stamp, collision);
        let mut backup = match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&backup_path)
        {
            Ok(backup) => backup,
            Err(error) if error.kind() == ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(BackupError::Io(error)),
        };
        let result = backup.write_all(content).and_then(|()| backup.sync_all());
        if let Err(error) = result {
            drop(backup);
            let _ = fs::remove_file(&backup_path);
            return Err(BackupError::Io(error));
        }
        return Ok(backup_path);
    }
    Err(BackupError::Exhausted)
}

fn config_backup_path(config_path: &Path, kind: &str, stamp: u128, collision: u32) -> PathBuf {
    let file_name = config_path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or(crate::STUDIO_CONFIG_FILE_NAME);
    let suffix = if collision == 0 {
        format!("{kind}.{stamp}.bak")
    } else {
        format!("{kind}.{stamp}.{collision}.bak")
    };
    config_path.with_file_name(format!("{file_name}.{suffix}"))
}
