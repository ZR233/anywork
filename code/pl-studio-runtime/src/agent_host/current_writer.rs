pub(crate) use pl_studio_storage::current_writer::*;

#[cfg(test)]
#[path = "current_writer/process_observation_tests.rs"]
mod process_observation_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent_host::current_file::CURRENT_FILE_NAME;
    use crate::studio::storage::{coordinator::ThreadPersistenceCoordinator, state::state_store};
    use any_agent::{
        context::{ContextContent, OpaquePayload},
        model::{
            CurrentCaptureHandle, DynModelSession, ModelCallExit, ModelError, ModelFailureKind,
            ModelRequest, ModelSession, PreparedModelCall,
        },
        thread::{
            AgentHost, ModelExecutionPhase, RuntimeFact, StepInput, ThreadLifecycle,
            current::{RuntimeEpoch, SavedModelPhase, ThreadCurrent},
        },
    };
    use anyhow::{Context, Result};
    use std::{
        sync::{
            Arc,
            atomic::{AtomicUsize, Ordering},
        },
        time::Duration,
    };
    use tokio::sync::{mpsc, oneshot};
    use tokio_util::sync::CancellationToken;

    #[tokio::test]
    async fn already_closed_core_still_saves_its_original_final_current() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let core = AgentHost::restore_current(
            ThreadCurrent::new("current-test".into(), RuntimeEpoch::new()),
            None,
        )?;
        let epoch = core.runtime_epoch();
        let coordinator = ThreadPersistenceCoordinator::default();
        let mut store = state_store(directory.path().into(), "current-test");
        store
            .attach_current(
                coordinator.clone(),
                None,
                epoch,
                CurrentSource::from_thread(core.clone()),
            )
            .await?;
        let writer = coordinator
            .current_writer("current-test", directory.path().into())
            .await?;

        // The Session owner can finish physical shutdown before the independent JSON owner.
        core.close().await?;
        let final_current = core.capture_current(CancellationToken::new()).await?;
        store
            .close_current(epoch, crate::thread_assembler::ClosePurpose::Preserve)
            .await?;
        let saved = store
            .load_current()
            .await?
            .context("final current was not saved")?;
        assert_eq!(saved.saved_runtime_epoch, epoch);
        assert_eq!(saved.snapshot_revision, final_current.snapshot_revision);
        assert_eq!(
            serde_json::to_value(&saved.state)?,
            serde_json::to_value(&final_current.state)?
        );
        assert_eq!(core.snapshot().lifecycle, ThreadLifecycle::Closed);
        assert!(writer.is_joined());
        Ok(())
    }

    async fn observed(
        writer: &CurrentWriter,
        predicate: impl Fn(&CurrentSaveState) -> bool,
    ) -> CurrentSaveState {
        let mut changes = writer.subscribe_for_test();
        loop {
            let state = changes.borrow_and_update().clone();
            if predicate(&state) {
                return state;
            }
            changes
                .changed()
                .await
                .expect("writer status remains observable");
        }
    }

    type ProducerChange = (String, oneshot::Sender<()>);

    /// Only the external model endpoint is synthetic: owner, capture requests, dirty watch,
    /// writer, file publication, resource validation and cold load are production implementations.
    struct StreamingModel {
        changes: Option<mpsc::UnboundedReceiver<ProducerChange>>,
        started: Option<oneshot::Sender<()>>,
        captures: Arc<AtomicUsize>,
        closes: Arc<AtomicUsize>,
    }

    fn model_cancelled() -> ModelError {
        ModelError {
            context_recovery: None,
            kind: ModelFailureKind::Cancelled,
            details: None,
            usage: Box::default(),
            source: None,
        }
    }

    impl ModelSession for StreamingModel {
        async fn prepare(
            &mut self,
            request: ModelRequest,
        ) -> std::result::Result<PreparedModelCall, ModelError> {
            let mut changes = self
                .changes
                .take()
                .expect("one prepared call in this fixture");
            let started = self.started.take().expect("start receipt");
            let captures = self.captures.clone();
            let (capture, mut receiver) = CurrentCaptureHandle::channel();
            Ok(PreparedModelCall::new_with_current(async move {
                let mut accepted = OpaquePayload::text("initial complete producer state");
                let _ = started.send(());
                loop {
                    tokio::select! {
                        biased;
                        () = request.cancellation.cancelled() => return ModelCallExit {
                            result: Err(model_cancelled()),
                            current: Some(OpaquePayload::text("final producer handoff before accumulator drop")),
                        },
                        change = changes.recv() => {
                            let Some((text, reply)) = change else {
                                return ModelCallExit { result: Err(model_cancelled()), current: Some(accepted) };
                            };
                            accepted = OpaquePayload::text(text);
                            // No UI progress preview or effect commit: this producer-only change
                            // reaches the writer through the owner's small dirty watch.
                            receiver.mark_dirty();
                            let _ = reply.send(());
                        },
                        request = receiver.recv() => {
                            let Some(request) = request else {
                                return ModelCallExit { result: Err(model_cancelled()), current: Some(accepted) };
                            };
                            if !request.cancellation.is_cancelled() {
                                captures.fetch_add(1, Ordering::Relaxed);
                                let _ = request.reply.send(Ok(accepted.clone()));
                            }
                        }
                    }
                }
            }).with_current_capture(capture).with_request_metadata(OpaquePayload::text("frozen current test options")))
        }

        async fn close(&mut self) -> std::result::Result<(), ModelError> {
            self.closes.fetch_add(1, Ordering::Relaxed);
            Ok(())
        }
    }

    fn saved_stream(current: &ThreadCurrent) -> &str {
        match &current
            .model_call
            .as_ref()
            .expect("saved active model call")
            .phase
        {
            SavedModelPhase::Streaming { stream } => stream.content(),
            phase => panic!("expected complete saved streaming observation, got {phase:?}"),
        }
    }

    #[tokio::test(start_paused = true)]
    async fn real_core_producer_dirty_saves_json_and_close_uses_final_handoff_then_restores_paused()
    -> Result<()> {
        let directory = tempfile::tempdir()?;
        let history = directory.path().join("history.sqlite");
        std::fs::write(&history, b"unreadable independent history")?;
        let (updates, changes) = mpsc::unbounded_channel();
        let (started, running) = oneshot::channel();
        let captures = Arc::new(AtomicUsize::new(0));
        let closes = Arc::new(AtomicUsize::new(0));
        let handle = AgentHost::start_current(
            "current-test".into(),
            Some(DynModelSession::new(StreamingModel {
                changes: Some(changes),
                started: Some(started),
                captures: captures.clone(),
                closes: closes.clone(),
            })),
        )?;
        handle
            .register_tools(crate::test_fixture_binding_host::native_tools(
                pl_tool::lua::LuaTool::new(),
                [],
            ))
            .await?;
        let epoch = handle.runtime_epoch();
        let coordinator = ThreadPersistenceCoordinator::default();
        let mut store = state_store(directory.path().into(), "current-test");
        store
            .attach_current(
                coordinator.clone(),
                None,
                epoch,
                CurrentSource::from_thread(handle.clone()),
            )
            .await?;
        let writer = coordinator
            .current_writer("current-test", directory.path().into())
            .await?;
        assert!(writer.snapshot().observer_registered);
        let step = tokio::spawn({
            let handle = handle.clone();
            async move {
                handle
                    .step(StepInput {
                        turn_id: "current-turn".into(),
                        attempt_id: uuid::Uuid::new_v4().to_string(),
                        content: vec![ContextContent::Text {
                            text: "confirmed direct current input".into(),
                        }],
                        cancellation: CancellationToken::new(),
                    })
                    .await
            }
        });
        running.await?;
        assert_eq!(
            handle.snapshot().model_execution,
            Some(ModelExecutionPhase::Running)
        );
        assert!(!handle.snapshot().persistence.attached);
        let baseline = *handle.subscribe_current_dirty().borrow();
        observed(&writer, |state| {
            state
                .observed_revision
                .is_some_and(|revision| revision >= baseline)
        })
        .await;
        store.flush_current(epoch).await?;
        assert!(!store.current_save_state()?.dirty);
        assert_eq!(
            saved_stream(&store.load_current().await?.unwrap()),
            "initial complete producer state"
        );
        let changed = "完整生产者流正文".repeat(12_000);
        let (reply, accepted) = oneshot::channel();
        updates.send((changed.clone(), reply))?;
        accepted.await?;
        observed(&writer, |state| {
            state.dirty
                && state
                    .observed_revision
                    .is_some_and(|revision| revision > baseline)
        })
        .await;
        tokio::time::advance(Duration::from_secs(2)).await;
        observed(&writer, |state| {
            !state.dirty
                && !state.in_flight
                && state
                    .receipt
                    .as_ref()
                    .is_some_and(|receipt| receipt.snapshot_revision > baseline)
        })
        .await;
        let saved = store.load_current().await?.unwrap();
        assert_eq!(saved_stream(&saved), changed);
        assert!(saved.state.context.records.iter().any(|record| {
            record.content.iter().any(|content| {
                matches!(content,
            ContextContent::Text { text } if text.as_ref() == "confirmed direct current input")
            })
        }));
        let captures_before_close = captures.load(Ordering::Relaxed);
        store
            .close_current(epoch, crate::thread_assembler::ClosePurpose::Preserve)
            .await?;
        assert!(
            step.await?.is_err(),
            "Core joined the cancelled model execution"
        );
        assert_eq!(closes.load(Ordering::Relaxed), 1);
        assert_eq!(
            captures.load(Ordering::Relaxed),
            captures_before_close,
            "final flush never requests capture from the destroyed producer"
        );
        assert_eq!(handle.snapshot().lifecycle, ThreadLifecycle::Closed);
        assert!(writer.is_joined());
        assert!(!writer.snapshot().observer_registered);
        let final_current = store.load_current().await?.unwrap();
        assert_eq!(
            saved_stream(&final_current),
            "final producer handoff before accumulator drop"
        );
        let bytes: serde_json::Value =
            serde_json::from_slice(&std::fs::read(directory.path().join(CURRENT_FILE_NAME))?)?;
        assert_eq!(bytes["savedRuntimeEpoch"], epoch.to_string());
        assert!(store.flush_current(epoch).await.is_err());
        assert_eq!(std::fs::read(&history)?, b"unreadable independent history");

        let restored = AgentHost::restore_current(final_current, None)?;
        let restored_epoch = restored.runtime_epoch();
        assert_ne!(restored_epoch, epoch);
        assert!(!restored.snapshot().persistence.attached);
        store
            .attach_current(
                coordinator,
                None,
                restored_epoch,
                CurrentSource::from_thread(restored.clone()),
            )
            .await?;
        store.flush_current(restored_epoch).await?;
        let paused = store.load_current().await?.unwrap();
        assert_eq!(paused.saved_runtime_epoch, restored_epoch);
        assert_eq!(paused.model_call.as_ref().unwrap().source_run_id, epoch);
        assert_eq!(
            saved_stream(&paused),
            "final producer handoff before accumulator drop"
        );
        assert_eq!(
            closes.load(Ordering::Relaxed),
            1,
            "paused restore opens no model session"
        );
        store
            .close_current(
                restored_epoch,
                crate::thread_assembler::ClosePurpose::Preserve,
            )
            .await?;
        Ok(())
    }

    #[tokio::test(start_paused = true)]
    async fn real_core_observer_replacement_joins_old_subscription_and_close_rejects_new_admission()
    -> Result<()> {
        let directory = tempfile::tempdir()?;
        let coordinator = ThreadPersistenceCoordinator::default();
        let old = AgentHost::restore_current(
            ThreadCurrent::new("current-test".into(), RuntimeEpoch::new()),
            None,
        )?;
        let new = AgentHost::restore_current(
            ThreadCurrent::new("current-test".into(), RuntimeEpoch::new()),
            None,
        )?;
        let mut store = state_store(directory.path().into(), "current-test");
        store
            .attach_current(
                coordinator.clone(),
                None,
                old.runtime_epoch(),
                CurrentSource::from_thread(old.clone()),
            )
            .await?;
        let writer = coordinator
            .current_writer("current-test", directory.path().into())
            .await?;
        let previous_observer = writer.observer_cancel_for_test().unwrap();
        store
            .attach_current(
                coordinator.clone(),
                Some(old.runtime_epoch()),
                new.runtime_epoch(),
                CurrentSource::from_thread(new.clone()),
            )
            .await?;
        assert!(Arc::ptr_eq(
            &writer,
            &coordinator
                .current_writer("current-test", directory.path().into())
                .await?
        ));
        assert!(previous_observer.is_cancelled());
        store.flush_current(new.runtime_epoch()).await?;
        old.patch_runtime_facts(vec![RuntimeFact {
            source_id: "old-fact".into(),
            content: vec![ContextContent::Text {
                text: "old owner update".into(),
            }],
        }])
        .await?;
        assert!(!store.current_save_state()?.dirty);
        new.patch_runtime_facts(vec![RuntimeFact {
            source_id: "new-fact".into(),
            content: vec![ContextContent::Text {
                text: "new owner update".into(),
            }],
        }])
        .await?;
        observed(&writer, |state| state.dirty).await;
        store
            .close_current(
                new.runtime_epoch(),
                crate::thread_assembler::ClosePurpose::Preserve,
            )
            .await?;
        assert!(!store.current_save_state()?.observer_registered);
        assert!(
            writer
                .activate(
                    Some(new.runtime_epoch()),
                    old.runtime_epoch(),
                    CurrentSource::from_thread(old.clone())
                )
                .await
                .is_err()
        );
        old.close().await?;
        Ok(())
    }
}

#[cfg(all(test, target_os = "linux"))]
mod responses_current_tests;
