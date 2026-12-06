//! Schema 27 is decoded here only. A failed transaction leaves the old DB and its backup intact;
//! previously published content-addressed files are safe to reuse on retry.

use std::{collections::BTreeSet, path::Path};

use any_agent::{
    context::ResourceReference,
    thread::{
        ToolDelivery, ToolOutcome,
        task::{TaskRecord, TaskStatus},
    },
};
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use sea_orm::{ConnectionTrait, SqliteTransactionMode, TransactionOptions, TransactionTrait};
use serde_json::{Map, Value};

use super::{
    HistoryError, PendingReport, Result, SourceFormat, UpgradeFiles, UpgradeReport, UpgradeStatus,
    WriterLease, classify_source, complete_pending_report, discard_rolled_back_pending_report,
    history_table_rows,
    legacy_bodies::{self, Body, HistoryBodyManifestEntry, HistoryEventBodyRef},
    prepare_directory,
    provider_failure::{MIGRATED_TURN_DETAIL, TURN_DETAIL},
    publish_backup, quick_check, schema, schema26_manifest, stage_pending_report, statement,
    vacuum_backup_candidate,
};
use crate::{
    history::{EVENT_SCHEMA, EventPayloadEnvelope, HistoryEntityKind, HistoryTimelineRole, db},
    resource_store::{FileResourceStore, ResourceContentRef, spill_oversized_json_leaves},
};

pub(super) const BACKUP_ROOT: &str = "migration-backups/history-27-to-28";
const BACKUP_NAME: &str = "history.v27.sqlite";
const EVENT_DATA: &str = "history.event.data";
const LINK_PREFIX: &str = "history.event.content-link:";
const TASK_V1: &str = "native.tool-task.v1";
const TASK_V2: &str = "native.tool-task.v2";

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
    let _lease = WriterLease::acquire(path)?;
    let read = schema::connect(path, true, false).await?;
    if classify_source(&read).await? == SourceFormat::Schema28 {
        let (database_id, _) = schema::require_current(&read, thread_id).await?;
        read.close().await?;
        return if pending.path.try_exists()? {
            complete_pending_report(pending.path, thread_id, &database_id, BACKUP_NAME, files)
        } else {
            let mut report =
                super::complete_schema27_entry(pending, thread_id, database_id, files)?;
            report.operation_id = "already-schema-28".into();
            Ok(report)
        };
    }
    let (database_id, original_head) = schema::migration_identity_v27(&read, thread_id).await?;
    let revision = schema26_manifest::revision(&read).await?;
    read.close().await?;
    for (directory, old_revision) in [
        ("migration-backups/history-27-tool-result", 3),
        ("migration-backups/history-27-event-envelope", 4),
    ] {
        let path = session_dir.join(directory).join(super::PENDING_REPORT_FILE);
        if path.try_exists()? {
            if revision >= old_revision {
                complete_pending_report(&path, thread_id, &database_id, BACKUP_NAME, files)?;
            } else {
                discard_rolled_back_pending_report(
                    &PendingReport {
                        path: &path,
                        backup_name: BACKUP_NAME,
                    },
                    thread_id,
                    &database_id,
                    files,
                )?;
            }
        }
    }
    discard_rolled_back_pending_report(&pending, thread_id, &database_id, files)?;
    let operation_id = uuid::Uuid::new_v4().to_string();
    let operation_dir = session_dir.join(BACKUP_ROOT).join(&operation_id);
    prepare_directory(session_dir, &operation_dir)?;
    let temporary = vacuum_backup_candidate(path, &operation_dir, 27).await?;
    let backup = schema::connect(&temporary, true, false).await?;
    if schema::migration_identity_v27(&backup, thread_id).await?
        != (database_id.clone(), original_head)
    {
        return Err(integrity("Schema 27 backup identity or head differs"));
    }
    quick_check(&backup).await?;
    let source_table_rows = history_table_rows(&backup).await?;
    backup.close().await?;
    let backup_path = operation_dir.join(BACKUP_NAME);
    publish_backup(&temporary, &backup_path, files)?;

    let writer = schema::connect(path, false, false).await?;
    let tx = writer
        .begin_with_options(TransactionOptions {
            sqlite_transaction_mode: Some(SqliteTransactionMode::Immediate),
            ..Default::default()
        })
        .await?;
    if history_table_rows(&tx).await? != source_table_rows {
        return Err(integrity("Schema 27 history changed since backup"));
    }
    if tx
        .query_one_raw(statement("PRAGMA foreign_key_check", vec![]))
        .await?
        .is_some()
    {
        return Err(integrity(
            "Schema 27 history contains an orphan body or chunk",
        ));
    }
    let store = FileResourceStore::new(session_dir.join("resources"));
    let migrated = migrate_events(&tx, &database_id, &store).await?;
    if migrated != source_table_rows["history_events"] {
        return Err(integrity("Schema 28 migration event count differs"));
    }

    tx.execute_unprepared(
        "DROP TABLE IF EXISTS history_body_chunks;
         DROP TABLE IF EXISTS history_bodies;
         CREATE TABLE history_store_meta_v28 (
             singleton INTEGER PRIMARY KEY CHECK(singleton=1),
             schema_version INTEGER NOT NULL CHECK(schema_version=28),
             database_id TEXT NOT NULL UNIQUE,
             thread_id TEXT NOT NULL
         );
         INSERT INTO history_store_meta_v28
           SELECT singleton,28,database_id,thread_id FROM history_store_meta;
         DROP TABLE history_store_meta;
         ALTER TABLE history_store_meta_v28 RENAME TO history_store_meta;
         PRAGMA user_version=0;",
    )
    .await?;
    tx.execute_raw(statement(
        "INSERT INTO seaql_migrations(version,applied_at) VALUES(?,unixepoch())",
        vec![schema::MIGRATION_V28.into()],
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
            source_table_rows,
            imported_categories: [("resource_events".into(), migrated)].into(),
            backup_only_categories: Default::default(),
        },
        files,
    )?;
    tx.commit().await?;
    let identity = schema::require_current(&writer, thread_id).await?;
    if identity != (database_id.clone(), original_head) {
        return Err(integrity("Schema 28 identity or head differs after commit"));
    }
    writer.close().await?;
    complete_pending_report(pending.path, thread_id, &database_id, BACKUP_NAME, files)
}

