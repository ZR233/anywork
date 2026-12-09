//! Upgrade resource handles without deleting any original resources or backup database.
use std::path::Path;

use sea_orm::{ConnectionTrait, SqliteTransactionMode, TransactionOptions, TransactionTrait};
use serde_json::Value;

use super::{
    HistoryError, PendingReport, Result, UpgradeFiles, UpgradeReport, UpgradeStatus,
    complete_pending_report, count_history_table_rows, discard_rolled_back_pending_report,
    prepare_directory, publish_backup, quick_check, schema, schema26_manifest,
    stage_pending_report, statement, vacuum_backup_candidate,
};
use crate::resource;
use pl_studio_storage::resource_store::FileResourceStore;

use crate::history::BACKUP_ROOT_V28 as BACKUP_ROOT;
const BACKUP_NAME: &str = "history.v28.sqlite";
const SOURCE_TABLES: &[&str] = &["history_store_meta", "history_events", "seaql_migrations"];

pub(super) async fn upgrade(
    path: &Path,
    session_dir: &Path,
    thread_id: &str,
    files: UpgradeFiles,
) -> Result<UpgradeReport> {
    let pending_path = session_dir
        .join(BACKUP_ROOT)
        .join(super::PENDING_REPORT_FILE);
    let pending = PendingReport {
        path: &pending_path,
        backup_name: BACKUP_NAME,
    };
    let read = schema::connect(path, true, false).await?;
    if super::classify_source(&read).await? == super::SourceFormat::Schema29 {
        let (database_id, _) = schema::require_current(&read, thread_id).await?;
        read.close().await?;
        return super::complete_schema27_entry(pending, thread_id, database_id, files);
    }
    let (database_id, head) = schema::migration_identity_v28(&read, thread_id).await?;
    read.close().await?;
    discard_rolled_back_pending_report(&pending, thread_id, &database_id, files)?;
    let operation_id = uuid::Uuid::new_v4().to_string();
    let operation_dir = session_dir.join(BACKUP_ROOT).join(&operation_id);
    prepare_directory(session_dir, &operation_dir)?;
    let candidate = vacuum_backup_candidate(path, &operation_dir, 28).await?;
    let backup = schema::connect(&candidate, true, false).await?;
    if schema::migration_identity_v28(&backup, thread_id).await? != (database_id.clone(), head) {
        return Err(integrity("Schema 28 backup identity or head differs"));
    }
    quick_check(&backup).await?;
    let rows = count_history_table_rows(&backup, SOURCE_TABLES).await?;
    backup.close().await?;
    let backup_path = operation_dir.join(BACKUP_NAME);
    publish_backup(&candidate, &backup_path, files)?;

    let writer = schema::connect(path, false, false).await?;
    let tx = writer
        .begin_with_options(TransactionOptions {
            sqlite_transaction_mode: Some(SqliteTransactionMode::Immediate),
            ..Default::default()
        })
        .await?;
    if count_history_table_rows(&tx, SOURCE_TABLES).await? != rows {
        return Err(integrity("Schema 28 history changed since backup"));
    }
    let store = FileResourceStore::new(session_dir.join("resources"));
    let rewritten = rewrite_events(&tx, &store).await?;
    tx.execute_unprepared(
        "CREATE TABLE history_store_meta_v29 (
             singleton INTEGER PRIMARY KEY CHECK(singleton=1),
             schema_version INTEGER NOT NULL CHECK(schema_version=29),
             database_id TEXT NOT NULL UNIQUE,
             thread_id TEXT NOT NULL
         );
         INSERT INTO history_store_meta_v29
           SELECT singleton,29,database_id,thread_id FROM history_store_meta;
         DROP TABLE history_store_meta;
         ALTER TABLE history_store_meta_v29 RENAME TO history_store_meta;",
    )
    .await?;
    tx.execute_raw(statement(
        "INSERT INTO seaql_migrations(version,applied_at) VALUES(?,unixepoch())",
        vec![schema::MIGRATION_V29.into()],
    ))
    .await?;
    stage_pending_report(
        pending.path,
        &UpgradeReport {
            operation_id,
            thread_id: thread_id.into(),
            database_id: database_id.clone(),
            status: UpgradeStatus::Upgraded,
            backup: Some(backup_path),
            current_original_backup: None,
            source_table_rows: rows,
            imported_categories: [("resource_events".into(), rewritten)].into(),
            backup_only_categories: Default::default(),
        },
        files,
    )?;
    tx.commit().await?;
    if schema::require_current(&writer, thread_id).await? != (database_id.clone(), head) {
        return Err(integrity("Schema 29 identity or head differs after commit"));
    }
    writer.close().await?;
    complete_pending_report(pending.path, thread_id, &database_id, BACKUP_NAME, files)
}

