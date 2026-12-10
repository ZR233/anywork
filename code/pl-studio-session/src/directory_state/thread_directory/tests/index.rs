use super::*;

pub(super) fn memory_index(rows: &[SessionDirectoryRow]) -> ThreadDirectoryIndex {
    ThreadDirectoryIndex::new(
        rows.iter()
            .filter(|row| row.is_root_row())
            .map(session_from_row)
            .collect(),
        rows.iter().map(agent_from_row).collect(),
        &[],
        &std::collections::HashSet::new(),
        pl_bus::Bus::new(),
    )
}

#[test]
fn session_cost_versions_detect_aba_without_tracking_unrelated_facts() {
    let root = row("root", "p1", 10);
    let other = row("other", "p1", 20);
    let mut index = memory_index(&[root.clone(), other.clone()]);
    let root_id = pl_protocol::SessionId::new("root").unwrap();
    let sample =
        |index: &ThreadDirectoryIndex| index.session_cost_directory_sample(&root_id).unwrap();
    let initial = sample(&index);
    let initial_generation = initial.present().unwrap().generation;
    let mut ordinary = index.get_session("root").unwrap().clone();
    ordinary.title = "new title".into();
    ordinary.updated_at += 10;
    ordinary.last_user_message_at = Some(50);
    index.insert_session(ordinary);
    let mut agent = index.get_agent("root").unwrap().clone();
    agent.title = Some("member title".into());
    agent.updated_at += 10;
    agent.set_native_status(ThreadStatus::Running);
    index.insert_agent(agent).unwrap();
    let mut unrelated = index.get_session("other").unwrap().clone();
    unrelated.archived = true;
    index.insert_session(unrelated);
    assert_eq!(sample(&index), initial);

    let mut archived = index.get_session("root").unwrap().clone();
    archived.archived = true;
    index.insert_session(archived.clone());
    let archived_generation = sample(&index).present().unwrap().generation;
    assert!(archived_generation > initial_generation);
    archived.archived = false;
    index.insert_session(archived.clone());
    let restored_generation = sample(&index).present().unwrap().generation;
    assert!(restored_generation > archived_generation);
    assert!(!sample(&index).present().unwrap().archived);

    archived.workspace_id = "p2".into();
    index.insert_session(archived.clone());
    let moved_generation = sample(&index).present().unwrap().generation;
    assert!(moved_generation > restored_generation);
    archived.workspace_id = "p1".into();
    index.insert_session(archived);
    assert!(sample(&index).present().unwrap().generation > moved_generation);
}

#[test]
fn session_cost_root_identity_and_presence_have_their_own_versions() {
    let root = row("session", "p1", 10);
    let mut index = memory_index(&[]);
    let id = pl_protocol::SessionId::new("session").unwrap();
    let sample = |index: &ThreadDirectoryIndex| index.session_cost_directory_sample(&id).unwrap();
    index.insert_session(session_from_row(&root));
    let absent = sample(&index);
    assert!(absent.present().unwrap().root.is_none());
    let mut agent = agent_from_row(&root);
    index.insert_agent(agent.clone()).unwrap();
    let appeared = sample(&index);
    assert!(appeared.present().unwrap().generation > absent.present().unwrap().generation);
    assert_eq!(
        appeared.present().unwrap().root.as_ref().unwrap().thread_id,
        "session"
    );

    agent.parent_agent_id = Some("parent".into());
    index.insert_agent(agent.clone()).unwrap();
    let disqualified = sample(&index);
    assert!(disqualified.present().unwrap().generation > appeared.present().unwrap().generation);
    assert_eq!(
        disqualified
            .present()
            .unwrap()
            .root
            .as_ref()
            .unwrap()
            .parent_agent_id
            .as_deref(),
        Some("parent")
    );
    agent.parent_agent_id = None;
    agent.thread_id = "new-root-thread".into();
    index.insert_agent(agent.clone()).unwrap();
    let replaced = sample(&index);
    assert!(replaced.present().unwrap().generation > disqualified.present().unwrap().generation);
    assert_eq!(
        replaced.present().unwrap().root.as_ref().unwrap().thread_id,
        "new-root-thread"
    );

    index.remove_agent(&agent.agent_id);
    let removed = sample(&index);
    assert!(removed.present().unwrap().root.is_none());
    assert!(removed.present().unwrap().generation > replaced.present().unwrap().generation);
    index.insert_agent(agent).unwrap();
    let reappeared = sample(&index);
    assert!(reappeared.present().unwrap().generation > removed.present().unwrap().generation);

    let mut session = index.get_session("session").unwrap().clone();
    session.root_agent_id = "replacement-agent".into();
    index.insert_session(session);
    let root_changed = sample(&index);
    assert_eq!(
        root_changed.present().unwrap().root_agent_id,
        "replacement-agent"
    );
    assert!(root_changed.present().unwrap().root.is_none());
    assert!(root_changed.present().unwrap().generation > reappeared.present().unwrap().generation);
    let mut replacement = agent_from_row(&root);
    replacement.agent_id = "replacement-agent".into();
    replacement.thread_id = "replacement-thread".into();
    index.insert_agent(replacement).unwrap();
    assert!(
        sample(&index).present().unwrap().generation > root_changed.present().unwrap().generation
    );
}

