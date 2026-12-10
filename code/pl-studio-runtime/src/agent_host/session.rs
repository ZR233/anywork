//! A native execution owner with independently addressed storage and no desktop directory.

use any_agent::{
    Agent,
    context::{ContextContent, ContextSource, OpaquePayload, ResourceAccess},
    thread::{
        AgentHost, EventReadError, HistoryExport, ModelStepLimit, RuntimeBinding, RuntimeBundle,
        RuntimeModel, RuntimeTools, ThreadEffectBatch, ThreadError, ThreadLifecycle, TurnOutcome,
        TurnRecord, TurnState,
        input::{InputDriverOptions, InputExecution, InputPurpose, InputState, ThreadInput},
    },
};
use anyhow::{Context, Result, ensure};
use pl_studio_statistics::AgentExecutionKey;
use std::{
    num::NonZeroUsize,
    path::PathBuf,
    sync::{Arc, Mutex, atomic::AtomicU64},
};
use tokio::sync::oneshot;
use tokio_util::sync::CancellationToken;

use super::{
    current_file::{CurrentRead, current_file},
    current_writer::{CurrentSource, CurrentWriter},
};
use pl_studio_storage::resource_store::FileResourceStore;

use crate::{
    history::{HistoryLimits, HistoryStore},
    studio::runtime::StatisticsService,
    studio::storage::thread_writer::{FileDisplayFact, HistoryChannel, ThreadStorageSink},
    thread_assembler::{ClosePurpose, StudioThreadTools},
};

pub(crate) struct ComposedAgentSession {
    thread: AgentHost,
    /// 唯一统计服务与本次执行的绑定身份：原生回执与 Live 都经它归属到这个独立宿主。
    statistics: StatisticsService,
    execution: AgentExecutionKey,
    current: Arc<CurrentWriter>,
    history: HistoryStore,
    channel: Arc<HistoryChannel>,
    completion: Arc<ConnectorCompletion>,
    pub(crate) commands: crate::thread_assembler::host_workspace_tools::CommandProcesses,
    history_close: Option<std::result::Result<(), Arc<crate::history::HistoryError>>>,
}

struct PendingCompletion {
    input_id: String,
    reply: oneshot::Sender<Arc<HistoryExport>>,
}

/// A single connector invocation can retain its exact terminal export through History handoff.
#[derive(Default)]
pub(crate) struct ConnectorCompletion(Mutex<Option<PendingCompletion>>);

impl ConnectorCompletion {
    fn register(&self, input_id: String) -> Result<oneshot::Receiver<Arc<HistoryExport>>> {
        let mut pending = self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        ensure!(
            pending.as_ref().is_none_or(|entry| entry.reply.is_closed()),
            "connector session already has a pending turn"
        );
        let (reply, receipt) = oneshot::channel();
        *pending = Some(PendingCompletion { input_id, reply });
        Ok(receipt)
    }

    pub(crate) fn admitted(&self, export: &Arc<HistoryExport>) {
        if export
            .effect
            .turn
            .as_ref()
            .is_none_or(|turn| turn.state == TurnState::Running)
        {
            return;
        }
        let mut pending = self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if pending
            .as_ref()
            .is_some_and(|entry| terminal_turn(&export.effect, &entry.input_id).is_some())
            && let Some(entry) = pending.take()
        {
            let _ = entry.reply.send(export.clone());
        }
    }
}

