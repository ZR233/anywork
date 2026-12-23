use super::*;
use crate::current_file::{CURRENT_FILE_NAME, JOURNAL_NAME, LegacyCurrentCodec, read_head};
use any_agent::{context::ContextContent, thread::RuntimeFact};
use std::{
    io,
    sync::atomic::{AtomicU64, AtomicUsize, Ordering},
};

fn test_file(directory: &std::path::Path) -> CurrentFile {
    CurrentFile::new(
        directory.to_path_buf(),
        "current-test".into(),
        LegacyCurrentCodec {
            schema_version: |_| anyhow::bail!("unexpected legacy Current in writer fixture"),
            recognizes: |_| false,
            decode: |_, _, _| anyhow::bail!("unexpected legacy Current in writer fixture"),
        },
    )
}

fn current(epoch: RuntimeEpoch, revision: u64) -> ThreadCurrent {
    let mut current = ThreadCurrent::new("current-test".into(), epoch);
    current.snapshot_revision = revision;
    current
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

#[tokio::test]
async fn intent_flush_rejects_an_older_capture_and_persists_the_required_revision() -> Result<()> {
    let directory = tempfile::tempdir()?;
    let file = test_file(directory.path());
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
    writer.close(epoch, ClosePurpose::Preserve).await?;
    Ok(())
}

#[tokio::test]
async fn stopping_a_current_observer_releases_its_watch_receiver_before_ack() -> Result<()> {
    let directory = tempfile::tempdir()?;
    let writer = CurrentWriter::new(test_file(directory.path()), || {});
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
    writer.close(epoch, ClosePurpose::Preserve).await?;
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn dirty_notification_coalesces_changes_and_rearms_after_io() -> Result<()> {
    let directory = tempfile::tempdir()?;
    let epoch = RuntimeEpoch::new();
    let revision = Arc::new(AtomicU64::new(1));
    let captures = Arc::new(AtomicUsize::new(0));
    let writes = Arc::new(AtomicUsize::new(0));
    let (started, waiting) = oneshot::channel();
    let gate = Mutex::new(Some((started, std::sync::mpsc::channel::<()>())));
    let release = gate.lock().unwrap().as_ref().unwrap().1.0.clone();
    let writes_for_io = writes.clone();
    let file = test_file(directory.path()).with_write_for_test(Arc::new(move |_, _| {
        writes_for_io.fetch_add(1, Ordering::SeqCst);
        if let Some((started, (_, released))) = gate.lock().unwrap().take() {
            let _ = started.send(());
            released.recv().unwrap();
        }
        Ok(())
    }));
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
    let start = Instant::now();
    writer.shared.mark_dirty(epoch, None);
    waiting.await?;
    assert_eq!(Instant::now(), start, "business events need no timer");
    for next in 2..=100 {
        revision.store(next, Ordering::SeqCst);
        writer.shared.mark_dirty(epoch, None);
    }
    tokio::time::advance(Duration::from_secs(5)).await; // I/O still owns the slot.
    assert_eq!(captures.load(Ordering::SeqCst), 1);
    assert_eq!(writes.load(Ordering::SeqCst), 1);
    assert!(writer.snapshot().dirty && writer.snapshot().in_flight);
    release.send(())?;
    observed(&writer, |s| {
        !s.in_flight
            && s.receipt
                .as_ref()
                .is_some_and(|r| r.snapshot_revision == 100)
    })
    .await;
    assert_eq!(captures.load(Ordering::SeqCst), 2);
    writer.close(epoch, ClosePurpose::Preserve).await?;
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
    let (sent, mut revisions) = mpsc::unbounded_channel();
    let file =
        test_file(directory.path()).with_commit_hook_for_test(Arc::new(move |committed, head| {
            if committed {
                sent.send(
                    serde_json::from_slice::<crate::current_file::Head>(head)?
                        .checkpoint
                        .snapshot_revision,
                )
                .unwrap();
            }
            Ok(())
        }));
    let writer = CurrentWriter::new(file, || {});
    writer.activate(None, epoch, source).await?;
    let before = writer.snapshot().observed_revision.unwrap();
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
    assert_eq!(revisions.recv().await, Some(before));
    assert_eq!(revisions.recv().await, newer.observed_revision);
    observed(&writer, |state| {
        state
            .receipt
            .as_ref()
            .is_some_and(|receipt| receipt.snapshot_revision == newer.observed_revision.unwrap())
    })
    .await;
    assert!(!writer.snapshot().dirty);
    writer.close(epoch, ClosePurpose::Preserve).await?;
    owner.close().await?;
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn automatic_failure_waits_five_seconds_from_failure_not_next_tick() -> Result<()> {
    let directory = tempfile::tempdir()?;
    let calls = Arc::new(AtomicUsize::new(0));
    let calls_io = calls.clone();
    let writer = CurrentWriter::new(
        test_file(directory.path()).with_write_for_test(Arc::new(move |_, _| {
            if calls_io.fetch_add(1, Ordering::SeqCst) == 0 {
                Err(io::Error::other("disk unavailable"))
            } else {
                Ok(())
            }
        })),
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
    writer.shared.mark_dirty(epoch, None);
    let failed = observed(&writer, |s| s.error.is_some()).await;
    assert!(failed.dirty && failed.receipt.is_none() && failed.last_successful_save_at.is_none());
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
    writer.close(successor, ClosePurpose::Preserve).await?;
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn explicit_flush_bypasses_backoff_once_and_close_does_not_retry() -> Result<()> {
    let directory = tempfile::tempdir()?;
    let calls = Arc::new(AtomicUsize::new(0));
    let io_calls = calls.clone();
    let writer = CurrentWriter::new(
        test_file(directory.path()).with_write_for_test(Arc::new(move |_, _| {
            io_calls.fetch_add(1, Ordering::SeqCst);
            Err(io::Error::other("write refused"))
        })),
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
    assert!(writer.close(epoch, ClosePurpose::Preserve).await.is_err());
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
        test_file(directory.path()).with_write_for_test(Arc::new(move |_, bytes| {
            let current = serde_json::from_slice::<crate::current_file::Head>(bytes)?.checkpoint;
            if let Some((started, released)) = gate.lock().unwrap().take() {
                let _ = started.send(());
                released.recv().unwrap();
            }
            written.lock().unwrap().push(current.saved_runtime_epoch);
            Ok(())
        })),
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
            reuse_receipt: false,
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
    writer.close(new, ClosePurpose::Preserve).await?;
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
        test_file(directory.path()).with_write_for_test(Arc::new(move |_, bytes| {
            output.lock().unwrap().push(
                serde_json::from_slice::<crate::current_file::Head>(bytes)?
                    .checkpoint
                    .snapshot_revision,
            );
            Ok(())
        })),
        || {},
    );
    let epoch = RuntimeEpoch::new();
    writer.activate(None, epoch, source).await?;
    writer.shared.mark_dirty(epoch, None);
    let capture_cancellation = waiting.await?;
    // Shutdown flushes the admitted prefix concurrently with closing the owner.
    // The queued command is withdrawn at close, but the final commit covers it.
    let target = writer.freeze_write_target(epoch, Some(98))?;
    let mut prefix = std::pin::pin!(writer.flush_write_target(&target));
    assert!(futures::poll!(&mut prefix).is_pending());
    let before = Instant::now();
    let (closed, receipt) = tokio::join!(writer.close(epoch, ClosePurpose::Preserve), prefix);
    closed?;
    assert_eq!(receipt?.snapshot_revision, 99);
    assert!(
        writer
            .flush_write_target(&writer.freeze_write_target(epoch, Some(100))?)
            .await
            .is_err()
    );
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
    writer.close(epoch, ClosePurpose::Preserve).await?;
    assert_eq!(finishes.load(Ordering::SeqCst), 1);
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn slow_capture_remains_cancellable_without_a_spurious_fault() -> Result<()> {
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
        test_file(directory.path()).with_write_for_test(Arc::new(move |_, _| {
            io_writes.fetch_add(1, Ordering::SeqCst);
            Ok(())
        })),
        || {},
    );
    let epoch = RuntimeEpoch::new();
    writer.activate(None, epoch, source).await?;
    writer.shared.mark_dirty(epoch, None);
    let token = waiting.await?;
    tokio::time::advance(Duration::from_secs(5)).await;
    assert!(writer.snapshot().in_flight && writer.snapshot().error.is_none());
    assert!(!token.is_cancelled());
    assert!(writer.snapshot().receipt.is_none());
    assert_eq!(writes.load(Ordering::SeqCst), 0);
    writer.close(epoch, ClosePurpose::Preserve).await?;
    assert_eq!(writes.load(Ordering::SeqCst), 1);
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn cancelled_close_waiter_retains_join_and_final_handoff_failure_is_explicit() -> Result<()> {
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
        test_file(directory.path()).with_write_for_test(Arc::new(move |_, _| {
            io_writes.fetch_add(1, Ordering::SeqCst);
            Ok(())
        })),
        || {},
    );
    let epoch = RuntimeEpoch::new();
    writer.activate(None, epoch, source).await?;
    let close = tokio::spawn({
        let writer = writer.clone();
        async move { writer.close(epoch, ClosePurpose::Preserve).await }
    });
    waiting.await?;
    close.abort();
    assert!(close.await.unwrap_err().is_cancelled());
    release.send(()).unwrap();
    observed(&writer, |s| s.lifecycle == CurrentLifecycle::Closed).await;
    assert!(!writer.is_joined());
    let error = writer
        .close(epoch, ClosePurpose::Preserve)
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

#[tokio::test]
async fn failed_replacement_keeps_the_last_complete_current_and_can_retry() -> Result<()> {
    let directory = tempfile::tempdir()?;
    let mode = Arc::new(AtomicUsize::new(0));
    let io_mode = mode.clone();
    let writer = CurrentWriter::new(
        test_file(directory.path()).with_commit_hook_for_test(Arc::new(move |committed, _| {
            if committed {
                return Ok(());
            }
            let mode = io_mode.load(Ordering::SeqCst);
            if mode == 1 {
                return Err(io::Error::other("injected failure before write"));
            }
            if mode == 2 {
                return Err(io::Error::other("injected failure before commit"));
            }
            Ok(())
        })),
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
    for (failure_mode, next) in [(1, 2), (2, 3)] {
        mode.store(failure_mode, Ordering::SeqCst);
        revision.store(next, Ordering::SeqCst);
        let error = writer.flush(epoch).await.unwrap_err();
        assert!(format!("{error:#}").contains("injected"));
        let bytes = read_head(directory.path()).await?.unwrap();
        assert_eq!(
            serde_json::from_slice::<crate::current_file::Head>(&bytes)?
                .checkpoint
                .snapshot_revision,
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
        serde_json::from_slice::<crate::current_file::Head>(
            &read_head(directory.path()).await?.unwrap()
        )?
        .checkpoint
        .snapshot_revision,
        4
    );
    writer.close(epoch, ClosePurpose::Preserve).await?;
    Ok(())
}

#[tokio::test]
async fn failed_final_write_retries_retained_data_without_recapturing_the_producer() -> Result<()> {
    let directory = tempfile::tempdir()?;
    let path = directory.path().join(JOURNAL_NAME);
    std::fs::create_dir(&path)?;
    let finishes = Arc::new(AtomicUsize::new(0));
    let source = CurrentSource::new(|epoch, _| Box::pin(async move { Ok(current(epoch, 1)) }), {
        let finishes = finishes.clone();
        move |epoch| {
            assert_eq!(finishes.fetch_add(1, Ordering::AcqRel), 0);
            Box::pin(async move { Ok(current(epoch, 2)) })
        }
    });
    let writer = CurrentWriter::new(test_file(directory.path()), || {});
    let epoch = RuntimeEpoch::new();
    writer.activate(None, epoch, source).await?;
    assert!(writer.close(epoch, ClosePurpose::Preserve).await.is_err());
    assert!(writer.is_joined());
    let failed = writer.snapshot();
    assert!(failed.error.is_some());
    assert!(failed.receipt.is_none());
    std::fs::remove_dir(&path)?;
    writer.close(epoch, ClosePurpose::Preserve).await?;
    assert!(writer.is_joined());
    assert_eq!(finishes.load(Ordering::Acquire), 1);
    let saved = test_file(directory.path()).load().await?.unwrap();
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

#[tokio::test]
async fn deletion_joins_the_original_source_without_retrying_or_acknowledging_a_save() -> Result<()>
{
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
    let writer = CurrentWriter::new(test_file(directory.path()), || {});
    writer.activate(None, epoch, source).await?;
    writer.flush(epoch).await?;
    let before = std::fs::read(directory.path().join(JOURNAL_NAME))?;
    fail_capture.store(true, Ordering::Release);
    assert!(writer.flush(epoch).await.is_err());
    let failed = writer.snapshot();
    let original_error = failed.error.as_ref().unwrap().to_string();
    writer.close(epoch, ClosePurpose::Delete).await?;
    assert!(writer.is_joined());
    assert_eq!(finishes.load(Ordering::Acquire), 1);
    assert_eq!(std::fs::read(directory.path().join(JOURNAL_NAME))?, before);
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

#[tokio::test]
async fn current_write_target_is_owner_and_epoch_bound_and_reuses_the_saved_revision() -> Result<()>
{
    let directory = tempfile::tempdir()?;
    let other_directory = tempfile::tempdir()?;
    let writer = CurrentWriter::new(test_file(directory.path()), || {});
    let other = CurrentWriter::new(test_file(other_directory.path()), || {});
    let epoch = RuntimeEpoch::new();
    let revision = Arc::new(AtomicU64::new(2));
    let captures = Arc::new(AtomicUsize::new(0));
    writer
        .activate(
            None,
            epoch,
            source(revision, captures.clone(), Arc::default()),
        )
        .await?;
    let target = writer.freeze_write_target(epoch, Some(2))?;

    let wrong = other.flush_write_target(&target).await.unwrap_err();
    assert!(matches!(
        wrong.downcast_ref::<CurrentWriteTargetError>(),
        Some(CurrentWriteTargetError::WrongOwner)
    ));
    let receipt = writer.flush_write_target(&target).await?;
    assert_eq!(receipt.snapshot_revision, 2);
    assert_eq!(writer.flush_write_target(&target).await?, receipt);
    assert_eq!(captures.load(Ordering::SeqCst), 1);
    assert_eq!(writer.file.load().await?.unwrap().snapshot_revision, 2);

    let next = RuntimeEpoch::new();
    writer
        .activate(
            Some(epoch),
            next,
            source(Arc::new(AtomicU64::new(3)), Arc::default(), Arc::default()),
        )
        .await?;
    let stale = writer.flush_write_target(&target).await.unwrap_err();
    assert!(matches!(
        stale.downcast_ref::<CurrentWriteTargetError>(),
        Some(CurrentWriteTargetError::StaleEpoch)
    ));
    writer.close(next, ClosePurpose::Preserve).await?;
    Ok(())
}

#[tokio::test]
async fn coordinator_flush_admitted_current_preserves_independent_commit_and_failure() -> Result<()>
{
    use crate::coordinator::ThreadPersistenceCoordinator;

    let directory = tempfile::tempdir()?;
    let coordinator = ThreadPersistenceCoordinator::new(
        |path| Ok(path.to_string_lossy().into_owned()),
        LegacyCurrentCodec {
            schema_version: |_| anyhow::bail!("unexpected legacy Current"),
            recognizes: |_| false,
            decode: |_, _, _| anyhow::bail!("unexpected legacy Current"),
        },
    );
    let failing = coordinator
        .current_writer("a-failing", directory.path().join("failing"))
        .await?;
    let healthy = coordinator
        .current_writer("b-healthy", directory.path().join("healthy"))
        .await?;
    let unbound = coordinator
        .current_writer("unbound", directory.path().join("unbound"))
        .await?;
    let failed_epoch = RuntimeEpoch::new();
    let healthy_epoch = RuntimeEpoch::new();
    let healthy_started = Arc::new(Notify::new());
    let healthy_checkpoint = |epoch| {
        let mut checkpoint = ThreadCurrent::new("b-healthy".into(), epoch);
        checkpoint.snapshot_revision = 7;
        checkpoint
    };
    failing
        .activate(
            None,
            failed_epoch,
            CurrentSource::new(
                {
                    let healthy_started = healthy_started.clone();
                    move |_, _| {
                        let healthy_started = healthy_started.clone();
                        Box::pin(async move {
                            healthy_started.notified().await;
                            anyhow::bail!("controlled Current capture failure")
                        })
                    }
                },
                |epoch| Box::pin(async move { Ok(ThreadCurrent::new("a-failing".into(), epoch)) }),
            ),
        )
        .await?;
    healthy
        .activate(
            None,
            healthy_epoch,
            CurrentSource::new(
                move |epoch, _| {
                    healthy_started.notify_one();
                    Box::pin(async move { Ok(healthy_checkpoint(epoch)) })
                },
                move |epoch| Box::pin(async move { Ok(healthy_checkpoint(epoch)) }),
            ),
        )
        .await?;

    let results = coordinator.flush_admitted_current().await;
    assert_eq!(
        results.len(),
        2,
        "unbound registration has no admitted save"
    );
    let failure = results["a-failing"].as_ref().unwrap_err();
    assert!(
        failure
            .chain()
            .any(|cause| cause.to_string() == "controlled Current capture failure")
    );
    let saved = results["b-healthy"]
        .as_ref()
        .expect("the healthy writer must still save");
    assert_eq!(saved.runtime_epoch, healthy_epoch);
    assert_eq!(saved.snapshot_revision, 7);
    assert_eq!(healthy.file.load().await?.unwrap().snapshot_revision, 7);

    failing.close(failed_epoch, ClosePurpose::Preserve).await?;
    healthy.close(healthy_epoch, ClosePurpose::Preserve).await?;
    assert!(
        unbound
            .close(RuntimeEpoch::new(), ClosePurpose::Preserve)
            .await
            .is_err()
    );
    assert!(unbound.joined_without_source());
    Ok(())
}

#[tokio::test]
async fn journal_pins_old_paths_across_compaction_and_failed_publication() -> Result<()> {
    use crate::current_file::restore_checkpoint;
    use any_agent::context::{ContextRecord, ContextSource};
    let directory = tempfile::tempdir()?;
    let root = directory.path();
    let file = test_file(root);
    let path = root.join(CURRENT_FILE_NAME);
    let epoch = RuntimeEpoch::new();
    let snapshot = |ids: &[&str]| {
        let mut state = current(epoch, 1);
        state.state.context.records = ids
            .iter()
            .map(|id| ContextRecord {
                id: id.to_string(),
                turn_id: None,
                source: ContextSource::User,
                content: vec![ContextContent::Text {
                    text: format!("message-{id}").into(),
                }],
                tool_calls: vec![],
                tool_data: Default::default(),
            })
            .collect::<Vec<_>>()
            .into();
        state
    };
    let original = snapshot(&["first"]);
    std::fs::write(&path, serde_json::to_vec(&original)?)?;
    assert_eq!(
        file.load().await?.unwrap().state.context.records,
        original.state.context.records
    );
    let original_bytes = std::fs::read(&path)?;
    file.save(original).await?;
    assert_eq!(
        std::fs::read(&path)?,
        original_bytes,
        "legacy file must not be overwritten"
    );
    let both = snapshot(&["first", "tail"]);
    file.save(both.clone()).await?;
    let old = read_head(root).await?.unwrap();
    assert!(!std::str::from_utf8(&old)?.contains("message-first"));
    let compacted = snapshot(&["summary", "tail"]);
    // The writer can skip an intermediate capture. Pin the actual predecessor
    // including that unsaved record without moving Current to the candidate.
    let before = snapshot(&["first", "tail", "not-yet-saved"]);
    let paths = file
        .retain_compaction(
            before.state.context.clone(),
            compacted.state.context.clone(),
        )
        .await?;
    assert_eq!(read_head(root).await?.unwrap(), old);
    let failed = file.clone().with_commit_hook_for_test(Arc::new(|_, _| {
        Err(io::Error::other("interrupted publication"))
    }));
    assert!(failed.save(compacted.clone()).await.is_err());
    assert_eq!(read_head(root).await?.unwrap(), old);
    assert_eq!(
        file.load().await?.unwrap().state.context.records,
        both.state.context.records
    );
    file.save(compacted.clone()).await?;
    assert_eq!(
        test_file(root).load().await?.unwrap().state.context.records,
        compacted.state.context.records
    );
    assert_eq!(
        restore_checkpoint(root, &old, "current-test")
            .await?
            .state
            .context
            .records,
        both.state.context.records
    );
    let paths = serde_json::to_vec(&vec![paths])?;
    assert!(!std::str::from_utf8(&paths)?.contains("not-yet-saved"));
    let restored = test_file(root)
        .restore_compactions(&serde_json::from_slice::<Vec<_>>(&paths)?)
        .await?;
    assert_eq!(restored, [(before.state.context, compacted.state.context)]);
    let mut invalid: serde_json::Value = serde_json::from_slice(&paths)?;
    invalid[0]["before"]["count"] = serde_json::json!(1);
    assert!(
        test_file(root)
            .restore_compactions(&serde_json::from_value::<Vec<_>>(invalid)?)
            .await
            .is_err()
    );
    std::fs::remove_file(path)?;
    std::fs::rename(root.join("context.sqlite"), root.join("missing.sqlite"))?;
    assert!(
        restore_checkpoint(root, &old, "current-test")
            .await
            .is_err()
    );
    assert!(!root.join("context.sqlite").exists());
    Ok(())
}
