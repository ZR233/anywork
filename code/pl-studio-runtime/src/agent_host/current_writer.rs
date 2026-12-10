pub(crate) use pl_studio_storage::current_writer::*;

#[cfg(test)]
#[path = "current_writer/process_observation_tests.rs"]
mod process_observation_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent_host::current_file::CURRENT_FILE_NAME;
    use crate::studio::storage::{coordinator::ThreadPersistenceCoordinator, state::StateStore};
    use any_agent::{
        context::{ContextContent, OpaquePayload},
        model::{
            CurrentCaptureHandle, DynModelSession, ModelCallExit, ModelError, ModelFailureKind,
            ModelRequest, ModelSession, PreparedModelCall,
        },
        thread::{
            ModelExecutionPhase, RuntimeFact, StepInput, ThreadLifecycle, current::SavedModelPhase,
        },
    };
    use std::{
        io,
        sync::atomic::{AtomicU64, AtomicUsize, Ordering},
    };

    fn current(epoch: RuntimeEpoch, revision: u64) -> ThreadCurrent {
        let mut current = ThreadCurrent::new("current-test".into(), epoch);
        current.snapshot_revision = revision;
        current
    }

    #[tokio::test(start_paused = true)]
    async fn intent_flush_rejects_an_older_capture_and_persists_the_required_revision() -> Result<()>
    {
        let directory = tempfile::tempdir()?;
        let file = CurrentFile::new(directory.path().into(), "current-test".into());
        let writer = CurrentWriter::new(file, || {});
        let epoch = RuntimeEpoch::new();
        let revision = Arc::new(AtomicU64::new(1));
        writer
            .activate(
                None,
                epoch,
                source(revision.clone(), Arc::default(), Arc::default()),
            )
            .await?;
        assert!(writer.flush_at_revision(epoch, Some(2)).await.is_err());
        assert!(writer.snapshot().receipt.is_none());
        revision.store(2, Ordering::SeqCst);
        let receipt = writer.flush_at_revision(epoch, Some(2)).await?;
        assert_eq!(receipt.snapshot_revision, 2);
        assert_eq!(
            writer
                .file
                .load()
                .await?
                .context("missing saved current")?
                .snapshot_revision,
            2
        );
        writer
            .close(epoch, crate::thread_assembler::ClosePurpose::Preserve)
            .await?;
        Ok(())
    }

    #[tokio::test]
    async fn already_closed_core_still_saves_its_original_final_current() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let core = AgentHost::restore_current(
            ThreadCurrent::new("current-test".into(), RuntimeEpoch::new()),
            None,
        )?;
        let epoch = core.runtime_epoch();
        let coordinator = ThreadPersistenceCoordinator::default();
        let mut store = StateStore::new(directory.path().into(), "current-test");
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

    fn source(
        revision: Arc<AtomicU64>,
        captures: Arc<AtomicUsize>,
        finishes: Arc<AtomicUsize>,
    ) -> CurrentSource {
        let final_revision = revision.clone();
        CurrentSource::new(
            move |epoch, _| {
                captures.fetch_add(1, Ordering::SeqCst);
                let current = current(epoch, revision.load(Ordering::SeqCst));
                Box::pin(async { Ok(current) })
            },
            move |epoch| {
                finishes.fetch_add(1, Ordering::SeqCst);
                let current = current(epoch, final_revision.load(Ordering::SeqCst));
                Box::pin(async { Ok(current) })
            },
        )
    }

    async fn observed(
        writer: &CurrentWriter,
        predicate: impl Fn(&CurrentSaveState) -> bool,
    ) -> CurrentSaveState {
        let mut changes = writer.shared.changed.subscribe();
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
        let mut store = StateStore::new(directory.path().into(), "current-test");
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
        tokio::time::advance(SAVE_INTERVAL).await;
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
        let mut store = StateStore::new(directory.path().into(), "current-test");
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
        let previous_observer = writer.shared.read(|state| state.observer.clone()).unwrap();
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

    #[tokio::test]
    async fn stopping_a_current_observer_releases_its_watch_receiver_before_ack() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let writer = CurrentWriter::new(
            CurrentFile::new(directory.path().into(), "current-test".into()),
            || {},
        );
        let (revisions, receiver) = watch::channel(0);
        let epoch = RuntimeEpoch::new();
        let current_source = source(Arc::new(AtomicU64::new(1)), Arc::default(), Arc::default());
        writer.activate(None, epoch, current_source.clone()).await?;
        let cancellation = CancellationToken::new();
        let observer = CurrentObserver::start(
            receiver,
            0,
            epoch,
            writer.shared.clone(),
            cancellation.clone(),
        );
        let mut active = Active {
            epoch,
            source: current_source,
            observer: Some(observer),
            verified_resources: VerifiedResources::new(),
        };
        assert_eq!(revisions.receiver_count(), 1);
        active.stop_observer(&writer.shared).await?;
        assert!(cancellation.is_cancelled());
        assert_eq!(revisions.receiver_count(), 0);
        assert!(active.observer.is_none());
        writer
            .close(epoch, crate::thread_assembler::ClosePurpose::Preserve)
            .await?;
        Ok(())
    }

    #[tokio::test(start_paused = true)]
    async fn two_second_tick_coalesces_changes_and_skips_in_flight_ticks() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let epoch = RuntimeEpoch::new();
        let revision = Arc::new(AtomicU64::new(1));
        let captures = Arc::new(AtomicUsize::new(0));
        let writes = Arc::new(AtomicUsize::new(0));
        let (started, waiting) = oneshot::channel();
        let gate = Mutex::new(Some((started, std::sync::mpsc::channel::<()>())));
        let release = gate.lock().unwrap().as_ref().unwrap().1.0.clone();
        let writes_for_io = writes.clone();
        let file = CurrentFile::new(directory.path().into(), "current-test".into()).with_write(
            Arc::new(move |_, _| {
                writes_for_io.fetch_add(1, Ordering::SeqCst);
                if let Some((started, (_, released))) = gate.lock().unwrap().take() {
                    let _ = started.send(());
                    released.recv().unwrap();
                }
                Ok(())
            }),
        );
        let writer = CurrentWriter::new(file, || {});
        writer
            .activate(
                None,
                epoch,
                source(
                    revision.clone(),
                    captures.clone(),
                    Arc::new(AtomicUsize::new(0)),
                ),
            )
            .await?;
        tokio::time::advance(Duration::from_millis(1999)).await;
        assert_eq!(captures.load(Ordering::SeqCst), 0);
        tokio::time::advance(Duration::from_millis(1)).await;
        waiting.await?;
        for next in 2..=100 {
            revision.store(next, Ordering::SeqCst);
            writer.shared.mark_dirty(epoch, None);
        }
        tokio::time::advance(Duration::from_secs(5)).await; // t=7, between ticks; I/O still owns the slot.
        assert_eq!(captures.load(Ordering::SeqCst), 1);
        assert_eq!(writes.load(Ordering::SeqCst), 1);
        assert!(writer.snapshot().dirty && writer.snapshot().in_flight);
        release.send(())?;
        observed(&writer, |s| {
            !s.in_flight && s.receipt.as_ref().is_some_and(|r| r.snapshot_revision == 1)
        })
        .await;
        assert_eq!(
            captures.load(Ordering::SeqCst),
            1,
            "missed t=4/6 ticks are not replayed"
        );
        tokio::time::advance(Duration::from_millis(999)).await;
        assert_eq!(captures.load(Ordering::SeqCst), 1);
        tokio::time::advance(Duration::from_millis(1)).await;
        observed(&writer, |s| {
            !s.in_flight
                && s.receipt
                    .as_ref()
                    .is_some_and(|r| r.snapshot_revision == 100)
        })
        .await;
        assert_eq!(captures.load(Ordering::SeqCst), 2);
        writer
            .close(epoch, crate::thread_assembler::ClosePurpose::Preserve)
            .await?;
        assert!(writer.is_joined());
        Ok(())
    }

    #[tokio::test]
    async fn save_acknowledges_only_the_dirty_revision_at_capture_start() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let owner = AgentHost::restore_current(
            ThreadCurrent::new("current-test".into(), RuntimeEpoch::new()),
            None,
        )?;
        let epoch = owner.runtime_epoch();
        let started = Arc::new(Notify::new());
        let release = Arc::new(Notify::new());
        let calls = Arc::new(AtomicUsize::new(0));
        let mut source = CurrentSource::new(
            {
                let started = started.clone();
                let release = release.clone();
                move |epoch, _| {
                    let started = started.clone();
                    let release = release.clone();
                    let calls = calls.clone();
                    Box::pin(async move {
                        if calls.fetch_add(1, Ordering::SeqCst) == 0 {
                            started.notify_one();
                            release.notified().await;
                        }
                        // The captured owner may already report a later sequence than its stream.
                        Ok(current(epoch, 100))
                    })
                }
            },
            |epoch| Box::pin(async move { Ok(current(epoch, 100)) }),
        );
        source.observations = Some(owner.clone());
        let writer = CurrentWriter::new(
            CurrentFile::new(directory.path().into(), "current-test".into()),
            || {},
        );
        writer.activate(None, epoch, source).await?;
        let before = writer.snapshot().observed_revision.unwrap();
        let flushing = tokio::spawn({
            let writer = writer.clone();
            async move { writer.flush(epoch).await }
        });
        started.notified().await;
        owner
            .patch_runtime_facts(vec![RuntimeFact {
                source_id: "during-capture".into(),
                content: vec![ContextContent::Text {
                    text: "new state".into(),
                }],
            }])
            .await?;
        let newer = observed(&writer, |state| {
            state.dirty
                && state
                    .observed_revision
                    .is_some_and(|revision| revision > before)
        })
        .await;
        release.notify_one();
        assert_eq!(flushing.await??.snapshot_revision, before);
        assert!(writer.snapshot().dirty);
        assert_eq!(
            writer.flush(epoch).await?.snapshot_revision,
            newer.observed_revision.unwrap()
        );
        assert!(!writer.snapshot().dirty);
        writer
            .close(epoch, crate::thread_assembler::ClosePurpose::Preserve)
            .await?;
        owner.close().await?;
        Ok(())
    }

    #[tokio::test(start_paused = true)]
    async fn automatic_failure_waits_five_seconds_from_failure_not_next_tick() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let calls = Arc::new(AtomicUsize::new(0));
        let calls_io = calls.clone();
        let writer = CurrentWriter::new(
            CurrentFile::new(directory.path().into(), "current-test".into()).with_write(Arc::new(
                move |_, _| {
                    if calls_io.fetch_add(1, Ordering::SeqCst) == 0 {
                        Err(io::Error::other("disk unavailable"))
                    } else {
                        Ok(())
                    }
                },
            )),
            || {},
        );
        let epoch = RuntimeEpoch::new();
        writer
            .activate(
                None,
                epoch,
                source(
                    Arc::new(AtomicU64::new(1)),
                    Arc::new(AtomicUsize::new(0)),
                    Arc::new(AtomicUsize::new(0)),
                ),
            )
            .await?;
        tokio::time::advance(SAVE_INTERVAL).await;
        let failed = observed(&writer, |s| s.error.is_some()).await;
        assert!(
            failed.dirty && failed.receipt.is_none() && failed.last_successful_save_at.is_none()
        );
        let successor = RuntimeEpoch::new();
        writer
            .activate(
                Some(epoch),
                successor,
                source(
                    Arc::new(AtomicU64::new(2)),
                    Arc::new(AtomicUsize::new(0)),
                    Arc::new(AtomicUsize::new(0)),
                ),
            )
            .await?;
        assert!(
            writer.snapshot().error.is_some(),
            "epoch admission cannot acknowledge an old failure"
        );
        writer.shared.mark_dirty(epoch, None);
        tokio::time::advance(Duration::from_millis(4999)).await;
        tokio::task::yield_now().await;
        assert_eq!(
            calls.load(Ordering::SeqCst),
            1,
            "2s ticks cannot shorten backoff"
        );
        tokio::time::advance(Duration::from_millis(1)).await;
        let saved = observed(&writer, |s| s.receipt.is_some()).await;
        assert_eq!(calls.load(Ordering::SeqCst), 2);
        assert!(saved.error.is_none() && saved.last_successful_save_at.is_some());
        assert!(
            saved
                .persistence_snapshot(utc_millis())
                .snapshot_age_millis
                .is_some()
        );
        assert_eq!(saved.receipt.unwrap().runtime_epoch, successor);
        writer
            .close(successor, crate::thread_assembler::ClosePurpose::Preserve)
            .await?;
        Ok(())
    }

    #[tokio::test(start_paused = true)]
    async fn explicit_flush_bypasses_backoff_once_and_close_does_not_retry() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let calls = Arc::new(AtomicUsize::new(0));
        let io_calls = calls.clone();
        let writer = CurrentWriter::new(
            CurrentFile::new(directory.path().into(), "current-test".into()).with_write(Arc::new(
                move |_, _| {
                    io_calls.fetch_add(1, Ordering::SeqCst);
                    Err(io::Error::other("write refused"))
                },
            )),
            || {},
        );
        let epoch = RuntimeEpoch::new();
        writer
            .activate(
                None,
                epoch,
                source(
                    Arc::new(AtomicU64::new(1)),
                    Arc::new(AtomicUsize::new(0)),
                    Arc::new(AtomicUsize::new(0)),
                ),
            )
            .await?;
        let before = Instant::now();
        assert!(writer.flush(epoch).await.is_err());
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        assert_eq!(Instant::now(), before);
        assert!(writer.flush(epoch).await.is_err());
        assert_eq!(
            calls.load(Ordering::SeqCst),
            2,
            "explicit flush ignores the retry deadline but attempts once"
        );
        assert!(
            writer
                .close(epoch, crate::thread_assembler::ClosePurpose::Preserve)
                .await
                .is_err()
        );
        assert_eq!(
            calls.load(Ordering::SeqCst),
            3,
            "close makes one final write, without retrying"
        );
        assert!(writer.is_joined());
        assert_eq!(writer.snapshot().lifecycle, CurrentLifecycle::Closed);
        assert!(writer.snapshot().receipt.is_none());
        Ok(())
    }

    #[tokio::test(start_paused = true)]
    async fn epoch_handoff_waits_old_io_and_rejects_old_offers_and_flushes() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let (started, waiting) = oneshot::channel();
        let (release, released) = std::sync::mpsc::channel();
        let gate = Mutex::new(Some((started, released)));
        let epochs = Arc::new(Mutex::new(Vec::new()));
        let written = epochs.clone();
        let writer = CurrentWriter::new(
            CurrentFile::new(directory.path().into(), "current-test".into()).with_write(Arc::new(
                move |_, bytes| {
                    let current: ThreadCurrent = serde_json::from_slice(bytes)?;
                    if let Some((started, released)) = gate.lock().unwrap().take() {
                        let _ = started.send(());
                        released.recv().unwrap();
                    }
                    written.lock().unwrap().push(current.saved_runtime_epoch);
                    Ok(())
                },
            )),
            || {},
        );
        let old = RuntimeEpoch::new();
        let new = RuntimeEpoch::new();
        let revision = Arc::new(AtomicU64::new(1));
        let producer = source(
            revision.clone(),
            Arc::new(AtomicUsize::new(0)),
            Arc::new(AtomicUsize::new(0)),
        );
        writer.activate(None, old, producer.clone()).await?;
        let flushing = tokio::spawn({
            let writer = writer.clone();
            async move { writer.flush(old).await }
        });
        waiting.await?;
        revision.store(2, Ordering::SeqCst);
        writer.shared.mark_dirty(old, None);
        // Admit a second explicit flush behind the blocked write. It must capture again rather
        // than treating the first in-flight receipt as coverage of the newer current.
        let (flush_reply, flushed_again) = oneshot::channel();
        writer
            .commands
            .send(Command::Flush {
                epoch: old,
                minimum_revision: None,
                reply: flush_reply,
            })
            .await
            .unwrap();
        let switching = tokio::spawn({
            let writer = writer.clone();
            let producer = producer.clone();
            async move { writer.activate(Some(old), new, producer).await }
        });
        tokio::task::yield_now().await;
        assert_eq!(writer.snapshot().runtime_epoch, Some(old));
        assert!(!switching.is_finished());
        release.send(())?;
        assert_eq!(flushing.await??.snapshot_revision, 1);
        assert_eq!(flushed_again.await??.snapshot_revision, 2);
        switching.await??;
        writer.flush(new).await?;
        writer.shared.mark_dirty(old, None);
        assert!(!writer.snapshot().dirty);
        assert!(writer.flush(old).await.is_err());
        assert!(writer.activate(Some(old), old, producer).await.is_err());
        assert_eq!(epochs.lock().unwrap().as_slice(), &[old, old, new]);
        writer
            .close(new, crate::thread_assembler::ClosePurpose::Preserve)
            .await?;
        Ok(())
    }

    #[tokio::test(start_paused = true)]
    async fn close_cancels_capture_and_saves_final_handoff_without_recapture() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let (started, waiting) = oneshot::channel();
        let started = Mutex::new(Some(started));
        let finishes = Arc::new(AtomicUsize::new(0));
        let final_count = finishes.clone();
        let source = CurrentSource::new(
            move |_, cancellation| {
                let _ = started.lock().unwrap().take().unwrap().send(cancellation);
                Box::pin(std::future::pending())
            },
            move |epoch| {
                final_count.fetch_add(1, Ordering::SeqCst);
                Box::pin(async move { Ok(current(epoch, 99)) })
            },
        );
        let saved = Arc::new(Mutex::new(Vec::new()));
        let output = saved.clone();
        let writer = CurrentWriter::new(
            CurrentFile::new(directory.path().into(), "current-test".into()).with_write(Arc::new(
                move |_, bytes| {
                    output
                        .lock()
                        .unwrap()
                        .push(serde_json::from_slice::<ThreadCurrent>(bytes)?.snapshot_revision);
                    Ok(())
                },
            )),
            || {},
        );
        let epoch = RuntimeEpoch::new();
        writer.activate(None, epoch, source).await?;
        tokio::time::advance(SAVE_INTERVAL).await;
        let capture_cancellation = waiting.await?;
        let before = Instant::now();
        writer
            .close(epoch, crate::thread_assembler::ClosePurpose::Preserve)
            .await?;
        assert_eq!(
            Instant::now(),
            before,
            "close does not wait the capture timeout or next frame"
        );
        assert!(capture_cancellation.is_cancelled());
        assert_eq!(finishes.load(Ordering::SeqCst), 1);
        assert_eq!(saved.lock().unwrap().as_slice(), &[99]);
        assert_eq!(writer.snapshot().receipt.unwrap().snapshot_revision, 99);
        writer.shared.mark_dirty(epoch, None);
        assert!(!writer.snapshot().dirty);
        assert!(writer.flush(epoch).await.is_err());
        writer
            .close(epoch, crate::thread_assembler::ClosePurpose::Preserve)
            .await?;
        assert_eq!(finishes.load(Ordering::SeqCst), 1);
        Ok(())
    }

    #[tokio::test(start_paused = true)]
    async fn capture_timeout_keeps_dirty_without_entering_file_stage() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let (started, waiting) = oneshot::channel();
        let started = Mutex::new(Some(started));
        let source = CurrentSource::new(
            move |_, token| {
                if let Some(started) = started.lock().unwrap().take() {
                    let _ = started.send(token);
                }
                Box::pin(std::future::pending())
            },
            move |epoch| Box::pin(async move { Ok(current(epoch, 2)) }),
        );
        let writes = Arc::new(AtomicUsize::new(0));
        let io_writes = writes.clone();
        let writer = CurrentWriter::new(
            CurrentFile::new(directory.path().into(), "current-test".into()).with_write(Arc::new(
                move |_, _| {
                    io_writes.fetch_add(1, Ordering::SeqCst);
                    Ok(())
                },
            )),
            || {},
        );
        let epoch = RuntimeEpoch::new();
        writer.activate(None, epoch, source).await?;
        tokio::time::advance(SAVE_INTERVAL).await;
        let token = waiting.await?;
        tokio::time::advance(CAPTURE_TIMEOUT).await;
        observed(&writer, |s| s.error.is_some() && !s.in_flight).await;
        assert!(token.is_cancelled());
        assert!(writer.snapshot().dirty);
        assert_eq!(writes.load(Ordering::SeqCst), 0);
        writer
            .close(epoch, crate::thread_assembler::ClosePurpose::Preserve)
            .await?;
        assert_eq!(writes.load(Ordering::SeqCst), 1);
        Ok(())
    }

    #[tokio::test(start_paused = true)]
    async fn cancelled_close_waiter_retains_join_and_final_handoff_failure_is_explicit()
    -> Result<()> {
        let directory = tempfile::tempdir()?;
        let (entered, waiting) = oneshot::channel();
        let (release, released) = oneshot::channel();
        let finish = Mutex::new(Some((entered, released)));
        let source = CurrentSource::new(
            |epoch, _| Box::pin(async move { Ok(current(epoch, 1)) }),
            move |_| {
                let (entered, released) = finish.lock().unwrap().take().unwrap();
                let _ = entered.send(());
                Box::pin(async move {
                    released.await?;
                    Err(anyhow!("producer did not hand off final stream"))
                })
            },
        );
        let writes = Arc::new(AtomicUsize::new(0));
        let io_writes = writes.clone();
        let writer = CurrentWriter::new(
            CurrentFile::new(directory.path().into(), "current-test".into()).with_write(Arc::new(
                move |_, _| {
                    io_writes.fetch_add(1, Ordering::SeqCst);
                    Ok(())
                },
            )),
            || {},
        );
        let epoch = RuntimeEpoch::new();
        writer.activate(None, epoch, source).await?;
        let close = tokio::spawn({
            let writer = writer.clone();
            async move {
                writer
                    .close(epoch, crate::thread_assembler::ClosePurpose::Preserve)
                    .await
            }
        });
        waiting.await?;
        close.abort();
        assert!(close.await.unwrap_err().is_cancelled());
        release.send(()).unwrap();
        observed(&writer, |s| s.lifecycle == CurrentLifecycle::Closed).await;
        assert!(!writer.is_joined());
        let error = writer
            .close(epoch, crate::thread_assembler::ClosePurpose::Preserve)
            .await
            .unwrap_err();
        assert!(format!("{error:#}").contains("producer did not hand off"));
        assert!(writer.is_joined());
        assert_eq!(
            writes.load(Ordering::SeqCst),
            0,
            "missing final data must not publish incomplete current"
        );
        Ok(())
    }

    #[tokio::test(start_paused = true)]
    async fn failed_replacement_keeps_the_last_complete_current_and_can_retry() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let mode = Arc::new(AtomicUsize::new(0));
        let io_mode = mode.clone();
        let writer = CurrentWriter::new(
            CurrentFile::new(directory.path().into(), "current-test".into()).with_write(Arc::new(
                move |path, bytes| {
                    let mode = io_mode.load(Ordering::SeqCst);
                    if mode == 1 {
                        return Err(io::Error::other("injected failure before write"));
                    }
                    if mode == 2 {
                        let temporary = tempfile::NamedTempFile::new_in(path.parent().unwrap())?;
                        std::fs::write(temporary.path(), &bytes[..bytes.len() / 2])?;
                        return Err(io::Error::other("injected failure during temporary write"));
                    }
                    pl_tool::workspace::write_file_atomically(path, bytes)
                },
            )),
            || {},
        );
        let epoch = RuntimeEpoch::new();
        let revision = Arc::new(AtomicU64::new(1));
        writer
            .activate(
                None,
                epoch,
                source(
                    revision.clone(),
                    Arc::new(AtomicUsize::new(0)),
                    Arc::new(AtomicUsize::new(0)),
                ),
            )
            .await?;
        writer.flush(epoch).await?;
        let success = writer.snapshot();
        let path = directory.path().join("current.json");
        for (failure_mode, next) in [(1, 2), (2, 3)] {
            mode.store(failure_mode, Ordering::SeqCst);
            revision.store(next, Ordering::SeqCst);
            let error = writer.flush(epoch).await.unwrap_err();
            assert!(format!("{error:#}").contains("injected"));
            let bytes = std::fs::read(&path)?;
            assert_eq!(
                serde_json::from_slice::<ThreadCurrent>(&bytes)?.snapshot_revision,
                1
            );
            let state = writer.snapshot();
            assert_eq!(state.receipt, success.receipt);
            assert_eq!(
                state.last_successful_save_at,
                success.last_successful_save_at
            );
            assert_eq!(
                state.last_successful_capture_at,
                success.last_successful_capture_at
            );
            assert!(state.dirty && state.error.is_some());
        }
        mode.store(0, Ordering::SeqCst);
        revision.store(4, Ordering::SeqCst);
        assert_eq!(writer.flush(epoch).await?.snapshot_revision, 4);
        assert_eq!(
            serde_json::from_slice::<ThreadCurrent>(&std::fs::read(&path)?)?.snapshot_revision,
            4
        );
        writer
            .close(epoch, crate::thread_assembler::ClosePurpose::Preserve)
            .await?;
        Ok(())
    }

    #[tokio::test]
    async fn failed_final_write_retries_retained_data_without_recapturing_the_producer()
    -> Result<()> {
        let directory = tempfile::tempdir()?;
        let path = directory.path().join(CURRENT_FILE_NAME);
        std::fs::create_dir(&path)?;
        let finishes = Arc::new(AtomicUsize::new(0));
        let source =
            CurrentSource::new(|epoch, _| Box::pin(async move { Ok(current(epoch, 1)) }), {
                let finishes = finishes.clone();
                move |epoch| {
                    assert_eq!(finishes.fetch_add(1, Ordering::AcqRel), 0);
                    Box::pin(async move { Ok(current(epoch, 2)) })
                }
            });
        let writer = CurrentWriter::new(
            CurrentFile::new(directory.path().into(), "current-test".into()),
            || {},
        );
        let epoch = RuntimeEpoch::new();
        writer.activate(None, epoch, source).await?;
        assert!(
            writer
                .close(epoch, crate::thread_assembler::ClosePurpose::Preserve)
                .await
                .is_err()
        );
        assert!(writer.is_joined());
        let failed = writer.snapshot();
        assert!(failed.error.is_some());
        assert!(failed.receipt.is_none());
        std::fs::remove_dir(&path)?;
        writer
            .close(epoch, crate::thread_assembler::ClosePurpose::Preserve)
            .await?;
        assert!(writer.is_joined());
        assert_eq!(finishes.load(Ordering::Acquire), 1);
        let saved = ThreadCurrent::from_json(&std::fs::read(path)?, "current-test")?;
        assert_eq!(saved.saved_runtime_epoch, epoch);
        assert_eq!(saved.snapshot_revision, 2);
        let closed = writer.snapshot();
        assert_eq!(
            closed
                .receipt
                .as_ref()
                .map(|receipt| receipt.snapshot_revision),
            Some(2)
        );
        assert!(closed.error.is_none());
        assert!(!closed.dirty && !closed.in_flight);
        Ok(())
    }

    #[tokio::test(start_paused = true)]
    async fn deletion_joins_the_original_source_without_retrying_or_acknowledging_a_save()
    -> Result<()> {
        let directory = tempfile::tempdir()?;
        let epoch = RuntimeEpoch::new();
        let fail_capture = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let finishes = Arc::new(AtomicUsize::new(0));
        let source = CurrentSource::new(
            {
                let fail_capture = fail_capture.clone();
                move |epoch, _| {
                    let fail_capture = fail_capture.clone();
                    Box::pin(async move {
                        ensure!(
                            !fail_capture.load(Ordering::Acquire),
                            "original Current save failure"
                        );
                        Ok(current(epoch, 1))
                    })
                }
            },
            {
                let finishes = finishes.clone();
                move |epoch| {
                    finishes.fetch_add(1, Ordering::AcqRel);
                    Box::pin(async move { Ok(current(epoch, 2)) })
                }
            },
        );
        let writer = CurrentWriter::new(
            CurrentFile::new(directory.path().into(), "current-test".into()),
            || {},
        );
        writer.activate(None, epoch, source).await?;
        writer.flush(epoch).await?;
        let before = std::fs::read(directory.path().join(CURRENT_FILE_NAME))?;
        fail_capture.store(true, Ordering::Release);
        assert!(writer.flush(epoch).await.is_err());
        let failed = writer.snapshot();
        let original_error = failed.error.as_ref().unwrap().to_string();
        writer
            .close(epoch, crate::thread_assembler::ClosePurpose::Delete)
            .await?;
        assert!(writer.is_joined());
        assert_eq!(finishes.load(Ordering::Acquire), 1);
        assert_eq!(
            std::fs::read(directory.path().join(CURRENT_FILE_NAME))?,
            before
        );
        let closed = writer.snapshot();
        assert_eq!(closed.receipt, failed.receipt);
        assert_eq!(
            closed.last_successful_save_at,
            failed.last_successful_save_at
        );
        assert_eq!(closed.error.as_ref().unwrap().to_string(), original_error);
        assert!(!closed.in_flight);
        assert!(!closed.observer_registered);
        Ok(())
    }
}

#[cfg(all(test, target_os = "linux"))]
mod responses_current_tests;
