//! HistoryStore SQLite invariants. These tests open the store directly and do not
//! start a Studio runtime, model provider, or ACP process.
use any_agent::thread::current::RuntimeEpoch;
use anyhow::{Context, Result};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use pl_studio_runtime::history::*;
use pl_studio_runtime::resource_store::{
    FileResourceStore, ResourceReference, spill_oversized_json_leaves,
};
use pl_studio_runtime::{ChatActiveStatus, ChatTerminalOutcome};
use sea_orm::{ConnectionTrait, Database, DatabaseBackend, DatabaseConnection, Statement};
use serde_json::{Map, Value, json};
use std::path::Path;

fn publish_fixture(
    event: &mut HistoryEvent,
    resources: &FileResourceStore,
    envelope: EventPayloadEnvelope,
) -> Result<()> {
    let mut payload = serde_json::to_value(envelope)?;
    spill_oversized_json_leaves(&mut payload, resources)?;
    event.payload_schema = EVENT_SCHEMA.into();
    event.payload_json = serde_json::to_string(&payload)?;
    Ok(())
}

fn reference(value: &Value) -> Result<ResourceReference> {
    Ok(serde_json::from_value(value.clone())?)
}

async fn resource_bytes(
    resources: &FileResourceStore,
    resource: &ResourceReference,
) -> Result<Vec<u8>> {
    use any_agent::context::ResourceReader as _;
    Ok(resources
        .read(resource.clone(), tokio_util::sync::CancellationToken::new())
        .await?
        .to_vec())
}

async fn field_bytes(resources: &FileResourceStore, value: &Value) -> Result<Vec<u8>> {
    if let Some(text) = value.as_str() {
        return Ok(text.as_bytes().to_vec());
    }
    resource_bytes(resources, &reference(value)?).await
}

async fn binary_window(
    resources: &FileResourceStore,
    resource: &ResourceReference,
    offset: u64,
    max: usize,
) -> Result<Vec<u8>> {
    let window = resources.read_range(resource, offset, max).await?;
    assert_eq!(window.offset, offset);
    Ok(STANDARD.decode(window.bytes_base64.context("binary resource")?)?)
}

fn demand() -> HistoryDemand {
    HistoryDemand::default()
}

fn event_meta(id: &str, active: bool) -> HistoryEventMeta {
    HistoryEventMeta {
        entity_id: id.into(),
        entity_kind: HistoryEntityKind::Text,
        delivery: HistoryDelivery::Foreground,
        state: if active {
            HistoryEntityState::KnownActive {
                status: ChatActiveStatus::Running,
            }
        } else {
            HistoryEntityState::KnownTerminal {
                outcome: ChatTerminalOutcome::Completed,
            }
        },
        started_at: Some(10),
        finished_at: (!active).then_some(20),
        text_channel: Some(ThreadTextChannel::Final),
        model_recovery: None,
        single_visibility: None,
        presentation_contract: None,
        source_order: None,
        content_present: Some(true),
        wait: None,
        tool: None,
    }
}

fn single(id: &str, run: RuntimeEpoch, resources: &FileResourceStore, body: &[u8]) -> HistoryEvent {
    let mut event = HistoryEvent::new(
        id,
        HistoryEventKind::TextCompleted,
        HistoryTimelineRole::Boundary,
        20,
    );
    let meta = event_meta(id, false);
    let source = HistorySource::ForegroundTurn {
        turn_id: "turn-a".into(),
    };
    event.run_id = Some(run.to_string());
    event.attempt_id = Some(uuid::Uuid::new_v4().to_string());
    event.entity_id = Some(id.into());
    event.turn_id = Some("turn-a".into());
    event.source = Some(source);
    event.original = Some(HistoryOriginalInfo {
        query_class: "conversation".into(),
        parent_id: None,
        original_kind: meta.entity_kind,
        tool_name: None,
    });
    let text = if let Ok(text) = std::str::from_utf8(body) {
        json!(text)
    } else {
        json!(
            resources
                .store_bytes_if_non_empty(body, "application/octet-stream")
                .expect("publish binary fixture")
                .expect("nonempty fixture")
        )
    };
    let envelope = EventPayloadEnvelope {
        head: None,
        contract: EVENT_SCHEMA.into(),
        item_type: "text".into(),
        meta,
        data: serde_json::json!({ "channel": "final" }),
        fields: Map::from_iter([("text".into(), text)]),
        receipt_ref: None,
        source_order: None,
        turn_id: Some("turn-a".into()),
        captured_at: None,
    };
    publish_fixture(&mut event, resources, envelope).expect("prepare test envelope");
    event
}

#[allow(clippy::too_many_arguments)]
fn work_tool_event(
    event_id: &str,
    kind: HistoryEventKind,
    recorded_at: i64,
    run_id: &str,
    turn_id: Option<&str>,
    call_id: &str,
    tool_name: &str,
    entity_id: &str,
    meta: HistoryEventMeta,
    data: serde_json::Value,
    fields: Map<String, Value>,
    resources: &FileResourceStore,
) -> Result<HistoryEvent> {
    let mut event = HistoryEvent::new(event_id, kind, HistoryTimelineRole::Work, recorded_at);
    event.occurred_at = Some(recorded_at);
    event.run_id = Some(run_id.to_owned());
    event.turn_id = turn_id.map(str::to_owned);
    event.call_id = Some(call_id.to_owned());
    event.entity_id = Some(entity_id.to_owned());
    event.tool_name = Some(tool_name.to_owned());
    event.source = turn_id.map(|turn| HistorySource::ForegroundTurn {
        turn_id: turn.to_owned(),
    });
    let envelope = EventPayloadEnvelope {
        head: Some(pl_studio_runtime::history::EventDisplayHead {
            status: data
                .pointer("/state/kind")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("running")
                .into(),
            preview: None,
        }),
        contract: EVENT_SCHEMA.into(),
        item_type: "tool".into(),
        meta,
        data,
        fields,
        receipt_ref: None,
        source_order: None,
        turn_id: turn_id.map(str::to_owned),
        captured_at: None,
    };
    publish_fixture(&mut event, resources, envelope)?;
    Ok(event)
}
async fn raw(path: &Path) -> Result<DatabaseConnection> {
    let path = path.to_path_buf();
    let mut options = sea_orm::ConnectOptions::new("sqlite:");
    options.map_sqlx_sqlite_opts(move |options| {
        options
            .filename(&path)
            .foreign_keys(true)
            .create_if_missing(true)
    });
    Ok(Database::connect(options).await?)
}

