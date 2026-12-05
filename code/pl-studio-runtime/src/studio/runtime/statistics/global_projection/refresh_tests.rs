use super::*;
use crate::studio::storage::calls::{PurposeUsageProjection, SessionUsageProjection};
use crate::studio::storage::write_behind::ThreadWriteBehindWriter;
use std::time::Duration;

#[tokio::test]
async fn scoped_retry_rotates_through_a_backlog_and_stops_on_cancellation() -> anyhow::Result<()> {
    use crate::studio::paths::{SqliteFileMode, sqlite_file_options};
    use crate::studio::storage::thread_writer::storage_fault_tests::register_test_thread;
    use sea_orm::{ConnectionTrait, DatabaseBackend, Statement};
    use tokio_util::sync::CancellationToken;

    let temp = tempfile::tempdir()?;
    let store = StudioStore::open(&temp.path().join("data/studio.sqlite")).await?;
    let writer = ThreadWriteBehindWriter::new(store.clone());
    let owner = GlobalStatisticsProjection::new(
        store.clone(),
        ProductEventBus::new(store.clone(), writer.clone()),
        "restore-backlog".into(),
    );
    let db = sea_orm::Database::connect(
        sqlite_file_options(
            &store.paths().calls_database(),
            SqliteFileMode::ReadWrite,
            |it| it,
        )
        .await?,
    )
    .await?;
    let roots: Vec<_> = (0..32).map(|index| format!("root-{index:02}")).collect();
    let version = store.calls().subscribe_materials().borrow().versions;
    for id in &roots {
        let mut thread = crate::Thread::placeholder(id);
        thread.workspace_id = "project-test".into();
        thread.agent_path = id.clone();
        thread.root_thread_id = id.clone();
        register_test_thread(&store, &thread).await?;
        db.execute_raw(Statement::from_sql_and_values(
            DatabaseBackend::Sqlite,
            "INSERT INTO session_cost_rollups(session_id, rollup_json) VALUES (?, '{')",
            [id.as_str().into()],
        ))
        .await?;
        owner.restore_directory_costs(id).await;
        assert!(owner.session_costs_snapshot(id).await.read_failed);
    }
    assert_eq!(
        owner.published.lock().await.pending_restores.len(),
        roots.len()
    );
    // Leave the first root broken. The absent rows are legitimate empty rollups.
    db.execute_raw(Statement::from_sql_and_values(
        DatabaseBackend::Sqlite,
        "DELETE FROM session_cost_rollups WHERE session_id <> ?",
        [roots[0].as_str().into()],
    ))
    .await?;
    let mut cursor = None;
    let stopping = CancellationToken::new();
    let started = std::time::Instant::now();
    for _ in 0..roots.len() {
        let before = owner.published.lock().await.pending_restores.len();
        #[cfg(feature = "benchmarks")]
        let metrics_before = store.calls().observation().snapshot();
        let (remaining, _) = owner.retry_reads(&mut cursor, false, &stopping).await;
        let after = owner.published.lock().await.pending_restores.len();
        assert!(remaining);
        assert!(before - after <= RESTORE_READS_PER_TICK);
        #[cfg(feature = "benchmarks")]
        {
            let metrics = store
                .calls()
                .observation()
                .snapshot()
                .since(&metrics_before);
            let reads = metrics.counters["sql_summary_read"];
            assert!((1..=RESTORE_READS_PER_TICK as u64).contains(&reads));
        }
        if after == 1 {
            break;
        }
    }
    let retry_elapsed = started.elapsed();
    assert_eq!(
        owner.published.lock().await.pending_restores,
        BTreeSet::from([roots[0].clone()])
    );
    assert!(!owner.session_costs_snapshot(&roots[31]).await.read_failed);
    assert!(owner.session_costs_snapshot(&roots[0]).await.read_failed);
    stopping.cancel();
    let mut cancelled_cursor = None;
    assert_eq!(
        owner
            .retry_reads(&mut cancelled_cursor, false, &stopping)
            .await,
        (true, false)
    );
    assert!(cancelled_cursor.is_none());
    let started = std::time::Instant::now();
    owner.hide_directory_costs(&roots[..1], false).await?;
    eprintln!(
        "scoped retry 32 roots: {retry_elapsed:?}, hide one root: {:?}",
        started.elapsed()
    );
    assert!(owner.published.lock().await.pending_restores.is_empty());
    assert!(!owner.session_costs_snapshot(&roots[0]).await.read_failed);
    assert_eq!(
        store.calls().subscribe_materials().borrow().versions,
        version
    );

    db.execute_unprepared("DELETE FROM session_cost_rollups")
        .await?;
    db.close().await?;
    store.calls().stop_best_effort();
    owner.close().await?;
    writer.shutdown().await?;
    store.close().await?;
    Ok(())
}