#[test]
fn session_cost_unknown_reads_do_not_register_and_deleted_sessions_do_not_revive() {
    let root = row("root", "p1", 10);
    let mut index = memory_index(std::slice::from_ref(&root));
    let missing = pl_protocol::SessionId::new("missing").unwrap();
    assert!(
        index
            .session_cost_directory_sample(&missing)
            .unwrap()
            .is_unknown()
    );
    assert_eq!(index.sessions.len(), 1);
    assert!(
        !index
            .updates
            .has_subscribers(&SESSION_COST_DIRECTORY.at(missing.to_string()))
    );
    let id = pl_protocol::SessionId::new("root").unwrap();
    assert!(
        index
            .session_cost_directory_sample(&id)
            .unwrap()
            .present()
            .is_some()
    );
    index.delete_thread("root");
    assert!(
        index
            .session_cost_directory_sample(&id)
            .unwrap()
            .is_deleted()
    );
    index.insert_session(session_from_row(&root));
    assert!(index.insert_agent(agent_from_row(&root)).is_none());
    assert!(
        index
            .session_cost_directory_sample(&id)
            .unwrap()
            .is_deleted()
    );
    assert!(!index.sessions.contains_key("root"));
}

#[tokio::test]
async fn session_cost_exhaustion_preserves_durable_mutations_and_only_wakes_its_session()
-> Result<()> {
    let root = row("root", "p1", 10);
    let (_temp, events) = fixture(vec![root, row("other", "p1", 20)], vec![]).await?;
    let id = pl_protocol::SessionId::new("root")?;
    let other_id = pl_protocol::SessionId::new("other")?;
    let outcome = async {
        events
            .thread_index
            .lock()
            .unwrap()
            .sessions
            .get_mut("root")
            .unwrap()
            .session_cost_generation = std::num::NonZeroU64::new(u64::MAX);
        // Register, mark, then read: a later publication must remain pending.
        let mut signal = events.subscribe_session_cost_directory(&id);
        let mut other_signal = events.subscribe_session_cost_directory(&other_id);
        signal.mark_current();
        other_signal.mark_current();
        let before = events.session_cost_directory_sample(&id)?;
        let other_before = events.session_cost_directory_sample(&other_id)?;
        assert_eq!(before.present().unwrap().generation.get(), u64::MAX);
        let baseline = events
            .thread_index
            .lock()
            .unwrap()
            .get_session("root")
            .unwrap()
            .clone();
        let mut archived = baseline.clone();
        archived.archived = true;
        events
            .commit_session_update(baseline, archived.clone())
            .await?;
        assert!(matches!(
            futures::poll!(Box::pin(signal.changed())),
            std::task::Poll::Ready(Ok(()))
        ));
        assert!(futures::poll!(Box::pin(other_signal.changed())).is_pending());
        assert_eq!(
            events.session_cost_directory_sample(&other_id)?,
            other_before
        );
        let error = events.session_cost_directory_sample(&id).unwrap_err();
        assert_eq!(error.code, pl_studio_protocol::StudioErrorCode::Internal);
        assert!(!error.retryable);
        assert!(events.store.catalog().get_session("root").unwrap().archived);

        let baseline = archived.clone();
        archived.archived = false;
        events.commit_session_update(baseline, archived).await?;
        assert_eq!(
            events.session_cost_directory_sample(&id).unwrap_err().code,
            pl_studio_protocol::StudioErrorCode::Internal
        );
        assert!(!events.store.catalog().get_session("root").unwrap().archived);
        assert_eq!(
            events.thread_index.lock().unwrap().sessions["root"].session_cost_generation,
            None
        );
        Ok::<_, anyhow::Error>(())
    }
    .await;
    let shutdown = events.writer.shutdown().await;
    outcome?;
    shutdown?;
    Ok(())
}

