//! A native execution owner with independently addressed storage and no desktop directory.

use anyhow::{Context, Result, ensure};
use pl_core::{
    context::{ContextContent, ContextSource, OpaquePayload, ResourceAccess},
    thread::{
        CoreEvent, ModelStepLimit, RuntimeBinding, RuntimeBundle, RuntimeModel, RuntimeTools,
        ThreadHandle, TurnOutcome, TurnState,
        input::{InputDriverOptions, InputExecution, InputPurpose, InputState, ThreadInput},
    },
};
use std::{
    path::{Path, PathBuf},
    sync::{Arc, atomic::AtomicU64},
};
use tokio_util::sync::CancellationToken;

use super::{
    current_file::{CurrentFile, CurrentRead},
    current_writer::{CurrentSource, CurrentWriter},
};
pub use crate::studio::storage::calls::{NativeCallLedgerCoverage, NativeCallLedgerEntry};

use crate::{
    history::{HistoryLimits, HistoryReader, HistoryStore},
    resource_store::FileResourceStore,
    studio::storage::{
        calls::CallsStore,
        thread_writer::{FileDisplayFact, HistoryChannel, ThreadStorageSink},
    },
    thread_assembler::{ClosePurpose, StudioThreadTools},
};

/// 创建共享原生会话的宿主。调用账本和历史预算由宿主持有。
#[derive(Clone)]
pub struct NativeSessionHost {
    calls: CallsStore,
    history_budget: Arc<AtomicU64>,
}

impl NativeSessionHost {
    /// 打开指定目录下的调用库。在关闭宿主前，先关闭该宿主创建的所有会话。
    pub async fn open(directory: &Path) -> Result<Self> {
        Ok(Self {
            calls: CallsStore::open(&directory.join("calls.sqlite")).await?,
            history_budget: Arc::default(),
        })
    }

    /// 创建或从已保存的 Current 恢复原生会话。
    ///
    /// 恢复出的 owner 处于暂停状态。宿主在安装模型和工具后决定是否恢复执行。
    pub async fn open_session(&self, options: NativeSessionOptions) -> Result<NativeSession> {
        NativeSession::open(options, self.history_budget.clone(), &self.calls, None).await
    }

    /// 等待观察点之前接收的调用事实落盘，或报告统计覆盖缺口。
    ///
    /// 调用者先确认目标执行已结束，之后仍在执行的请求不属于这一观察点。
    pub async fn flush_call_ledger(&self) -> Result<NativeCallLedgerCoverage> {
        self.calls.flush_native().await
    }

    /// 按记录时间和结算身份读取一页供应商调用。以末条位置读取下一页。
    pub async fn call_ledger(
        &self,
        query: NativeCallLedgerQuery<'_>,
    ) -> Result<Vec<NativeCallLedgerEntry>> {
        self.calls
            .list_native_ledger_before(query.thread_id, query.before)
            .await
    }

    /// 读取该 Thread 已持久化的累计用量。宿主可以先等待调用库的观察点。
    pub async fn usage_summary(&self, thread_id: &str) -> Result<pl_core::thread::UsageSummary> {
        self.calls.thread_usage(thread_id).await
    }

    /// 汇总账本中精确归属于该 Turn 的供应商请求。冷会话也可查阅。
    ///
    /// 归档方应在 Turn 终止后等待 `flush_call_ledger`，并保留其返回的覆盖状态。
    pub async fn turn_usage(
        &self,
        thread_id: &str,
        turn_id: &str,
    ) -> Result<pl_core::thread::UsageSummary> {
        ensure!(
            !thread_id.is_empty() && !turn_id.is_empty(),
            "用量查询身份为空"
        );
        self.calls.turn_usage(thread_id, turn_id).await
    }

    /// 等待调用库 writer 停止，并释放账本连接。
    pub async fn close(&self) -> Result<()> {
        self.calls.close().await
    }
}

/// 会话账本的分页位置。查询可以在会话关闭后使用。
#[derive(Debug, Clone, Copy)]
pub struct NativeCallLedgerQuery<'a> {
    pub thread_id: &'a str,
    pub before: Option<&'a (i64, String)>,
}

/// 打开会话时允许的 Current 状态。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NativeSessionStart {
    Fresh,
    Restore,
    CreateOrRestore,
}

/// 外部宿主确定的会话身份、目录和资源读取能力。
#[derive(Debug, Clone)]
pub struct NativeSessionOptions {
    pub thread_id: String,
    pub root_thread_id: String,
    pub directory: PathBuf,
    pub start: NativeSessionStart,
    /// 缺省使用会话目录下的共享文件资源存储。自定义读取口也用于 Current 校验。
    pub resources: Option<ResourceAccess>,
}