impl ComposedAgentSession {
    pub(crate) async fn open(
        id: String,
        directory: PathBuf,
        history_budget: Arc<AtomicU64>,
        statistics: &StatisticsService,
        resources: FileResourceStore,
        files: tokio::sync::mpsc::UnboundedSender<FileDisplayFact>,
        commands: crate::thread_assembler::host_workspace_tools::CommandProcesses,
    ) -> Result<Self> {
        let current_file = current_file(directory.clone(), id.clone());
        let checkpoint = current_file.read(CurrentRead::Strict).await?;
        let history = HistoryStore::open(
            directory.join("history.sqlite"),
            &id,
            HistoryLimits::default(),
        )
        .await?;
        let thread = match checkpoint {
            Some(checkpoint) => Agent::restore_without_model(checkpoint.into()),
            None => Agent::start_without_model(id.clone()),
        }?
        .host()
        .clone();
        thread.register_owned_resource(commands.clone())?;
        // 独立宿主没有桌面目录：按其持久化 id 显式构造三种类型身份（session/agent/thread
        // 字节互不相同），经唯一统计服务绑定；订阅先于任何模型调用建立。
        let execution = statistics.isolated_execution(&id)?;
        let native = statistics
            .bind_native_execution(execution.clone(), &thread, None)
            .map_err(|error| {
                anyhow::Error::from(error).context("bind isolated Native statistics sink")
            })?;
        thread.install_api_call_sink(Arc::new(native));
        let current = CurrentWriter::with_saved_hook(current_file, || {}, |_| {});
        let epoch = thread.runtime_epoch();
        if let Err(error) = current
            .activate(None, epoch, CurrentSource::from_thread(thread.clone()))
            .await
        {
            current.close(epoch, ClosePurpose::Preserve).await?;
            statistics.end_native_execution(&execution).await;
            return Err(error);
        }
        let completion = Arc::new(ConnectorCompletion::default());
        let channel = match ThreadStorageSink::attach_isolated(
            history.clone(),
            resources.clone(),
            &thread,
            history_budget,
            files,
            completion.clone(),
        )
        .await
        {
            Ok(channel) => channel,
            Err(error) => {
                current.close(epoch, ClosePurpose::Preserve).await?;
                statistics.end_native_execution(&execution).await;
                return Err(error);
            }
        };
        let mut session = Self {
            thread,
            statistics: statistics.clone(),
            execution,
            current,
            history,
            channel,
            completion,
            commands,
            history_close: None,
        };
        if let Err(error) = session
            .thread
            .set_resources(ResourceAccess::new(resources))
            .await
        {
            session.close().await?;
            return Err(error.into());
        }
        Ok(session)
    }

    pub(crate) fn subscribe(&self) -> any_agent::thread::LoopEventSubscription {
        self.thread.subscribe_events()
    }

    pub(crate) async fn configure(
        &self,
        model: RuntimeModel,
        tools: StudioThreadTools,
        mut facts: Vec<any_agent::thread::RuntimeFact>,
    ) -> Result<()> {
        facts.extend(tools.execution_facts.iter().cloned());
        let mut bundle = RuntimeBundle::model_only(&self.thread, &self.thread.snapshot(), model);
        bundle.tools = Some(RuntimeTools {
            registrations: tools.into_registrations(),
            binding: RuntimeBinding::new(()),
            facts,
        });
        let receipt = self.thread.apply_runtime_update(bundle).await?;
        receipt
            .installed()
            .await
            .context("install standalone native runtime")?;
        Ok(())
    }

    pub(crate) async fn run(
        &mut self,
        input_id: String,
        content: Vec<ContextContent>,
        max_model_steps: ModelStepLimit,
        cancellation: CancellationToken,
    ) -> Result<Option<String>> {
        ensure!(!cancellation.is_cancelled(), "connector input cancelled");
        let text = text_content(&content);
        let payload = OpaquePayload::new(
            "pl.studio.prompt",
            1,
            serde_json::json!({"text": text, "presentation":"visible", "attachments":[]})
                .to_string(),
        )?;
        // A real platform message authorizes the standard Core input driver. This driver also
        // reconciles saved execution before taking the first input after a cold restore.
        let mut views = self.thread.subscribe();
        let (initial, mut events) = self.thread.observe();
        let already_admitted = initial
            .view
            .inputs
            .iter()
            .any(|record| record.input.id == input_id)
            || initial
                .view
                .terminal_inputs
                .iter()
                .any(|receipt| receipt.id == input_id);
        let mut completion = self.completion.register(input_id.clone())?;
        let admission = self
            .thread
            .submit_input(
                ThreadInput {
                    id: input_id.clone(),
                    purpose: InputPurpose::Message,
                    payload,
                    context: content,
                },
                Some(InputDriverOptions { max_model_steps }),
            )
            .await?;
        if already_admitted || admission.state != InputState::Pending {
            return Ok(None);
        }
        loop {
            let event = tokio::select! {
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
                export = &mut completion => return terminal_text(
                    export.context("connector terminal handoff closed")?.as_ref(),
                    &input_id,
                ),
                event = events.next() => event,
                snapshot = views.next() => {
                    let snapshot = snapshot.context("connector Core owner closed")?;
                    if let InputExecution::Failed { error } = snapshot.input_execution {
                        return Err(anyhow::Error::from(error).context("connector input driver failed"));
                    }
                    continue;
                }
            };
            match event {
                Ok(Some(event)) if terminal_turn(&event.effect, &input_id).is_some() => {
                    // Use the original context cut. A concurrent History release can remove it
                    // between reads, but only after this invocation has received that same export.
                    let sequence = event.sequence();
                    let after = sequence - 1;
                    let export = match self.thread.history_export_page(after, NonZeroUsize::MIN) {
                        Ok(exports) => exports.into_iter().next().context(
                            "connector terminal export missing from the retained window",
                        )?,
                        Err(error) => completion.try_recv().map_err(|_| {
                            if let Some(next_available) = self.thread.effect_window_start()
                                && next_available > sequence
                            {
                                return anyhow::Error::from(EventReadError::EventGap {
                                    after,
                                    next_available,
                                });
                            }
                            error.into()
                        })?,
                    };
                    ensure!(
                        export.effect.sequence == sequence,
                        "connector terminal export commit mismatch"
                    );
                    return terminal_text(&export, &input_id);
                }
                Ok(Some(_)) => {}
                Ok(None) => anyhow::bail!("connector owner closed before committing the turn"),
                Err(gap @ EventReadError::EventGap { next_available, .. }) => {
                    let released = next_available - 1;
                    if self.channel.subscribe().borrow().committed_sequence < released {
                        return Err(gap.into());
                    }
                    // Every commit in this durable prefix passed through the isolated sink.
                    // Any matching terminal was transferred to `completion` before retirement.
                    events.seek(released);
                }
                Err(error) => return Err(error.into()),
            }
        }
    }

