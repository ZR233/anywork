use sea_orm::{ConnectionTrait, DatabaseBackend, DbErr, QueryResult, SqlErr, Statement, Value};

use super::{types::source_key, *};

pub(super) fn statement(sql: &str, values: Vec<Value>) -> Statement {
    Statement::from_sql_and_values(DatabaseBackend::Sqlite, sql, values)
}

pub(super) fn number(value: u64) -> Result<i64> {
    i64::try_from(value)
        .map_err(|_| HistoryError::InvalidEvent("history integer exceeds SQLite range".into()))
}

const COLUMNS: &str = "seq,event_id,kind,timeline_role,occurred_at,recorded_at,run_id,turn_id,attempt_id,call_id,entity_id,message_id,tool_name,source_id,query_class,parent_id,original_kind,row_scope,row_key,is_anchor,payload_schema,payload_json";
const D_COLUMNS: &str = "d.seq,d.event_id,d.kind,d.timeline_role,d.occurred_at,d.recorded_at,d.run_id,d.turn_id,d.attempt_id,d.call_id,d.entity_id,d.message_id,d.tool_name,d.source_id,d.query_class,d.parent_id,d.original_kind,d.row_scope,d.row_key,d.is_anchor,d.payload_schema,d.payload_json";

#[derive(Debug, Clone, PartialEq)]
pub(super) struct DirectTimelineRow {
    pub record: Record,
    pub has_folded_after: bool,
    pub tail_folded_ended_at: Option<i64>,
}

#[derive(Debug, Clone, PartialEq)]
pub(super) struct Record {
    pub record: HistoryEventRecord,
    pub is_anchor: bool,
}

pub(super) fn decode_row(row: QueryResult) -> Result<Record> {
    let seq = u64::try_from(row.try_get::<i64>("", "seq")?)
        .map_err(|_| HistoryError::Integrity("negative event sequence".into()))?;
    let event_id: String = row.try_get("", "event_id")?;
    let kind: String = row.try_get("", "kind")?;
    let timeline_role_int: i64 = row.try_get("", "timeline_role")?;
    let timeline_role = HistoryTimelineRole::from_db_int(timeline_role_int).ok_or_else(|| {
        HistoryError::Integrity(format!("unknown timeline_role {timeline_role_int}"))
    })?;
    let source_id: Option<String> = row.try_get("", "source_id")?;
    let source = source_id
        .map(|raw| serde_json::from_str::<HistorySource>(&raw))
        .transpose()?;
    let tool_name: Option<String> = row.try_get("", "tool_name")?;
    let query_class: Option<String> = row.try_get("", "query_class")?;
    let original = if let Some(query_class) = query_class {
        let orig_kind_str: String = row.try_get("", "original_kind")?;
        let original_kind: HistoryEntityKind =
            serde_json::from_value(serde_json::Value::String(orig_kind_str))
                .unwrap_or(HistoryEntityKind::Unknown);
        Some(HistoryOriginalInfo {
            query_class,
            parent_id: row.try_get("", "parent_id")?,
            original_kind,
            tool_name: tool_name.clone(),
        })
    } else {
        None
    };
    let row_scope_str: Option<String> = row.try_get("", "row_scope")?;
    let row_scope = row_scope_str
        .as_deref()
        .map(|s| {
            HistoryBusinessRowScope::from_db(s)
                .ok_or_else(|| HistoryError::Integrity(format!("unknown row_scope {s}")))
        })
        .transpose()?;
    let row_key: Option<String> = row.try_get("", "row_key")?;
    if row_scope.is_some() != row_key.is_some() {
        return Err(HistoryError::Integrity(
            "indexed row_scope and row_key presence differ".into(),
        ));
    }

    Ok(Record {
        record: HistoryEventRecord {
            seq,
            event_id,
            kind: kind.into(),
            timeline_role,
            occurred_at: row.try_get("", "occurred_at")?,
            recorded_at: row.try_get("", "recorded_at")?,
            run_id: row.try_get("", "run_id")?,
            turn_id: row.try_get("", "turn_id")?,
            attempt_id: row.try_get("", "attempt_id")?,
            call_id: row.try_get("", "call_id")?,
            entity_id: row.try_get("", "entity_id")?,
            message_id: row.try_get("", "message_id")?,
            tool_name,
            source,
            original,
            row_scope,
            row_key,
            payload_schema: row.try_get("", "payload_schema")?,
            payload_json: row.try_get("", "payload_json")?,
        },
        is_anchor: row.try_get::<i64>("", "is_anchor")? == 1,
    })
}

pub(super) async fn event_exists(db: &impl ConnectionTrait, id: &str) -> Result<bool> {
    Ok(db
        .query_one_raw(statement(
            "SELECT 1 FROM history_events WHERE event_id=?",
            vec![id.into()],
        ))
        .await?
        .is_some())
}

pub(super) async fn anchor_exists(db: &impl ConnectionTrait, row: &str) -> Result<bool> {
    Ok(db
        .query_one_raw(statement(
            "SELECT 1 FROM history_events WHERE row_key=? AND is_anchor=1",
            vec![row.into()],
        ))
        .await?
        .is_some())
}

