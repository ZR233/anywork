use super::DELETED_CONFIG;
use crate::agent_host::session::ComposedAgentSession;
use crate::connectors::manager::owner::ConnectorManager;
use crate::connectors::manager::storage::{BotStateStore, SendRecord, SendRecordStatus};
use crate::connectors::manager::test_support::Fixture;
use crate::connectors::platforms::feishu::protocol::{
    download::LocalResourceFiles, endpoint::EndpointPolicy, http::FeishuHttp,
};
use crate::connectors::session::ResidentSession;
use crate::history::{
    HistoryDemand, HistoryEvent, HistoryEventKind, HistoryEventsQuery, HistoryStore,
    HistoryTimelineRole,
};
use crate::resource_store::FileResourceStore;
use crate::studio::paths::{SqliteFileMode, sqlite_file_options};
use crate::{
    BotSecretUpdate, BotSendStatus, BotSnapshot, DeleteBotRequest, SaveBotRequest, StudioError,
    StudioErrorCode,
};
use any_agent::context::{ContextContent, OpaquePayload};
use any_agent::thread::{
    ThreadLifecycle,
    input::{InputPurpose, ThreadInput},
};
use anyhow::Result;
use pl_provider_fixture::feishu::{
    CallKind, DEFAULT_APP_ID, DEFAULT_APP_SECRET, DIRECT_CHAT_ID, FeishuPeer, TRUSTED_USER_OPEN_ID,
};
use sea_orm::{ConnectionTrait, Database};
use std::sync::Arc;
use std::time::Duration;

const ORIGINAL_APP: &str = "cli_archive_fixture";

fn save_request(
    workspace: &str,
    operation: &str,
    app_id: &str,
    new_secret: &str,
) -> SaveBotRequest {
    SaveBotRequest {
        operation_id: operation.into(),
        bot_id: None,
        expected_config_revision: 0,
        name: operation.into(),
        workspace_id: workspace.into(),
        app_id: app_id.into(),
        secret: BotSecretUpdate::Replace {
            value: new_secret.into(),
        },
        enabled: false,
        tools_enabled: false,
        model_route: None,
    }
}

fn delete_request(operation: &str, bot: &BotSnapshot) -> DeleteBotRequest {
    DeleteBotRequest {
        operation_id: operation.into(),
        bot_id: bot.id.clone(),
        expected_config_revision: bot.config_revision,
    }
}

fn studio_code(error: &anyhow::Error) -> StudioErrorCode {
    error
        .downcast_ref::<StudioError>()
        .expect("studio error")
        .code
}