/// 单个 Thread 的执行 owner、Current writer 与 History writer。
///
/// 宿主通过 Core 端口安装其模型和工具，并负责按产品身份串行发布和关闭会话。
#[derive(Debug)]
pub struct NativeSession {
    thread: ThreadHandle,
    current: Arc<CurrentWriter>,
    history: HistoryStore,
    channel: Arc<HistoryChannel>,
    restored: bool,
}

impl NativeSession {
    pub(crate) async fn open_connector(
        id: String,
        directory: PathBuf,
        history_budget: Arc<AtomicU64>,
        calls: &CallsStore,
        resources: FileResourceStore,
        files: tokio::sync::mpsc::UnboundedSender<FileDisplayFact>,
    ) -> Result<Self> {
        let options = NativeSessionOptions {
            thread_id: id.clone(),
            root_thread_id: id,
            directory,
            start: NativeSessionStart::CreateOrRestore,
            resources: Some(ResourceAccess::new(resources)),
        };
        Self::open(options, history_budget, calls, Some(files)).await
    }

    async fn open(
        options: NativeSessionOptions,
        history_budget: Arc<AtomicU64>,
        calls: &CallsStore,
        files: Option<tokio::sync::mpsc::UnboundedSender<FileDisplayFact>>,
    ) -> Result<Self> {
        let NativeSessionOptions {
            thread_id: id,
            root_thread_id,
            directory,
            start,
            resources,
        } = options;
        ensure!(
            !id.is_empty() && !root_thread_id.is_empty(),
            "empty native session identity"
        );
        let current_file =
            CurrentFile::new(directory.clone(), id.clone()).with_resource_access(resources.clone());
        let checkpoint = current_file.read(CurrentRead::Strict).await?;
        match start {
            NativeSessionStart::Fresh => {
                ensure!(checkpoint.is_none(), "native session already exists")
            }
            NativeSessionStart::Restore => {
                ensure!(checkpoint.is_some(), "native session Current is missing")
            }
            NativeSessionStart::CreateOrRestore => {}
        }
        let history = HistoryStore::open(
            directory.join("history.sqlite"),
            &id,
            HistoryLimits::default(),
        )
        .await?;
        let restored = checkpoint.is_some();
        if !restored && history.reader().head().await? != 0 {
            history.close().await?;
            anyhow::bail!("native session Current is missing");
        }
        let thread = match checkpoint {
            Some(checkpoint) => ThreadHandle::restore_current(checkpoint, None)?,
            None => ThreadHandle::start_current(id.clone(), None)?,
        };
        thread.install_api_call_sink(Arc::new(calls.native_call_sink(&root_thread_id, &id, None)));
        let current = CurrentWriter::with_saved_hook(current_file, || {}, |_| {});
        let epoch = thread.runtime_epoch();
        if let Err(error) = current
            .activate(None, epoch, CurrentSource::from_thread(thread.clone()))
            .await
        {
            current.close(epoch, ClosePurpose::Preserve).await?;
            return Err(error);
        }
        let channel = match ThreadStorageSink::attach_isolated(
            history.clone(),
            &thread,
            history_budget,
            files,
        )
        .await
        {
            Ok(channel) => channel,
            Err(error) => {
                current.close(epoch, ClosePurpose::Preserve).await?;
                return Err(error);
            }
        };
        let session = Self {
            thread,
            current,
            history,
            channel,
            restored,
        };
        let resources = resources.unwrap_or_else(|| {
            ResourceAccess::new(FileResourceStore::new(directory.join("resources")))
        });
        if let Err(error) = session.thread.set_resources(resources).await {
            session.close().await?;
            return Err(error.into());
        }
        Ok(session)
    }

    /// 返回同一 owner 的 Core 入口，供宿主配置执行和观察。
    pub fn thread(&self) -> &ThreadHandle {
        &self.thread
    }

    /// 返回实际使用的历史读取口。
    pub fn history(&self) -> HistoryReader {
        self.history.reader()
    }

    /// 此 owner 是否从经过校验的 Current 恢复。
    pub fn restored(&self) -> bool {
        self.restored
    }

    pub(crate) fn subscribe(&self) -> pl_core::thread::LoopEventSubscription {
        self.thread.subscribe_events()
    }

    pub(crate) async fn configure(
        &self,
        model: RuntimeModel,
        tools: StudioThreadTools,
        facts: Vec<pl_core::thread::RuntimeFact>,
    ) -> Result<()> {
        let registrations = tools
            .into_registrations()
            .into_iter()
            .filter(|registration| registration.tool_id() != pl_tool::finish_turn::TOOL_FINISH_TURN)
            .collect();
        let mut bundle = RuntimeBundle::model_only(&self.thread, &self.thread.snapshot(), model);
        bundle.tools = Some(RuntimeTools {
            registrations,
            binding: RuntimeBinding::new(()),
            facts,
        });
        let receipt = self.thread.install_runtime_bundle(bundle).await?;
        receipt
            .installed()
            .await
            .context("install standalone native runtime")?;
        Ok(())
    }