/// Explicit source-owned obligations only; ordinary History facts never become replay work.
pub(super) async fn unsettled_source_events(
    db: &impl ConnectionTrait,
    source: &HistorySource,
    kind: &str,
    settled_prefix: &str,
) -> Result<Vec<HistoryEventRecord>> {
    let rows = db
        .query_all_raw(statement(
            &format!(
                "SELECT {D_COLUMNS} FROM history_events d WHERE d.source_id = ? AND d.kind = ? \
            AND NOT EXISTS (SELECT 1 FROM history_events s WHERE s.event_id = ? || d.message_id \
                AND s.kind = ? AND s.source_id = d.source_id AND s.message_id = d.message_id \
                AND json_extract(s.payload_json, '$.messageDigest') = json_extract(d.payload_json, '$.messageDigest')) \
            ORDER BY d.seq"
            ),
            vec![
                source_key(source)?.into(),
                kind.to_owned().into(),
                settled_prefix.to_owned().into(),
                settled_prefix.trim_end_matches(':').to_owned().into(),
            ],
        ))
        .await?;
    rows.into_iter()
        .map(|row| Ok(decode_row(row)?.record))
        .collect()
}

pub(super) async fn event(db: &impl ConnectionTrait, id: &str) -> Result<Option<Record>> {
    db.query_one_raw(statement(
        &format!("SELECT {COLUMNS} FROM history_events WHERE event_id=?"),
        vec![id.into()],
    ))
    .await
    .inspect(|_| {
        tracing::debug!(target: "conversation_work", history_sql_read = 1u64, "history SQL read completed");
    })?
    .map(decode_row)
    .transpose()
}

/// Imported receipts may have historical event IDs. The call index identifies both paths.
pub(super) async fn tool_receipt_events(
    db: &impl ConnectionTrait,
    call_id: &str,
    original_id: &str,
) -> Result<Vec<Record>> {
    db.query_all_raw(statement(
        &format!(
            "SELECT {COLUMNS} FROM history_events
             WHERE call_id=? AND (event_id=? OR json_type(payload_json,'$.receiptRef') IS NOT NULL)
             LIMIT 3"
        ),
        vec![call_id.into(), original_id.into()],
    ))
    .await?
    .into_iter()
    .map(decode_row)
    .collect()
}

pub(super) async fn timeline_resource(
    db: &impl ConnectionTrait,
    id: &str,
) -> Result<Option<crate::resource_store::ResourceReference>> {
    if crate::resource_store::resource_key(id).is_err() {
        return Ok(None);
    }
    // Search newest-first for visible candidates without unboundedly loading payloads.
    // A raw ID occurrence is only a prefilter; the shared slot rules decide the grant.
    const PAGE_ROWS: usize = 32;
    let mut through = i64::MAX;
    loop {
        let rows = db
            .query_all_raw(statement(
                "SELECT seq,payload_json FROM history_events
                 WHERE seq<=?1 AND timeline_role IN (1,2)
                   AND payload_schema=?2 AND instr(payload_json, ?3)>0
                 ORDER BY seq DESC LIMIT ?4",
                vec![
                    through.into(),
                    EVENT_SCHEMA.into(),
                    id.into(),
                    (PAGE_ROWS as i32).into(),
                ],
            ))
            .await?;
        for row in &rows {
            let value: String = row.try_get("", "payload_json")?;
            let payload: serde_json::Value = serde_json::from_str(&value)?;
            let mut found = None;
            super::event::visit_product_resource_slots(&payload, false, |_, value| {
                if found.is_none()
                    && value["resourceId"].as_str() == Some(id)
                    && let Ok(reference) =
                        <crate::resource_store::ResourceReference as serde::Deserialize>::deserialize(value)
                {
                    reference.validate().map_err(anyhow::Error::from)?;
                    found = Some(reference);
                }
                Ok(())
            })?;
            if found.is_some() {
                return Ok(found);
            }
            through = row.try_get::<i64>("", "seq")? - 1;
        }
        if rows.len() < PAGE_ROWS {
            return Ok(None);
        }
    }
}

pub(super) const EVENT_HEAD_SQL: &str = "SELECT COALESCE(MAX(seq),0) AS seq FROM history_events";

pub(super) async fn event_head(db: &impl ConnectionTrait) -> Result<u64> {
    let row = db
        .query_one_raw(statement(EVENT_HEAD_SQL, vec![]))
        .await
        .inspect(|_| {
            tracing::debug!(target: "conversation_work", history_sql_read = 1u64, "history SQL read completed");
        })?
        .ok_or_else(|| HistoryError::Integrity("history head query returned no row".into()))?;
    u64::try_from(row.try_get::<i64>("", "seq")?)
        .map_err(|_| HistoryError::Integrity("negative history head".into()))
}

// Older writers gave partless provider reasoning its own completed Work row.
// Exclude only proven empty placeholders before range detection and pagination.
// CASE keeps payload parsing off the ordinary indexed path.
fn visible_work(prefix: &str) -> String {
    format!(
        "{prefix}timeline_role=1 AND CASE
           WHEN {prefix}kind='reasoning_completed'
             AND {prefix}entity_id GLOB 'model:*:presentation:item:*:empty'
             AND {prefix}payload_schema='anywork.event/3'
           THEN CASE WHEN json_valid({prefix}payload_json) THEN NOT (
             json_extract({prefix}payload_json,'$.head.status') IS 'completed'
             AND json_type({prefix}payload_json,'$.head.preview.summary') IS 'null'
             AND json_type({prefix}payload_json,'$.head.preview.hasBody') IS 'false'
           ) ELSE 1 END
           ELSE 1 END"
    )
}