#[tokio::test]
async fn delete_bot_retries_the_original_lane_without_discarding_failed_history() -> Result<()> {
    let fixture = Fixture::new().await?;
    let host = &fixture.host.runtime;
    let original = host.read_bots().await?.bots.remove(0);
    let bot_dir = fixture.bots.inner.paths.bot_dir(&original.id);
    let config_path = bot_dir.join("config.toml");
    let original_config = std::fs::read(&config_path)?;
    let session_id = "connector-session-delete-fault";
    let session_dir = bot_dir.join("sessions").join(session_id);
    let history_path = session_dir.join("history.sqlite");
    let lanes = &fixture.bots.inner.lanes;
    let (file_tx, files) = tokio::sync::mpsc::unbounded_channel();
    let agent = ComposedAgentSession::open(
        session_id.into(),
        session_dir.clone(),
        lanes.history_budget.clone(),
        &host.statistics().clone(),
        FileResourceStore::new(session_dir.join("resources")),
        file_tx,
        Arc::new(pl_tool::command::CommandProcessManager::unbound()),
    )
    .await?;
    let (thread, channel) = agent.storage_test_handles();
    let db = Database::connect(
        sqlite_file_options(&history_path, SqliteFileMode::Create, |options| options).await?,
    )
    .await?;
    db.execute_unprepared(
        "CREATE TRIGGER block_connector_history BEFORE INSERT ON history_events \
         BEGIN SELECT RAISE(ABORT, 'synthetic history write failure'); END",
    )
    .await?;
    let input_id = "accepted-before-delete";
    let input = ThreadInput {
        id: input_id.into(),
        purpose: InputPurpose::Message,
        payload: OpaquePayload::new(
            "pl.studio.prompt",
            1,
            r#"{"text":"save this accepted input","presentation":"visible","attachments":[]}"#,
        )?,
        context: vec![ContextContent::Text {
            text: "save this accepted input".into(),
        }],
    };
    let (accepted, receipt) = tokio::sync::oneshot::channel();
    let producer = thread.clone();
    lanes.admit(
        &original.id,
        "synthetic-chat",
        "synthetic-message".into(),
        "synthetic-content-hash".into(),
        move |lane, cancel| {
            Box::pin(async move {
                lane.resident = Some(ResidentSession { agent, files });
                let _ = accepted.send(producer.submit_input(input, None).await);
                cancel.cancelled().await;
            })
        },
    )?;
    let sequence = tokio::time::timeout(Duration::from_secs(10), receipt)
        .await???
        .accepted_sequence;
    let mut progress = channel.subscribe();
    tokio::time::timeout(Duration::from_secs(10), async {
        while progress.borrow_and_update().error.is_none() {
            progress.changed().await?;
        }
        anyhow::Ok(())
    })
    .await??;
    let mut generation = progress.borrow().fault_generation;

    for (operation, concurrent_lane_shutdown) in [
        ("delete-with-history-fault", false),
        ("retry-delete-with-history-fault", true),
    ] {
        let (deletion, ()) = tokio::time::timeout(Duration::from_secs(10), async {
            tokio::join!(
                host.delete_bot(delete_request(operation, &original)),
                async {
                    if concurrent_lane_shutdown {
                        assert!(
                            lanes.close().await.is_err(),
                            "the application-wide lane close must observe the same failed owner"
                        );
                    }
                }
            )
        })
        .await?;
        let error =
            deletion.expect_err("a delete cannot succeed while the original lane cannot save");
        assert_eq!(studio_code(&error), StudioErrorCode::Unavailable);
        let current = progress.borrow().clone();
        assert!(
            current.fault_generation > generation,
            "each close retries the writer"
        );
        generation = current.fault_generation;
        assert!(current.committed_sequence < sequence);
        assert_eq!(current.admitted_sequence, sequence);
        assert!(!channel.deletion_joined());
        assert_eq!(std::fs::read(&config_path)?, original_config);
        let retained = host.read_bots().await?.bots.remove(0);
        assert_eq!(retained.id, original.id);
        assert_eq!(retained.config_revision, original.config_revision);
    }
    let error = host
        .save_bot(save_request(
            &fixture.workspace_id,
            "app-occupied-by-retained-history",
            ORIGINAL_APP,
            "synthetic-secret",
        ))
        .await
        .expect_err("the faulted lane still protects the bot and its App ID");
    assert_eq!(studio_code(&error), StudioErrorCode::Conflict);
    assert_eq!(thread.snapshot().lifecycle, ThreadLifecycle::Open);

    db.execute_unprepared("DROP TRIGGER block_connector_history")
        .await?;
    db.close().await?;
    let reply = tokio::time::timeout(
        Duration::from_secs(10),
        host.delete_bot(delete_request("delete-after-history-repair", &original)),
    )
    .await??;
    assert!(reply.receipt.durable && reply.snapshot.bots.is_empty());
    assert!(!config_path.try_exists()?);
    assert!(!channel.deletion_joined());
    assert!(progress.borrow().committed_sequence >= sequence);
    assert_eq!(thread.snapshot().lifecycle, ThreadLifecycle::Closed);
    let reader = HistoryStore::open_reader(&history_path, session_id, Default::default()).await?;
    let events = reader
        .events_page(
            HistoryEventsQuery::AllEvents,
            None,
            None,
            HistoryDemand::default(),
        )
        .await?;
    assert!(events.entries.iter().any(|event| {
        event.kind == HistoryEventKind::InputAccepted
            && event.entity_id.as_deref() == Some(input_id)
    }));
    reader.close().await;
    fixture.shutdown().await?;
    Ok(())
}