#[tokio::test]
async fn committed_pages_share_fixed_cuts_and_immutable_body_ranges() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let resources = FileResourceStore::new(temp.path().join("resources"));
    std::fs::write(temp.path().join("current.json"), b"not current JSON")?;
    let store = HistoryStore::open(
        temp.path().join("history.sqlite"),
        "history",
        HistoryLimits::default(),
    )
    .await?;
    let reader = store.reader();
    let run = RuntimeEpoch::new();
    let bytes: Vec<_> = (0..150_002).map(|index| (index % 251) as u8).collect();
    let first = single("first", run, &resources, &bytes);
    store.accept_batch(std::slice::from_ref(&first)).await?;
    let cut = reader.capture().await?;
    let before = reader
        .timeline_page(Some(cut.clone()), None, demand())
        .await?;
    assert_eq!(before.entries.len(), 1);
    let body = reference(&decode_event_envelope(&first.to_record())?.fields["text"])?;
    assert_eq!(
        reader.timeline_resource(body.id()).await?,
        Some(body.clone())
    );
    assert_eq!(
        binary_window(&resources, &body, 65_530, 40).await?,
        bytes[65_530..65_570]
    );
    assert_eq!(
        binary_window(&resources, &body, 0, 65_537).await?.len(),
        65_536
    );
    let other = resources
        .store_bytes_if_non_empty(b"unreferenced bytes", "text/plain")?
        .context("unreferenced resource")?;
    assert!(reader.timeline_resource(other.id()).await?.is_none());
    let changed = HistoryEvent::new(
        "first-status",
        HistoryEventKind::TurnChanged,
        HistoryTimelineRole::Hidden,
        50,
    );
    store
        .accept_batch(&[changed, single("second", run, &resources, b"next")])
        .await?;
    assert_eq!(
        reader
            .timeline_page(Some(cut.clone()), None, demand())
            .await?,
        before
    );
    store.flush().await?;
    assert_eq!(
        reader.timeline_page(Some(cut), None, demand()).await?,
        before
    );
    assert_eq!(
        binary_window(&resources, &body, 149_990, 64).await?,
        bytes[149_990..]
    );
    let original = reader
        .events_page(
            HistoryEventsQuery::Originals {
                scope: ChatScope::conversation(None),
            },
            None,
            None,
            demand(),
        )
        .await?;
    assert_eq!(original.entries.len(), 2);
    let detail = reader.read_event("first".into(), demand()).await?;
    assert_eq!(decode_event_envelope(&detail)?.item_type, "text");
    assert_eq!(
        field_bytes(&resources, &decode_event_envelope(&detail)?.fields["text"]).await?,
        bytes
    );
    reader.close().await;
    store.close().await?;
    Ok(())
}

#[tokio::test]
async fn fixed_main_member_and_turn_pages_survive_terminal_changes_and_rollback() -> Result<()> {
    let directory = tempfile::tempdir()?;
    let resources = FileResourceStore::new(directory.path().join("resources"));
    let store = HistoryStore::open(
        directory.path().join("history.sqlite"),
        "fixed-pages",
        HistoryLimits::default(),
    )
    .await?;
    let reader = store.reader();
    let run = RuntimeEpoch::new();
    let mut member_meta = event_meta("member", true);
    member_meta.entity_kind = HistoryEntityKind::ToolCall;
    member_meta.text_channel = None;
    member_meta.tool = Some(HistoryToolIdentity {
        call_id: "call".into(),
        name: "lookup".into(),
    });
    let member_start = work_tool_event(
        "member-start",
        HistoryEventKind::ToolCalled,
        10,
        &run.to_string(),
        Some("turn-a"),
        "call",
        "lookup",
        "member",
        member_meta.clone(),
        serde_json::json!({
            "invocation": { "toolCallId": "call", "name": "lookup" },
            "state": { "kind": "running" }
        }),
        Map::new(),
        &resources,
    )?;
    let mut turn = HistoryTurnHead {
        turn_id: "turn-a".into(),
        input_id: Some("input-a".into()),
        run_id: Some(run.to_string()),
        state: HistoryTurnState::Running,
        phase: None,
        context_disposition: pl_studio_runtime::ThreadContextDisposition::Active,
        queued_at: Some(9),
        started_at: Some(10),
        finished_at: None,
        updated_at: 10,
        detail_event_id: None,
    };
    let turn_event = |id: &str, kind: HistoryEventKind, head: HistoryTurnHead, anchor: bool| {
        let mut event = HistoryEvent::new(id, kind, HistoryTimelineRole::Hidden, head.updated_at);
        event.run_id = Some(run.to_string());
        event.turn_id = Some("turn-a".into());
        event.row_scope = Some(HistoryBusinessRowScope::Turn);
        event.row_key = Some("turn:turn-a".into());
        event.is_anchor = anchor;
        event.payload_schema = "anywork.turn/1".into();
        event.payload_json = serde_json::json!({ "head": head }).to_string();
        event
    };
    store
        .accept_batch(&[
            member_start,
            turn_event(
                "turn-start",
                HistoryEventKind::TurnStarted,
                turn.clone(),
                true,
            ),
        ])
        .await?;
    let cut = reader.capture().await?;
    let main = reader
        .timeline_page(Some(cut.clone()), None, demand())
        .await?;
    assert!(main.entries.is_empty());
    assert!(main.has_folded_before_oldest);
    let members = reader
        .work_range_page(None, None, Some(cut.clone()), None, demand())
        .await?;
    assert_eq!(members.events.len(), 1);
    let turns = reader.turns_page(Some(cut.clone()), None, demand()).await?;

    member_meta.state = HistoryEntityState::KnownTerminal {
        outcome: ChatTerminalOutcome::Completed,
    };
    member_meta.finished_at = Some(30);
    let member_end = work_tool_event(
        "member-end",
        HistoryEventKind::ToolCompleted,
        30,
        &run.to_string(),
        Some("turn-a"),
        "call",
        "lookup",
        "member",
        member_meta,
        serde_json::json!({
            "invocation": { "toolCallId": "call", "name": "lookup" },
            "state": { "kind": "succeeded" }
        }),
        Map::new(),
        &resources,
    )?;
    turn.state = HistoryTurnState::Completed;
    turn.finished_at = Some(30);
    turn.updated_at = 30;
    let ended = turn_event("turn-end", HistoryEventKind::TurnEnded, turn.clone(), false);
    turn.context_disposition = pl_studio_runtime::ThreadContextDisposition::RolledBack;
    turn.updated_at = 40;
    store
        .accept_batch(&[
            member_end,
            ended,
            turn_event("rollback", HistoryEventKind::TurnRolledBack, turn, false),
        ])
        .await?;
    store.flush().await?;

    assert_eq!(
        reader
            .timeline_page(Some(cut.clone()), None, demand())
            .await?,
        main
    );
    assert_eq!(
        reader
            .work_range_page(None, None, Some(cut.clone()), None, demand(),)
            .await?,
        members
    );
    assert_eq!(reader.turns_page(Some(cut), None, demand()).await?, turns);
    let latest_main = reader.timeline_page(None, None, demand()).await?;
    assert!(latest_main.entries.is_empty());
    assert!(latest_main.has_folded_before_oldest);
    let latest_members = reader
        .work_range_page(None, None, None, None, demand())
        .await?;
    assert_eq!(latest_members.events.len(), 2);
    assert_eq!(
        latest_members.events[1].kind,
        HistoryEventKind::ToolCompleted
    );
    let latest_turns = reader.turns_page(None, None, demand()).await?;
    assert!(matches!(
        &latest_turns.entries[0].head,
        HistoryBusinessRowHead::Turn(head)
            if head.context_disposition == pl_studio_runtime::ThreadContextDisposition::RolledBack
    ));
    reader.close().await;
    store.close().await?;
    Ok(())
}

