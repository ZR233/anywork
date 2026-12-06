#[cfg(test)]
mod tests {
    use super::*;
    use crate::history::{
        EventPayloadEnvelope, HistoryEventKind, HistoryEventMeta, HistoryLimits, HistoryStore,
        HistoryTimelineRole,
    };

    #[tokio::test]
    async fn maintenance_preserves_custom_json_and_reopens_idempotently() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let path = directory.path().join("history.sqlite");
        let store =
            HistoryStore::open(&path, "event-maintenance", HistoryLimits::default()).await?;
        let database = store.database_id().to_owned();
        store.close().await?;
        let old = schema::connect(&path, false, false).await?;
        old.execute_unprepared("PRAGMA user_version=3").await?;
        let mut event = HistoryEvent::new(
            "call-1-ended",
            HistoryEventKind::ToolCompleted,
            HistoryTimelineRole::Work,
            1,
        );
        let data = serde_json::json!({
            "state":{"kind":"succeeded", "output":{"displayHead":{"chips":[null,{"units":"MiB"}]}}},
            "samples": [null, {"revision": 1, "raw": "🧭".repeat(300_000)}],
        });
        event.payload_schema = "anywork.event/1".into();
        event.payload_json = serde_json::json!({
            "type":"tool",
            "contract":"example.gpu-analysis@1",
            "meta":{"entityId":"call-1","entityKind":"toolCall","delivery":"foreground",
                    "state":{"kind":"knownTerminal","outcome":"completed"},
                    "presentationContract":"example.gpu-analysis@1",
                    "tool":{"callId":"call-1","name":"gpu_analysis"}},
            "data": data
        })
        .to_string();
        assert_eq!(db::insert_event(&old, &event).await?, Some(1));
        old.close().await?;
        assert!(
            HistoryStore::open_reader(&path, "event-maintenance", HistoryLimits::default())
                .await
                .is_err()
        );
        let report =
            super::super::upgrade_history(&path, "event-maintenance", directory.path()).await?;
        let backup = report.backup.as_ref().expect("published complete backup");
        let before = schema::connect(backup, true, false).await?;
        assert_eq!(
            db::event(&before, &event.event_id)
                .await?
                .unwrap()
                .record
                .payload_json,
            event.payload_json
        );
        before.close().await?;

        let store =
            HistoryStore::open(&path, "event-maintenance", HistoryLimits::default()).await?;
        let reader = store.reader();
        let page = crate::history::HistoryDemand {
            max_rows: 32,
            max_bytes: 1024 * 1024,
        };
        // Change only the author's contract and Data, including opaque structure.
        // L3 must return a real reference independent of the value's byte size.
        for size in [8 * 1024 * 1024, 32 * 1024 * 1024] {
            let mut source = event.clone();
            source.event_id = format!("custom-result-{size}");
            source.call_id = Some(source.event_id.clone());
            let mut envelope = decode_event_envelope(&source.to_record())?;
            envelope.meta.entity_id = source.event_id.clone();
            envelope.meta.presentation_contract = Some("example.gpu-analysis@2".into());
            envelope.data = serde_json::json!({
                "state":{"kind":"succeeded","output":{"displayHead":{"units":"bytes"}}},
                "custom":{"oddField":[null, {"samples": "X".repeat(size)}]},
            });
            let expected = serde_json::to_vec(&envelope.data)?;
            crate::studio::runtime::chat_item::prepare_product_history(
                &mut source,
                store.database_id(),
                envelope,
            )?;
            let id = format!("call:{}", source.event_id);
            store.accept_batch(&[source]).await?;
            let heads = reader.work_member_page(Some(1), None, None, page).await?;
            let head = heads.members.iter().find(|head| head.id == id).unwrap();
            let detail = reader
                .work_member_detail(head.reference.clone(), None)
                .await?;
            assert!(serde_json::to_vec(&detail)?.len() < 16 * 1024);
            let crate::timeline::EventContent::Ref { reference: content } =
                &detail.latest.unwrap().data
            else {
                panic!("large Data is external");
            };
            assert_eq!(content.byte_length, expected.len() as u64);
            for offset in [0, 64 * 1024, expected.len() - 64 * 1024] {
                let window = crate::timeline::TimelineDataLayer::read_body_window(
                    &reader,
                    content,
                    offset as u64,
                    64 * 1024,
                )
                .await?;
                assert_eq!(
                    window.text.as_ref().unwrap().as_bytes(),
                    &expected[offset..offset + 64 * 1024]
                );
            }
        }
        for (index, data) in [
            serde_json::json!([null, {"measurement": 3}]),
            serde_json::json!(false),
            serde_json::Value::Null,
        ]
        .into_iter()
        .enumerate()
        {
            let mut source = event.clone();
            source.event_id = format!("opaque-{index}");
            let envelope = EventPayloadEnvelope {
                meta: HistoryEventMeta {
                    entity_id: source.event_id.clone(),
                    tool: None,
                    ..decode_event_envelope(&event.to_record())?.meta
                },
                data: data.clone(),
                ..decode_event_envelope(&event.to_record())?
            };
            crate::studio::runtime::chat_item::prepare_product_history(
                &mut source,
                store.database_id(),
                envelope,
            )?;
            let id = format!("call:{}", source.event_id);
            store.accept_batch(&[source]).await?;
            let heads = reader.work_member_page(None, None, None, page).await?;
            let head = heads.members.iter().find(|head| head.id == id).unwrap();
            let detail = reader
                .work_member_detail(head.reference.clone(), None)
                .await?;
            assert_eq!(
                detail.latest.unwrap().data,
                crate::timeline::EventContent::Inline { value: data }
            );
        }
        let heads = reader.work_member_page(None, None, None, page).await?;
        let head = heads
            .members
            .iter()
            .find(|head| head.id == "call:call-1")
            .unwrap();
        let crate::timeline::MemberHeadKind::ToolCall { preview, .. } = &head.kind else {
            panic!("unknown contract is a tool");
        };
        assert_eq!(
            preview.as_ref(),
            Some(&data["state"]["output"]["displayHead"])
        );
        let detail = reader
            .work_member_detail(head.reference.clone(), None)
            .await?;
        let crate::timeline::EventContent::Ref { reference: content } =
            &detail.latest.unwrap().data
        else {
            panic!("large Data is external");
        };
        let reference = crate::history::HistoryEventBodyRef {
            database_id: database,
            body_id: content.body_id.clone(),
            owner_event_id: content.owner_event_id.clone(),
            body_key: content.body_key.clone(),
            byte_start: 0,
            byte_length: content.byte_length,
        };
        reader.verify_body(reference.clone()).await?;
        let bytes = crate::history::stream_body_reference(&reader, &reference).await?;
        assert_eq!(serde_json::from_slice::<serde_json::Value>(&bytes)?, data);
        reader.close().await;
        store.close().await?;
        let repeated =
            super::super::upgrade_history(&path, "event-maintenance", directory.path()).await?;
        assert_eq!(repeated.status, UpgradeStatus::AlreadyCurrent);
        assert!(repeated.backup.is_none());
        Ok(())
    }
}