pub(super) fn direct_timeline_sql() -> &'static str {
    static SQL: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    SQL.get_or_init(|| {
        format!(
            "SELECT {D_COLUMNS}, \
                    EXISTS ( \
                        SELECT 1 FROM history_events w \
                        WHERE {work} \
                          AND w.seq>d.seq \
                          AND w.seq<COALESCE( \
                              (SELECT n.seq FROM history_events n \
                               WHERE n.timeline_role=2 AND n.seq>d.seq AND n.seq<? \
                               ORDER BY n.seq ASC LIMIT 1), \
                              ? \
                          ) \
                    ) AS has_folded_after, \
                    CASE \
                        WHEN ?=1 AND NOT EXISTS ( \
                            SELECT 1 FROM history_events n2 \
                            WHERE n2.timeline_role=2 AND n2.seq>d.seq AND n2.seq<? \
                        ) THEN ( \
                            SELECT COALESCE(w2.occurred_at, w2.recorded_at) \
                            FROM history_events w2 \
                            WHERE {tail_work} AND w2.seq>d.seq AND w2.seq<? \
                            ORDER BY w2.seq DESC LIMIT 1 \
                        ) \
                        ELSE NULL \
                    END AS tail_folded_ended_at \
             FROM history_events d \
             WHERE d.timeline_role=2 AND d.seq<=? \
             ORDER BY d.seq DESC \
             LIMIT ?",
            work = visible_work("w."),
            tail_work = visible_work("w2."),
        )
    })
}

pub(super) async fn direct_timeline_entries_at_or_before(
    db: &impl ConnectionTrait,
    upper_seq: u64,
    upper_excl: u64,
    include_tail_end: bool,
    limit: usize,
) -> Result<Vec<DirectTimelineRow>> {
    if upper_seq == 0 || limit == 0 {
        return Ok(Vec::new());
    }
    let upper_excl_i64 = number(upper_excl)?;
    let limit_u64 = u64::try_from(limit).map_err(|_| {
        HistoryError::InvalidDemand("direct timeline prefetch limit overflow".into())
    })?;
    let rows = db
        .query_all_raw(statement(
            direct_timeline_sql(),
            vec![
                upper_excl_i64.into(),
                upper_excl_i64.into(),
                i64::from(include_tail_end).into(),
                upper_excl_i64.into(),
                upper_excl_i64.into(),
                number(upper_seq)?.into(),
                number(limit_u64)?.into(),
            ],
        ))
        .await
        .inspect(|_| {
            tracing::debug!(target: "conversation_work", history_sql_read = 1u64, "history SQL read completed");
        })?;
    rows.into_iter()
        .map(|row| {
            let has_folded_after = row.try_get::<i64>("", "has_folded_after")? != 0;
            let tail_folded_ended_at: Option<i64> = row.try_get("", "tail_folded_ended_at")?;
            let record = decode_row(row)?;
            Ok(DirectTimelineRow {
                record,
                has_folded_after,
                tail_folded_ended_at,
            })
        })
        .collect()
}

pub(super) async fn has_model_reconnect(
    db: &impl ConnectionTrait,
    run: &str,
    turn: &str,
    attempt: &str,
    before: u64,
    retry: u32,
) -> Result<bool> {
    // A transport switch can restart retry numbering inside one attempt. A recovery
    // row has no incident ID: only a single, finally reconnected incident is proof.
    let row = db
        .query_one_raw(statement(
            "WITH matching AS (
                SELECT seq, entity_id, kind, json_extract(payload_json, '$.data.state') AS state
                FROM history_events
                WHERE turn_id=? AND seq<? AND run_id=? AND attempt_id=?
                  AND kind IN (?, ?) AND timeline_role=2 AND payload_schema=?
                  AND CASE WHEN json_valid(payload_json) THEN
                      json_extract(payload_json, '$.data.scope')='model'
                      AND json_extract(payload_json, '$.data.attempt')=?
                  END
             )
             SELECT EXISTS(
                SELECT 1 FROM matching AS confirmed
                WHERE confirmed.kind=? AND confirmed.state='reconnected'
                  AND confirmed.entity_id<>''
                  AND NOT EXISTS(
                      SELECT 1 FROM matching AS other
                      WHERE other.entity_id IS NOT confirmed.entity_id OR other.seq>confirmed.seq
                  )
             ) AS present",
            vec![
                turn.into(),
                number(before)?.into(),
                run.into(),
                attempt.into(),
                HistoryEventKind::ConnectionDisconnected.as_str().into(),
                HistoryEventKind::ConnectionReconnected.as_str().into(),
                EVENT_SCHEMA.into(),
                i64::from(retry).into(),
                HistoryEventKind::ConnectionReconnected.as_str().into(),
            ],
        ))
        .await?
        .ok_or_else(|| HistoryError::Integrity("model reconnect query returned no row".into()))?;
    Ok(row.try_get::<i64>("", "present")? != 0)
}

pub(super) async fn has_work_in_range(
    db: &impl ConnectionTrait,
    lower_excl: u64,
    upper_excl: u64,
) -> Result<bool> {
    if lower_excl.saturating_add(1) >= upper_excl {
        return Ok(false);
    }
    let row = db
        .query_one_raw(statement(
            &format!("SELECT EXISTS(SELECT 1 FROM history_events WHERE {} AND seq>? AND seq<?) AS present", visible_work("")),
            vec![number(lower_excl)?.into(), number(upper_excl)?.into()],
        ))
        .await
        .inspect(|_| {
            tracing::debug!(target: "conversation_work", history_sql_read = 1u64, "history SQL read completed");
        })?
        .ok_or_else(|| HistoryError::Integrity("has_work_in_range returned no row".into()))?;
    Ok(row.try_get::<i64>("", "present")? != 0)
}