pub(super) async fn rewrite_events(
    db: &impl ConnectionTrait,
    store: &FileResourceStore,
) -> Result<u64> {
    db.execute_unprepared("DROP TRIGGER history_events_no_update")
        .await?;
    let mut after = 0_i64;
    let mut rewritten = 0;
    loop {
        let rows = db
            .query_all_raw(statement(
                "SELECT seq,event_id,entity_id,kind,payload_schema,payload_json FROM history_events \
             WHERE seq>? ORDER BY seq LIMIT 128",
                vec![after.into()],
            ))
            .await?;
        if rows.is_empty() {
            break;
        }
        for row in rows {
            after = row.try_get("", "seq")?;
            let event_id: String = row.try_get("", "event_id")?;
            let entity: Option<String> = row.try_get("", "entity_id")?;
            let kind: String = row.try_get("", "kind")?;
            let payload_schema: String = row.try_get("", "payload_schema")?;
            let payload: String = row.try_get("", "payload_json")?;
            let store = store.clone();
            let update = tokio::task::spawn_blocking(move || {
                rewrite_event(&store, event_id, entity, kind, payload_schema, payload)
            })
            .await
            .map_err(anyhow::Error::from)??;
            if let Some(update) = update {
                db.execute_raw(statement(
                    "UPDATE history_events SET event_id=?,entity_id=?,kind=?,payload_schema=?,payload_json=? WHERE seq=?",
                    vec![update.event_id.into(), update.entity.into(), update.kind.into(), update.schema.into(), update.payload.into(), after.into()],
                )).await?;
                rewritten += 1;
            }
        }
    }
    db.execute_unprepared(schema26_manifest::RESTORE_EVENT_UPDATE_TRIGGER)
        .await?;
    Ok(rewritten)
}

struct EventUpdate {
    event_id: String,
    entity: Option<String>,
    kind: String,
    schema: String,
    payload: String,
}

fn rewrite_event(
    store: &FileResourceStore,
    mut event_id: String,
    mut entity: Option<String>,
    mut kind: String,
    mut schema: String,
    payload: String,
) -> Result<Option<EventUpdate>> {
    let mut value: Value = serde_json::from_str(&payload)?;
    let mut changed = false;
    // Older imports used a generic kind for retained-resource ownership. Promote only
    // the storage-owned envelope; the runtime reader consumes the current kind.
    let imported_resource = kind == "legacy_observed"
        && entity.as_deref().is_some_and(|id| {
            id.starts_with(pl_studio_storage::resource_store::RESOURCE_ID_PREFIX)
        })
        && !value["resource"].is_null();
    if kind == "retained_resource_recorded" || imported_resource {
        let mut proof = read_json_body(store, &value["resource"])?;
        let proof_changed = resource::rewrite_tree(&mut proof, store.root())?;
        let envelope: any_agent::context::OpaquePayload = serde_json::from_value(proof.clone())?;
        if envelope.format() != "pl.studio.retained-tool-resource" || envelope.version() != 1 {
            return Err(integrity("invalid retained resource proof"));
        }
        let ownership: any_agent::context::ResourceReference =
            serde_json::from_str(envelope.content())?;
        if imported_resource {
            kind = "retained_resource_recorded".into();
            schema = "anywork.business/1".into();
            value["type"] = "retained_resource".into();
            changed = true;
        }
        if proof_changed {
            if let Some(old_id) = entity.as_deref() {
                event_id = event_id.strip_suffix(old_id).map_or_else(
                    || event_id.clone(),
                    |prefix| format!("{prefix}{}", ownership.id()),
                );
            }
            entity = Some(ownership.id().into());
            value["resource"] = write_json_body(store, &proof)?;
            changed = true;
        }
        changed |= rewrite_body(store, &mut value, "captureRepair")?;
    }
    if kind == "background_delivery_recorded" {
        changed |= rewrite_body(store, &mut value, "deliveryRef")?;
    }
    changed |= rewrite_body(store, &mut value, "receiptRef")?;
    // The product writer can spill the entire arguments string into this slot.
    // Only migrate that direct handle; ordinary arguments remain opaque.
    if schema == pl_studio_storage::history::EVENT_SCHEMA
        && value["type"] == "tool"
        && let Some(arguments) = value.get_mut("arguments")
        && <pl_studio_storage::resource_store::ResourceReference as serde::Deserialize>::deserialize(
            &*arguments,
        )
        .is_ok()
    {
        changed |= resource::rewrite_tree(arguments, store.root())?;
    }
    changed |= resource::rewrite_tree(&mut value, store.root())?;
    Ok(if changed {
        Some(EventUpdate {
            event_id,
            entity,
            kind,
            schema,
            payload: serde_json::to_string(&value)?,
        })
    } else {
        None
    })
}