#[tokio::test]
async fn retry_receipts_reach_the_periodic_session_costs() -> anyhow::Result<()> {
    use crate::studio::storage::thread_writer::{ThreadStorageSink, storage_fault_tests};
    use any_agent::{
        context::ContextContent,
        model::ModelFactory,
        thread::{AgentHost, StepInput, history_sink::HistorySinkHandle},
    };
    use anyhow::Context as _;
    use pl_model::{
        model::{ModelDefinition, ModelTransportProfile},
        runtime::{InferenceClock, ThreadModel},
    };
    use pl_provider_fixture::{
        FixtureServer, Protocol, Reply, Step, WebSocketAction, responses_text,
    };
    use serde_json::json;
    use tokio_util::sync::CancellationToken;

    #[derive(Debug)]
    struct FixedClock;
    impl InferenceClock for FixedClock {
        fn unix_seconds(&self) -> pl_protocol::Result<i64> {
            Ok(1_780_000_000)
        }
    }

    let temp = tempfile::tempdir()?;
    let path = temp.path().join("data/studio.sqlite");
    let store = StudioStore::open(&path).await?;
    let id = "priced-session";
    let mut thread = crate::Thread::placeholder(id);
    thread.workspace_id = "project-test".into();
    thread.agent_path = id.into();
    thread.root_thread_id = id.into();
    storage_fault_tests::register_test_thread(&store, &thread).await?;
    let mut events = responses_text("model answer", "priced-response", "priced-model");
    events.last_mut().unwrap()["response"]["usage"] = json!({
        "input_tokens": 11, "output_tokens": 7, "total_tokens": 18,
        "input_tokens_details": {"cached_tokens": 0},
    });
    let retry_reached = CancellationToken::new();
    let release_retry = CancellationToken::new();
    let mut retry = vec![WebSocketAction::Barrier {
        reached: retry_reached.clone(),
        release: release_retry.clone(),
    }];
    retry.extend(events.into_iter().map(WebSocketAction::Event));
    let provider = FixtureServer::start(vec![
        Step::prompt(
            Protocol::ResponsesWebSocket,
            "priced input",
            0,
            Reply::WebSocketScript(vec![
                WebSocketAction::Event(json!({"type": "response.created", "response": {
                    "id": "priced-partial", "model": "priced-model",
                }})),
                WebSocketAction::Event(json!({"type": "response.in_progress", "response": {
                    "id": "priced-partial", "model": "priced-model", "usage": {
                        "input_tokens": 11, "output_tokens": 5, "total_tokens": 16,
                        "input_tokens_details": {"cached_tokens": 0},
                    },
                }})),
                WebSocketAction::Disconnect,
            ]),
        ),
        Step::prompt(
            Protocol::ResponsesWebSocket,
            "priced input",
            1,
            Reply::WebSocketScript(retry),
        ),
    ])
    .await?;
    let mut model = ModelDefinition::compatible("priced-model");
    model
        .extra
        .binding
        .set_transport(ModelTransportProfile::responses_websocket());
    let runtime = pl_model::runtime::new_with_account_id(
        "priced",
        pl_model_openai::endpoint::endpoint(Some(provider.base_url())),
        model,
    )?
    .with_billing_context(crate::test_support::loopback_billing_context(
        "priced",
        "priced-model",
    )?)
    .with_clock(Arc::new(FixedClock));
    let thread_owner = AgentHost::start_current(
        id.into(),
        Some(
            ModelFactory::new(ThreadModel::new(runtime, None))
                .open_session()
                .await?,
        ),
    )?;
    thread_owner
        .register_tools(crate::test_fixture_binding_host::native_tools(
            pl_tool::lua::LuaTool::new(),
            [],
        ))
        .await?;
    let sink = ThreadStorageSink::new(store.clone(), thread.clone()).await?;
    // The statistics sink is bound per Agent by the statistics service; this projection
    // fixture only needs the store's unattributed Native receipt channel.
    thread_owner.install_api_call_sink(Arc::new(store.calls().native_call_sink(
        &thread.root_thread_id,
        id,
        None,
    )));
    thread_owner
        .attach_history(HistorySinkHandle::new(sink))
        .await?;
    let projector = storage_fault_tests::spawn_live_projection_for_thread(store.clone(), id);
    let writer = ThreadWriteBehindWriter::new(store.clone());
    let owner = GlobalStatisticsProjection::new(
        store.clone(),
        ProductEventBus::new(store.clone(), writer.clone()),
        "priced-summary".into(),
    );
    owner.initialize_projection().await;

    let step = tokio::spawn({
        let thread_owner = thread_owner.clone();
        async move {
            thread_owner
                .step(StepInput {
                    turn_id: "priced-turn".into(),
                    attempt_id: uuid::Uuid::new_v4().to_string(),
                    cancellation: Default::default(),
                    content: vec![ContextContent::Text {
                        text: "priced input".into(),
                    }],
                })
                .await
        }
    });
    tokio::time::timeout(Duration::from_secs(5), retry_reached.cancelled())
        .await
        .with_context(|| format!("waiting for the model retry: {:?}", provider.recorded()))?;
    let cost = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if let Some(cost) = owner.session_costs_snapshot(id).await.cost {
                break cost;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("a committed receipt must reach product costs while the retry is held");
    let partial = store.calls().thread_usage(id).await?;
    assert_eq!(partial.totals.inference_count, 1);
    assert_eq!(partial.diagnostics.incomplete_calls, 1);
    assert_eq!(cost.costs.actual.coverage.unknown_records, 1);
    assert_eq!(cost.costs.standard.coverage.unknown_records, 0);
    assert_eq!(cost.costs.standard.amounts[0].currency.as_str(), "USD");
    assert_eq!(
        cost.costs.standard.amounts[0].known_amount,
        pl_studio_statistics::Decimal::from_str_exact("0.000062")?
    );

    owner.request_close();
    release_retry.cancel();
    tokio::time::timeout(Duration::from_secs(5), step).await???;
    assert_eq!(provider.finish().await?.len(), 2);
    thread_owner.close().await?;
    let channel = store.thread_persistence().history_channel(id);
    let sequence = thread_owner.snapshot().commit_sequence;
    // Core close ensures admission, but the live projector hands off the batch asynchronously.
    assert!(
        channel.subscribe().borrow().admitted_sequence >= sequence,
        "Core close must admit history through commit {sequence}"
    );
    tokio::time::timeout(
        Duration::from_secs(5),
        channel.await_admitted_durable(id, sequence),
    )
    .await
    .with_context(|| format!("waiting for {id} history through commit {sequence}"))??;
    channel.stop_and_join().await?;
    projector.await?;
    store.calls().stop_best_effort();
    owner.close().await?;
    let complete = store.calls().thread_usage(id).await?;
    assert_eq!(complete.totals.inference_count, 2);
    assert_eq!(complete.totals.total_tokens, 34);
    let final_state = owner.session_costs_snapshot(id).await;
    assert!(!final_state.statistics_gap);
    assert!(!final_state.statistics_pending);
    assert!(!final_state.read_failed);
    let final_cost = final_state
        .cost
        .context("final cost after the original writer drains")?;
    assert_eq!(final_cost.costs.actual.coverage.unknown_records, 2);
    assert_eq!(final_cost.costs.standard.coverage.unknown_records, 0);
    assert_eq!(
        final_cost.costs.standard.amounts[0].known_amount,
        pl_studio_statistics::Decimal::from_str_exact("0.000140")?
    );
    writer.shutdown().await?;
    store.close().await?;

    let reopened = StudioStore::open(&path).await?;
    let reopened_history = reopened.history(id).await?;
    let _sink = ThreadStorageSink::new(reopened.clone(), thread).await?;
    let calls = reopened.calls();
    let ticket = calls.admitted_ticket();
    let mut processed = calls.subscribe_processed_ticket();
    tokio::time::timeout(
        Duration::from_secs(5),
        processed.wait_for(|done| *done >= ticket),
    )
    .await??;
    let channel = reopened.thread_persistence().history_channel(id);
    channel.stop_and_join().await?;
    reopened_history.close().await?;
    let writer = ThreadWriteBehindWriter::new(reopened.clone());
    let owner = GlobalStatisticsProjection::new(
        reopened.clone(),
        ProductEventBus::new(reopened.clone(), writer.clone()),
        "reopened-summary".into(),
    );
    owner.initialize_projection().await;
    let state = owner.session_costs_snapshot(id).await;
    assert_eq!(state.cost, Some(final_cost));
    assert!(!state.statistics_gap);
    owner.close().await?;
    writer.shutdown().await?;
    reopened.close().await?;
    Ok(())
}

#[tokio::test]
async fn changes_wait_for_the_next_period_and_idle_periods_do_not_publish() -> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    let store = StudioStore::open(temp.path().join("data/studio.sqlite")).await?;
    let writer = ThreadWriteBehindWriter::new(store.clone());
    let events = ProductEventBus::new(store.clone(), writer.clone());
    let mut receiver = events.subscribe_topic(&crate::StudioProductTopic::ModelPerformance);
    let owner = GlobalStatisticsProjection::new(store.clone(), events, "periodic-refresh".into());
    // Establish the initial material before starting the observer or virtual clock.
    owner.publish_locked_projection(true, true).await;
    receiver.try_recv()?;
    assert!(!owner.snapshot().await.statistics_gap);

    tokio::time::pause();
    owner.start_observer();
    store.calls().mark_statistics_gap();
    // A status-only material change needs no asynchronous SQL read. Let the real observer
    // consume its wakeups without advancing the clock: immediate publication is a failure.
    for _ in 0..3 {
        tokio::task::yield_now().await;
    }
    assert!(!owner.snapshot().await.statistics_gap);
    tokio::time::advance(Duration::from_millis(999)).await;
    tokio::task::yield_now().await;
    assert!(!owner.snapshot().await.statistics_gap);
    tokio::time::advance(Duration::from_millis(1)).await;
    let event = receiver.recv().await?;
    let crate::StudioProductEventKind::ModelPerformanceStateChanged(published) = event.kind else {
        panic!("expected model-performance state");
    };
    assert!(published.statistics_gap);
    assert_eq!(owner.snapshot().await.revision, published.revision);

    tokio::time::advance(Duration::from_secs(5)).await;
    tokio::task::yield_now().await;
    assert!(matches!(
        receiver.try_recv(),
        Err(tokio::sync::broadcast::error::TryRecvError::Empty)
    ));
    assert_eq!(owner.snapshot().await.revision, published.revision);
    tokio::time::resume();
    owner.close().await?;
    assert!(
        owner
            .observer
            .as_ref()
            .unwrap()
            .task
            .lock()
            .unwrap()
            .is_none()
    );
    writer.shutdown().await?;
    store.close().await?;
    Ok(())
}