pub(super) async fn work_range_events(
    db: &impl ConnectionTrait,
    after_excl: u64,
    upper_incl: u64,
    limit: usize,
) -> Result<Vec<Record>> {
    if after_excl >= upper_incl || limit == 0 {
        return Ok(Vec::new());
    }
    let rows = db
        .query_all_raw(statement(
            &format!(
                "SELECT {COLUMNS} FROM history_events \
                 WHERE {} AND seq>? AND seq<=? \
                 ORDER BY seq ASC LIMIT ?", visible_work("")
            ),
            vec![
                number(after_excl)?.into(),
                number(upper_incl)?.into(),
                number(limit as u64)?.into(),
            ],
        ))
        .await
        .inspect(|_| {
            tracing::debug!(target: "conversation_work", history_sql_read = 1u64, "history SQL read completed");
        })?;
    rows.into_iter().map(decode_row).collect()
}

// Work identities are read exclusively from indexed facts.
fn work_member_id(prefix: &str) -> String {
    format!(
        "CASE
      WHEN nullif({prefix}call_id, '') IS NOT NULL
           AND {prefix}kind IN ('tool_called', 'tool_waiting_approval',
             'tool_backgrounded', 'tool_cancel_requested', 'tool_completed')
        THEN 'call:' || {prefix}call_id
      ELSE coalesce(nullif({prefix}entity_id, ''), {prefix}event_id)
    END"
    )
}

pub struct WorkMemberAnchor {
    pub id: String,
    pub seq: u64,
    pub(super) needs_prior: bool,
}

pub(super) async fn work_member_anchor(
    db: &impl ConnectionTrait,
    seq: u64,
) -> Result<Option<WorkMemberAnchor>> {
    let key = work_member_id("");
    let row = db
        .query_one_raw(statement(
            &format!(
                "SELECT ({key}) AS member, kind FROM history_events
                  WHERE {} AND seq=?1",
                visible_work("")
            ),
            vec![number(seq)?.into()],
        ))
        .await?;
    row.map(|row| {
        let id: String = row.try_get("", "member")?;
        let kind: String = row.try_get("", "kind")?;
        Ok(WorkMemberAnchor {
            needs_prior: kind != "tool_called" && id.starts_with("call:"),
            id,
            seq,
        })
    })
    .transpose()
}

pub(super) async fn work_member_anchors(
    db: &impl ConnectionTrait,
    lower: u64,
    upper: u64,
    after_member: u64,
    limit: u32,
) -> Result<Vec<WorkMemberAnchor>> {
    if lower >= upper {
        return Ok(Vec::new());
    }
    let key = work_member_id("");
    let prior_key = work_member_id("p.");
    let rows = db.query_all_raw(statement(
        &format!("WITH candidates AS (
                    SELECT seq, kind, {key} AS member FROM history_events
                    WHERE {} AND seq>?3 AND seq<=?2
                 )
                 SELECT c.member, c.seq AS first_seq,
                        c.kind <> 'tool_called' AND c.member LIKE 'call:%' AS needs_prior
                 FROM candidates c
                 WHERE NOT EXISTS (
                    SELECT 1 FROM history_events p WHERE p.call_id=substr(c.member, 6)
                      AND c.member LIKE 'call:%' AND p.timeline_role=1
                      AND p.seq>?1 AND p.seq<c.seq AND ({prior_key})=c.member
                 ) AND NOT EXISTS (
                    SELECT 1 FROM history_events p WHERE p.entity_id=c.member
                      AND p.timeline_role=1 AND p.seq>?1 AND p.seq<c.seq AND ({prior_key})=c.member
                 ) AND NOT EXISTS (
                    SELECT 1 FROM history_events p WHERE p.event_id=c.member
                      AND p.timeline_role=1 AND p.seq>?1 AND p.seq<c.seq AND ({prior_key})=c.member
                 )
                 ORDER BY c.seq LIMIT ?4", visible_work("")),
        vec![number(lower)?.into(), number(upper)?.into(), number(after_member)?.into(), i64::from(limit).into()],
    )).await.inspect(|_| {
        tracing::debug!(target: "conversation_work", history_sql_read = 1u64, "work member anchors");
    })?;
    rows.into_iter()
        .map(|row| {
            Ok(WorkMemberAnchor {
                id: row.try_get("", "member")?,
                seq: row.try_get::<i64>("", "first_seq")? as u64,
                needs_prior: row.try_get::<i64>("", "needs_prior")? != 0,
            })
        })
        .collect()
}

#[derive(Debug)]
pub struct WorkRecord {
    pub member_id: String,
    pub record: HistoryEventRecord,
    pub has_more: bool,
}

// Select named public envelope positions. The work summary does not need a
// card preview, and neither query transports a waiting presentation or Data.
fn work_display_columns(head: &str) -> String {
    format!(
        "
    CASE WHEN payload_schema='anywork.event/3' THEN json_object(
        'contract', payload_json -> '$.contract',
        'type', payload_json -> '$.type',
        'meta', json_object(
            'entityId', payload_json -> '$.meta.entityId',
            'entityKind', payload_json -> '$.meta.entityKind',
            'delivery', payload_json -> '$.meta.delivery',
            'state', payload_json -> '$.meta.state',
            'startedAt', payload_json -> '$.meta.startedAt',
            'finishedAt', payload_json -> '$.meta.finishedAt',
            'presentationContract', payload_json -> '$.meta.presentationContract',
            'tool', payload_json -> '$.meta.tool'
        ),
        'head', {head}
    ) ELSE '' END
"
    )
}

#[derive(Clone, Copy)]
pub(super) enum WorkProjection {
    Head,
    Detail,
}

