//! A native execution owner with independently addressed storage and no desktop directory.

use anyhow::{Context, Result};
use pl_core::{
    context::{ContextContent, ResourceAccess},
    thread::{
        ModelStepLimit, RuntimeBinding, RuntimeBundle, RuntimeModel, RuntimeTools, ThreadHandle,
        TurnCompletion, TurnInput,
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
    ) -> Result<()> {
        let registrations = tools
            .registrations
            .into_iter()
            .filter(|registration| registration.tool_id() != pl_tool::finish_turn::TOOL_FINISH_TURN)
            .collect();
        let mut bundle = RuntimeBundle::model_only(&self.thread, &self.thread.snapshot(), model);
        bundle.tools = Some(RuntimeTools {
            registrations,
            binding: RuntimeBinding::new(()),
            facts: Vec::new(),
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
        turn_id: String,
        content: Vec<ContextContent>,
        steps: ModelStepLimit,
        cancellation: CancellationToken,
    ) -> Result<TurnCompletion> {
        Ok(self
            .thread
            .run_turn(TurnInput {
                attempt_prefix: turn_id.clone(),
                turn_id,
                content,
                max_model_steps: steps,
                cancellation,
            })
            .await?)
    }

    pub(crate) async fn close(&self) -> Result<()> {
        self.current
            .close(self.thread.runtime_epoch(), ClosePurpose::Preserve)
            .await?;
        self.channel
            .await_admitted_durable(
                self.history.thread_id(),
                self.thread.snapshot().commit_sequence,
            )
            .await?;
        self.channel.stop_and_join().await?;
        self.history.close().await?;
        Ok(())
    }
}