#[tokio::test]
async fn event_retries_are_exact_and_sql_enforces_immutable_facts() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let resources = FileResourceStore::new(temp.path().join("resources"));
    let path = temp.path().join("history.sqlite");
    let store = HistoryStore::open(&path, "immutability", HistoryLimits::default()).await?;
    let event = single("idempotent", RuntimeEpoch::new(), &resources, b"retained");
    let first = store.accept_batch(std::slice::from_ref(&event)).await?;
    assert_eq!(
        store.accept_batch(std::slice::from_ref(&event)).await?,
        first
    );
    let mut inline_conflict = event.clone();
    let mut original: serde_json::Value = serde_json::from_str(&event.payload_json)?;
    original["text"] = "changed!".into();
    inline_conflict.payload_json = original.to_string();
    assert!(matches!(
        store.accept_batch(&[inline_conflict.clone()]).await,
        Err(HistoryError::Conflict(_))
    ));
    let big_event = single(
        "idempotent-big",
        RuntimeEpoch::new(),
        &resources,
        &vec![b'x'; 40_000],
    );
    let big_seq = store.accept_batch(std::slice::from_ref(&big_event)).await?;
    let mut big_conflict = big_event.clone();
    let different = resources
        .store_bytes_if_non_empty(&vec![b'y'; 40_000], "text/plain")?
        .context("different text")?;
    let mut envelope = decode_event_envelope(&big_conflict.to_record())?;
    envelope.fields.insert("text".into(), json!(different));
    big_conflict.payload_json = serde_json::to_string(&envelope)?;
    assert!(matches!(
        store.accept_batch(&[big_conflict.clone()]).await,
        Err(HistoryError::Conflict(_))
    ));
    store.flush().await?;
    assert_eq!(store.accept_batch(&[event]).await?, first);
    assert_eq!(store.accept_batch(&[big_event]).await?, big_seq);
    assert!(matches!(
        store.accept_batch(&[inline_conflict]).await,
        Err(HistoryError::Conflict(_))
    ));
    assert!(matches!(
        store.accept_batch(&[big_conflict]).await,
        Err(HistoryError::Conflict(_))
    ));
    let db = raw(&path).await?;
    for sql in [
        "UPDATE history_events SET recorded_at=0",
        "DELETE FROM history_events",
        "UPDATE history_bodies SET byte_length=0",
        "DELETE FROM history_bodies",
    ] {
        assert!(db.execute_unprepared(sql).await.is_err(), "{sql}");
    }
    db.close().await?;
    store.close().await?;
    Ok(())
}

