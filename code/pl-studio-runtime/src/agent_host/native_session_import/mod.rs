//! 旧 Core schema 12 原生会话的一次性旁路导入。

mod facts;
mod history;
mod presentation;
mod resources;
mod tools;

use std::{fs, path::Path};

use anyhow::{Context, Result, ensure};
use pl_core::context::ResourceAccess;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{
    history::upgrade::build_current, studio::storage::legacy_checkpoint::ThreadCheckpoint,
};

use super::current_file::{CurrentFile, CurrentRead};
pub use facts::NativeSessionImportedBilling;

/// 调用方在离线、独占的旁路目录中导入旧 SQLite reader 已校验的数据。
/// 每个 effect 是固定格式 `pl.core.thread-effect-batch` v1 的 JSON 正文。
/// checkpoint 使用旧 Core schema 4 的内联 JSON 原文。输入按提交序号正序排列。
/// `directory` 必须尚不存在，其父目录由维护调用方独占，调用方只发布成功收据对应的目录。
pub struct NativeSessionImport<'a> {
    pub directory: &'a Path,
    pub thread_id: &'a str,
    pub source_sha256: &'a str,
    pub checkpoint: &'a [u8],
    pub effects: &'a [Vec<u8>],
    pub resources: Option<ResourceAccess>,
}

/// 校验并重新打开 Current 与 History 后返回的单会话收据。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NativeSessionImportReceipt {
    pub thread_id: String,
    pub source_sha256: String,
    pub source_revision: u64,
    pub source_fence: u64,
    pub history_database_id: String,
    pub history_head: u64,
    pub effect_count: usize,
    pub pending_input_count: usize,
    pub resource_count: usize,
    pub turn_count: usize,
    /// 只包含已校验的旧模型收据，不代表调用账本已结算。
    pub billing: Vec<NativeSessionImportedBilling>,
    /// 有终态但缺少供应商收据的 attempts。
    pub attempts_without_billing: usize,
}

impl NativeSessionImport<'_> {
    /// 写入并重新打开临时会话目录。失败只清理本调用创建的旁路目录。
    ///
    /// # Errors
    /// 拒绝已存在目标、不一致的水位与身份、无效的旧编码、缺失或损坏的保留资源，
    /// 以及任一写入或回读验证错误。
    pub async fn run(self) -> Result<NativeSessionImportReceipt> {
        ensure!(self.directory.is_absolute(), "导入目标必须是绝对路径");
        ensure!(!self.thread_id.is_empty(), "缺少导入 Thread 身份");
        ensure!(
            crate::studio::paths::is_sha256_hex(self.source_sha256),
            "无效的旧库来源摘要"
        );
        let encoded: Value = serde_json::from_slice(self.checkpoint)?;
        ensure!(
            encoded.get("schemaVersion").and_then(Value::as_u64) == Some(4),
            "要求旧 Core schema 4 checkpoint"
        );
        let checkpoint = ThreadCheckpoint::decode_legacy(encoded.clone())?;
        ensure!(
            checkpoint.thread_id == self.thread_id
                && checkpoint.state_revision == checkpoint.state.commit_sequence
                && checkpoint.state_revision == checkpoint.state.usage_summary.applied_sequence
                && checkpoint.history_fence <= checkpoint.state_revision
                && checkpoint.history_fence > 0
                && usize::try_from(checkpoint.history_fence)? == self.effects.len(),
            "旧 checkpoint 的 Thread 身份、修订号或 fence 不一致"
        );

        let mut assets = resources::Assets::default();
        assets.observe(&encoded)?;
        let source = facts::validate(self.thread_id, self.effects, &checkpoint, &mut assets)?;
        let current = build_current(&checkpoint, self.thread_id)?;
        assets.observe(&serde_json::to_value(&current)?)?;
        assets.verify(self.resources.as_ref()).await?;

        let parent = self.directory.parent().context("导入目录必须有父目录")?;
        let name = self.directory.file_name().context("导入目录必须有名称")?;
        // 固定名称时 TempDir 以独占方式创建目标，并在回读完成前持有所有权。
        let target = tempfile::Builder::new()
            .prefix(name)
            .rand_bytes(0)
            .tempdir_in(parent)?;
        let file = CurrentFile::new(target.path().into(), self.thread_id.into())
            .with_resource_access(self.resources);
        file.validate(&current, None)?;
        let expected = serde_json::to_vec(&current)?;
        file.save(current).await?;
        let restored = file
            .read(CurrentRead::Strict)
            .await?
            .context("导入的 Current 缺失")?;
        ensure!(
            serde_json::to_vec(&restored)? == expected,
            "导入的 Current 回读字节不一致"
        );

        let history = history::write(target.path(), self.thread_id, self.effects, &source).await?;
        fs::File::open(target.path())?.sync_all()?;
        fs::File::open(parent)?.sync_all()?;
        let _published = target.keep();
        Ok(NativeSessionImportReceipt {
            thread_id: self.thread_id.into(),
            source_sha256: self.source_sha256.into(),
            source_revision: checkpoint.state_revision,
            source_fence: checkpoint.history_fence,
            history_database_id: history.database_id,
            history_head: history.head,
            effect_count: self.effects.len(),
            pending_input_count: restored.state.inputs.len(),
            resource_count: assets.len(),
            turn_count: source.turns.len(),
            billing: source
                .billing
                .into_iter()
                .map(|entry| entry.billing)
                .collect(),
            attempts_without_billing: source.attempts_without_billing,
        })
    }
}
