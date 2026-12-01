//! 公开 NativeSession 的真实受理、History 分页和冷重开收据契约。
use anyhow::{Result, ensure};
use pl_core::{
    context::{AgentMessageKind, ContextContent, OpaquePayload},
    thread::inbox::ThreadMessage,
};
use pl_studio_runtime::{
    NativeSessionHost, NativeSessionOptions, NativeSessionStart,
    history::{
        HistoryBodyRole, HistoryDemand, HistoryError, HistoryEvent, HistoryEventKind,
        HistoryEventsQuery, HistoryInboxReceipt, HistoryLimits, HistorySource, HistoryStore,
        HistoryTimelineRole, PendingBody, pack_bodies,
    },
};

#[tokio::test]
async fn native_inbox_receipts_survive_cold_reopen_and_bind_the_original_message() -> Result<()> {
    let data = tempfile::tempdir()?;
    let host = NativeSessionHost::open(&data.path().join("accounting")).await?;
    let options = NativeSessionOptions {
        thread_id: "native-inbox".into(),
        root_thread_id: "native-inbox".into(),
        directory: data.path().join("session"),
        start: NativeSessionStart::CreateOrRestore,
        resources: None,
    };
    let session = host.open_session(options.clone()).await?;
    let mut originals = Vec::new();
    for index in 0..4 {
        // 相同可见正文也必须保留不同的原始消息归属和受理序号。
        let message = ThreadMessage {
            id: format!("message-{index}"),
            source_id: format!("agent:producer-{index}"),
            kind: AgentMessageKind::Report,
            payload: OpaquePayload::text("相同正文"),
            context: vec![ContextContent::Text {
                text: "冻结的归属和上下文".into(),
            }],
        };
        let sequence = session.thread().send_message(message.clone()).await?;
        originals.push((message, sequence));
    }
    session.flush_history().await?;
    let reader = session.history();
    for (message, sequence) in &originals {
        let receipt = reader
            .inbox_receipt(&message.id)
            .await?
            .expect("真实受理应产生收据");
        assert_eq!(
            receipt,
            HistoryInboxReceipt {
                message_id: message.id.clone(),
                source_id: message.source_id.clone(),
                sequence: *sequence,
                digest: message.digest()
            }
        );
        receipt.verify_message(message)?;
    }
    let head = reader.head().await?;
    session.close().await?;
    drop(reader);
    drop(session);
    host.close().await?;
    drop(host);

    // 完全关闭宿主，再使用新的宿主和独立 History reader；读取不依赖旧驻留消息账本。
    let host = NativeSessionHost::open(&data.path().join("accounting")).await?;
    let restored = host.open_session(options.clone()).await?;
    ensure!(restored.restored());
    let reader = HistoryStore::open_reader(
        options.directory.join("history.sqlite"),
        &options.thread_id,
        HistoryLimits::default(),
    )
    .await?;
    assert_eq!(reader.head().await?, head);
    let mut cursor = None;
    let mut cut = None;
    let mut receipts = Vec::new();
    let mut pages = 0;
    loop {
        let page = reader
            .events_page(
                HistoryEventsQuery::AllEvents,
                cut,
                cursor,
                HistoryDemand {
                    max_rows: 1,
                    max_bytes: 64 * 1024,
                },
            )
            .await?;
        pages += 1;
        cut = Some(page.cut);
        for event in page.entries {
            if event.kind == HistoryEventKind::InboxReceiptRecorded {
                assert_eq!(event.timeline_role, HistoryTimelineRole::Hidden);
                let id = event.message_id.as_deref().expect("消息身份列");
                let receipt = reader.inbox_receipt(id).await?.expect("按精确 ID 查询");
                // History 的事件位置不能冒充原 inbox 序号。
                assert_ne!(event.seq, receipt.sequence);
                receipts.push(receipt);
            }
        }
        match page.next {
            Some(next) => cursor = Some(next),
            None => break,
        }
    }
    ensure!(pages > originals.len());
    let mut expected = originals
        .iter()
        .map(|(message, sequence)| HistoryInboxReceipt {
            message_id: message.id.clone(),
            source_id: message.source_id.clone(),
            sequence: *sequence,
            digest: message.digest(),
        })
        .collect::<Vec<_>>();
    receipts.sort_by_key(|receipt| receipt.sequence);
    expected.sort_by_key(|receipt| receipt.sequence);
    assert_eq!(receipts, expected);
    assert_eq!(reader.inbox_receipt("absent").await?, None);
    ensure!(reader.inbox_receipt("").await.is_err());

    let (message, sequence) = &originals[0];
    let receipt = reader
        .inbox_receipt(&message.id)
        .await?
        .expect("跨页后的原收据");
    receipt.verify_message(message)?;
    let mut changed = message.clone();
    changed.source_id = "agent:another-source".into();
    ensure!(receipt.verify_message(&changed).is_err());
    changed = message.clone();
    changed.context = vec![ContextContent::Text {
        text: "正文相同但归属上下文不同".into(),
    }];
    ensure!(receipt.verify_message(&changed).is_err());

    let source_page = reader
        .events_page(
            HistoryEventsQuery::Source {
                source: HistorySource::InboxMessage {
                    source_id: message.source_id.clone(),
                    message_id: message.id.clone(),
                },
            },
            None,
            None,
            HistoryDemand::default(),
        )
        .await?;
    assert_eq!(source_page.entries.len(), 1);
    assert_eq!(
        source_page.entries[0].kind,
        HistoryEventKind::InboxReceiptRecorded
    );
    let original = &source_page.entries[0];
    for case in ["source", "identity", "body"] {
        let corrupt = HistoryStore::open(
            data.path().join(format!("{case}.sqlite")),
            "receipt-integrity",
            HistoryLimits::default(),
        )
        .await?;
        let mut event = HistoryEvent::new(
            original.event_id.clone(),
            original.kind.clone(),
            original.timeline_role,
            original.recorded_at,
        );
        event.run_id = original.run_id.clone();
        event.entity_id = original.entity_id.clone();
        event.message_id = original.message_id.clone();
        event.source = original.source.clone();
        let mut body = receipt.clone();
        match case {
            "source" => {
                event.source = Some(HistorySource::InboxMessage {
                    message_id: message.id.clone(),
                    source_id: "agent:other".into(),
                })
            }
            "identity" => event.event_id = "not-the-original-receipt".into(),
            "body" => body.sequence = 0,
            _ => unreachable!("固定测试情形"),
        }
        let bodies = pack_bodies(
            &mut event,
            vec![PendingBody::new(
                "business_fact",
                HistoryBodyRole::CanonicalPayload,
                Some("application/json".into()),
                serde_json::to_vec(&body)?,
            )],
            corrupt.database_id(),
        )?;
        let mut envelope: serde_json::Value = serde_json::from_str(&original.payload_json)?;
        envelope["bodies"] = serde_json::to_value(bodies)?;
        event.payload_schema = original.payload_schema.clone();
        event.payload_json = serde_json::to_string(&envelope)?;
        corrupt.accept_batch(&[event]).await?;
        let corrupt_reader = corrupt.reader();
        ensure!(
            matches!(
                corrupt_reader.inbox_receipt(&message.id).await,
                Err(HistoryError::Integrity(_))
            ),
            "{case}"
        );
        corrupt_reader.close().await;
        corrupt.close().await?;
    }
    let timeline = reader
        .timeline_page(None, None, HistoryDemand::default())
        .await?;
    ensure!(
        timeline
            .entries
            .iter()
            .all(|entry| entry.event.kind != HistoryEventKind::InboxReceiptRecorded)
    );

    // 先验证持久收据，再向冷重开的原生 owner 重复投递；应返回原序号且不追加另一条收据。
    assert_eq!(
        restored.thread().send_message(message.clone()).await?,
        *sequence
    );
    restored.flush_history().await?;
    assert_eq!(reader.inbox_receipt(&message.id).await?, Some(receipt));
    let repeated = reader
        .events_page(
            HistoryEventsQuery::Source {
                source: HistorySource::InboxMessage {
                    source_id: message.source_id.clone(),
                    message_id: message.id.clone(),
                },
            },
            None,
            None,
            HistoryDemand::default(),
        )
        .await?;
    assert_eq!(repeated.entries.len(), 1);
    reader.close().await;
    restored.close().await?;
    host.close().await?;
    Ok(())
}