#[tokio::test]
async fn failed_transaction_rolls_back_and_corrupt_resources_are_not_eof() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let resources = FileResourceStore::new(temp.path().join("resources"));
    let path = temp.path().join("history.sqlite");
    let store = HistoryStore::open(&path, "failure", HistoryLimits::default()).await?;
    let reader = store.reader();
    let db = raw(&path).await?;
    db.execute_unprepared("CREATE TRIGGER reject_test_write BEFORE INSERT ON history_events WHEN NEW.event_id='retained' BEGIN SELECT RAISE(ABORT,'injected database failure'); END;").await?;
    let event = single(
        "retained",
        RuntimeEpoch::new(),
        &resources,
        &b"original".repeat(5000),
    );
    let first = HistoryEvent::new(
        "prefix",
        HistoryEventKind::RunStarted,
        HistoryTimelineRole::Hidden,
        1,
    );
    let body = reference(&decode_event_envelope(&event.to_record())?.fields["text"])?;
    let batch = [first, event];
    assert!(store.accept_batch(&batch).await.is_err());
    assert!(reader.timeline_resource(body.id()).await?.is_none());
    assert_eq!(reader.head().await?, 0);
    db.execute_unprepared("DROP TRIGGER reject_test_write")
        .await?;
    assert_eq!(store.accept_batch(&batch).await?, [1, 2]);
    assert_eq!(reader.head().await?, 2);
    assert_eq!(
        reader.timeline_resource(body.id()).await?,
        Some(body.clone())
    );
    let hash = body
        .id()
        .strip_prefix(pl_studio_runtime::resource_store::RESOURCE_ID_PREFIX)
        .context("resource key")?;
    let path = temp.path().join("resources").join(hash);
    let first = resources.read_range(&body, 0, 64).await?;
    assert_eq!(first.text, Some("original".repeat(8)));
    std::fs::OpenOptions::new()
        .write(true)
        .open(&path)?
        .set_len(body.byte_len() - 1)?;
    assert!(resources.read_range(&body, 0, 64).await.is_err());
    db.close().await?;
    reader.close().await;
    store.close().await?;
    Ok(())
}

#[tokio::test]
async fn large_wait_targets_are_preserved_in_a_deferred_body_and_dividers_split_work_ranges()
-> Result<()> {
    let temp = tempfile::tempdir()?;
    let resources = FileResourceStore::new(temp.path().join("resources"));
    let store = HistoryStore::open(
        temp.path().join("h.sqlite"),
        "wait",
        HistoryLimits::default(),
    )
    .await?;
    let run = RuntimeEpoch::new();
    let reader = store.reader();
    let targets = (0..2000)
        .map(|index| {
            pl_studio_runtime::ThreadWaitTarget::new(
                format!("task-{index}"),
                Some("terminal".into()),
                None,
                None,
            )
        })
        .collect();
    let presentation = pl_studio_runtime::ThreadWaitPresentation::new(
        pl_studio_runtime::ThreadWaitIntent::Events {
            targets,
            timeout_ms: 3000,
        },
        pl_studio_runtime::ThreadWaitState::Waiting,
        None,
    );
    let expected = serde_json::to_vec(&presentation)?;
    assert!(expected.len() > 32 * 1024);
    let mut head = event_meta("wait", true);
    head.entity_kind = HistoryEntityKind::ToolCall;
    head.text_channel = None;
    head.tool = Some(HistoryToolIdentity {
        call_id: "wait-call".into(),
        name: "wait_events".into(),
    });
    head.wait = Some(HistoryWaitHead::Deferred {
        intent: HistoryWaitIntentHead::Events {
            target_count: 2_000,
            timeout_ms: 20_000,
        },
        state: pl_studio_runtime::ThreadWaitState::Waiting,
        messages_ready: None,
        presentation: resources
            .store_bytes_if_non_empty(&expected, "application/json")?
            .context("large wait")?,
    });
    let wait_start = work_tool_event(
        "wait-start",
        HistoryEventKind::ToolCalled,
        1,
        &run.to_string(),
        Some("turn-a"),
        "wait-call",
        "wait_events",
        "wait",
        head,
        serde_json::json!({
            "invocation": { "toolCallId": "wait-call", "name": "wait_events" },
            "state": { "kind": "running" }
        }),
        Map::new(),
        &resources,
    )?;
    let separator = single("separator", run, &resources, b"divider");
    store.accept_batch(&[wait_start, separator]).await?;

    let page = reader.timeline_page(None, None, demand()).await?;
    assert_eq!(page.entries.len(), 1);
    assert_eq!(page.entries[0].event.event_id, "separator");
    assert!(page.has_folded_before_oldest);
    let work = reader
        .work_range_page(
            None,
            Some(page.entries[0].event.seq),
            Some(page.cut.clone()),
            None,
            demand(),
        )
        .await?;
    assert_eq!(work.events.len(), 1);
    let observed = decode_event_envelope(&work.events[0])?;
    let HistoryWaitHead::Deferred {
        presentation: reference,
        ..
    } = observed.meta.wait.context("deferred wait")?
    else {
        anyhow::bail!("large wait was not externalized");
    };
    let actual = resource_bytes(&resources, &reference).await?;
    assert_eq!(actual, expected);

    let invalid = HistoryEvent::new(
        "",
        HistoryEventKind::ToolCalled,
        HistoryTimelineRole::Work,
        3,
    );
    assert!(matches!(
        store.accept_batch(&[invalid]).await,
        Err(HistoryError::InvalidEvent(_))
    ));
    reader.close().await;
    store.close().await?;
    Ok(())
}