impl WorkProjection {
    fn sql(self, selected: &str) -> String {
        if matches!(self, Self::Detail) {
            return bounded_work_projection(selected);
        }
        let headers = D_COLUMNS
            .strip_suffix("d.payload_json")
            .expect("payload is the final column");
        let head = work_display_columns("payload_json -> '$.head'");
        format!(
            "{selected}
             SELECT {headers} ({head}) AS payload_json, chosen.member,
                    count(*) OVER ()=?4 AS has_more
             FROM selected chosen JOIN history_events d USING (seq)
             WHERE ?5=0
             ORDER BY d.seq"
        )
    }
}

pub(super) async fn work_endpoint(
    db: &impl ConnectionTrait,
    after: u64,
    through: u64,
    first: bool,
) -> Result<Option<WorkEndpoint>> {
    // Both directions can seek in idx_events_work, which contains exactly timeline_role=1.
    let order = if first { "ASC" } else { "DESC" };
    db.query_one_raw(statement(
        &format!(
            "SELECT seq, COALESCE(occurred_at, recorded_at) AS event_time_ms
                  FROM history_events WHERE {} AND seq>? AND seq<=?
                  ORDER BY seq {order} LIMIT 1",
            visible_work("")
        ),
        vec![number(after)?.into(), number(through)?.into()],
    ))
    .await?
    .map(|row| {
        Ok(WorkEndpoint {
            seq: u64::try_from(row.try_get::<i64>("", "seq")?)
                .map_err(|_| HistoryError::Integrity("negative work sequence".into()))?,
            event_time_ms: row.try_get("", "event_time_ms")?,
        })
    })
    .transpose()
}

pub(super) async fn committed_timeline_events(
    db: &impl ConnectionTrait,
    after: u64,
    through: u64,
    limit: usize,
) -> Result<Vec<HistoryEventRecord>> {
    let columns = COLUMNS
        .strip_suffix("payload_json")
        .expect("payload is the final column");
    // Catch-up needs every sequence number, including hidden events.
    let rows = db.query_all_raw(statement(
        &format!("SELECT {columns}
                  ({}) AS visible_work,
                  CASE WHEN timeline_role=2 OR (row_scope='turn' AND kind='turn_ended')
                       THEN payload_json ELSE '' END AS payload_json
                  FROM history_events WHERE seq>? AND seq<=? ORDER BY seq LIMIT ?", visible_work("")),
        vec![number(after)?.into(), number(through)?.into(), number(limit as u64)?.into()],
    )).await.inspect(|_| {
        tracing::debug!(target: "conversation_work", history_sql_read = 1u64, "committed timeline events");
    })?;
    rows.into_iter()
        .map(|row| {
            let visible: bool = row.try_get("", "visible_work")?;
            let mut record = decode_row(row)?.record;
            if record.timeline_role == HistoryTimelineRole::Work && !visible {
                record.timeline_role = HistoryTimelineRole::Hidden;
            }
            Ok(record)
        })
        .collect()
}

fn decode_work_row(row: QueryResult) -> Result<WorkRecord> {
    Ok(WorkRecord {
        member_id: row.try_get("", "member")?,
        has_more: row.try_get::<i64>("", "has_more")? != 0,
        record: decode_row(row)?.record,
    })
}

fn bounded_work_projection(selected: &str) -> String {
    format!(
        "{selected}, sized AS MATERIALIZED (
        SELECT seq, member,
               sum(length(CAST(payload_json AS BLOB))) OVER (ORDER BY seq) AS total,
               row_number() OVER (ORDER BY seq) AS ordinal,
               count(*) OVER () AS scanned
        FROM selected JOIN history_events USING (seq)
    )
    SELECT {D_COLUMNS}, b.member, b.ordinal<b.scanned AS has_more
    FROM sized b JOIN history_events d ON d.seq=b.seq
    WHERE b.total<=?5 AND b.ordinal<?4
    ORDER BY d.seq"
    )
}

pub(super) async fn prior_work_calls(
    db: &impl ConnectionTrait,
    ids: &str,
    before: u64,
    after: u64,
    byte_budget: u32,
    projection: WorkProjection,
) -> Result<Vec<WorkRecord>> {
    if before == 0 {
        return Ok(Vec::new());
    }
    let sql = projection.sql(
        "WITH requested AS (SELECT value AS id FROM json_each(?1)),
         selected AS MATERIALIZED (
            SELECT seq, r.id AS member FROM requested r
            JOIN history_events d ON d.seq=(
                SELECT seq FROM history_events
                 WHERE call_id=substr(r.id, 6) AND kind='tool_called' AND seq<=?2
                 ORDER BY seq DESC LIMIT 1
            )
            WHERE seq>?3 ORDER BY seq LIMIT ?4
         )",
    );
    let rows = db.query_all_raw(statement(&sql, vec![
        ids.into(), number(before)?.into(), number(after)?.into(), 64i64.into(), i64::from(byte_budget).into(),
    ])).await.inspect(|_| {
        tracing::debug!(target: "conversation_work", history_sql_read = 1u64, "prior work calls");
    })?;
    rows.into_iter().map(decode_work_row).collect()
}