#[test]
fn reverse_membership_tracks_replacement_migration_rejection_and_root_deletion() {
    let root = row("root", "p1", 10);
    let other = row("other", "p1", 20);
    let mut child = row("child-thread", "p1", 5);
    child.agent_id = "child-agent".into();
    child.session_id = root.session_id.clone();
    child.parent_agent_id = Some(root.agent_id.clone());
    let mut index = memory_index(&[root.clone(), other.clone(), child.clone()]);
    assert_eq!(
        index.directory_facts("child-thread").unwrap().0.session_id,
        "root"
    );
    assert_eq!(
        index.get_agent("child-agent").unwrap().thread_id,
        "child-thread"
    );

    let mut moved = agent_from_row(&child);
    moved.session_id = other.session_id.clone();
    moved.thread_id = "moved-thread".into();
    moved.parent_agent_id = Some(other.agent_id.clone());
    index.insert_agent(moved.clone()).unwrap();
    assert!(index.agent_by_thread("child-thread").is_none());
    assert!(!index.sessions["root"].agents.contains_key("child-agent"));
    assert_eq!(
        index.directory_facts("moved-thread").unwrap().0.session_id,
        "other"
    );
    let mut invalid = moved.clone();
    invalid.session_id = "absent".into();
    invalid.explicitly_closed = true;
    assert!(index.insert_agent(invalid).is_none());
    assert_eq!(index.get_agent("child-agent"), Some(&moved));
    assert!(!index.explicitly_closed.contains("child-agent"));

    let mut replacement = moved;
    replacement.agent_id = "replacement-agent".into();
    index.insert_agent(replacement.clone()).unwrap();
    assert!(index.get_agent("child-agent").is_none());
    assert_eq!(index.agent_by_thread("moved-thread"), Some(&replacement));
    index.delete_thread("other");
    for id in ["other", "moved-thread"] {
        assert!(index.agent_by_thread(id).is_none());
        assert!(!index.thread_to_session.contains_key(id));
    }
    assert!(index.get_agent("replacement-agent").is_none());
    assert!(index.insert_agent(replacement).is_none());
    index.insert_session(session_from_row(&other));
    assert!(index.get_session("other").is_none());
    assert!(index.directory_facts("root").is_some());
    assert_eq!(index.agent_directory_entries().len(), 1);
}

#[test]
fn cold_archived_and_distinct_child_metadata_are_memory_facts() {
    let root = row("root", "p1", 3);
    let mut archived = row("archived", "p1", 2);
    archived.archived = true;
    let mut child = row("child", "p1", 1);
    child.session_id = root.session_id.clone();
    child.parent_agent_id = Some(root.agent_id.clone());
    child.mode = None;
    child.workspace_path = root.workspace_path.clone();
    child.last_user_message_at = None;
    let index = memory_index(&[root.clone(), archived.clone(), child.clone()]);
    for expected in [&root, &archived, &child] {
        let (session, agent) = index.directory_facts(&expected.thread_id).unwrap();
        assert_eq!(&row_projection(session, agent), expected);
    }
    assert!(index.directory_facts("missing").is_none());
    assert_eq!(
        index.query(&ThreadDirectoryQuery::default(), None, 10).0,
        vec![root]
    );
    assert_eq!(
        index
            .query(
                &ThreadDirectoryQuery {
                    archived: true,
                    ..Default::default()
                },
                None,
                10
            )
            .0,
        vec![archived]
    );
    assert_eq!(
        index
            .agent_directory_entries()
            .iter()
            .map(|entry| entry.agent_id.as_str())
            .collect::<Vec<_>>(),
        ["archived", "child", "root"]
    );
}

