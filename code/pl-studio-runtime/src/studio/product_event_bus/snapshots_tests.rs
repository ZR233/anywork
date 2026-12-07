use super::*;
use crate::studio::product_event_bus::thread_directory::tests::{fixture, project};
use anyhow::Result;

#[test]
fn project_snapshot_and_dispatch_share_the_owner_lock_and_identical_values_do_not_emit()
-> Result<()> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let (_temp, events) = runtime.block_on(fixture(vec![], vec![]))?;
    let mut receiver = events.subscribe_topic(&crate::StudioProductTopic::ProjectDirectory);
    let publish = |updated_at| -> Result<()> {
        let mut entry =
            crate::WorkspaceRecord::from(&project("project", "Workspace", "/workspace"));
        entry.updated_at = updated_at;
        events.apply_project_snapshot_delta(&[entry], &[])?;
        Ok(())
    };
    let topics = events.topics.lock().unwrap();
    let before = events.current_sequence();
    std::thread::scope(|scope| -> Result<()> {
        let writer = scope.spawn(|| publish(1));
        let held = reaches_dispatch(|| events.current_sequence() > before)
            && events.project_snapshot.try_lock().is_err();
        drop(topics);
        writer.join().unwrap()?;
        assert!(held, "a project reader must wait for dispatch");
        Ok(())
    })?;
    let StudioProductEventKind::ProjectDirectoryChanged(state) = receiver.try_recv()?.kind else {
        anyhow::bail!("expected a project directory event");
    };
    assert_eq!(runtime.block_on(events.read_project_directory())?, state);
    assert_eq!(state.state.value().unwrap().projects[0].updated_at, 1);
    let revision = state.state.revision();
    assert!(revision > 0);
    publish(1)?;
    assert!(receiver.try_recv().is_err());
    publish(2)?;
    let StudioProductEventKind::ProjectDirectoryChanged(state) = receiver.try_recv()?.kind else {
        anyhow::bail!("expected a project directory event");
    };
    assert_eq!(state.state.revision(), revision + 1);
    runtime.block_on(events.writer.shutdown())?;
    Ok(())
}

#[tokio::test]
async fn ordered_topics_materialize_only_for_the_registered_scope() -> Result<()> {
    use crate::StudioProductTopic;
    use crate::protocol::StudioThreadLspStateSnapshot;

    let (_temp, events) = fixture(vec![], vec![]).await?;
    let topic = StudioProductTopic::ThreadLsp {
        thread_id: "target".into(),
    };
    let initial_sequence = events.current_sequence();
    events.emit_observed(&topic, || {
        panic!("an absent observer needs no display value")
    });

    let mut unrelated = events.subscribe_topic(&StudioProductTopic::ThreadLsp {
        thread_id: "other".into(),
    });
    events.emit_observed(&topic, || {
        panic!("an unrelated observer needs no display value")
    });
    assert_eq!(events.current_sequence(), initial_sequence);
    assert!(unrelated.try_recv().is_err());

    let mut matched = events.subscribe_topic(&topic);
    for revision in [1, 2] {
        events.emit_observed(&topic, || {
            StudioProductEventKind::ThreadLspStateChanged(StudioThreadLspStateSnapshot {
                thread_id: "target".into(),
                revision,
                binding_id: (revision == 1).then(|| "binding".into()),
                servers: Vec::new(),
            })
        });
    }
    for revision in [1, 2] {
        let event = matched.try_recv()?;
        let StudioProductEventKind::ThreadLspStateChanged(snapshot) = event.kind else {
            anyhow::bail!("unexpected event for the Thread LSP topic");
        };
        assert_eq!(snapshot.revision, revision);
        assert_eq!(
            snapshot.binding_id.as_deref(),
            (revision == 1).then_some("binding")
        );
    }
    drop(matched);
    events.emit_observed(&topic, || {
        panic!("the released observer needs no display value")
    });
    assert_eq!(events.current_sequence(), initial_sequence + 2);
    events.writer.shutdown().await?;
    Ok(())
}

/// Wait for the mutation to reach dispatch while the test holds the topic lock.
pub(super) fn reaches_dispatch(committed: impl Fn() -> bool) -> bool {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while !committed() {
        if std::time::Instant::now() >= deadline {
            return false;
        }
        std::thread::yield_now();
    }
    true
}