#[tokio::test]
async fn delete_bot_rejects_stale_and_preserves_local_data_across_reopen() -> Result<()> {
    let fixture = Fixture::new().await?;
    let host = &fixture.host.runtime;
    let initial = host.read_bots().await?.bots.remove(0);
    let mut update = save_request(
        &fixture.workspace_id,
        "seed-delete-secret",
        ORIGINAL_APP,
        "synthetic-target-secret",
    );
    update.bot_id = Some(initial.id.clone());
    update.expected_config_revision = initial.config_revision;
    let deleted = host.save_bot(update).await?.snapshot.bots.remove(0);
    let other_request = save_request(
        &fixture.workspace_id,
        "seed-other-robot",
        "cli_delete_other_fixture",
        "synthetic-other-secret",
    );
    let before = host.save_bot(other_request).await?.snapshot;
    let other = before.bots.iter().find(|bot| bot.id != deleted.id).unwrap();
    let paths = &fixture.bots.inner.paths;
    let bot_dir = paths.bot_dir(&deleted.id);
    let config_path = bot_dir.join("config.toml");
    let prior_config = std::fs::read(&config_path)?;
    let other_path = paths.bot_dir(&other.id).join("config.toml");
    let other_config = std::fs::read(&other_path)?;
    let credentials = fixture.bots.inner.config.bot_credentials();
    assert!(credentials.load_system_payload(&deleted.id)?.is_some());

    let error = host
        .delete_bot(delete_request("stale-delete", &initial))
        .await
        .expect_err("stale delete must fail before changing config or credentials");
    assert_eq!(studio_code(&error), StudioErrorCode::Conflict);
    assert_eq!(std::fs::read(&config_path)?, prior_config);
    assert!(credentials.load_system_payload(&deleted.id)?.is_some());
    assert!(
        !fixture
            .managed
            .deleting
            .load(std::sync::atomic::Ordering::Acquire)
    );

    let workspace_file = bot_dir.join("workspace/report.md");
    std::fs::create_dir_all(workspace_file.parent().unwrap())?;
    std::fs::write(&workspace_file, b"saved report")?;
    let history_path = bot_dir.join("sessions/synthetic-history/history.sqlite");
    let history =
        HistoryStore::open(&history_path, "synthetic-history", Default::default()).await?;
    history
        .accept_batch(&[HistoryEvent::new(
            "saved-run",
            HistoryEventKind::RunStarted,
            HistoryTimelineRole::Hidden,
            1,
        )])
        .await?;
    history.close().await?;
    let legacy_dir = bot_dir.join("state.sqlite");
    let legacy = Database::connect(
        sqlite_file_options(&legacy_dir, SqliteFileMode::Create, |options| options).await?,
    )
    .await?;
    legacy
        .execute_unprepared(
            "CREATE TABLE thread_bindings(thread_id TEXT NOT NULL);
             INSERT INTO thread_bindings VALUES ('saved-legacy-thread')",
        )
        .await?;
    legacy.close().await?;
    let ledger = SendRecord {
        operation_id: "saved-send".into(),
        bot_id: deleted.id.clone(),
        chat_id: "synthetic-chat".into(),
        content_hash: "synthetic-hash".into(),
        status: SendRecordStatus::Succeeded,
        platform_message_ids: vec!["synthetic-platform-message".into()],
        segments: Vec::new(),
        facts_complete: true,
    };
    fixture.managed.store.save_send(&ledger).await?;

    let request = delete_request("delete-config", &deleted);
    let reply = host.delete_bot(request.clone()).await?;
    assert!(reply.receipt.effective && reply.receipt.durable);
    assert_eq!(reply.snapshot, host.read_bots().await?);
    assert_eq!(reply.snapshot.bots.as_slice(), std::slice::from_ref(other));
    assert_eq!(host.delete_bot(request).await?, reply);
    assert!(!config_path.try_exists()?);
    assert!(credentials.load_system_payload(&deleted.id)?.is_none());
    assert!(credentials.load_system_payload(&other.id)?.is_some());
    assert_eq!(std::fs::read(&other_path)?, other_config);
    assert!(
        fixture
            .bots
            .is_legacy_session("saved-legacy-thread")
            .await?
    );

    fixture.shutdown().await?;
    let reopened = fixture.host.reopen(paths.home()).await?;
    let reopened_bots = reopened.runtime.read_bots().await?;
    assert_eq!(reopened_bots.bots.len(), 1);
    assert_eq!(reopened_bots.bots[0].id, other.id);
    assert!(
        reopened
            .bots()
            .is_legacy_session("saved-legacy-thread")
            .await?
    );
    assert_eq!(std::fs::read(workspace_file)?, b"saved report");
    let reader =
        HistoryStore::open_reader(&history_path, "synthetic-history", Default::default()).await?;
    assert_eq!(
        reader
            .read_event("saved-run".into(), HistoryDemand::default())
            .await?
            .kind,
        HistoryEventKind::RunStarted
    );
    reader.close().await;
    let ledger_after = BotStateStore::new(bot_dir.join("send.sqlite"))
        .load_send("saved-send")
        .await?
        .expect("preexisting send receipt");
    assert_eq!(ledger_after.status, ledger.status);
    assert_eq!(
        ledger_after.platform_message_ids,
        ledger.platform_message_ids
    );

    let replacement = save_request(
        &fixture.workspace_id,
        "reconnect-same-app",
        ORIGINAL_APP,
        "synthetic-new-secret",
    );
    let mut old_id_update = replacement.clone();
    old_id_update.operation_id = "try-retired-id".into();
    old_id_update.bot_id = Some(deleted.id.clone());
    let error = reopened
        .runtime
        .save_bot(old_id_update)
        .await
        .expect_err("a save addressed to the old ID cannot recreate it");
    assert_eq!(studio_code(&error), StudioErrorCode::NotFound);
    let reply = reopened.runtime.save_bot(replacement).await?;
    let replacement = reply
        .snapshot
        .bots
        .iter()
        .find(|bot| bot.app_id == ORIGINAL_APP)
        .unwrap();
    assert_ne!(replacement.id, deleted.id);
    assert!(!config_path.try_exists()?);
    reopened.runtime.shutdown_runtime().await?;
    Ok(())
}