#[tokio::test]
async fn budgets_and_authenticated_cursors_preserve_the_unreturned_candidate() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let resources = FileResourceStore::new(temp.path().join("resources"));
    let store = HistoryStore::open(
        temp.path().join("h.sqlite"),
        "pages",
        HistoryLimits::default(),
    )
    .await?;
    let reader = store.reader();
    let run = RuntimeEpoch::new();
    store
        .accept_batch(
            &(0..5)
                .map(|index| single(&format!("row-{index}"), run, &resources, b"body"))
                .collect::<Vec<_>>(),
        )
        .await?;
    let cut = reader.capture().await?;
    let complete = reader
        .timeline_page(Some(cut.clone()), None, demand())
        .await?;
    let exact = reader
        .timeline_page(
            Some(cut.clone()),
            None,
            HistoryDemand {
                max_rows: 64,
                max_bytes: serde_json::to_vec(&complete)?.len() as u32,
            },
        )
        .await?;
    assert_eq!(
        exact, complete,
        "a proven final page must not reserve a phantom cursor"
    );
    let one = reader
        .timeline_page(
            Some(cut.clone()),
            None,
            HistoryDemand {
                max_rows: 1,
                max_bytes: 65_536,
            },
        )
        .await?;
    let budget = serde_json::to_vec(&one)?.len() as u32 + 8;
    let mut next = None;
    let mut ids = Vec::new();
    loop {
        let page = reader
            .timeline_page(
                Some(cut.clone()),
                next.take(),
                HistoryDemand {
                    max_rows: 5,
                    max_bytes: budget,
                },
            )
            .await?;
        assert!(serde_json::to_vec(&page)?.len() <= budget as usize);
        ids.extend(page.entries.into_iter().map(|entry| entry.event.event_id));
        next = page.next;
        if next.is_none() {
            break;
        }
    }
    assert_eq!(
        ids,
        (0..5)
            .rev()
            .map(|index| format!("row-{index}"))
            .collect::<Vec<_>>()
    );
    assert!(matches!(
        reader
            .timeline_page(
                Some(cut.clone()),
                None,
                HistoryDemand {
                    max_rows: 1,
                    max_bytes: 1
                }
            )
            .await,
        Err(HistoryError::InvalidDemand(_))
    ));
    let token = one.next.unwrap();
    assert!(matches!(
        reader
            .work_range_page(Some(999), None, None, Some(token.clone()), demand())
            .await,
        Err(HistoryError::InvalidCursor)
    ));
    let mut altered = token.into_bytes();
    altered[10] ^= 1;
    assert!(matches!(
        reader
            .timeline_page(None, Some(String::from_utf8(altered).unwrap()), demand())
            .await,
        Err(HistoryError::InvalidCursor)
    ));
    let other_reader = store.reader();
    assert!(matches!(
        other_reader.timeline_page(Some(cut), None, demand()).await,
        Err(HistoryError::InvalidCursor)
    ));
    other_reader.close().await;
    let long_call_id = "c".repeat(14_000);
    let mut long_events = Vec::new();
    for id in ["long-first", "long-second"] {
        let mut event = HistoryEvent::new(
            id,
            HistoryEventKind::ToolCalled,
            HistoryTimelineRole::Work,
            1,
        );
        event.call_id = Some(long_call_id.clone());
        long_events.push(event);
    }
    store.accept_batch(&long_events).await?;
    let query = HistoryEventsQuery::Call {
        call_id: long_call_id,
    };
    let request = HistoryDemand {
        max_rows: 1,
        max_bytes: 1_048_576,
    };
    let first = reader
        .events_page(query.clone(), None, None, request)
        .await?;
    let next = first
        .next
        .expect("full long-identity page must have a cursor");
    assert!(next.len() > 16 * 1024);
    let second = reader.events_page(query, None, Some(next), request).await?;
    assert_eq!(second.entries[0].event_id, "long-first");
    reader.close().await;
    store.close().await?;
    Ok(())
}

#[tokio::test]
async fn atomic_tool_stages_across_divider_keep_call_id_and_work_ranges() -> Result<()> {
    for (outcome, observed_output) in [
        (
            ChatTerminalOutcome::Completed,
            b"completely different final".as_slice(),
        ),
        (
            ChatTerminalOutcome::Cancelled,
            b"interrupted prefix without a final result".as_slice(),
        ),
    ] {
        let temp = tempfile::tempdir()?;
        let resources = FileResourceStore::new(temp.path().join("resources"));
        let store = HistoryStore::open(
            temp.path().join("h.sqlite"),
            "groups",
            HistoryLimits::default(),
        )
        .await?;
        let run = RuntimeEpoch::new();
        let reader = store.reader();
        let mut tool_meta = event_meta("tool", true);
        tool_meta.entity_kind = HistoryEntityKind::ToolCall;
        tool_meta.text_channel = None;
        tool_meta.tool = Some(HistoryToolIdentity {
            call_id: "attempt-scoped-call".into(),
            name: "terminal".into(),
        });
        let start = work_tool_event(
            "tool-start",
            HistoryEventKind::ToolCalled,
            10_000,
            &run.to_string(),
            Some("turn-a"),
            "attempt-scoped-call",
            "terminal",
            "tool",
            tool_meta.clone(),
            serde_json::json!({
                "invocation": { "toolCallId": "attempt-scoped-call", "name": "terminal" },
                "state": { "kind": "running" }
            }),
            Map::new(),
            &resources,
        )?;
        store.accept_batch(&[start]).await?;
        assert_eq!(
            reader
                .events_page(
                    HistoryEventsQuery::Turn {
                        turn_id: "turn-a".into()
                    },
                    None,
                    None,
                    demand()
                )
                .await?
                .entries[0]
                .event_id,
            "tool-start"
        );

        let divider = single("text", run, &resources, b"visible text");
        store.accept_batch(&[divider]).await?;
        let old_cut = reader.capture().await?;

        tool_meta.state = HistoryEntityState::KnownTerminal { outcome };
        tool_meta.finished_at = Some(15_000);
        let end = work_tool_event(
            "tool-end",
            HistoryEventKind::ToolCompleted,
            15_000,
            &run.to_string(),
            Some("turn-a"),
            "attempt-scoped-call",
            "terminal",
            "tool",
            tool_meta,
            serde_json::json!({
                "invocation": { "toolCallId": "attempt-scoped-call", "name": "terminal" },
                "state": { "kind": if outcome == ChatTerminalOutcome::Completed { "succeeded" } else { "cancelled" } }
            }),
            Map::from_iter([(
                "result".into(),
                json!(std::str::from_utf8(observed_output)?),
            )]),
            &resources,
        )?;
        store.accept_batch(&[end]).await?;
        store.flush().await?;

        let timeline = reader.timeline_page(None, None, demand()).await?;
        assert_eq!(timeline.entries.len(), 1);
        let div = &timeline.entries[0].event;
        assert_eq!(div.event_id, "text");
        assert!(timeline.entries[0].has_folded_after);
        assert!(timeline.has_folded_before_oldest);

        let old_work = reader
            .work_range_page(
                None,
                Some(div.seq),
                Some(timeline.cut.clone()),
                None,
                demand(),
            )
            .await?;
        assert_eq!(old_work.events.len(), 1);
        assert_eq!(old_work.events[0].event_id, "tool-start");

        let new_work = reader
            .work_range_page(
                Some(div.seq),
                None,
                Some(timeline.cut.clone()),
                None,
                demand(),
            )
            .await?;
        assert_eq!(new_work.events.len(), 1);
        assert_eq!(new_work.events[0].event_id, "tool-end");
        assert_eq!(
            Some(
                field_bytes(
                    &resources,
                    &decode_event_envelope(&new_work.events[0])?.fields["result"]
                )
                .await?
            ),
            Some(observed_output.to_vec())
        );

        let by_call = reader
            .events_page(
                HistoryEventsQuery::Call {
                    call_id: "attempt-scoped-call".into(),
                },
                None,
                None,
                demand(),
            )
            .await?;
        assert_eq!(
            by_call
                .entries
                .iter()
                .map(|e| e.event_id.as_str())
                .collect::<Vec<_>>(),
            vec!["tool-end", "tool-start"]
        );

        assert_eq!(
            reader
                .timeline_page(Some(old_cut), None, demand())
                .await?
                .entries
                .len(),
            1
        );
        reader.close().await;
        store.close().await?;
    }
    Ok(())
}