async fn migrate_events(
    db: &impl ConnectionTrait,
    database_id: &str,
    store: &FileResourceStore,
) -> Result<u64> {
    db.execute_unprepared("DROP TRIGGER history_events_no_update")
        .await?;
    let mut after = 0i64;
    let mut migrated = 0;
    loop {
        let rows = db
            .query_all_raw(statement(
                "SELECT seq,event_id FROM history_events WHERE seq>? ORDER BY seq LIMIT 128",
                vec![after.into()],
            ))
            .await?;
        if rows.is_empty() {
            break;
        }
        for row in rows {
            after = row.try_get("", "seq")?;
            let event_id: String = row.try_get("", "event_id")?;
            let event = db::event(db, &event_id)
                .await?
                .ok_or_else(|| integrity("Schema 27 event disappeared"))?
                .record;
            let (document, fields) =
                load_event(db, database_id, &event).await.map_err(|error| {
                    HistoryError::Storage(
                        anyhow::Error::new(error)
                            .context(format!("load Schema 27 event {event_id}")),
                    )
                })?;
            let store = store.clone();
            let update =
                tokio::task::spawn_blocking(move || convert_event(event, document, fields, &store))
                    .await
                    .map_err(anyhow::Error::from)?
                    .map_err(|error| {
                        HistoryError::Storage(
                            anyhow::Error::new(error)
                                .context(format!("convert Schema 27 event {event_id}")),
                        )
                    })?;
            let updated = db.execute_raw(statement(
                "UPDATE history_events SET entity_id=?,call_id=?,payload_schema=?,payload_json=? WHERE seq=?",
                vec![update.entity.into(), update.call.into(), update.schema.into(), update.json.into(), after.into()],
            )).await?;
            if updated.rows_affected() != 1 {
                return Err(integrity("Schema 28 event update did not affect one row"));
            }
            migrated += 1;
        }
    }
    db.execute_unprepared(schema26_manifest::RESTORE_EVENT_UPDATE_TRIGGER)
        .await?;
    db.execute_unprepared("DROP INDEX IF EXISTS idx_events_work_legacy")
        .await?;
    Ok(migrated)
}

struct LegacyField {
    key: String,
    role: String,
    bytes: Vec<u8>,
    media_type: Option<String>,
    stored: bool,
}