fn rewrite_body(store: &FileResourceStore, value: &mut Value, key: &str) -> Result<bool> {
    let Some(reference) = value.get_mut(key).filter(|value| !value.is_null()) else {
        return Ok(false);
    };
    let mut body = read_json_body(store, reference)?;
    if !resource::rewrite_tree(&mut body, store.root())? {
        return Ok(false);
    }
    *reference = write_json_body(store, &body)?;
    Ok(true)
}

fn read_json_body(store: &FileResourceStore, value: &Value) -> Result<Value> {
    if let Some(text) = value.as_str() {
        return Ok(serde_json::from_str(text)?);
    }
    let mut value = value.clone();
    resource::rewrite_tree(&mut value, store.root())?;
    let reference = serde_json::from_value(value)?;
    let file = store
        .open_resource_file(&reference)
        .map_err(anyhow::Error::from)?;
    Ok(serde_json::from_reader(std::io::BufReader::new(file))?)
}

fn write_json_body(store: &FileResourceStore, value: &Value) -> Result<Value> {
    let reference = store
        .store_bytes_if_non_empty(&serde_json::to_vec(value)?, "application/json")
        .map_err(anyhow::Error::from)?
        .ok_or_else(|| integrity("migration produced an empty JSON body"))?;
    Ok(serde_json::to_value(reference)?)
}