#[test]
fn workspace_search_pages_global_pins_and_current_projects_without_projecting_rows() {
    let projects: Vec<_> = (0..36)
        .map(|n| {
            let mut record = project(&format!("p-{n:02}"), "Project", "/workspace");
            record.updated_at = n;
            workspace(&record)
        })
        .collect();
    let mut standalone = project("standalone", "Needle", "/standalone");
    standalone.kind = pl_studio_protocol::WorkspaceKind::Standalone;
    let empty = workspace(&project("empty", "Needle project", "/empty"));
    let mut rows: Vec<_> = (0..36)
        .map(|n| row(&format!("conversation-{n:02}"), &format!("p-{n:02}"), n))
        .collect();
    rows[35].title = "Sparse needle".into();
    rows.push(row("solo", "standalone", 100));
    let mut index = memory_index(&rows);
    index.update_projects(&projects, &[], |_| true);
    index.update_projects(&[workspace(&standalone), empty.clone()], &[], |_| true);

    let mut query = ThreadDirectoryQuery {
        group_by_workspace: true,
        pinned_workspace_ids: vec!["p-00".into(), "standalone".into()],
        ..Default::default()
    };
    let mut pages = Vec::new();
    let mut before = None;
    loop {
        let (ids, next, metrics) = index.matching_workspaces(&query, before.as_ref(), 12);
        assert!(metrics.visited <= 13);
        assert!(metrics.scanned <= 13);
        pages.extend(ids);
        let Some(next) = next else { break };
        assert!(ThreadDirectoryCursor::decode(&next).is_none());
        before = Some(WorkspaceDirectoryCursor::decode(&next).unwrap());
    }
    assert_eq!(
        pages,
        std::iter::once("p-00".to_string())
            .chain((1..36).rev().map(|n| format!("p-{n:02}")))
            .collect::<Vec<_>>()
    );

    query.search = Some("NEEDLE".into());
    assert_eq!(
        index.matching_workspaces(&query, None, 12).0,
        ["p-35", "empty"]
    );
    query.search = Some("no result".into());
    assert!(index.matching_workspaces(&query, None, 12).0.is_empty());

    query.search = Some("needle".into());
    query.archived = true;
    assert!(index.matching_workspaces(&query, None, 12).0.is_empty());
    let mut archived = session_from_row(&rows[35]);
    archived.archived = true;
    index.insert_session(archived);
    assert_eq!(index.matching_workspaces(&query, None, 12).0, ["p-35"]);
    index.insert_session(session_from_row(&rows[35]));
    assert!(index.matching_workspaces(&query, None, 12).0.is_empty());

    let removed = pl_studio_storage::studio_store::directory::ProjectRemoval {
        workspace_id: empty.id.clone(),
        session_ids: vec![],
        closed_at: 100,
    };
    index.update_projects(&[], &[removed], |_| true);
    query.archived = false;
    assert_eq!(index.matching_workspaces(&query, None, 12).0, ["p-35"]);
    let mut historical = session_from_row(&rows[34]);
    historical.workspace_id = empty.id.clone();
    historical.archived = true;
    index.insert_session(historical);
    let historical_query = ThreadDirectoryQuery {
        workspace_id: Some(empty.id.clone()),
        search: query.search.clone(),
        archived: true,
        ..Default::default()
    };
    assert_eq!(
        index.query(&historical_query, None, 12).0[0].thread_id,
        rows[34].thread_id
    );
    index.update_projects(&[empty], &[], |_| true);
    assert_eq!(
        index.matching_workspaces(&query, None, 12).0,
        ["p-35", "empty"]
    );
}