async fn load_event(
    db: &impl ConnectionTrait,
    database: &str,
    event: &crate::history::HistoryEventRecord,
) -> Result<(Map<String, Value>, Vec<LegacyField>)> {
    let mut document: Map<String, Value> = serde_json::from_str(&event.payload_json)?;
    let mut manifest: Vec<HistoryBodyManifestEntry> = document
        .remove("bodies")
        .map(serde_json::from_value)
        .transpose()?
        .unwrap_or_default();
    let catalog: Option<legacy_bodies::ContentCatalog> = document
        .remove("contentCatalog")
        .filter(|value| !value.is_null())
        .map(serde_json::from_value)
        .transpose()?;
    let owned = legacy_bodies::bodies(db, &event.event_id, None, i64::MAX as usize).await?;
    let mut consumed = BTreeSet::new();
    let mut fields = Vec::new();
    let mut has_rewritten_turn = false;
    if let Some(data_ref) = document.remove("dataRef").filter(|value| !value.is_null()) {
        let reference: HistoryEventBodyRef = serde_json::from_value(data_ref)?;
        if reference.owner_event_id != event.event_id
            || reference.body_key != EVENT_DATA
            || document.get("data").is_some_and(|data| !data.is_null())
        {
            return Err(integrity("invalid Schema 27 Data binding"));
        }
        let (body, bytes) = referenced_body(db, database, &reference).await?;
        if reference.byte_length != body.length {
            return Err(integrity("Schema 27 Data points to a partial body"));
        }
        document.insert("data".into(), serde_json::from_slice(&bytes)?);
        consumed.insert(reference.body_id);
    }
    if let Some(wait) = document
        .get_mut("meta")
        .and_then(|meta| meta.get_mut("wait"))
        && wait.get("kind").and_then(Value::as_str) == Some("deferred")
    {
        let value = wait
            .get("presentation")
            .ok_or_else(|| integrity("missing deferred Wait presentation"))?;
        let reference: HistoryEventBodyRef = serde_json::from_value(value.clone())?;
        let (_, bytes) = referenced_body(db, database, &reference).await?;
        fields.push(LegacyField {
            key: "history.wait.presentation".into(),
            role: "wait_presentation".into(),
            bytes,
            media_type: Some("application/json".into()),
            stored: true,
        });
        consumed.insert(reference.body_id);
    }
    for body in &owned {
        if body.key.starts_with(LINK_PREFIX) {
            if !matches!(catalog, Some(legacy_bodies::ContentCatalog::Links))
                || body.role.as_str() != "history.event.content-link"
            {
                return Err(integrity(
                    "Schema 27 content link without declared directory",
                ));
            }
            let bytes = legacy_bodies::read_verified_body(db, body).await?;
            let entry: HistoryBodyManifestEntry = serde_json::from_slice(&bytes)?;
            use sha2::{Digest, Sha256};
            if body.key
                != format!(
                    "{LINK_PREFIX}{}",
                    URL_SAFE_NO_PAD.encode(Sha256::digest(entry.key.as_bytes()))
                )
                || entry.reference.is_none()
            {
                return Err(integrity("invalid Schema 27 content link"));
            }
            manifest.push(entry);
            consumed.insert(body.id.clone());
        }
    }
    for entry in manifest {
        let (media_type, bytes, stored) = match (entry.inline_text, entry.reference) {
            (Some(text), None) if text.len() as u64 == entry.byte_length => {
                (entry.media_type, text.into_bytes(), false)
            }
            (None, Some(reference)) if reference.byte_length == entry.byte_length => {
                let (body, bytes) = referenced_body(db, database, &reference).await?;
                if event.payload_schema == "anywork.turn/1"
                    && entry.key == TURN_DETAIL
                    && body.key == MIGRATED_TURN_DETAIL
                {
                    if body.owner != event.event_id
                        || body.role.as_str() != "canonical_payload"
                        || entry.role != "canonical_payload"
                        || reference.byte_start != 0
                        || reference.byte_length != body.length
                    {
                        return Err(integrity("invalid rewritten Turn detail binding"));
                    }
                    has_rewritten_turn = true;
                }
                if matches!(entry.key.as_str(), TASK_V1 | TASK_V2)
                    && (body.owner != event.event_id || body.key != entry.key)
                {
                    return Err(integrity("task receipt is not owned by its original event"));
                }
                consumed.insert(body.id);
                (entry.media_type.or(body.media_type), bytes, true)
            }
            _ => return Err(integrity("invalid Schema 27 body manifest")),
        };
        fields.push(LegacyField {
            key: entry.key,
            role: entry.role,
            bytes,
            media_type,
            stored,
        });
    }
    for body in owned {
        if !consumed.contains(&body.id) {
            let bytes = legacy_bodies::read_verified_body(db, &body).await?;
            // The manifest gives the repaired Turn its logical key. Keep the
            // superseded physical body separately so it cannot shadow that key.
            let key = if has_rewritten_turn
                && body.key == TURN_DETAIL
                && body.role.as_str() == "canonical_payload"
            {
                "turn_detail.original".into()
            } else {
                body.key
            };
            fields.push(LegacyField {
                key,
                role: body.role.as_str().into(),
                bytes,
                media_type: body.media_type,
                stored: true,
            });
        }
    }
    Ok((document, fields))
}