    pub(crate) async fn run(
        &self,
        input_id: String,
        content: Vec<ContextContent>,
        max_model_steps: ModelStepLimit,
        cancellation: CancellationToken,
    ) -> Result<Option<String>> {
        ensure!(!cancellation.is_cancelled(), "connector input cancelled");
        let mut input = native_text_input(input_id.clone(), text_content(&content))?;
        input.context = content;
        // A real platform message authorizes the standard Core input driver. This driver also
        // reconciles saved execution before taking the first input after a cold restore.
        let mut views = self.thread.subscribe();
        let mut events = self.thread.subscribe_events();
        let already_admitted = events
            .view
            .inputs
            .iter()
            .any(|record| record.input.id == input_id)
            || events
                .view
                .terminal_inputs
                .iter()
                .any(|receipt| receipt.id == input_id);
        let admission = self
            .thread
            .submit_input(input, Some(InputDriverOptions { max_model_steps }))
            .await?;
        if already_admitted || admission.state != InputState::Pending {
            return Ok(None);
        }
        loop {
            let batch = tokio::select! {
                biased;
                () = cancellation.cancelled() => {
                    self.thread.interrupt_turn(None).await?;
                    if self.thread.snapshot().inputs.iter().any(|input|
                        input.input.id == input_id && input.state == InputState::Pending
                    ) {
                        self.thread.discard_input(input_id).await?;
                    }
                    anyhow::bail!("connector turn cancelled");
                }
                batch = events.receiver.recv() => batch.context("observe connector turn completion")?,
                snapshot = views.next() => {
                    let snapshot = snapshot.context("connector Core owner closed")?;
                    if let InputExecution::Failed { error } = snapshot.input_execution {
                        return Err(anyhow::Error::from(error).context("connector input driver failed"));
                    }
                    continue;
                }
            };
            // Terminal turns leave resident state as soon as their commit is admitted.
            if let Some(turn) = batch.events.iter().find_map(|event| {
                let CoreEvent::Durable(commit) = event else {
                    return None;
                };
                commit.export.effect.turn.as_ref().filter(|turn| {
                    turn.input_id.as_deref() == Some(input_id.as_str())
                        && turn.state != TurnState::Running
                })
            }) {
                ensure!(
                    turn.state == TurnState::Finished(TurnOutcome::Completed),
                    "connector turn ended: {:?}",
                    turn.state
                );
                let text = batch
                    .view
                    .context
                    .records
                    .iter()
                    .rev()
                    .find(|record| {
                        record.turn_id.as_deref() == Some(turn.turn_id.as_str())
                            && record.source == ContextSource::Assistant
                            && record.tool_calls.is_empty()
                    })
                    .map(|record| text_content(&record.content))
                    .unwrap_or_default();
                return Ok(Some(text));
            }
        }
    }

    /// 获取原生会话的持久身份。
    pub fn id(&self) -> &str {
        self.history.thread_id()
    }

    /// 等待已受理的历史和当前工作状态落盘。
    pub async fn flush(&self) -> Result<()> {
        self.flush_history().await?;
        self.current.flush(self.thread.runtime_epoch()).await?;
        Ok(())
    }

    /// 等待 Core 已受理的历史落盘。宿主可在依赖历史事实的外部操作前使用此边界。
    pub async fn flush_history(&self) -> Result<()> {
        self.thread.flush().await?;
        let history = self.channel.subscribe().borrow().admitted_sequence;
        self.channel
            .await_admitted_durable(self.id(), history)
            .await
    }

    pub(crate) async fn stop_failed_history(&self) -> Result<()> {
        self.channel.stop_and_join_for_deletion().await?;
        self.history.close().await?;
        Ok(())
    }

    /// 停止执行并等待 Current 与 History 的原生所有者结束。
    pub async fn close(&self) -> Result<()> {
        self.current
            .close(self.thread.runtime_epoch(), ClosePurpose::Preserve)
            .await?;
        let history = self.channel.subscribe().borrow().admitted_sequence;
        self.channel
            .await_admitted_durable(self.id(), history)
            .await?;
        self.channel.stop_and_join().await?;
        self.history.close().await?;
        Ok(())
    }
}

/// 创建可由原生 History 生成可见正文的纯文本消息。
/// 调用方可以在提交前加入仅供模型使用的额外上下文。
pub fn native_text_input(id: String, text: String) -> Result<ThreadInput> {
    let payload = OpaquePayload::new(
        "pl.studio.prompt",
        1,
        serde_json::json!({"text": text, "presentation": "visible", "attachments": []}).to_string(),
    )?;
    Ok(ThreadInput {
        id,
        purpose: InputPurpose::Message,
        payload,
        context: vec![ContextContent::Text { text: text.into() }],
    })
}

fn text_content(content: &[ContextContent]) -> String {
    content
        .iter()
        .filter_map(|part| match part {
            ContextContent::Text { text } => Some(text.as_ref()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n")
}
