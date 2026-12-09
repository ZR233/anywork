use super::*;

#[derive(Clone, Copy, Debug)]
enum HotMutation {
    Runtime,
    UserMessage,
    Delta,
    Observed,
}

async fn assert_serial_publication(mutation: HotMutation) -> Result<()> {
    let first = row("first", "p1", 1);
    let second = row("second", "p1", 2);
    let (_temp, events) = fixture(
        vec![first.clone(), second],
        vec![project("p1", "Project", "/workspace/project")],
    )
    .await?;
    let baseline_revision = query(&events, &ThreadDirectoryQuery::default(), None, 10)?
        .stamp
        .revision;
    let mut agents = events.subscribe_agent_directory();
    let worker_events = events.clone();
    let runtime = tokio::runtime::Handle::current();
    let (held_index, first_frame) = tokio::task::spawn_blocking(move || -> Result<_> {
        // Hold the window notification after revision advance. A second writer must not publish
        // ahead of the first while the owner still holds its index lock.
        let notification_window = worker_events.subscribe_thread_window();
        let notification = notification_window.borrow();
        let mut window = worker_events.subscribe_thread_window();
        std::thread::scope(|scope| -> Result<_> {
            let first_writer = scope.spawn(|| -> Result<()> {
                let _runtime = runtime.enter();
                match mutation {
                    HotMutation::Runtime => {
                        worker_events.patch_thread_runtime(
                            worker_events.begin_native_observation("first").as_ref(),
                            crate::ThreadStatus::Running,
                            10,
                            &any_agent::thread::ThreadSnapshot::default(),
                            None,
                        )?;
                    }
                    HotMutation::UserMessage => {
                        worker_events.record_user_message("first", 10);
                    }
                    HotMutation::Delta => {
                        let mut first = first;
                        first.title = "New first title".into();
                        worker_events.publish_thread_delta(vec![first], Vec::new(), Vec::new());
                    }
                    HotMutation::Observed => {
                        runtime.block_on(worker_events.commit_observed_thread_mode(
                            &first.thread_id,
                            crate::mode::ThreadModeId::new("mode.custom").unwrap(),
                            10,
                        ))?;
                    }
                }
                Ok(())
            });
            let reached = crate::studio::directory_state::snapshots_tests::reaches_dispatch(|| {
                worker_events.revision(&worker_events.revisions.thread).0 > baseline_revision
            });
            let held_index = reached && worker_events.thread_index.try_lock().is_err();
            let (attempted, attempted_rx) = std::sync::mpsc::sync_channel(0);
            let (start_second, start_second_rx) = std::sync::mpsc::sync_channel(0);
            let runtime = &runtime;
            let worker_events = &worker_events;
            let second_writer = scope.spawn(move || {
                let _runtime = runtime.enter();
                attempted.send(()).unwrap();
                start_second_rx.recv().unwrap();
                worker_events.record_user_message("second", 20);
            });
            attempted_rx.recv().unwrap();
            drop(notification);
            first_writer.join().unwrap().unwrap();
            anyhow::ensure!(
                window.has_changed()?,
                "first directory window wake was lost"
            );
            let _ = window.borrow_and_update();
            let first_frame = query(&worker_events, &ThreadDirectoryQuery::default(), None, 10)?;
            anyhow::ensure!(
                first_frame.stamp.revision == baseline_revision + 1,
                "first query did not observe exactly the first serialized publication"
            );
            start_second.send(()).unwrap();
            second_writer.join().unwrap();
            anyhow::ensure!(
                window.has_changed()?,
                "second directory window wake was lost"
            );
            Ok((held_index, first_frame))
        })
    })
    .await??;
    assert!(held_index, "{mutation:?} released index before dispatch");
    assert_eq!(
        futures::poll!(Box::pin(agents.changed())).is_ready(),
        !matches!(mutation, HotMutation::UserMessage),
    );
    assert_eq!(first_frame.rows.len(), 2);
    let first_row = first_frame
        .rows
        .iter()
        .find(|row| row.thread_id == "first")
        .unwrap();
    match mutation {
        HotMutation::Runtime => assert!(matches!(
            &first_row.backend,
            crate::AgentBackend::Native {
                status: crate::ThreadStatus::Running,
                ..
            }
        )),
        HotMutation::UserMessage => assert_eq!(first_row.last_user_message_at, Some(10)),
        HotMutation::Delta => assert_eq!(first_row.title, "New first title"),
        HotMutation::Observed => assert_eq!(
            first_row.mode.as_ref(),
            Some(&crate::mode::ThreadModeId::new("mode.custom").unwrap())
        ),
    }
    let frame = query(&events, &ThreadDirectoryQuery::default(), None, 10)?;
    assert_eq!(frame.stamp.revision, baseline_revision + 2);
    assert_eq!(
        frame
            .rows
            .iter()
            .find(|row| row.thread_id == "second")
            .unwrap()
            .last_user_message_at,
        Some(20)
    );
    events.writer.shutdown().await?;
    Ok(())
}

#[tokio::test]
async fn runtime_patch_is_one_hot_watermark_and_dispatch_scope() -> Result<()> {
    assert_serial_publication(HotMutation::Runtime).await
}

#[tokio::test]
async fn user_message_is_one_hot_watermark_and_dispatch_scope() -> Result<()> {
    assert_serial_publication(HotMutation::UserMessage).await
}

#[tokio::test]
async fn directory_delta_is_one_hot_watermark_and_dispatch_scope() -> Result<()> {
    assert_serial_publication(HotMutation::Delta).await
}

#[tokio::test]
async fn observed_commit_is_one_hot_watermark_and_dispatch_scope() -> Result<()> {
    assert_serial_publication(HotMutation::Observed).await
}

#[tokio::test]
async fn repeated_or_older_user_message_watermarks_do_not_publish_or_regress() -> Result<()> {
    let (_temp, events) = fixture(vec![row("root", "p1", 1)], vec![]).await?;
    let mut changes = events.subscribe_thread_metadata("root");
    let baseline = events.read_thread_metadata("root", "test")?;
    events.record_user_message("root", 10);
    assert!(matches!(
        futures::poll!(Box::pin(changes.changed())),
        std::task::Poll::Ready(Ok(()))
    ));
    let first = events.read_thread_metadata("root", "test")?;
    assert_eq!(first.row.as_ref().unwrap().last_user_message_at, Some(10));
    assert_eq!(first.stamp.revision, baseline.stamp.revision + 1);
    for accepted_at in [10, 9, 1] {
        events.record_user_message("root", accepted_at);
        assert!(futures::poll!(Box::pin(changes.changed())).is_pending());
        let frame = events.read_thread_metadata("root", "test")?;
        assert_eq!(frame.stamp.revision, first.stamp.revision);
        assert_eq!(frame.row.unwrap().last_user_message_at, Some(10));
    }
    events.writer.shutdown().await?;
    assert_eq!(
        events
            .store
            .catalog()
            .get_session("root")
            .unwrap()
            .last_user_message_at,
        Some(10)
    );
    Ok(())
}
