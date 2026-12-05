//! Explicit schema-27 maintenance of the product event envelope.

use sea_orm::{ConnectionTrait, SqliteTransactionMode, TransactionOptions, TransactionTrait};

use super::{
    BTreeMap, Path, PendingReport, UpgradeFiles, UpgradeReport, UpgradeStatus,
    complete_pending_report, discard_rolled_back_pending_report, history_table_rows,
    prepare_directory, publish_backup, quick_check, schema26_manifest, stage_pending_report,
    tool_results, vacuum_backup_candidate,
};
use crate::history::{
    HistoryError, HistoryEvent, Result, db, db::statement, decode_event_envelope, schema,
    writer_lease::WriterLease,
};

pub(super) const REVISION: i64 = 4;
pub(super) const BACKUP_ROOT: &str = "migration-backups/history-27-event-envelope";

pub(in crate::history) async fn mark_current(
    db: &impl ConnectionTrait,
) -> std::result::Result<(), sea_orm::DbErr> {
    db.execute_unprepared(&format!("PRAGMA user_version={REVISION}"))
        .await?;
    Ok(())
}

pub(in crate::history) async fn upgrade_needed(db: &impl ConnectionTrait) -> Result<bool> {
    match schema26_manifest::revision(db).await? {
        revision if revision <= REVISION => Ok(revision != REVISION),
        revision => Err(HistoryError::Integrity(format!(
            "unsupported History maintenance revision {revision}"
        ))),
    }
}

pub(in crate::history) async fn require_current(db: &impl ConnectionTrait) -> Result<()> {
    if upgrade_needed(db).await? {
        tool_results::require_current(db).await?;
        return Err(HistoryError::Integrity(
            "History requires event-envelope maintenance".into(),
        ));
    }
    Ok(())
}

pub(super) async fn upgrade(
    path: &Path,
    session_dir: &Path,
    thread_id: &str,
    database_id: &str,
    files: UpgradeFiles,
) -> Result<Option<UpgradeReport>> {
    let backup_root = session_dir.join(BACKUP_ROOT);
    let pending_path = backup_root.join(super::PENDING_REPORT_FILE);
    let pending = PendingReport {
        path: &pending_path,
        backup_name: "history.v27.sqlite",
    };
    let read = schema::connect(path, true, false).await?;
    let needs_upgrade = upgrade_needed(&read).await?;
    read.close().await?;
    if !needs_upgrade && !pending.path.try_exists()? {
        return Ok(None);
    }

    let _lease = WriterLease::acquire(path)?;
    let db = schema::connect(path, false, false).await?;
    if schema::identity(&db, thread_id).await?.0 != database_id {
        return Err(HistoryError::Integrity(
            "History maintenance identity differs".into(),
        ));
    }
    if !upgrade_needed(&db).await? {
        db.close().await?;
        return if pending.path.try_exists()? {
            complete_pending_report(
                pending.path,
                thread_id,
                database_id,
                pending.backup_name,
                files,
            )
            .map(Some)
        } else {
            Ok(None)
        };
    }
    tool_results::require_current(&db).await?;
    discard_rolled_back_pending_report(&pending, thread_id, database_id, files)?;
    if db
        .query_one_raw(statement(
            "SELECT 1 FROM history_events WHERE payload_schema='anywork.event/1' LIMIT 1",
            vec![],
        ))
        .await?
        .is_none()
    {
        mark_current(&db).await?;
        db.close().await?;
        return Ok(None);
    }

    let operation_id = uuid::Uuid::new_v4().to_string();
    let operation_dir = backup_root.join(&operation_id);
    prepare_directory(session_dir, &operation_dir)?;
    let temporary = vacuum_backup_candidate(path, &operation_dir, 27).await?;
    let backup = schema::connect(&temporary, true, false).await?;
    if schema::identity(&backup, thread_id).await?.0 != database_id
        || !upgrade_needed(&backup).await?
    {
        return Err(HistoryError::Integrity(
            "History maintenance backup differs".into(),
        ));
    }
    quick_check(&backup).await?;
    let source_table_rows = history_table_rows(&backup).await?;
    backup.close().await?;
    let backup_path = operation_dir.join(pending.backup_name);
    publish_backup(&temporary, &backup_path, files)?;

    let tx = db
        .begin_with_options(TransactionOptions {
            sqlite_transaction_mode: Some(SqliteTransactionMode::Immediate),
            ..Default::default()
        })
        .await?;
    tx.execute_unprepared("DROP TRIGGER history_events_no_update")
        .await?;
    let converted = convert_events(&tx, database_id).await?;
    tx.execute_unprepared(schema26_manifest::RESTORE_EVENT_UPDATE_TRIGGER)
        .await?;
    tx.execute_unprepared("DROP INDEX IF EXISTS idx_events_work_legacy")
        .await?;
    if tx
        .query_one_raw(statement("PRAGMA foreign_key_check", vec![]))
        .await?
        .is_some()
    {
        return Err(HistoryError::Integrity(
            "History content has an orphan owner".into(),
        ));
    }
    mark_current(&tx).await?;
    stage_pending_report(
        pending.path,
        &UpgradeReport {
            operation_id,
            thread_id: thread_id.into(),
            database_id: database_id.into(),
            status: UpgradeStatus::Upgraded,
            backup: Some(backup_path),
            current_original_backup: None,
            source_table_rows,
            imported_categories: BTreeMap::from([("product_event_envelope".into(), converted)]),
            backup_only_categories: BTreeMap::new(),
        },
        files,
    )?;
    tx.commit().await?;
    db.close().await?;
    complete_pending_report(
        pending.path,
        thread_id,
        database_id,
        pending.backup_name,
        files,
    )
    .map(Some)
}