#[tokio::test]
async fn delete_bot_keeps_the_app_reserved_until_failed_file_removal_can_retry() -> Result<()> {
    let fixture = Fixture::new().await?;
    let host = &fixture.host.runtime;
    let original = host.read_bots().await?.bots.remove(0);
    let bot_dir = fixture.bots.inner.paths.bot_dir(&original.id);
    let blocked_path = bot_dir.join(DELETED_CONFIG);
    std::fs::create_dir(&blocked_path)?;
    let error = host
        .delete_bot(delete_request("blocked-delete", &original))
        .await
        .expect_err("failed config removal cannot produce a durable receipt");
    assert_eq!(studio_code(&error), StudioErrorCode::Unavailable);
    let retained = host.read_bots().await?.bots.remove(0);
    assert_eq!(retained.id, original.id);
    assert!(!retained.enabled);
    assert_eq!(retained.config_revision, original.config_revision + 1);
    assert!(bot_dir.join("config.toml").try_exists()?);

    let mut replacement = save_request(
        &fixture.workspace_id,
        "app-still-reserved",
        ORIGINAL_APP,
        "synthetic-duplicate-secret",
    );
    let error = host
        .save_bot(replacement.clone())
        .await
        .expect_err("the App ID remains reserved while removal is incomplete");
    assert_eq!(studio_code(&error), StudioErrorCode::Conflict);
    std::fs::remove_dir(&blocked_path)?;
    let reply = host
        .delete_bot(delete_request("retry-blocked-delete", &retained))
        .await?;
    assert!(reply.receipt.durable);
    assert!(reply.snapshot.bots.is_empty());
    assert!(!bot_dir.join("config.toml").try_exists()?);
    replacement.operation_id = "app-now-reusable".into();
    let reply = host.save_bot(replacement).await?;
    assert_ne!(reply.snapshot.bots[0].id, original.id);
    fixture.shutdown().await?;
    Ok(())
}