pub(super) async fn work_member_events(
    db: &impl ConnectionTrait,
    ids: &str,
    after: u64,
    upper: u64,
    byte_budget: u32,
    projection: WorkProjection,
) -> Result<Vec<WorkRecord>> {
    let query_limit = if matches!(projection, WorkProjection::Detail) {
        65i64
    } else {
        64
    };
    let key = work_member_id("");
    let sql = projection.sql(&format!(
        "WITH requested AS (SELECT value AS id FROM json_each(?1)),
         candidates AS (
            SELECT d.seq FROM requested r JOIN history_events d ON d.call_id=substr(r.id, 6)
            WHERE r.id LIKE 'call:%' AND d.timeline_role=1 AND d.seq>?2 AND d.seq<=?3
            UNION SELECT d.seq FROM requested r JOIN history_events d ON d.entity_id=r.id
            WHERE d.timeline_role=1 AND d.seq>?2 AND d.seq<=?3
            UNION SELECT d.seq FROM requested r JOIN history_events d ON d.event_id=r.id
            WHERE d.timeline_role=1 AND d.seq>?2 AND d.seq<=?3
         ), selected AS MATERIALIZED (
            SELECT seq, {key} AS member FROM candidates
            JOIN history_events USING (seq)
            WHERE ({key}) IN (SELECT id FROM requested)
            ORDER BY seq LIMIT ?4
         )"
    ));
    let rows = db.query_all_raw(statement(&sql, vec![
        ids.into(), number(after)?.into(), number(upper)?.into(), query_limit.into(), i64::from(byte_budget).into(),
    ])).await.inspect(|_| {
        tracing::debug!(target: "conversation_work", history_sql_read = 1u64, "work member events");
    })?;
    rows.into_iter().map(decode_work_row).collect()
}

pub(super) async fn latest_work_revisions(
    db: &impl ConnectionTrait,
    member: &str,
    lower: u64,
    upper: u64,
    limit: usize,
) -> Result<Vec<WorkRecord>> {
    let key = work_member_id("d.");
    let sql = format!(
        "WITH candidates AS (
            SELECT seq FROM (SELECT d.seq FROM history_events d
                WHERE d.call_id=substr(?1,6) AND d.timeline_role=1 AND ({key})=?1
                AND d.seq>?2 AND d.seq<=?3 ORDER BY d.seq DESC LIMIT ?4)
            WHERE ?1 LIKE 'call:%'
            UNION SELECT seq FROM (SELECT d.seq FROM history_events d
                WHERE d.entity_id=?1 AND d.timeline_role=1 AND ({key})=?1
                AND d.seq>?2 AND d.seq<=?3 ORDER BY d.seq DESC LIMIT ?4)
            UNION SELECT seq FROM history_events d
                WHERE d.event_id=?1 AND d.timeline_role=1 AND ({key})=?1
                AND d.seq>?2 AND d.seq<=?3
         ), chosen AS (
            SELECT seq FROM candidates ORDER BY seq DESC LIMIT ?4
         )
         SELECT {D_COLUMNS}, ?1 AS member, 0 AS has_more
         FROM chosen JOIN history_events d USING (seq) ORDER BY d.seq DESC"
    );
    let rows = db.query_all_raw(statement(&sql, vec![
        member.into(), number(lower)?.into(), number(upper)?.into(), number(limit as u64)?.into(),
    ])).await.inspect(|_| {
        tracing::debug!(target: "conversation_work", history_sql_read = 1u64, "latest work revisions");
    })?;
    rows.into_iter().map(decode_work_row).collect()
}

pub(super) async fn work_content_provider(
    db: &impl ConnectionTrait,
    member: &str,
    between: std::ops::Range<u64>,
    logical_key: &str,
) -> Result<Option<Record>> {
    let identity = work_member_id("d.");
    let query = format!(
        "SELECT {D_COLUMNS} FROM history_events d
         WHERE d.seq>=?1 AND d.seq<?2 AND d.timeline_role=1
           AND (d.call_id=substr(?3,6) OR d.entity_id=?3 OR d.event_id=?3)
           AND ({identity})=?3 AND d.payload_schema=?5
           AND json_type(d.payload_json,?4) NOT IN ('null')
         ORDER BY d.seq DESC LIMIT 1"
    );
    db.query_one_raw(statement(
        &query,
        vec![
            number(between.start)?.into(),
            number(between.end)?.into(),
            member.into(),
            format!("$.{logical_key}").into(),
            super::EVENT_SCHEMA.into(),
        ],
    ))
    .await?
    .map(decode_row)
    .transpose()
}

pub(super) async fn original_by_entity(
    db: &impl ConnectionTrait,
    entity: &str,
    through: u64,
) -> Result<Option<Record>> {
    db.query_one_raw(statement(
        &format!(
            "SELECT {COLUMNS} FROM history_events \
             WHERE entity_id=? AND query_class IS NOT NULL AND seq<=? ORDER BY seq DESC LIMIT 1"
        ),
        vec![entity.into(), number(through)?.into()],
    ))
    .await
    .inspect(|_| {
        tracing::debug!(target: "conversation_work", history_sql_read = 1u64, "history SQL read completed");
    })?
    .map(decode_row)
    .transpose()
}

pub(super) async fn head(db: &impl ConnectionTrait, row: &str, cut: u64) -> Result<Option<Record>> {
    db.query_one_raw(statement(
        &format!(
            "SELECT {COLUMNS} FROM history_events WHERE row_key=? AND seq<=? ORDER BY seq DESC LIMIT 1"
        ),
        vec![row.into(), number(cut)?.into()],
    ))
    .await
    .inspect(|_| {
        tracing::debug!(target: "conversation_work", history_sql_read = 1u64, "history SQL read completed");
    })?
    .map(decode_row)
    .transpose()
}