async fn referenced_body(
    db: &impl ConnectionTrait,
    database: &str,
    reference: &HistoryEventBodyRef,
) -> Result<(Body, Vec<u8>)> {
    let body = legacy_bodies::body(db, &reference.body_id)
        .await?
        .ok_or_else(|| integrity("referenced Schema 27 body is missing"))?;
    let owner_seq = legacy_bodies::event_sequence(db, &body.owner).await?;
    if reference.database_id != database
        || body.owner != reference.owner_event_id
        || body.key != reference.body_key
        || reference.byte_start != 0
        || reference.byte_length > body.length
        || owner_seq.is_none()
    {
        return Err(integrity(
            "Schema 27 body reference does not match its owner, key or range",
        ));
    }
    let mut bytes = legacy_bodies::read_verified_body(db, &body).await?;
    bytes.truncate(reference.byte_length as usize);
    Ok((body, bytes))
}

struct EventUpdate {
    entity: Option<String>,
    call: Option<String>,
    schema: String,
    json: String,
}

fn convert_event(
    mut event: crate::history::HistoryEventRecord,
    mut document: Map<String, Value>,
    fields: Vec<LegacyField>,
    store: &FileResourceStore,
) -> Result<EventUpdate> {
    let tool_name = event.tool_name.clone().or_else(|| {
        document
            .get("meta")
            .and_then(|meta| meta.pointer("/tool/name"))
            .and_then(Value::as_str)
            .map(str::to_owned)
    });
    let structured_tool = matches!(
        tool_name.as_deref(),
        Some(
            "exec"
                | "exec_command"
                | "apply_patch"
                | "run_code"
                | "read_session_note"
                | "search_session_note"
                | "write_session_note"
                | "apply_session_note_patch"
        )
    );
    let mut delivery = None;
    let background_delivery =
        event.kind == crate::history::HistoryEventKind::BackgroundDeliveryRecorded;
    let mut artifacts = None;
    let mut unknown = Map::new();
    for field in fields {
        let LegacyField {
            key,
            role,
            bytes,
            media_type,
            stored,
        } = field;
        match key.as_str() {
            "history.wait.presentation" => {
                if bytes.is_empty() {
                    return Err(integrity("deferred Wait presentation is empty"));
                }
                document["meta"]["wait"]["presentation"] =
                    write_ref(store, &bytes, "application/json")?;
            }
            TASK_V1 | TASK_V2 => {
                if bytes.is_empty() {
                    continue;
                }
                let (encoded, task_delivery) =
                    task_receipt(&bytes, key == TASK_V1, event.call_id.as_deref())?;
                delivery = Some(task_delivery);
                let value = write_ref(store, &encoded, "application/json")?;
                insert_field(&mut document, "receiptRef", value)?;
            }
            "tool.output-artifacts" => {
                if bytes.is_empty() {
                    continue;
                }
                let encoded = if let Some(tool @ ("show_files" | "get_tool_task")) =
                    event.tool_name.as_deref()
                {
                    crate::studio::storage::tool_result_upgrade::upgrade_artifacts(tool, &bytes)?
                        .unwrap_or(bytes)
                } else {
                    bytes
                };
                let value: Value = serde_json::from_slice(&encoded)?;
                if artifacts.replace(value).is_some() {
                    return Err(integrity("duplicate tool artifacts field"));
                }
            }
            "canonical_payload" | "native.tool-delivery.v2"
                if background_delivery && !bytes.is_empty() =>
            {
                let delivery = match serde_json::from_slice::<Value>(&bytes)? {
                    old if old.pointer("/output/payload").is_some() => {
                        crate::studio::storage::tool_result_upgrade::decode_delivery(&bytes)?
                    }
                    current => serde_json::from_value(current)?,
                };
                if event.call_id.as_deref() != Some(delivery.call_id.as_str()) {
                    return Err(integrity("background tool delivery call identity differs"));
                }
                insert_field(
                    &mut document,
                    "deliveryRef",
                    write_ref(store, &serde_json::to_vec(&delivery)?, "application/json")?,
                )?;
            }
            _ => {
                let mime = media_type.as_deref().unwrap_or_else(|| {
                    if std::str::from_utf8(&bytes).is_ok() {
                        "text/plain"
                    } else {
                        "application/octet-stream"
                    }
                });
                let projected = match key.as_str() {
                    "body" => Some("text"),
                    "tool.arguments" => Some("arguments"),
                    "tool.result" => Some("result"),
                    "resource" => Some("resource"),
                    "native.process-capture-repair.v1" => Some("captureRepair"),
                    "canonical_payload" => Some("canonicalPayload"),
                    "accounting" => Some("accounting"),
                    _ if role == "body" && key == "text" => Some("text"),
                    _ => None,
                };
                // Compact model-visible command preview is distinct from the complete stream.
                let inline = !stored
                    || (structured_tool
                        && matches!(key.as_str(), "tool.arguments" | "tool.result"));
                let value = if bytes.is_empty() {
                    Value::String(String::new())
                } else if inline && let Ok(text) = std::str::from_utf8(&bytes) {
                    Value::String(text.to_owned())
                } else {
                    write_ref(store, &bytes, mime)?
                };
                if let Some(key) = projected {
                    if document.get(key).is_none_or(Value::is_null) {
                        document.insert(key.into(), value);
                    } else {
                        insert_field(&mut unknown, key, value)?;
                    }
                } else {
                    insert_field(&mut unknown, &key, value)?;
                }
            }
        }
    }
    if !unknown.is_empty() {
        let content = document
            .entry("content")
            .or_insert_with(|| Value::Object(Map::new()));
        let content = content
            .as_object_mut()
            .ok_or_else(|| integrity("legacy content collides with a scalar field"))?;
        for (key, value) in unknown {
            insert_field(content, &key, value)?;
        }
    }
    if let Some(artifacts) = artifacts
        && !artifacts.as_array().is_some_and(Vec::is_empty)
    {
        insert_field(&mut document, "outputArtifacts", artifacts)?;
    }

    let product = matches!(
        event.payload_schema.as_str(),
        "anywork.event/1" | "anywork.event/2"
    );
    if product {
        document.insert("contract".into(), Value::String(EVENT_SCHEMA.into()));
        document.entry("data").or_insert(Value::Null);
        let meta = document
            .get_mut("meta")
            .and_then(Value::as_object_mut)
            .ok_or_else(|| integrity("Schema 27 product event has no metadata"))?;
        let entity = meta
            .get("entityId")
            .and_then(Value::as_str)
            .filter(|id| !id.is_empty())
            .ok_or_else(|| integrity("Schema 27 product event has no entity identity"))?
            .to_owned();
        if event.entity_id.as_deref().is_none_or(str::is_empty) {
            event.entity_id = Some(entity.clone());
        }
        let entity_kind = meta
            .get("entityKind")
            .cloned()
            .map(serde_json::from_value::<HistoryEntityKind>)
            .transpose()?;
        if event.call_id.as_deref().is_none_or(str::is_empty)
            && matches!(
                entity_kind,
                Some(HistoryEntityKind::ToolCall | HistoryEntityKind::Interaction)
            )
        {
            event.call_id = Some(
                meta.get("tool")
                    .and_then(|tool| tool.get("callId"))
                    .and_then(Value::as_str)
                    .filter(|id| !id.is_empty())
                    .unwrap_or(&entity)
                    .to_owned(),
            );
        }
        if let Some(tool) = meta.get_mut("tool").and_then(Value::as_object_mut)
            && let Some(call) = event.call_id.as_ref()
        {
            tool.insert("callId".into(), Value::String(call.clone()));
        }
        if event.timeline_role == HistoryTimelineRole::Work
            && document.get("head").is_none_or(Value::is_null)
        {
            let envelope: EventPayloadEnvelope =
                serde_json::from_value(Value::Object(document.clone()))?;
            let status = crate::timeline::member_decoder::outcome_label(&envelope.meta.state);
            document.insert("head".into(), serde_json::json!({"status":status}));
        }
        event.payload_schema = EVENT_SCHEMA.into();
    }

    let mut document = Value::Object(document);
    if product {
        // Stream grants come only from the decoded command receipt. Neither
        // legacy Data nor open artifacts can name a field to promote to a grant.
        crate::studio::runtime::chat_item::publish_event_resources(
            store,
            tool_name.as_deref().unwrap_or_default(),
            &mut document,
            delivery.as_ref(),
        )
        .map_err(HistoryError::from)?;
    } else {
        normalize_references(&mut document)?;
        spill_oversized_json_leaves(&mut document, store).map_err(anyhow::Error::from)?;
    }
    Ok(EventUpdate {
        entity: event.entity_id,
        call: event.call_id,
        schema: event.payload_schema,
        json: serde_json::to_string(&document)?,
    })
}