fn own_usage(thread: &str, revision: u64, usd: f64) -> SessionUsageProjection {
    SessionUsageProjection {
        root_thread_id: "root".into(),
        thread_id: thread.into(),
        revision,
        has_unpriced_usage: false,
        has_incomplete_usage: false,
        purpose_costs: vec![PurposeUsageProjection {
            purpose: Some("turn".into()),
            estimated_costs: vec![crate::LegacyCostAmount {
                currency: "USD".into(),
                amount: usd,
            }],
        }],
    }
}

#[tokio::test]
async fn close_publishes_each_threads_latest_saved_summary_after_observer_cancellation()
-> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    let store = StudioStore::open(temp.path().join("data/studio.sqlite")).await?;
    let writer = ThreadWriteBehindWriter::new(store.clone());
    let events = ProductEventBus::new(store.clone(), writer.clone());
    let owner = GlobalStatisticsProjection::new(store.clone(), events, "final-refresh".into());
    owner.initialize_projection().await;
    assert!(owner.session_costs_snapshot("root").await.cost.is_none());
    // Studio broadcasts observer cancellation before Thread writers finish. Final close must
    // still adopt summaries committed during that drain, without waiting for another tick.
    owner.request_close();
    tokio::task::yield_now().await;
    let calls = store.calls();
    let mut progress = calls.subscribe_materials();
    for summary in [
        own_usage("root", 1, 10.0),
        own_usage("grandchild", 1, 30.0),
        own_usage("child", 2, 25.0),
    ] {
        calls.seed_fixture_usage(summary)?;
    }
    let mut auxiliary = own_usage("auxiliary", 1, 0.0);
    auxiliary.has_unpriced_usage = true;
    auxiliary.purpose_costs = vec![PurposeUsageProjection {
        purpose: Some("compaction".into()),
        estimated_costs: vec![crate::LegacyCostAmount {
            currency: "EUR".into(),
            amount: 3.0,
        }],
    }];
    calls.seed_fixture_usage(auxiliary)?;
    let mut incomplete = own_usage("unreported", 1, 0.0);
    incomplete.purpose_costs.clear();
    incomplete.has_incomplete_usage = true;
    calls.seed_fixture_usage(incomplete)?;
    let mut other_root = own_usage("other-root", 1, 99.0);
    other_root.root_thread_id = "other-root".into();
    calls.seed_fixture_usage(other_root)?;
    let ticket = calls.admitted_ticket();
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if progress.borrow_and_update().processed_ticket >= ticket {
                return Ok::<_, anyhow::Error>(());
            }
            progress.changed().await?;
        }
    })
    .await??;
    assert!(progress.borrow().last_error.is_none());
    assert!(!progress.borrow().statistics_gap);

    owner.close().await?;
    let snapshot = owner.session_costs_snapshot("root").await;
    assert!(!snapshot.statistics_pending);
    assert!(!snapshot.read_failed);
    let cost = snapshot
        .cost
        .expect("final saved summaries must be visible");
    assert_eq!(
        cost.costs
            .standard
            .amounts
            .iter()
            .map(|cost| (
                cost.currency.as_str(),
                cost.known_amount.normalize().to_string()
            ))
            .collect::<Vec<_>>(),
        [("EUR", "3".into()), ("USD", "65".into())]
    );
    assert!(cost.costs.standard.coverage.native_attempts.unknown_records > 0);
    let json = serde_json::to_value(&cost)?;
    assert_eq!(json["costs"]["standard"]["completeness"], "partial");
    assert!(
        json["purposeCosts"][0]["costs"]["standard"]
            .get("coverage")
            .is_some()
    );
    let unbound = cost
        .purpose_costs
        .iter()
        .find(|purpose| purpose.purpose.is_none())
        .expect("the unreported call has an unattributed purpose bucket");
    assert!(unbound.costs.standard.amounts.is_empty());
    assert!(unbound.costs.standard.coverage.unknown_records > 0);
    let other_cost = owner
        .session_costs_snapshot("other-root")
        .await
        .cost
        .unwrap();
    assert_eq!(
        other_cost.costs.standard.amounts[0]
            .known_amount
            .to_string(),
        "99"
    );
    assert_eq!(
        serde_json::to_value(other_cost)?["costs"]["standard"]["completeness"],
        "complete"
    );
    writer.shutdown().await?;
    store.close().await?;
    Ok(())
}