pub(super) async fn anchor(db: &impl ConnectionTrait, row: &str) -> Result<Option<Record>> {
    db.query_one_raw(statement(
        &format!("SELECT {COLUMNS} FROM history_events WHERE row_key=? AND is_anchor=1"),
        vec![row.into()],
    ))
    .await
    .inspect(|_| {
        tracing::debug!(target: "conversation_work", history_sql_read = 1u64, "history SQL read completed");
    })?
    .map(decode_row)
    .transpose()
}

pub(super) async fn business_anchors(
    db: &impl ConnectionTrait,
    scope: HistoryBusinessRowScope,
    through: u64,
    before: Option<u64>,
    limit: usize,
) -> Result<Vec<(String, u64)>> {
    if limit == 0 {
        return Ok(Vec::new());
    }
    let upper = before.map_or(through, |b| b.saturating_sub(1).min(through));
    let rows = db
        .query_all_raw(statement(
            "SELECT row_key, seq FROM history_events \
             WHERE is_anchor=1 AND row_scope=? AND seq<=? \
             ORDER BY seq DESC LIMIT ?",
            vec![
                scope.as_str().into(),
                number(upper)?.into(),
                number(limit as u64)?.into(),
            ],
        ))
        .await
        .inspect(|_| {
            tracing::debug!(target: "conversation_work", history_sql_read = 1u64, "history SQL read completed");
        })?;
    let mut anchors = Vec::with_capacity(rows.len());
    for row in rows {
        let key: String = row.try_get("", "row_key")?;
        let seq = u64::try_from(row.try_get::<i64>("", "seq")?)
            .map_err(|_| HistoryError::Integrity("negative anchor sequence".into()))?;
        anchors.push((key, seq));
    }
    Ok(anchors)
}

pub(super) fn event_filter(query: &HistoryEventsQuery) -> Result<(String, Vec<Value>)> {
    Ok(match query {
        HistoryEventsQuery::AllEvents => ("1=1".into(), vec![]),
        HistoryEventsQuery::Entity { entity_id } => {
            ("entity_id=?".into(), vec![entity_id.clone().into()])
        }
        HistoryEventsQuery::Turn { turn_id } => ("turn_id=?".into(), vec![turn_id.clone().into()]),
        HistoryEventsQuery::Source { source } => {
            ("source_id=?".into(), vec![source_key(source)?.into()])
        }
        HistoryEventsQuery::Call { call_id } => ("call_id=?".into(), vec![call_id.clone().into()]),
        HistoryEventsQuery::Originals { scope } => {
            let mut clauses = vec!["query_class IS NOT NULL".to_owned()];
            let mut values = Vec::new();
            match &scope.query_class {
                pl_studio_protocol::ChatClassFilter::All {} => {}
                pl_studio_protocol::ChatClassFilter::Class { value: query_class } => {
                    clauses.push("query_class=?".into());
                    values.push(query_class.clone().into());
                }
            }
            if let Some(parent) = &scope.parent_id {
                clauses.push("parent_id=?".into());
                values.push(parent.as_str().to_owned().into());
            }
            (clauses.join(" AND "), values)
        }
        HistoryEventsQuery::TextOriginals => (
            "query_class IS NOT NULL AND original_kind IN ('text','input')".into(),
            vec![],
        ),
    })
}

pub(super) async fn events_filtered(
    db: &impl ConnectionTrait,
    query: &HistoryEventsQuery,
    min_excl: u64,
    max_incl: u64,
    ascending: bool,
    limit: usize,
) -> Result<Vec<Record>> {
    if min_excl >= max_incl || limit == 0 {
        return Ok(Vec::new());
    }
    let (predicate, mut values) = event_filter(query)?;
    values.push(number(min_excl)?.into());
    values.push(number(max_incl)?.into());
    values.push(number(limit as u64)?.into());
    let order = if ascending { "ASC" } else { "DESC" };
    let rows = db
        .query_all_raw(statement(
            &format!(
                "SELECT {COLUMNS} FROM history_events \
                 WHERE {predicate} AND seq>? AND seq<=? \
                 ORDER BY seq {order} LIMIT ?"
            ),
            values,
        ))
        .await
        .inspect(|_| {
            tracing::debug!(target: "conversation_work", history_sql_read = 1u64, "history SQL read completed");
        })?;
    rows.into_iter().map(decode_row).collect()
}

pub(super) async fn events_session_filtered(
    db: &impl ConnectionTrait,
    filter: &super::reader::HistorySessionWindowFilter,
    min_excl: u64,
    max_incl: u64,
    ascending: bool,
    limit: usize,
) -> Result<Vec<Record>> {
    if min_excl >= max_incl || limit == 0 {
        return Ok(Vec::new());
    }
    let mut clauses = Vec::new();
    let mut values: Vec<Value> = Vec::new();
    let mut roles = Vec::new();
    if filter.include_boundary {
        roles.push(HistoryTimelineRole::Boundary.as_db_int());
    }
    if filter.include_work {
        roles.push(HistoryTimelineRole::Work.as_db_int());
    }
    if filter.include_hidden {
        roles.push(HistoryTimelineRole::Hidden.as_db_int());
    }
    if roles.is_empty() {
        return Ok(Vec::new());
    }
    if roles.len() < 3 {
        let placeholders = vec!["?"; roles.len()].join(",");
        clauses.push(format!("timeline_role IN ({placeholders})"));
        for role in roles {
            values.push(role.into());
        }
    }
    if let Some(turn_id) = &filter.turn_id {
        clauses.push("turn_id=?".into());
        values.push(turn_id.clone().into());
    }
    if let Some(call_id) = &filter.call_id {
        clauses.push("call_id=?".into());
        values.push(call_id.clone().into());
    }
    clauses.push("seq>? AND seq<=?".into());
    values.push(number(min_excl)?.into());
    values.push(number(max_incl)?.into());
    values.push(number(limit as u64)?.into());
    let predicate = clauses.join(" AND ");
    let order = if ascending { "ASC" } else { "DESC" };
    let rows = db
        .query_all_raw(statement(
            &format!(
                "SELECT {COLUMNS} FROM history_events \
                 WHERE {predicate} ORDER BY seq {order} LIMIT ?"
            ),
            values,
        ))
        .await
        .inspect(|_| {
            tracing::debug!(target: "conversation_work", history_sql_read = 1u64, "history SQL read completed");
        })?;
    rows.into_iter().map(decode_row).collect()
}