fn task_receipt(bytes: &[u8], old: bool, call_id: Option<&str>) -> Result<(Vec<u8>, ToolDelivery)> {
    let mut receipt: Value = serde_json::from_slice(bytes)?;
    let task: TaskRecord = serde_json::from_value(receipt["task"].clone())?;
    let call_id = call_id.ok_or_else(|| integrity("task receipt has no call identity"))?;
    let delivery: ToolDelivery = if old {
        crate::studio::storage::tool_result_upgrade::decode_delivery(&serde_json::to_vec(
            &receipt["delivery"],
        )?)?
    } else {
        serde_json::from_value(receipt["delivery"].clone())?
    };
    let status = match &delivery.outcome {
        ToolOutcome::Succeeded => TaskStatus::Succeeded,
        ToolOutcome::Failed(_) => TaskStatus::Failed,
        ToolOutcome::Cancelled => TaskStatus::Cancelled,
        ToolOutcome::TimedOut => TaskStatus::TimedOut,
        ToolOutcome::Interrupted => TaskStatus::Interrupted,
    };
    if task.id != format!("task:{call_id}")
        || task.call_id != call_id
        || delivery.call_id != call_id
        || task.tool_id != delivery.tool_id
        || task.status != status
        || task.invocation.as_ref().is_some_and(|invocation| {
            invocation.call_id != call_id || invocation.tool_id != task.tool_id
        })
    {
        return Err(integrity("native tool receipt identity or outcome differs"));
    }
    if old {
        receipt["delivery"] = serde_json::to_value(&delivery)?;
    }
    let encoded = if old {
        serde_json::to_vec(&receipt)?
    } else {
        bytes.to_vec()
    };
    Ok((encoded, delivery))
}

