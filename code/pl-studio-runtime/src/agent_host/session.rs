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
    path::PathBuf,
    sync::{Arc, atomic::AtomicU64},
};
use tokio_util::sync::CancellationToken;

use super::{
    current_file::{CurrentFile, CurrentRead},
    current_writer::{CurrentSource, CurrentWriter},
};
use crate::{
    history::{HistoryLimits, HistoryStore},
    resource_store::FileResourceStore,
    studio::storage::{
        calls::CallsStore,
        thread_writer::{FileDisplayFact, HistoryChannel, ThreadStorageSink},
    },
    thread_assembler::{ClosePurpose, StudioThreadTools},
};

pub(crate) struct ComposedAgentSession {
    thread: ThreadHandle,
    current: Arc<CurrentWriter>,
    history: HistoryStore,
    channel: Arc<HistoryChannel>,
}

impl ComposedAgentSession {
    pub(crate) async fn open(
        id: String,
        directory: PathBuf,
        history_budget: Arc<AtomicU64>,
        calls: &CallsStore,
        resources: FileResourceStore,
        files: tokio::sync::mpsc::UnboundedSender<FileDisplayFact>,
    ) -> Result<Self> {
        let current_file = CurrentFile::new(directory.clone(), id.clone());
        let checkpoint = current_file.read(CurrentRead::Strict).await?;
        let history = HistoryStore::open(
            directory.join("history.sqlite"),
            &id,
            HistoryLimits::default(),
        )
        .await?;
        let thread = match checkpoint {
            Some(checkpoint) => ThreadHandle::restore_current(checkpoint, None)?,
            None => ThreadHandle::start_current(id.clone(), None)?,
        };
        thread.install_api_call_sink(Arc::new(calls.native_call_sink(&id, &id, None)));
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
                ensure!(
                    !text.trim().is_empty(),
                    "connector turn produced no final text"
                );
                return Ok(Some(text));
            }
        }
    }

    pub(crate) fn id(&self) -> &str {
        self.history.thread_id()
    }

    pub(crate) async fn flush_turn(&self) -> Result<()> {
        self.thread.flush().await?;
        let history = self.channel.subscribe().borrow().admitted_sequence;
        self.channel
            .await_admitted_durable(self.id(), history)
            .await?;
        self.current.flush(self.thread.runtime_epoch()).await?;
        Ok(())
    }

    pub(crate) async fn stop_failed_history(&self) -> Result<()> {
        self.channel.stop_and_join_for_deletion().await?;
        self.history.close().await?;
        Ok(())
    }

    pub(crate) async fn close(&self) -> Result<()> {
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