    pub(crate) fn id(&self) -> &str {
        self.history.thread_id()
    }

    pub(crate) async fn flush_turn(&self) -> Result<()> {
        self.current
            .wait_with_confirmed_current(self.thread.runtime_epoch(), self.thread.flush())
            .await??;
        let history = self.channel.subscribe().borrow().admitted_sequence;
        self.channel
            .await_admitted_durable(self.id(), history)
            .await?;
        self.current.flush(self.thread.runtime_epoch()).await?;
        Ok(())
    }

    pub(crate) async fn close(&mut self) -> Result<()> {
        if let Some(outcome) = &self.history_close {
            return outcome.clone().context("close isolated history store");
        }
        self.thread.begin_owned_resource_shutdown();
        // Core close writes new lifecycle/continuation facts. Keep the original actor open
        // until the existing History cut is durable, so a failed retry cannot expand it.
        let core = async {
            self.channel.drain_isolated_for_close(self.id()).await?;
            self.current
                .wait_with_confirmed_current(self.thread.runtime_epoch(), async {
                    match self.thread.close().await {
                        Err(ThreadError::Closed)
                            if self.thread.snapshot().lifecycle == ThreadLifecycle::Closed =>
                        {
                            self.thread.flush().await
                        }
                        result => result,
                    }
                })
                .await?
                .context("close isolated Core owner")
        }
        .await;
        if let Err(error) = core {
            // History or Current can fail before Core's JoinTasks. Still await physical
            // shutdown, but keep the capture and the original writer for the next retry.
            self.thread.stop_and_join_owned_resources().await;
            return Err(error);
        }
        // Core 已关闭：停止本执行的 Live 转发并结束租约，之后不再受理该实例的任何输入。
        self.statistics.end_native_execution(&self.execution).await;
        self.current
            .close(self.thread.runtime_epoch(), ClosePurpose::Preserve)
            .await?;
        self.channel.drain_isolated_for_close(self.id()).await?;
        // Detect a checkpoint fault while the store is still open and can retry it.
        self.history.flush().await?;
        self.channel.stop_and_join().await?;
        self.thread.release_owned_resources().await;
        // HistoryStore marks itself closed before the final physical close. Cache its actual
        // outcome, since a subsequent Ok would not settle a failed checkpoint or lease release.
        let outcome = self.history.close().await.map_err(Arc::new);
        self.history_close = Some(outcome.clone());
        outcome.context("close isolated history store")
    }

    #[cfg(test)]
    pub(crate) fn storage_test_handles(&self) -> (AgentHost, Arc<HistoryChannel>) {
        (self.thread.clone(), self.channel.clone())
    }
}