fn normalize_references(value: &mut Value) -> Result<()> {
    match value {
        Value::Object(fields) => {
            if fields.len() == 4
                && ["id", "contentDigest", "byteLen", "mediaType"]
                    .iter()
                    .all(|key| fields.contains_key(*key))
                && fields["id"]
                    .as_str()
                    .is_some_and(|id| id.starts_with(crate::resource_store::RESOURCE_ID_PREFIX))
            {
                let model: ResourceReference = serde_json::from_value(value.clone())?;
                let reference = ResourceContentRef::from(&model);
                if reference
                    .to_resource_reference()
                    .map_err(anyhow::Error::from)?
                    != model
                {
                    return Err(integrity(
                        "existing Studio resource digest differs from its ID",
                    ));
                }
                *value = serde_json::to_value(reference)?;
            } else {
                for child in fields.values_mut() {
                    normalize_references(child)?;
                }
            }
        }
        Value::Array(items) => {
            for child in items {
                normalize_references(child)?;
            }
        }
        _ => {}
    }
    Ok(())
}

fn insert_field(fields: &mut Map<String, Value>, key: &str, value: Value) -> Result<()> {
    if let Some(existing) = fields.get(key)
        && !existing.is_null()
        && *existing != value
    {
        return Err(integrity(format!(
            "conflicting Schema 28 payload field {key}"
        )));
    }
    fields.insert(key.into(), value);
    Ok(())
}

fn write_ref(store: &FileResourceStore, bytes: &[u8], mime: &str) -> Result<Value> {
    let reference = store
        .store_bytes_if_non_empty(bytes, mime)
        .map_err(anyhow::Error::from)?;
    Ok(serde_json::to_value(reference)?)
}

fn integrity(message: impl Into<String>) -> HistoryError {
    HistoryError::Integrity(message.into())
}