#[test]
#[ignore = "scale test; run via rust-scale-checks"]
fn fixed_pin_queries_and_seek_materialize_only_the_requested_window_at_scale() {
    let rows = (0..10_000)
        .map(|n| row(&format!("row-{n:05}"), "p1", n))
        .collect::<Vec<_>>();
    let mut index = memory_index(&rows);
    let ids = vec!["row-00001".into(), "row-00000".into()];
    let pinned = ThreadDirectoryQuery {
        thread_ids: Some(ids.clone()),
        ..Default::default()
    };
    let (pins, cursor, metrics) = index.query(&pinned, None, 64);
    assert_eq!(
        pins.iter()
            .map(|row| row.thread_id.as_str())
            .collect::<Vec<_>>(),
        ["row-00001", "row-00000"]
    );
    assert!(cursor.is_none());
    assert_eq!(
        metrics,
        DirectoryReadMetrics {
            scanned: 2,
            materialized: 2
        }
    );
    let ordinary = ThreadDirectoryQuery {
        excluded_thread_ids: ids,
        ..Default::default()
    };
    let (first, cursor, metrics) = index.query(&ordinary, None, 20);
    assert_eq!((metrics.scanned, metrics.materialized), (21, 21));
    assert_eq!(first.first().unwrap().thread_id, "row-09999");
    assert_eq!(first.last().unwrap().thread_id, "row-09980");
    let cursor = ThreadDirectoryCursor::decode(&cursor.unwrap()).unwrap();
    let (second, _, metrics) = index.query(&ordinary, Some(&cursor), 20);
    assert_eq!(second.first().unwrap().thread_id, "row-09979");
    assert_eq!((metrics.scanned, metrics.materialized), (21, 21));
    assert!(
        index
            .query(
                &ThreadDirectoryQuery {
                    thread_ids: Some(vec![]),
                    ..Default::default()
                },
                None,
                20
            )
            .0
            .is_empty()
    );

    let delta = DirectoryDelta {
        agent_upserts: vec![agent_from_row(&rows[0])],
        ..Default::default()
    };
    let before = index.agent_directory_members(index.delta_agent_ids(&delta));
    assert_eq!(
        before.len(),
        1,
        "a one-member delta must capture one projection at any directory size"
    );
    assert_eq!(before.keys().next().unwrap(), "row-00000");
    let changes = index.agent_directory_changes(before);
    assert_eq!(changes.compared, 1);
    assert!(changes.upserted.is_empty() && changes.removed.is_empty());
    let before = index.agent_directory_members(["row-00000".into()]);
    let mut agent = agent_from_row(&rows[0]);
    agent.role = "changed-role".into();
    index.insert_agent(agent).unwrap();
    let changes = index.agent_directory_changes(before);
    assert_eq!(changes.compared, 1);
    assert_eq!(changes.upserted.len(), 1);
    assert_eq!(changes.upserted[0].role, "changed-role");
    assert!(changes.removed.is_empty());
    let before = index.agent_directory_members(["row-00000".into()]);
    index.remove_agent("row-00000");
    let changes = index.agent_directory_changes(before);
    assert_eq!(changes.compared, 1);
    assert!(changes.upserted.is_empty());
    assert_eq!(changes.removed, ["row-00000"]);
}

#[test]
fn seek_uses_the_session_sort_key_when_thread_and_session_ids_differ() {
    let rows = [
        ("session-z", "thread-a"),
        ("session-m", "thread-b"),
        ("session-a", "thread-c"),
    ]
    .map(|(session, thread)| {
        let mut row = row(thread, "p1", 10);
        row.session_id = session.into();
        row
    });
    let index = memory_index(&rows);
    let (first, cursor, _) = index.query(&ThreadDirectoryQuery::default(), None, 1);
    assert_eq!(first[0].thread_id, "thread-a");
    let cursor = ThreadDirectoryCursor::decode(&cursor.unwrap()).unwrap();
    let (next, _, _) = index.query(&ThreadDirectoryQuery::default(), Some(&cursor), 2);
    assert_eq!(
        next.iter()
            .map(|row| row.thread_id.as_str())
            .collect::<Vec<_>>(),
        ["thread-b", "thread-c"]
    );
}

#[test]
fn repeated_cold_session_and_archive_keep_one_order_key_and_reverse_lookup() {
    let root = row("root", "p1", 10);
    let mut newer = session_from_row(&root);
    newer.last_user_message_at = Some(20);
    let mut index = ThreadDirectoryIndex::new(
        vec![session_from_row(&root), newer.clone()],
        vec![agent_from_row(&root)],
        &[],
        &std::collections::HashSet::new(),
        pl_bus::Bus::new(),
    );
    assert_eq!(index.order.len(), 1);
    newer.archived = true;
    index.insert_session(newer);
    assert!(index.sorted_active_root_rows().is_empty());
    assert!(index.directory_facts("root").unwrap().0.archived);
    index.remove_agent("root");
    assert!(index.agent_by_thread("root").is_none());
    assert!(index.agent_to_session.is_empty());
    assert!(index.thread_to_session.is_empty());
}

#[test]
fn cold_orphan_members_never_enter_reverse_indexes_or_close_projection() {
    let mut orphan = agent_from_row(&row("orphan", "p1", 1));
    orphan.explicitly_closed = true;
    let index = ThreadDirectoryIndex::new(
        vec![],
        vec![orphan],
        &[],
        &std::collections::HashSet::new(),
        pl_bus::Bus::new(),
    );
    assert!(index.agent_to_session.is_empty());
    assert!(index.thread_to_session.is_empty());
    assert!(index.explicitly_closed.is_empty());
    assert!(index.agent_directory_entries().is_empty());
}

