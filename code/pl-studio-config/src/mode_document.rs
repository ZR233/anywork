//! 用户工作模式 JSON 文档的文件规则：`<id>.json` 命名、目录加载、修订计算、版本核对、
//! 原子写/删与失败恢复。
//!
//! 执行字段与状态图的编译校验由宿主注入；本模块只接受通过当前 schema 校验的文档，
//! 不发布注册表，也不缓存目录内容。

use std::collections::BTreeMap;
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use anyhow::{Result, ensure};
use pl_protocol::PureError;
use pl_studio_protocol::mode_types::{
    ThreadModeDocument, ThreadModeValidationIssue, ThreadModeValidationResult,
};
use pl_studio_protocol::thread_mode_id::ThreadModeId;

use crate::fs_util::{
    DocumentReadError, document_revision as content_revision, read_optional_file,
    read_regular_file_bounded,
};

/// Upper bound for one persisted or submitted Mode document.
pub const MAX_MODE_DOCUMENT_BYTES: usize = 256 * 1024;
/// 用户工作模式目录允许的文档上限。
pub const MAX_USER_MODES: usize = 128;

/// 宿主提供的当前 schema 校验：解析 JSON 并完成执行字段与状态图编译。
pub type ModeDocumentValidator<'a> = &'a dyn Fn(&str) -> ThreadModeValidationResult;

/// 文档的独立修订与已打开修订不一致；宿主沿配置命令的修订冲突类别返回。
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("settings revision conflict: expected {expected}, actual {actual}")]
pub struct StaleModeRevision {
    pub expected: u64,
    pub actual: u64,
}

/// 用户 Mode 文档的规范文件名 `<id>.json`；ID 不得充当路径片段。
pub fn file_name(mode_id: &ThreadModeId) -> Result<String> {
    let id = ThreadModeId::new(mode_id.as_str())?;
    ensure!(
        !id.as_str().contains('/')
            && !id.as_str().contains('\\')
            && id.as_str() != "."
            && id.as_str() != "..",
        "Thread Mode ID cannot be used as a file name"
    );
    Ok(format!("{}.json", id.as_str()))
}

/// `modes_dir` 下一份用户 Mode 文档的路径。
pub fn path(modes_dir: &Path, mode_id: &ThreadModeId) -> Result<PathBuf> {
    Ok(modes_dir.join(file_name(mode_id)?))
}

/// 加载目录内全部 `*.json` 用户 Mode 文档并按 ID 排序。
///
/// 文件数超过 [`MAX_USER_MODES`]、文件名与文档 ID 不一致或 ID 重复都拒绝整个目录，
/// 不产出部分结果。
pub fn load(
    modes_dir: &Path,
    validate: ModeDocumentValidator<'_>,
) -> Result<BTreeMap<ThreadModeId, ThreadModeDocument>> {
    let entries = match fs::read_dir(modes_dir) {
        Ok(entries) => entries,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(BTreeMap::new()),
        Err(error) => return Err(error.into()),
    };
    let mut paths = entries
        .map(|entry| entry.map(|entry| entry.path()))
        .collect::<std::io::Result<Vec<_>>>()?;
    paths.retain(|path| path.extension().and_then(|value| value.to_str()) == Some("json"));
    paths.sort();
    ensure!(
        paths.len() <= MAX_USER_MODES,
        "at most {MAX_USER_MODES} user Thread Mode files are supported"
    );
    let mut documents = BTreeMap::new();
    for path in paths {
        let document = read_document(&path, validate)?;
        let mode_id = document.id.clone();
        let expected_name = file_name(&mode_id)?;
        ensure!(
            path.file_name().and_then(|value| value.to_str()) == Some(expected_name.as_str()),
            "Thread Mode file {} must be named {expected_name} for `{mode_id}`",
            path.display()
        );
        ensure!(
            documents.insert(mode_id.clone(), document).is_none(),
            "duplicate Thread Mode `{mode_id}` in {}",
            modes_dir.display()
        );
    }
    Ok(documents)
}

/// 文档的独立修订：内容摘要裁剪到 JSON 精确整数范围且非零。
pub fn document_revision(document: &ThreadModeDocument) -> Result<u64> {
    // The JSON API also serves JavaScript clients. Keep the opaque version exactly representable.
    Ok(
        (content_revision(document.id.as_str(), &serde_json::to_vec(document)?)
            & ((1_u64 << 53) - 1))
            .max(1),
    )
}