#[tokio::test]
async fn delete_bot_recovers_an_interruption_after_the_config_move() -> Result<()> {
    let fixture = Fixture::new().await?;
    let original = fixture.host.runtime.read_bots().await?.bots.remove(0);
    let paths = &fixture.bots.inner.paths;
    let bot_dir = paths.bot_dir(&original.id);
    fixture.shutdown().await?;
    // Fixture::new creates a disabled bot with Clear already settled. Reproduce
    // the disk boundary just after the deletion move, before erasing its payload.
    let marker = bot_dir.join(DELETED_CONFIG);
    pl_tool::workspace::move_owned_path(&bot_dir.join("config.toml"), &marker)?;
    assert!(std::fs::metadata(&marker)?.len() > 0);
    let reopened = fixture.host.reopen(paths.home()).await?;
    let snapshot = reopened.runtime.read_bots().await?;
    assert!(snapshot.bots.is_empty() && snapshot.pending_credential_operations.is_empty());
    assert_eq!(std::fs::metadata(marker)?.len(), 0);
    let replacement = reopened
        .runtime
        .save_bot(save_request(
            &fixture.workspace_id,
            "reconnect-after-move",
            ORIGINAL_APP,
            "synthetic-recovered-secret",
        ))
        .await?;
    assert_ne!(replacement.snapshot.bots[0].id, original.id);
    reopened.runtime.shutdown_runtime().await?;
    Ok(())
}

#[tokio::test]
async fn delete_bot_leaves_in_flight_send_to_its_ledger_and_prevents_later_segments() -> Result<()>
{
    let fixture = Fixture::new().await?;
    let mut peer = FeishuPeer::start().await?;
    let control = peer.control();
    let mut policy = EndpointPolicy::production()?;
    policy.open_api = url::Url::parse(peer.origin())?;
    policy.accounts = policy.open_api.clone();
    let http = FeishuHttp::with_transport(
        policy,
        Duration::from_secs(15),
        Arc::new(LocalResourceFiles),
    )?;
    let mut runtime = ConnectorManager::new(
        fixture.bots.inner.paths.clone(),
        fixture.bots.inner.config.clone(),
        fixture.bots.inner.events.clone(),
    )?;
    Arc::get_mut(&mut runtime.inner)
        .expect("unpublished runtime")
        .http = http;
    let saved = runtime
        .save_bot(
            save_request(
                &fixture.workspace_id,
                "seed-in-flight-send",
                DEFAULT_APP_ID,
                DEFAULT_APP_SECRET,
            ),
            "synthetic-owner",
        )
        .await?;
    let bot = saved.snapshot.bots[0].clone();
    let managed = runtime.managed(&bot.id).await?;
    managed
        .store
        .observe_direct(DIRECT_CHAT_ID, Some(TRUSTED_USER_OPEN_ID), None)
        .await?;
    control.hang_send().await;
    let sender = runtime.clone();
    let bot_id = bot.id.clone();
    let mut send = tokio::spawn(async move {
        sender
            .send_message(
                "in-flight-send".into(),
                bot_id,
                DIRECT_CHAT_ID.into(),
                "synthetic line\n".repeat(3_000),
                "synthetic-owner",
            )
            .await
    });
    let accepted = async {
        while !control
            .snapshot_report()
            .await
            .calls
            .iter()
            .any(|call| call.kind == Some(CallKind::MessageSend) && call.accepted)
        {
            tokio::task::yield_now().await;
        }
    };
    tokio::select! {
        result = &mut send => anyhow::bail!("send ended before the peer accepted it: {result:?}"),
        result = tokio::time::timeout(Duration::from_secs(5), accepted) => result?,
    }

    let deletion = runtime
        .delete_bot(
            "delete-with-send".into(),
            bot.id,
            bot.config_revision,
            "synthetic-owner",
        )
        .await;
    control.release_send().await;
    let sent = send.await??;
    assert!(deletion?.receipt.durable);
    assert_eq!(sent.status, BotSendStatus::Partial);
    assert_eq!(sent.segments[0].status, BotSendStatus::Succeeded);
    assert_eq!(sent.segments[1].status, BotSendStatus::Rejected);
    let ledger = managed.store.load_send("in-flight-send").await?.unwrap();
    assert_eq!(ledger.status, SendRecordStatus::Partial);
    assert_eq!(ledger.platform_message_ids.len(), 1);
    let report = peer.shutdown().await?;
    assert_eq!(
        report
            .calls
            .iter()
            .filter(|call| call.kind == Some(CallKind::MessageSend))
            .count(),
        1
    );
    report.verify()?;
    runtime.shutdown().await?;
    fixture.shutdown().await?;
    Ok(())
}