#[test]
fn pin_filters_follow_current_metadata_outside_the_ordinary_window() {
    let rows = (0..30)
        .map(|n| row(&format!("row-{n:03}"), "p1", n))
        .collect::<Vec<_>>();
    let mut index = memory_index(&rows);
    let pinned = ThreadDirectoryQuery {
        thread_ids: Some(vec!["row-000".into(), "row-001".into()]),
        filter: pl_studio_protocol::ThreadDirectoryFilter::Running,
        ..Default::default()
    };
    assert!(index.query(&pinned, None, 64).0.is_empty());
    let mut session = index.get_session("row-000").unwrap().clone();
    session.title = "Changed outside the ordinary window".into();
    index.insert_session(session);
    let mut agent = index.get_agent("row-000").unwrap().clone();
    agent.set_native_status(ThreadStatus::Running);
    index.insert_agent(agent).unwrap();
    let (pins, cursor, _) = index.query(&pinned, None, 64);
    assert_eq!(pins.len(), 1);
    assert_eq!(pins[0].thread_id, "row-000");
    assert_eq!(pins[0].title, "Changed outside the ordinary window");
    assert!(cursor.is_none());
    assert!(
        index
            .query(&ThreadDirectoryQuery::default(), None, 20)
            .0
            .iter()
            .all(|row| row.thread_id != "row-000")
    );
}

#[derive(Clone, Default)]
struct ComparisonWork(Arc<Mutex<Vec<u64>>>);

impl<S: tracing::Subscriber> tracing_subscriber::Layer<S> for ComparisonWork {
    fn on_event(
        &self,
        event: &tracing::Event<'_>,
        _context: tracing_subscriber::layer::Context<'_, S>,
    ) {
        struct Compared(Option<u64>);
        impl tracing::field::Visit for Compared {
            fn record_u64(&mut self, field: &tracing::field::Field, value: u64) {
                if field.name() == "compared" {
                    self.0 = Some(value);
                }
            }
            fn record_debug(&mut self, _: &tracing::field::Field, _: &dyn std::fmt::Debug) {}
        }
        let mut compared = Compared(None);
        event.record(&mut compared);
        if let Some(compared) = compared.0 {
            self.0.lock().unwrap().push(compared);
        }
    }
}

#[tokio::test]
#[ignore = "scale test; run via rust-scale-checks"]
async fn hot_runtime_patch_compares_one_member_at_scale_and_deduplicates_publication() -> Result<()>
{
    use tracing_subscriber::prelude::*;
    let (_temp, events) = fixture(vec![], vec![]).await?;
    let rows = (0..10_000)
        .map(|n| row(&format!("row-{n:05}"), "p1", n))
        .collect::<Vec<_>>();
    *events.thread_index.lock().unwrap() = memory_index(&rows);
    let mut changes = events.subscribe_agent_directory();
    let work = ComparisonWork::default();
    let subscriber = tracing_subscriber::registry().with(work.clone());
    let snapshot = any_agent::thread::ThreadSnapshot {
        observation_revision: 5,
        execution: Some(any_agent::thread::ActiveExecution {
            id: "preparing-target".into(),
            phase: any_agent::thread::ExecutionPhase::Preparing,
            turn_id: None,
        }),
        ..Default::default()
    };
    tracing::subscriber::with_default(subscriber, || -> Result<()> {
        let observation = events.begin_native_observation("row-00000").unwrap();
        assert!(
            futures::FutureExt::now_or_never(changes.changed()).is_none(),
            "observer registration alone is not a projection change"
        );
        events.patch_thread_runtime(Some(&observation), ThreadStatus::Idle, 0, &snapshot, None)?;
        assert!(matches!(
            futures::FutureExt::now_or_never(changes.changed()),
            Some(Ok(()))
        ));
        let published = events.read_agent_directory_if_changed(None).unwrap();
        let agents = &published.state.value().unwrap().agents;
        assert_eq!(agents.len(), 10_000);
        assert_eq!(agents[0].agent_id, "row-00000");
        assert!(
            matches!(&agents[0].activity, StudioAgentActivity::Native { execution: Some(execution), .. } if execution.id() == "preparing-target")
        );
        assert!(matches!(
            &agents[1].activity,
            StudioAgentActivity::Native {
                execution: None,
                ..
            }
        ));
        events.patch_thread_runtime(Some(&observation), ThreadStatus::Idle, 0, &snapshot, None)?;
        assert!(futures::FutureExt::now_or_never(changes.changed()).is_none());
        Ok(())
    })?;
    assert_eq!(
        *work.0.lock().unwrap(),
        [1, 1, 1],
        "registration, changed patch and duplicate patch must each compare only the target member"
    );
    events.writer.shutdown().await?;
    Ok(())
}