/// 一次已核对修订、尚未随注册表发布的文件变更；发布失败时由调用方恢复原件。
#[derive(Debug)]
pub struct ModeFileChange {
    path: PathBuf,
    previous: Option<Vec<u8>>,
}

impl ModeFileChange {
    /// 核对已打开修订后原子写入文档；字节与原件相同时不写。
    pub fn replace(
        modes_dir: &Path,
        mode_id: &ThreadModeId,
        expected_revision: u64,
        bytes: &[u8],
        validate: ModeDocumentValidator<'_>,
    ) -> Result<Self> {
        let file_path = path(modes_dir, mode_id)?;
        let previous = read_optional_file(&file_path)?;
        fs::create_dir_all(modes_dir)?;
        check_document_version(&file_path, previous.as_deref(), expected_revision, validate)?;
        if previous.as_deref() != Some(bytes) {
            pl_tool::workspace::write_file_atomically(&file_path, bytes)?;
        }
        Ok(Self {
            path: file_path,
            previous,
        })
    }

    /// 核对已打开修订后删除文档；文件已缺失也视为删除成功。
    pub fn remove(
        modes_dir: &Path,
        mode_id: &ThreadModeId,
        expected_revision: u64,
        validate: ModeDocumentValidator<'_>,
    ) -> Result<Self> {
        let file_path = path(modes_dir, mode_id)?;
        let previous = read_optional_file(&file_path)?;
        check_document_version(&file_path, previous.as_deref(), expected_revision, validate)?;
        match fs::remove_file(&file_path) {
            Ok(()) => {}
            Err(error) if error.kind() == ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }
        Ok(Self {
            path: file_path,
            previous,
        })
    }

    /// 恢复本次变更之前的文件；原本缺失则删除。
    pub fn restore(&self) -> Result<()> {
        match &self.previous {
            Some(bytes) => Ok(pl_tool::workspace::write_file_atomically(
                &self.path, bytes,
            )?),
            None => match fs::remove_file(&self.path) {
                Ok(()) => Ok(()),
                Err(error) if error.kind() == ErrorKind::NotFound => Ok(()),
                Err(error) => Err(error.into()),
            },
        }
    }
}

/// 核对磁盘上的原文件仍是已打开的修订；文件缺失视为修订 0。
fn check_document_version(
    path: &Path,
    previous: Option<&[u8]>,
    expected: u64,
    validate: ModeDocumentValidator<'_>,
) -> Result<()> {
    let actual = match previous {
        None => 0,
        Some(bytes) => {
            let json = std::str::from_utf8(bytes)?;
            let ThreadModeValidationResult { document, issues } = validate(json);
            document_revision(&document.ok_or_else(|| file_validation_error(path, issues))?)?
        }
    };
    if expected == actual {
        return Ok(());
    }
    Err(StaleModeRevision { expected, actual }.into())
}

fn read_document(path: &Path, validate: ModeDocumentValidator<'_>) -> Result<ThreadModeDocument> {
    let bytes = read_regular_file_bounded(path, MAX_MODE_DOCUMENT_BYTES as u64).map_err(
        |error| match error {
            DocumentReadError::NotFound(error) | DocumentReadError::Io(error) => {
                anyhow::Error::new(error)
            }
            DocumentReadError::Symlink | DocumentReadError::NotRegularFile => {
                anyhow::anyhow!("Thread Mode path {} is not a regular file", path.display())
            }
            DocumentReadError::TooLarge { limit } => anyhow::anyhow!(
                "Thread Mode file {} exceeds the {limit} byte limit",
                path.display()
            ),
        },
    )?;
    let json = String::from_utf8(bytes)?;
    let ThreadModeValidationResult { document, issues } = validate(&json);
    document.ok_or_else(|| file_validation_error(path, issues))
}

fn file_validation_error(path: &Path, issues: Vec<ThreadModeValidationIssue>) -> anyhow::Error {
    let summary = issues
        .iter()
        .map(|issue| format!("{} at {}: {}", issue.code, issue.path, issue.message))
        .collect::<Vec<_>>()
        .join("; ");
    PureError::ConfigError(format!(
        "invalid Thread Mode file {}: {summary}",
        path.display()
    ))
    .into()
}