#[tokio::test]
async fn source_composite_identity_and_close_do_not_share_query_consumption() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let resources = FileResourceStore::new(temp.path().join("resources"));
    let path = temp.path().join("h.sqlite");
    let store = HistoryStore::open(&path, "queries", HistoryLimits::default()).await?;
    let reader = store.reader();
    let after = reader.capture().await?;
    let waiting = reader.clone();
    let task = tokio::spawn(async move { waiting.wait_changed(after).await });
    let run = RuntimeEpoch::new();
    let mut events = Vec::new();
    for source in ["a", "b"] {
        let mut event = single(source, run, &resources, b"data");
        let source = HistorySource::InboxMessage {
            source_id: source.into(),
            message_id: "same-message".into(),
        };
        event.source = Some(source);
        events.push(event);
    }
    store.accept_batch(&events).await?;
    let cut = task.await.unwrap()?;
    let page = reader
        .events_page(
            HistoryEventsQuery::Source {
                source: HistorySource::InboxMessage {
                    source_id: "a".into(),
                    message_id: "same-message".into(),
                },
            },
            Some(cut.clone()),
            None,
            demand(),
        )
        .await?;
    assert_eq!(page.entries.len(), 1);
    assert_eq!(page.entries[0].event_id, "a");
    let old_cut = cut.clone();
    let waiter = reader.clone();
    let pending = tokio::spawn(async move { waiter.wait_changed(cut).await });
    reader.close().await;
    assert!(matches!(pending.await.unwrap(), Err(HistoryError::Closed)));
    assert_eq!(
        store
            .reader()
            .timeline_page(None, None, demand())
            .await?
            .entries
            .len(),
        2
    );
    store.close().await?;
    // A newly opened owner and reader reject old signed cuts.
    let reopened = HistoryStore::open(&path, "queries", HistoryLimits::default()).await?;
    let new_reader = reopened.reader();
    assert_eq!(
        new_reader
            .timeline_page(None, None, demand())
            .await?
            .entries
            .len(),
        2
    );
    assert!(matches!(
        new_reader
            .timeline_page(Some(old_cut), None, demand())
            .await,
        Err(HistoryError::InvalidCursor)
    ));
    new_reader.close().await;
    reopened.close().await?;
    Ok(())
}