pub(super) async fn count_work_in_range(
    db: &impl ConnectionTrait,
    lower_excl: u64,
    upper_excl: u64,
    turn_id: Option<&str>,
) -> Result<u64> {
    if lower_excl.saturating_add(1) >= upper_excl {
        return Ok(0);
    }
    let mut values = vec![number(lower_excl)?.into(), number(upper_excl)?.into()];
    let turn_clause = if let Some(turn_id) = turn_id {
        values.push(turn_id.to_owned().into());
        " AND turn_id=?"
    } else {
        ""
    };
    let row = db
        .query_one_raw(statement(
            &format!(
                "SELECT COUNT(*) AS cnt FROM history_events \
                 WHERE {} AND seq>? AND seq<?{turn_clause}", visible_work("")
            ),
            values,
        ))
        .await
        .inspect(|_| {
            tracing::debug!(target: "conversation_work", history_sql_read = 1u64, "history SQL read completed");
        })?
        .ok_or_else(|| HistoryError::Integrity("count_work_in_range returned no row".into()))?;
    u64::try_from(row.try_get::<i64>("", "cnt")?)
        .map_err(|_| HistoryError::Integrity("negative work count".into()))
}

pub(super) async fn next_boundary_seq_after(
    db: &impl ConnectionTrait,
    after_seq: u64,
    upper_excl: u64,
    turn_id: Option<&str>,
) -> Result<Option<u64>> {
    if after_seq.saturating_add(1) >= upper_excl {
        return Ok(None);
    }
    let mut values = vec![number(after_seq)?.into(), number(upper_excl)?.into()];
    let turn_clause = if let Some(turn_id) = turn_id {
        values.push(turn_id.to_owned().into());
        " AND turn_id=?"
    } else {
        ""
    };
    let row = db
        .query_one_raw(statement(
            &format!(
                "SELECT seq FROM history_events \
                 WHERE timeline_role=2 AND seq>? AND seq<?{turn_clause} \
                 ORDER BY seq ASC LIMIT 1"
            ),
            values,
        ))
        .await
        .inspect(|_| {
            tracing::debug!(target: "conversation_work", history_sql_read = 1u64, "history SQL read completed");
        })?;
    row.map(|row| {
        u64::try_from(row.try_get::<i64>("", "seq")?)
            .map_err(|_| HistoryError::Integrity("negative boundary seq".into()))
    })
    .transpose()
}

pub(super) async fn insert_event(
    db: &impl ConnectionTrait,
    event: &HistoryEvent,
) -> Result<Option<u64>> {
    let source_id = event.source.as_ref().map(source_key).transpose()?;
    let (query_class, parent_id, original_kind) = match &event.original {
        Some(original) => {
            let kind = match serde_json::to_value(original.original_kind)? {
                serde_json::Value::String(text) => text,
                _ => {
                    return Err(HistoryError::InvalidEvent(
                        "original kind did not serialize as string".into(),
                    ));
                }
            };
            (
                Some(original.query_class.clone()),
                original.parent_id.clone(),
                Some(kind),
            )
        }
        None => (None, None, None),
    };
    let row_scope = event.row_scope.map(|scope| scope.as_str().to_owned());
    let inserted = db.query_one_raw(statement(
        &format!(
            "INSERT INTO history_events({COLUMNS})
             VALUES((SELECT COALESCE(MAX(seq),0)+1 FROM history_events),?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?)
             ON CONFLICT(event_id) DO NOTHING RETURNING seq"
        ),
        vec![
            event.event_id.clone().into(),
            event.kind.as_str().to_owned().into(),
            event.timeline_role.as_db_int().into(),
            event.occurred_at.into(),
            event.recorded_at.into(),
            event.run_id.clone().into(),
            event.turn_id.clone().into(),
            event.attempt_id.clone().into(),
            event.call_id.clone().into(),
            event.entity_id.clone().into(),
            event.message_id.clone().into(),
            event.tool_name.clone().into(),
            source_id.into(),
            query_class.into(),
            parent_id.into(),
            original_kind.into(),
            row_scope.into(),
            event.row_key.clone().into(),
            i64::from(event.is_anchor).into(),
            event.payload_schema.clone().into(),
            event.payload_json.clone().into(),
        ],
    ))
    .await
    .map_err(insert_error)?;
    if let Some(row) = inserted {
        tracing::debug!(target: "conversation_work", history_sql_write = 1u64, "history SQL event write completed");
        let seq = u64::try_from(row.try_get::<i64>("", "seq")?)
            .map_err(|_| HistoryError::Integrity("negative inserted event sequence".into()))?;
        Ok(Some(seq))
    } else {
        Ok(None)
    }
}

fn insert_error(error: DbErr) -> HistoryError {
    if let Some(SqlErr::UniqueConstraintViolation(message)) = error.sql_err() {
        HistoryError::Conflict(message)
    } else {
        error.into()
    }
}