fn terminal_turn<'a>(effect: &'a ThreadEffectBatch, input_id: &str) -> Option<&'a TurnRecord> {
    effect.turn.as_ref().filter(|turn| {
        turn.input_id.as_deref() == Some(input_id) && turn.state != TurnState::Running
    })
}

fn terminal_text(export: &HistoryExport, input_id: &str) -> Result<Option<String>> {
    let turn =
        terminal_turn(&export.effect, input_id).context("connector terminal input mismatch")?;
    ensure!(
        turn.state == TurnState::Finished(TurnOutcome::Completed),
        "connector turn ended: {:?}",
        turn.state
    );
    let text = export
        .state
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
    Ok(Some(text))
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

#[cfg(test)]
mod tests {
    use super::*;
    use any_agent::{
        model::{
            DynModelSession, Model, ModelError, ModelFactory, ModelRequest, ModelSession,
            ModelStepOutput, PreparedModelCall,
        },
        thread::CoreEvent,
    };
    use std::{sync::atomic::Ordering, time::Duration};

    #[derive(Clone, Default)]
    struct HeldModel {
        started: CancellationToken,
        release: CancellationToken,
        calls: Arc<AtomicU64>,
    }

    impl Model for HeldModel {
        async fn open_session(&self) -> Result<DynModelSession, ModelError> {
            Ok(DynModelSession::new(self.clone()))
        }
    }

    impl ModelSession for HeldModel {
        async fn prepare(
            &mut self,
            request: ModelRequest,
        ) -> Result<PreparedModelCall, ModelError> {
            let model = self.clone();
            Ok(PreparedModelCall::new(async move {
                model.calls.fetch_add(1, Ordering::Relaxed);
                model.started.cancel();
                model.release.cancelled().await;
                Ok(ModelStepOutput {
                    turn_action: Default::default(),
                    attempt_id: request.attempt_id,
                    base_context_revision: request.context.revision,
                    content: vec![ContextContent::Text {
                        text: "original reply".into(),
                    }],
                    tool_calls: vec![],
                    private_context: None,
                    usage: Default::default(),
                })
            }))
        }

        async fn close(&mut self) -> Result<(), ModelError> {
            Ok(())
        }
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn connector_joins_owned_command_when_history_drain_fails() -> Result<()> {
        use pl_tool::command::{
            CommandProcessManager, CommandStartRequest, ExecutorCommandBackend, ProcessReadOptions,
        };

        let directory = tempfile::tempdir()?;
        let store =
            crate::studio::StudioStore::open(directory.path().join("data/studio.sqlite")).await?;
        let statistics = crate::studio::runtime::statistics::open_statistics_service(
            &store,
            "connector-history-fault-test".into(),
        )
        .await?;
        let (files, _display) = tokio::sync::mpsc::unbounded_channel();
        let commands = Arc::new(CommandProcessManager::new(Arc::new(
            ExecutorCommandBackend::local(directory.path())?,
        )));
        let id = "connector-fault";
        let mut session = ComposedAgentSession::open(
            id.into(),
            directory.path().to_owned(),
            Arc::default(),
            &statistics,
            FileResourceStore::new(directory.path().join("resources")),
            files,
            commands.clone(),
        )
        .await?;
        let running = tokio::spawn({
            let commands = commands.clone();
            async move {
                commands
                    .run_task(
                        "pid:connector-close",
                        CommandStartRequest {
                            command: "printf original; echo $$ > connector.pid; exec sleep 60"
                                .into(),
                            interactive: false,
                            cwd: None,
                            timeout: None,
                            max_output_bytes: 4096,
                            session_id: id.into(),
                            tool_id: "exec".into(),
                            call_id: "connector-close".into(),
                            cancellation_token: None,
                            output_observer: None,
                        },
                    )
                    .await
            }
        });
        let deadline = Duration::from_secs(10);
        let exercise = async {
            let os_pid = tokio::time::timeout(deadline, async {
                let path = directory.path().join("connector.pid");
                loop {
                    if let Ok(pid) = tokio::fs::read_to_string(&path).await
                        && let Ok(pid) = pid.trim().parse::<u32>()
                    {
                        break PathBuf::from(format!("/proc/{pid}"));
                    }
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
            })
            .await?;
            ensure!(os_pid.exists(), "physical command did not start");
            // Keep the production History channel and stop its writer, so its normal retry
            // cannot clear the injected projection failure.
            session.channel.stop_and_join_for_deletion().await?;
            session
                .channel
                .fail_projection(1, "fixture History fault".into());
            let error = tokio::time::timeout(deadline, session.close())
                .await?
                .unwrap_err();
            ensure!(error.to_string().contains("history"), "{error:#}");
            assert_eq!(session.thread.snapshot().lifecycle, ThreadLifecycle::Open);
            ensure!(
                !os_pid.exists(),
                "failing Connector close left {os_pid:?} alive"
            );
            let output = commands
                .read("pid:connector-close", 1, ProcessReadOptions::default())
                .await?;
            assert!(
                output.eof,
                "command capture must finish before close returns"
            );
            assert_eq!(output.data, "original");
            Ok::<_, anyhow::Error>(())
        }
        .await;
        // Clean up even after a failed assertion; inspect the OS before this fallback.
        let _ = session.thread.close_for_deletion().await;
        let stopped = tokio::time::timeout(deadline, running).await;
        session
            .current
            .close(session.thread.runtime_epoch(), ClosePurpose::Delete)
            .await?;
        statistics.end_native_execution(&session.execution).await;
        session.history.close().await?;
        statistics.close().await?;
        store.close().await?;
        exercise?;
        stopped???;
        Ok(())
    }

    #[tokio::test]
    async fn connector_receives_exact_terminal_after_history_releases_window() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let store =
            crate::studio::StudioStore::open(directory.path().join("data/studio.sqlite")).await?;
        let statistics = crate::studio::runtime::statistics::open_statistics_service(
            &store,
            "connector-session-test".into(),
        )
        .await?;
        let resources = FileResourceStore::new(directory.path().join("resources"));
        let (file_tx, _files) = tokio::sync::mpsc::unbounded_channel();
        let mut session = ComposedAgentSession::open(
            "held-session".into(),
            directory.path().to_owned(),
            Arc::default(),
            &statistics,
            resources.clone(),
            file_tx,
            Arc::new(pl_tool::command::CommandProcessManager::unbound()),
        )
        .await?;
        let model = HeldModel::default();
        session
            .configure(
                RuntimeModel::new("held-model".into(), ModelFactory::new(model.clone()), None),
                StudioThreadTools::selected(
                    resources,
                    vec![
                        pl_tool::lua::LuaTool::new().registration()?,
                        crate::agent_host::tools::discovery()?,
                        any_agent::control::task_control::register()?,
                        any_agent::control::end_turn::register()?,
                        any_agent::control::wait::register()?,
                    ],
                ),
                vec![],
            )
            .await?;
        let thread = session.thread.clone();
        let channel = session.channel.clone();
        let (initial, mut behind) = thread.observe();
        let mut published = thread.subscribe_events();
        let input_id = "original-input";
        let result = tokio::time::timeout(Duration::from_secs(10), async {
            let turn = session.run(
                input_id.into(),
                vec![ContextContent::Text { text: "original prompt".into() }],
                ModelStepLimit::Unlimited,
                CancellationToken::new(),
            );
            tokio::pin!(turn);
            tokio::select! {
                () = model.started.cancelled() => {},
                result = &mut turn => anyhow::bail!("turn returned before model release: {result:?}"),
            }
            // Leave `run` unpolled while the model commits and the real writer persists the cut.
            model.release.cancel();
            let terminal = loop {
                let batch = published.receiver.recv().await?;
                if let Some(sequence) = batch.events.iter().find_map(|event| match event {
                    CoreEvent::Durable(commit) if terminal_turn(&commit.export.effect, input_id).is_some() => {
                        Some(commit.sequence)
                    }
                    _ => None,
                }) {
                    break sequence;
                }
            };
            channel.await_admitted_durable("held-session", terminal).await?;
            thread.release_history_through(terminal)?;
            assert!(matches!(
                behind.next().await,
                Err(EventReadError::EventGap { after, next_available })
                    if after == initial.cursor && next_available > terminal
            ));
            assert_eq!(turn.await?.as_deref(), Some("original reply"));
            assert_eq!(model.calls.load(Ordering::Relaxed), 1);
            Ok::<_, anyhow::Error>(())
        }).await;
        model.release.cancel();
        let closed = session.close().await;
        let statistics_closed = statistics.close().await;
        let store_closed = store.close().await;
        result??;
        closed?;
        statistics_closed?;
        store_closed?;
        Ok(())
    }
}