async fn convert_events(db: &impl ConnectionTrait, database_id: &str) -> Result<u64> {
    let mut after = 0i64;
    let mut converted = 0;
    loop {
        let rows = db
            .query_all_raw(statement(
                "SELECT seq,event_id FROM history_events
                 WHERE seq>? AND payload_schema='anywork.event/1' ORDER BY seq LIMIT 128",
                vec![after.into()],
            ))
            .await?;
        if rows.is_empty() {
            return Ok(converted);
        }
        for row in rows {
            after = row.try_get("", "seq")?;
            let id: String = row.try_get("", "event_id")?;
            let record = db::event(db, &id)
                .await?
                .ok_or_else(|| HistoryError::NotFound(id.clone()))?
                .record;
            let Ok(envelope) = decode_event_envelope(&record) else {
                // An invalid event remains diagnosable with its original bytes.
                continue;
            };
            let mut event =
                HistoryEvent::new(id, record.kind, record.timeline_role, record.recorded_at);
            event.entity_id = record.entity_id;
            event.call_id = record.call_id;
            event.tool_name = record.tool_name;
            event.occurred_at = record.occurred_at;
            crate::studio::runtime::chat_item::prepare_product_history(
                &mut event,
                database_id,
                envelope,
            )?;
            if !event.bodies.is_empty() {
                let start: i64 = db.query_one_raw(statement(
                    "SELECT coalesce(max(ordinal)+1,0) AS next FROM history_bodies WHERE owner_event_id=?",
                    vec![event.event_id.clone().into()],
                )).await?.ok_or_else(|| HistoryError::Integrity("missing body ordinal".into()))?
                    .try_get("", "next")?;
                db::insert_bodies_from(
                    db,
                    &event,
                    u64::try_from(start)
                        .map_err(|_| HistoryError::Integrity("invalid body ordinal".into()))?,
                )
                .await?;
            }
            db.execute_raw(statement(
                "UPDATE history_events SET entity_id=?,call_id=?,payload_schema=?,payload_json=? WHERE seq=?",
                vec![event.entity_id.into(), event.call_id.into(), event.payload_schema.into(),
                     event.payload_json.into(), after.into()],
            )).await?;
            converted += 1;
        }
    }
}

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