fn integrity(message: &str) -> HistoryError {
    HistoryError::Integrity(message.into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use any_agent::context::{OpaquePayload, ResourceReader, content_hash};
    use pl_studio_storage::history::{
        HistoryDemand, HistoryEventKind, HistoryLimits, HistoryStore,
    };
    use serde_json::json;

    #[tokio::test]
    async fn upgrades_visible_and_hidden_resource_facts_without_consuming_originals()
    -> anyhow::Result<()> {
        let directory = tempfile::tempdir()?;
        let path = directory.path().join("history.sqlite");
        let root = directory.path().join("resources");
        std::fs::create_dir(&root)?;
        let retain_legacy = |bytes: &[u8], media_type: &str| -> anyhow::Result<Value> {
            let hash = content_hash(bytes);
            let key = hash.strip_prefix("sha256:").expect("SHA-256 prefix");
            std::fs::write(root.join(key), bytes)?;
            Ok(
                json!({"resourceId": format!("pl.studio.resource:{key}"), "bytes": bytes.len(), "mediaType": media_type}),
            )
        };
        let arguments_text = format!(r#"{{"command":"{}"}}"#, "a".repeat(33 * 1024));
        let arguments_ref = retain_legacy(arguments_text.as_bytes(), "text/plain")?;
        let old_arguments_id = arguments_ref["resourceId"].as_str().unwrap();
        let old_arguments_key = old_arguments_id
            .strip_prefix(pl_studio_storage::resource_store::RESOURCE_ID_PREFIX)
            .unwrap();
        let material = retain_legacy(b"output", "text/plain")?;
        let id = material["resourceId"].as_str().unwrap();
        let key = id
            .strip_prefix(pl_studio_storage::resource_store::RESOURCE_ID_PREFIX)
            .unwrap();
        let legacy = json!({"id": id, "contentDigest": format!("sha256:{key}"), "byteLen": 6, "mediaType": "application/octet-stream"});
        let proof = retain_legacy(
            &serde_json::to_vec(&OpaquePayload::new(
                "pl.studio.retained-tool-resource",
                1,
                legacy.to_string(),
            )?)?,
            "application/json",
        )?;
        let repairs = retain_legacy(
            &serde_json::to_vec(&json!([{"callId":"call", "pid":"task:1", "domain":"host",
                "fd":1, "confirmedBytes":6, "reference": legacy}]))?,
            "application/json",
        )?;

        // Use the actual frozen Schema 28 layout (only the metadata version changed in 29).
        let db = schema::connect(&path, false, true).await?;
        db.execute_unprepared(
            &super::schema::CURRENT_SCHEMA_SQL
                .replace("schema_version = 29", "schema_version = 28"),
        )
        .await?;
        db.execute_unprepared(
            "CREATE TABLE seaql_migrations(version TEXT PRIMARY KEY,applied_at BIGINT NOT NULL);
             INSERT INTO history_store_meta VALUES(1,28,'db','thread');",
        )
        .await?;
        db.execute_raw(statement(
            "INSERT INTO seaql_migrations VALUES(?,0)",
            vec![schema::MIGRATION_V28.into()],
        ))
        .await?;
        db.execute_raw(statement(
            "INSERT INTO history_events(seq,event_id,kind,timeline_role,recorded_at,payload_schema,payload_json)
             VALUES(1,'visible','tool_completed',2,1,'anywork.event/3',?)",
            vec![json!({
                "contract": pl_studio_storage::history::EVENT_SCHEMA,
                "type": "tool",
                "arguments": arguments_ref,
                "data": {"arguments": {"nested": arguments_ref}},
                "stdoutRef": material,
            }).to_string().into()],
        )).await?;
        db.execute_raw(statement(
            "INSERT INTO history_events(seq,event_id,kind,timeline_role,recorded_at,entity_id,call_id,payload_schema,payload_json)
             VALUES(2,?,'retained_resource_recorded',0,1,?,'call','anywork.business/1',?)",
            vec![format!("resource:run:2:4:call:{id}").into(), id.into(), json!({"type":"retained_resource","resource":proof,"captureRepair":repairs}).to_string().into()],
        )).await?;
        db.close().await?;

        let report = super::super::upgrade_history(&path, "thread", directory.path()).await?;
        assert_eq!(report.status, UpgradeStatus::Upgraded);
        assert!(report.backup.is_some_and(|path| path.is_file()));
        assert_eq!(std::fs::read(root.join(key))?, b"output");

        let new_id = resource::materialize(&root, key, 6)?;
        let store = FileResourceStore::new(root.clone());
        let assert_arguments =
            async |history: &pl_studio_storage::history::HistoryReader| -> anyhow::Result<String> {
                let event = history
                    .read_event("visible".into(), HistoryDemand::default())
                    .await?;
                let payload: Value = serde_json::from_str(&event.payload_json)?;
                assert_eq!(payload["data"]["arguments"]["nested"], arguments_ref);
                let id = payload["arguments"]["resourceId"].as_str().unwrap();
                let key = pl_studio_storage::resource_store::resource_key(id)?;
                assert_eq!(uuid::Uuid::parse_str(key)?.get_version_num(), 5);
                assert!(history.timeline_resource(old_arguments_id).await?.is_none());
                let reference = history
                    .timeline_resource(id)
                    .await?
                    .expect("visible arguments grant");
                let window = store
                    .read_range(&reference, 0, arguments_text.len())
                    .await?;
                assert!(window.eof);
                assert_eq!(window.text.as_deref(), Some(arguments_text.as_str()));
                assert_eq!(
                    std::fs::read(root.join(old_arguments_key))?,
                    arguments_text.as_bytes()
                );
                Ok(id.into())
            };
        let history = HistoryStore::open_reader(&path, "thread", HistoryLimits::default()).await?;
        let arguments_id = assert_arguments(&history).await?;
        let visible = history
            .timeline_resource(&new_id)
            .await?
            .expect("visible resource");
        let event = history
            .read_event(
                format!("resource:run:2:4:call:{new_id}"),
                HistoryDemand::default(),
            )
            .await?;
        assert_eq!(event.entity_id.as_deref(), Some(new_id.as_str()));
        assert_eq!(event.call_id.as_deref(), Some("call"));
        let payload: Value = serde_json::from_str(&event.payload_json)?;
        let bytes = store
            .read(
                serde_json::from_value(payload["resource"].clone())?,
                Default::default(),
            )
            .await?;
        let retained: OpaquePayload = serde_json::from_slice(&bytes)?;
        assert_eq!(retained.format(), "pl.studio.retained-tool-resource");
        assert_eq!(retained.version(), 1);
        let retained = serde_json::from_str(retained.content())?;
        assert!(visible.same_material(&retained));
        assert_ne!(visible.media_type(), retained.media_type());
        assert_eq!(
            store.read(retained, Default::default()).await?.as_ref(),
            b"output"
        );
        let bytes = store
            .read(
                serde_json::from_value(payload["captureRepair"].clone())?,
                Default::default(),
            )
            .await?;
        let repairs: Vec<any_agent::thread::cold::ProcessCaptureRepair> =
            serde_json::from_slice(&bytes)?;
        assert_eq!(repairs.len(), 1);
        assert_eq!(
            repairs[0].stream,
            any_agent::thread::cold::ProcessCaptureStream::Stdout
        );
        assert!(visible.same_material(&repairs[0].reference));
        assert_eq!(event.kind, HistoryEventKind::RetainedResourceRecorded);
        assert!(history.timeline_resource(id).await?.is_none());
        history.close().await;

        let repeated = super::super::upgrade_history(&path, "thread", directory.path()).await?;
        assert_eq!(repeated.status, UpgradeStatus::AlreadyCurrent);
        let history = HistoryStore::open_reader(&path, "thread", HistoryLimits::default()).await?;
        assert_eq!(assert_arguments(&history).await?, arguments_id);
        history.close().await;
        Ok(())
    }
}