#[tokio::test]
async fn schema25_upgrade_preserves_backup_and_large_body_bytes_without_copying_chunks()
-> Result<()> {
    use sea_orm::TransactionTrait;
    use sha2::Digest;

    let temp = tempfile::tempdir()?;
    let resources = FileResourceStore::new(temp.path().join("resources"));
    let source_path = temp.path().join("v25.sqlite");
    let source_db = raw(&source_path).await?;
    source_db
        .execute_unprepared(include_str!("../../src/history/upgrade/schema_v25.sql"))
        .await?;
    source_db
        .execute_unprepared(
            "CREATE TABLE IF NOT EXISTS seaql_migrations (version TEXT PRIMARY KEY NOT NULL, applied_at INTEGER NOT NULL);\
             INSERT INTO seaql_migrations(version, applied_at) VALUES('m20261116_000001_append_only_history', 1);",
        )
        .await?;
    let database_id = uuid::Uuid::new_v4().to_string();
    let body_id = uuid::Uuid::new_v4().to_string();
    let payload = b"preserved binary original".repeat(7000);
    let digest = sha2::Sha256::digest(&payload).to_vec();

    let tx = source_db.begin().await?;
    tx.execute_raw(Statement::from_sql_and_values(
        DatabaseBackend::Sqlite,
        "INSERT INTO history_store_meta(singleton,schema_version,database_id,thread_id) VALUES(1,25,?,'import')",
        vec![database_id.clone().into()],
    ))
    .await?;
    tx.execute_raw(Statement::from_sql_and_values(
        DatabaseBackend::Sqlite,
        "INSERT INTO history_bodies(body_id,owner_event_id,ordinal,body_key,role,byte_length,media_type,digest) VALUES(?,'original',0,'body','body',?,'application/octet-stream',?)",
        vec![
            body_id.clone().into(),
            (payload.len() as i64).into(),
            digest.into(),
        ],
    ))
    .await?;
    for (chunk_no, chunk) in payload.chunks(64 * 1024).enumerate() {
        tx.execute_raw(Statement::from_sql_and_values(
            DatabaseBackend::Sqlite,
            "INSERT INTO history_body_chunks(body_id,chunk_no,data) VALUES(?,?,?)",
            vec![
                body_id.clone().into(),
                (chunk_no as i64).into(),
                chunk.to_vec().into(),
            ],
        ))
        .await?;
    }
    tx.execute_raw(Statement::from_sql_and_values(
        DatabaseBackend::Sqlite,
        "INSERT INTO history_events(seq,event_id,kind,entity_id,is_anchor,recorded_at) VALUES(1,'original','legacy_observed','original',0,20)",
        vec![],
    ))
    .await?;
    tx.commit().await?;
    source_db.close().await?;

    let report = upgrade_history(&source_path, "import", temp.path()).await?;
    assert_eq!(report.status, UpgradeStatus::Upgraded);
    let backup = report.backup.as_ref().expect("v25 backup path");
    assert!(backup.starts_with(temp.path()));
    assert_eq!(
        backup.file_name().and_then(|name| name.to_str()),
        Some("history.v25.sqlite")
    );
    let backup_db = raw(backup).await?;
    let meta = backup_db
        .query_one_raw(Statement::from_sql_and_values(
            DatabaseBackend::Sqlite,
            "SELECT schema_version, database_id, thread_id FROM history_store_meta WHERE singleton = 1",
            vec![],
        ))
        .await?
        .expect("v25 backup meta row");
    assert_eq!(meta.try_get::<i64>("", "schema_version")?, 25);
    assert_eq!(meta.try_get::<String>("", "database_id")?, database_id);
    assert_eq!(meta.try_get::<String>("", "thread_id")?, "import");
    let event_count = backup_db
        .query_one_raw(Statement::from_sql_and_values(
            DatabaseBackend::Sqlite,
            "SELECT COUNT(*) AS c FROM history_events WHERE event_id = 'original'",
            vec![],
        ))
        .await?
        .expect("v25 backup event count");
    assert_eq!(event_count.try_get::<i64>("", "c")?, 1);
    let chunks = backup_db
        .query_all_raw(Statement::from_sql_and_values(
            DatabaseBackend::Sqlite,
            "SELECT data FROM history_body_chunks WHERE body_id = ? ORDER BY chunk_no ASC",
            vec![body_id.clone().into()],
        ))
        .await?;
    let mut backup_payload = Vec::new();
    for row in chunks {
        backup_payload.extend(row.try_get::<Vec<u8>>("", "data")?);
    }
    assert_eq!(backup_payload, payload);
    backup_db.close().await?;

    let reopened = HistoryStore::open(&source_path, "import", HistoryLimits::default()).await?;
    let reader = reopened.reader();
    let event = reader.read_event("original".into(), demand()).await?;
    let document: Value = serde_json::from_str(&event.payload_json)?;
    let reference = reference(&document["text"])?;
    let actual = resource_bytes(&resources, &reference).await?;
    assert_eq!(actual, payload);
    assert_eq!(event.event_id, "original");
    reader.close().await;
    reopened.close().await?;
    Ok(())
}

#[tokio::test]
async fn schema26_index_derived_timeline_and_work_range_ascending_pagination() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let store = HistoryStore::open(
        dir.path().join("timeline.sqlite"),
        "schema26-timeline",
        HistoryLimits::default(),
    )
    .await?;
    let reader = store.reader();
    let run = RuntimeEpoch::new();
    let resources = FileResourceStore::new(dir.path().join("resources"));

    let make_work = |id: &str, ts: i64, call_id: &str| -> Result<HistoryEvent> {
        let entity_id = format!("tool:{call_id}");
        let mut meta = event_meta(&entity_id, false);
        meta.entity_kind = HistoryEntityKind::ToolCall;
        meta.text_channel = None;
        meta.tool = Some(HistoryToolIdentity {
            call_id: call_id.into(),
            name: "exec".into(),
        });
        work_tool_event(
            id,
            HistoryEventKind::ToolCalled,
            ts,
            &run.to_string(),
            Some("turn-1"),
            call_id,
            "exec",
            &entity_id,
            meta,
            serde_json::json!({
                "invocation": { "toolCallId": call_id, "name": "exec" },
                "state": { "kind": "running" }
            }),
            Map::new(),
            &resources,
        )
    };

    let seqs = store
        .accept_batch(&[
            make_work("w1", 10, "c1")?,
            make_work("w2", 20, "c2")?,
            single("d1", run, &resources, b"divider 1"),
            make_work("w3", 30, "c3")?,
            make_work("w4", 40, "c4")?,
            single("d2", run, &resources, b"divider 2"),
            make_work("w5", 50, "c5")?,
        ])
        .await?;
    assert_eq!(seqs, vec![1, 2, 3, 4, 5, 6, 7]);
    store.flush().await?;

    let timeline = reader.timeline_page(None, None, demand()).await?;
    assert_eq!(timeline.entries.len(), 2);
    assert_eq!(timeline.entries[0].event.event_id, "d2");
    assert!(timeline.entries[0].has_folded_after);
    assert_eq!(timeline.entries[0].tail_folded_ended_at, Some(50));
    assert_eq!(timeline.entries[1].event.event_id, "d1");
    assert!(timeline.entries[1].has_folded_after);
    assert!(timeline.has_folded_before_oldest);

    // Paginate middle folded gap (d1.seq=3, d2.seq=6) with max_rows = 1 -> seq 4 then seq 5
    let d1_seq = timeline.entries[1].event.seq;
    let d2_seq = timeline.entries[0].event.seq;
    let one_row = HistoryDemand {
        max_rows: 1,
        max_bytes: 128 * 1024,
    };
    let page1 = reader
        .work_range_page(
            Some(d1_seq),
            Some(d2_seq),
            Some(timeline.cut.clone()),
            None,
            one_row,
        )
        .await?;
    assert_eq!(page1.events.len(), 1);
    assert_eq!(page1.events[0].event_id, "w3");
    assert_eq!(page1.events[0].seq, 4);
    let page2 = reader
        .work_range_page(
            Some(d1_seq),
            Some(d2_seq),
            Some(timeline.cut),
            page1.next,
            one_row,
        )
        .await?;
    assert_eq!(page2.events.len(), 1);
    assert_eq!(page2.events[0].event_id, "w4");
    assert_eq!(page2.events[0].seq, 5);
    assert!(page2.next.is_none());

    reader.close().await;
    store.close().await?;
    Ok(())
}

#[tokio::test]
async fn product_envelope_spills_large_fields_and_preserves_original_bytes() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let resources = FileResourceStore::new(dir.path().join("resources"));
    let store = HistoryStore::open(
        dir.path().join("history.sqlite"),
        "spill",
        HistoryLimits::default(),
    )
    .await?;
    let reader = store.reader();
    let run = RuntimeEpoch::new();
    let exact = "a".repeat(32 * 1024);
    let above = "b".repeat(32 * 1024 + 1);
    let events = [
        single("inline", run, &resources, exact.as_bytes()),
        single("spilled", run, &resources, above.as_bytes()),
        single("binary", run, &resources, &[0xff, 0xfe, 0, 0x80]),
    ];
    store.accept_batch(&events).await?;
    for (id, expected, inline) in [
        ("inline", exact.as_bytes(), true),
        ("spilled", above.as_bytes(), false),
        ("binary", &[0xff, 0xfe, 0, 0x80], false),
    ] {
        let event = decode_event_envelope(&reader.read_event(id.into(), demand()).await?)?;
        let field = &event.fields["text"];
        assert_eq!(field.is_string(), inline);
        if !inline {
            let reference = reference(field)?;
            assert_eq!(
                reader.timeline_resource(reference.id()).await?,
                Some(reference)
            );
        }
        assert_eq!(field_bytes(&resources, field).await?, expected);
    }
    let large = "x".repeat(30_000);
    let other = "y".repeat(25_000);
    let third = "z".repeat(15_000);
    let mut value = json!({"content": {"large": large, "other": other, "third": third}});
    let spills = spill_oversized_json_leaves(&mut value, &resources)?;
    assert_eq!(spills.len(), 1);
    assert_eq!(reference(&value["content"]["large"])?, spills[0]);
    assert_eq!(
        field_bytes(&resources, &value["content"]["large"]).await?,
        large.as_bytes()
    );
    assert_eq!(value["content"]["other"], other);
    assert_eq!(value["content"]["third"], third);

    let mut meta = event_meta("declaration", false);
    meta.entity_kind = HistoryEntityKind::ToolCall;
    meta.text_channel = None;
    let tool = work_tool_event(
        "declaration",
        HistoryEventKind::ToolCompleted,
        10,
        &run.to_string(),
        Some("turn"),
        "discover",
        "discover_tools",
        "declaration",
        meta,
        json!({}),
        Map::new(),
        &resources,
    )?;
    let mut payload: Value = serde_json::from_str(&tool.payload_json)?;
    let declaration = json!({"properties": {
        "resourceId": {"type": "string"},
        "bytes": true,
        "mediaType": {"type": "string"}
    }});
    let ungranted = resources
        .store_bytes_if_non_empty(b"never granted by this event", "text/plain")?
        .expect("non-empty material");
    let lookalike = json!({"resourceId": "provider-file", "bytes": 5, "mediaType": "text/plain"});
    payload["toolData"] = json!({"tools": [{"outputSchema": declaration}]});
    payload["data"]["arguments"] = json!({"nested": [lookalike, ungranted]});
    let mut invalid = tool.clone();
    payload["stdoutRef"] = lookalike;
    invalid.payload_json = payload.to_string();
    let head = reader.head().await?;
    assert!(matches!(
        store.accept_batch(&[invalid]).await,
        Err(HistoryError::InvalidEvent(reason)) if reason.contains("invalid resource reference")
    ));
    assert_eq!(reader.head().await?, head);
    payload.as_object_mut().unwrap().remove("stdoutRef");
    let mut tool = tool;
    tool.payload_json = payload.to_string();
    store.accept_batch(&[tool]).await?;
    let saved = reader.read_event("declaration".into(), demand()).await?;
    let saved: Value = serde_json::from_str(&saved.payload_json)?;
    assert_eq!(saved["toolData"]["tools"][0]["outputSchema"], declaration);
    assert_eq!(saved["data"]["arguments"], payload["data"]["arguments"]);
    assert!(reader.timeline_resource(ungranted.id()).await?.is_none());
    reader.close().await;
    store.close().await?;
    Ok(())
}

#[tokio::test]
async fn schema26_open_kind_and_unknown_payload_schema_round_trip() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let store = HistoryStore::open(
        dir.path().join("open.sqlite"),
        "open-schema",
        HistoryLimits::default(),
    )
    .await?;
    let reader = store.reader();
    let mut future = HistoryEvent::new(
        "future-ev-1",
        HistoryEventKind::Other("future_tool_event".into()),
        HistoryTimelineRole::Work,
        99_000,
    );
    future.call_id = Some("call-future-1".into());
    future.tool_name = Some("brand_new_tool".into());
    future.payload_schema = "anywork.future/9".into();
    future.payload_json = r#"{"futureField":[1,2,3],"nested":{"ok":true}}"#.into();

    store.accept_batch(&[future]).await?;
    store.flush().await?;

    let timeline = reader.timeline_page(None, None, demand()).await?;
    assert!(timeline.entries.is_empty());
    assert!(timeline.has_folded_before_oldest);
    let work = reader
        .work_range_page(None, None, None, None, demand())
        .await?;
    assert_eq!(work.events.len(), 1);
    assert_eq!(
        work.events[0].kind,
        HistoryEventKind::Other("future_tool_event".into())
    );
    assert_eq!(work.events[0].payload_schema, "anywork.future/9");
    let raw: serde_json::Value = serde_json::from_str(&work.events[0].payload_json)?;
    assert_eq!(raw["futureField"], serde_json::json!([1, 2, 3]));
    assert_eq!(
        reader
            .read_event("future-ev-1".into(), demand())
            .await?
            .tool_name
            .as_deref(),
        Some("brand_new_tool")
    );

    reader.close().await;
    store.close().await?;
    Ok(())
}
