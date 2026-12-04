use sea_orm::{ConnectionTrait, DatabaseBackend, DbErr, QueryResult, SqlErr, Statement, Value};
use sha2::{Digest, Sha256};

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

/// The live original has a fixed event ID. Imported receipts may have a historical event ID and
/// always have a chunked body, which can be located through the existing call and owner indexes.
pub(super) async fn tool_receipt_events(
    db: &impl ConnectionTrait,
    call_id: &str,
    original_id: &str,
    body_key: &str,
) -> Result<Vec<(Record, bool)>> {
    let rows = db
        .query_all_raw(statement(
            &format!(
                "SELECT {COLUMNS}, b.body_id IS NOT NULL AS chunked \
                 FROM history_events AS e LEFT JOIN history_bodies AS b \
                   ON b.owner_event_id=e.event_id AND b.body_key=? \
                 WHERE e.call_id=? AND (e.event_id=? OR b.body_id IS NOT NULL) LIMIT 3"
            ),
            vec![body_key.into(), call_id.into(), original_id.into()],
        ))
        .await?;
    rows.into_iter()
        .map(|row| {
            let chunked = row.try_get::<i64>("", "chunked")? != 0;
            Ok((decode_row(row)?, chunked))
        })
        .collect()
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

pub(super) fn direct_timeline_sql() -> &'static str {
    static SQL: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    SQL.get_or_init(|| {
        format!(
            "SELECT {D_COLUMNS}, \
                    EXISTS ( \
                        SELECT 1 FROM history_events w \
                        WHERE w.timeline_role=1 \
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
                            WHERE w2.timeline_role=1 AND w2.seq>d.seq AND w2.seq<? \
                            ORDER BY w2.seq DESC LIMIT 1 \
                        ) \
                        ELSE NULL \
                    END AS tail_folded_ended_at \
             FROM history_events d \
             WHERE d.timeline_role=2 AND d.seq<=? \
             ORDER BY d.seq DESC \
             LIMIT ?"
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
            "SELECT EXISTS(SELECT 1 FROM history_events WHERE timeline_role=1 AND seq>? AND seq<?) AS present",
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
                 WHERE timeline_role=1 AND seq>? AND seq<=? \
                 ORDER BY seq ASC LIMIT ?"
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

// Indexed event facts take precedence. Only legacy rows missing the relevant
// column need to read the envelope, and invalid JSON never reaches an extractor.
fn work_tool_kind(prefix: &str) -> String {
    format!(
        "{prefix}kind IN ('tool_called', 'tool_waiting_approval',
        'tool_backgrounded', 'tool_cancel_requested', 'tool_completed')"
    )
}

fn work_member_id(prefix: &str) -> String {
    let kind = work_tool_kind(prefix);
    format!("CASE
      WHEN {kind} THEN
        coalesce('call:' || nullif({prefix}call_id, ''),
          CASE WHEN {prefix}payload_schema = 'anywork.event/1' AND json_valid({prefix}payload_json)
          THEN CASE WHEN json_extract({prefix}payload_json, '$.meta.entityKind') IN ('toolCall', 'interaction')
            THEN 'call:' || coalesce(
              CASE WHEN json_type({prefix}payload_json, '$.meta.tool.callId')='text'
                   THEN nullif(json_extract({prefix}payload_json, '$.meta.tool.callId'), '') END,
              CASE WHEN json_type({prefix}payload_json, '$.meta.entityId')='text'
                   THEN nullif(json_extract({prefix}payload_json, '$.meta.entityId'), '') END) END END,
          {prefix}event_id)
      ELSE coalesce(nullif({prefix}entity_id, ''),
          CASE WHEN {prefix}payload_schema = 'anywork.event/1' AND json_valid({prefix}payload_json)
          THEN CASE WHEN json_extract({prefix}payload_json, '$.meta.entityKind') IN
               ('reasoning', 'agent', 'fileChange', 'skill')
               AND json_type({prefix}payload_json, '$.meta.entityId')='text'
               THEN nullif(json_extract({prefix}payload_json, '$.meta.entityId'), '') END END,
          {prefix}event_id)
    END")
}

// Schema 27 can maintain this optional sparse index when opened by its writer.
const WORK_LEGACY: &str = "CASE
    WHEN kind IN ('tool_called', 'tool_waiting_approval', 'tool_backgrounded',
                  'tool_cancel_requested', 'tool_completed') THEN nullif(call_id, '') IS NULL
    ELSE nullif(entity_id, '') IS NULL END";

pub(super) async fn ensure_work_legacy_index(db: &impl ConnectionTrait) -> Result<()> {
    db.execute_unprepared(&format!(
        "CREATE INDEX IF NOT EXISTS idx_events_work_legacy ON history_events(seq)
         WHERE (timeline_role=1 OR kind='tool_called') AND ({WORK_LEGACY})"
    ))
    .await?;
    Ok(())
}

pub(super) async fn has_legacy_work(
    db: &impl ConnectionTrait,
    lower: u64,
    upper: u64,
) -> Result<bool> {
    Ok(db.query_one_raw(statement(
        &format!("SELECT 1 FROM history_events
                  WHERE timeline_role=1 AND seq>? AND seq<=? AND ({WORK_LEGACY}) LIMIT 1"),
        vec![number(lower)?.into(), number(upper)?.into()],
    )).await.inspect(|_| {
        tracing::debug!(target: "conversation_work", history_sql_read = 1u64, "legacy work presence");
    })?.is_some())
}

pub(super) struct WorkMemberAnchor {
    pub id: String,
    pub seq: u64,
    pub needs_prior: bool,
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
                  WHERE timeline_role=1 AND seq=?1"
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
    legacy: bool,
) -> Result<Vec<WorkMemberAnchor>> {
    if lower >= upper {
        return Ok(Vec::new());
    }
    let key = work_member_id("");
    let prior_key = work_member_id("p.");
    let (legacy_cte, legacy_predecessor) = if legacy {
        (
            format!(
                "legacy AS MATERIALIZED (
                SELECT seq, {key} AS member FROM history_events
                WHERE timeline_role=1 AND seq>?1 AND seq<=?2 AND ({WORK_LEGACY})
            ),"
            ),
            "AND NOT EXISTS (SELECT 1 FROM legacy p WHERE p.member=c.member AND p.seq<c.seq)",
        )
    } else {
        (String::new(), "")
    };
    let rows = db.query_all_raw(statement(
        &format!("WITH {legacy_cte} candidates AS (
                    SELECT seq, kind, {key} AS member FROM history_events
                    WHERE timeline_role=1 AND seq>?3 AND seq<=?2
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
                 ) {legacy_predecessor}
                 ORDER BY c.seq LIMIT ?4"),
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
pub(super) struct WorkRecord {
    pub member_id: String,
    pub record: HistoryEventRecord,
    pub has_more: bool,
}

// Only status fields enter summary decoding. SQLite never returns a body
// manifest or arbitrary tool data for Work rows in either summary path.
const WORK_HEAD_PAYLOAD: &str = "
    CASE WHEN payload_schema='anywork.event/1' AND json_valid(payload_json)
    THEN CASE WHEN json_type(payload_json, '$.contract')='text'
               AND json_type(payload_json, '$.type')='text'
               AND json_type(payload_json, '$.data') IS NOT NULL
               AND coalesce(json_type(payload_json, '$.bodies'), 'array')='array'
    THEN json_object(
        'contract', json_extract(payload_json, '$.contract'),
        'type', json_extract(payload_json, '$.type'),
        'meta', json_object(
            'entityId', json_extract(payload_json, '$.meta.entityId'),
            'entityKind', json_extract(payload_json, '$.meta.entityKind'),
            'delivery', json_extract(payload_json, '$.meta.delivery'),
            'state', json_extract(payload_json, '$.meta.state'),
            'startedAt', json_extract(payload_json, '$.meta.startedAt'),
            'finishedAt', json_extract(payload_json, '$.meta.finishedAt'),
            'tool', json_extract(payload_json, '$.meta.tool')
        ),
        'data', CASE WHEN json_type(payload_json, '$.data') <> 'null' THEN
            json_object('state', json_object('kind', json_extract(payload_json, '$.data.state.kind')),
                        'outcome', json_object('kind', json_extract(payload_json, '$.data.outcome.kind')))
            ELSE NULL END
    ) ELSE '' END ELSE '' END
";

// SQL projects only row data; neither a body nor an arbitrary object crosses
// the database boundary. Keep this projection alongside the summary projection.
fn work_list_payload() -> String {
    format!(
        "coalesce(json_patch(nullif(({WORK_HEAD_PAYLOAD}), ''),
          CASE json_extract(payload_json, '$.meta.entityKind')
          WHEN 'reasoning' THEN json_object('data', json_object(
              'hasBody', EXISTS(SELECT 1 FROM json_each(payload_json,'$.bodies')
                         WHERE CASE WHEN type='object' THEN
                             json_extract(value,'$.key')='body' OR json_extract(value,'$.role')='body' END),
              'reasoningPreview', (SELECT substr(json_extract(value,'$.inlineText'),1,120)
                         FROM json_each(payload_json,'$.bodies')
                         WHERE CASE WHEN type='object' THEN json_extract(value,'$.role') END='reasoning_summary'
                         LIMIT 1)))
          WHEN 'agent' THEN json_object('data', json_object(
              'name', substr(json_extract(payload_json, '$.data.name'),1,192),
              'agentId', substr(json_extract(payload_json, '$.data.agentId'),1,192),
              'role', substr(json_extract(payload_json, '$.data.role'),1,192),
              'identity', json_object(
                  'agentId', substr(coalesce(json_extract(payload_json,'$.data.identity.agentId'),
                           json_extract(payload_json,'$.data.identity.id')),1,192),
                  'name', substr(coalesce(json_extract(payload_json,'$.data.identity.name'),
                           json_extract(payload_json,'$.data.identity.displayName')),1,192),
                  'role', substr(json_extract(payload_json,'$.data.identity.role'),1,192),
                  'path', substr(json_extract(payload_json,'$.data.identity.path'),1,192),
                  'taskSummary', substr(coalesce(json_extract(payload_json,'$.data.identity.taskSummary'),
                           json_extract(payload_json,'$.data.identity.task_summary'),
                           json_extract(payload_json,'$.data.identity.task')),1,192)),
              'summary', substr(coalesce(json_extract(payload_json,'$.data.taskSummary'),
                         json_extract(payload_json,'$.data.task_summary'),
                         json_extract(payload_json,'$.data.summary'),
                         json_extract(payload_json,'$.data.outcome.data.summary'),
                         json_extract(payload_json,'$.data.outcome.data.reason'),
                         json_extract(payload_json,'$.data.outcome.data.error')),1,192)))
          WHEN 'fileChange' THEN json_object('data', json_object(
              'path', substr(json_extract(payload_json, '$.data.path'),1,192),
              'summary', substr(json_extract(payload_json, '$.data.summary'),1,192)))
          WHEN 'skill' THEN json_object('data', json_object(
              'name', substr(coalesce(json_extract(payload_json,'$.data.activation.name'),
                         json_extract(payload_json,'$.data.name')),1,192),
              'summary', substr(coalesce(json_extract(payload_json,'$.data.activation.summary'),
                         json_extract(payload_json,'$.data.activation.description'),
                         json_extract(payload_json,'$.data.summary')),1,192)))
          ELSE json_object(
              'meta', json_object('presentationContract', substr(json_extract(payload_json, '$.meta.presentationContract'),1,128)),
              'data', json_object(
                  'exitCode', CASE WHEN json_type(payload_json,'$.data.state.output.exitCode')='integer'
                                   THEN json_extract(payload_json,'$.data.state.output.exitCode') END,
                  'hasOutputArtifacts', CASE WHEN json_extract(payload_json, '$.meta.presentationContract')='builtin.show_files@1'
                     THEN EXISTS(SELECT 1 FROM json_each(payload_json,'$.bodies')
                                 WHERE CASE WHEN type='object' THEN json_extract(value,'$.key') END='tool.output-artifacts')
                     ELSE 0 END,
                  'forwardedCallIds', json(CASE WHEN
                      json_type(payload_json,'$.data.state.output.forwardedCallIds')='array'
                      AND json_array_length(payload_json,'$.data.state.output.forwardedCallIds')<=16
                      AND NOT EXISTS (SELECT 1 FROM json_each(payload_json,'$.data.state.output.forwardedCallIds')
                                      WHERE type<>'text' OR length(value)>192)
                      THEN json_extract(payload_json,'$.data.state.output.forwardedCallIds') ELSE '[]' END)))
          END), '')"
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
        let head = work_list_payload();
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

pub(super) async fn work_heads(
    db: &impl ConnectionTrait,
    after: u64,
    through: u64,
    limit: usize,
    committed: bool,
) -> Result<Vec<WorkRecord>> {
    let key = work_member_id("");
    let columns = COLUMNS
        .strip_suffix("payload_json")
        .expect("payload is the final column");
    let predicate = if committed { "" } else { "AND timeline_role=1" };
    let rows = db.query_all_raw(statement(
        &format!("SELECT {columns}
                  CASE WHEN timeline_role=1 THEN ({WORK_HEAD_PAYLOAD})
                       WHEN timeline_role=2 THEN payload_json ELSE '' END AS payload_json,
                  CASE WHEN timeline_role=1 THEN ({key}) ELSE '' END AS member,
                  0 AS has_more
                  FROM history_events WHERE seq>? AND seq<=? {predicate} ORDER BY seq LIMIT ?"),
        vec![number(after)?.into(), number(through)?.into(), number(limit as u64)?.into()],
    )).await.inspect(|_| {
        tracing::debug!(target: "conversation_work", history_sql_read = 1u64, "work summary heads");
    })?;
    rows.into_iter().map(decode_work_row).collect()
}

fn decode_work_row(row: QueryResult) -> Result<WorkRecord> {
    Ok(WorkRecord {
        member_id: row.try_get("", "member")?,
        has_more: row.try_get::<i64>("", "has_more")? != 0,
        record: decode_row(row)?.record,
    })
}

// The descriptor owns these fields. Capabilities such as wait, execution,
// interaction answers and forwarding are retained whole, regardless of their
// individual size, when the supported descriptor and manifest fit together.
const WORK_DETAIL_PAYLOAD: &str = "
    CASE WHEN json_valid(payload_json) THEN
      CASE WHEN json_type(payload_json, '$.data')='object' THEN
        json_set(payload_json, '$.data', json((
          SELECT json_group_object(key, json(payload_json -> fullkey))
          FROM json_each(payload_json, '$.data')
          WHERE key IN ('invocation','state','userInput','wait','execution','identity',
                        'outcome','activation','name','summary','path','agentId','role',
                        'taskSummary','task_summary','cancelRequested','startedAt','finishedAt',
                        'mediaType','completedAt','action','changeKind','operation','kind')
        )))
      ELSE payload_json END
    ELSE '' END
";

// Read at most one budgeted prefix per query. An individual structured event
// may require a larger read, but its descriptor is preserved for detail delivery.
fn bounded_work_projection(selected: &str) -> String {
    let headers = D_COLUMNS
        .strip_suffix("d.payload_json")
        .expect("payload is the final column");
    format!("{selected},
        sized AS (
            SELECT seq, member, length(CAST(payload_json AS BLOB)) AS bytes
            FROM selected JOIN history_events USING (seq)
        ), descriptor AS MATERIALIZED (
            SELECT seq, member, bytes,
                   CASE WHEN bytes>?5 THEN ({WORK_DETAIL_PAYLOAD}) END AS projected
            FROM sized JOIN history_events USING (seq)
        ), bounded AS (
            SELECT seq, member, bytes, projected,
                   sum(min(coalesce(length(CAST(projected AS BLOB)),bytes),?5+1)) OVER (ORDER BY seq) AS total,
                   row_number() OVER (ORDER BY seq) AS ordinal, count(*) OVER () AS scanned
            FROM descriptor
        )
        SELECT {headers} coalesce(b.projected,d.payload_json) AS payload_json,
            b.member, b.ordinal<b.scanned OR b.scanned=?4 AS has_more
        FROM bounded b JOIN history_events d ON d.seq=b.seq
        WHERE b.ordinal=1 OR b.total<=?5
        ORDER BY d.seq")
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
    let key = work_member_id("");
    let sql = projection.sql(&format!(
        "WITH requested AS (SELECT value AS id FROM json_each(?1)),
         selected AS MATERIALIZED (
            SELECT seq, r.id AS member FROM requested r
            JOIN history_events d ON d.seq=coalesce(
                (SELECT seq FROM history_events
                 WHERE call_id=substr(r.id, 6) AND kind='tool_called' AND seq<=?2
                 ORDER BY seq DESC LIMIT 1),
                (SELECT seq FROM history_events
                 WHERE kind='tool_called' AND ({WORK_LEGACY}) AND seq<=?2
                   AND ({key})=r.id ORDER BY seq DESC LIMIT 1)
            )
            WHERE seq>?3 ORDER BY seq LIMIT ?4
         )"
    ));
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
    legacy: bool,
    projection: WorkProjection,
) -> Result<Vec<WorkRecord>> {
    let key = work_member_id("");
    let legacy = if legacy {
        format!(
            "UNION SELECT seq FROM history_events
                 WHERE timeline_role=1 AND seq>?2 AND seq<=?3 AND ({WORK_LEGACY})
                   AND ({key}) IN (SELECT id FROM requested)"
        )
    } else {
        String::new()
    };
    let sql = projection.sql(&format!(
        "WITH requested AS (SELECT value AS id FROM json_each(?1)),
         candidates AS (
            SELECT d.seq FROM requested r JOIN history_events d ON d.call_id=substr(r.id, 6)
            WHERE r.id LIKE 'call:%' AND d.timeline_role=1 AND d.seq>?2 AND d.seq<=?3
            UNION SELECT d.seq FROM requested r JOIN history_events d ON d.entity_id=r.id
            WHERE d.timeline_role=1 AND d.seq>?2 AND d.seq<=?3
            UNION SELECT d.seq FROM requested r JOIN history_events d ON d.event_id=r.id
            WHERE d.timeline_role=1 AND d.seq>?2 AND d.seq<=?3
            {legacy}
         ), selected AS MATERIALIZED (
            SELECT seq, {key} AS member FROM candidates
            JOIN history_events USING (seq)
            WHERE ({key}) IN (SELECT id FROM requested)
            ORDER BY seq LIMIT ?4
         )"
    ));
    let rows = db.query_all_raw(statement(&sql, vec![
        ids.into(), number(after)?.into(), number(upper)?.into(), 64i64.into(), i64::from(byte_budget).into(),
    ])).await.inspect(|_| {
        tracing::debug!(target: "conversation_work", history_sql_read = 1u64, "work member events");
    })?;
    rows.into_iter().map(decode_work_row).collect()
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
                crate::ChatClassFilter::All {} => {}
                crate::ChatClassFilter::Class { value: query_class } => {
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

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Body {
    pub id: String,
    pub owner: String,
    pub ordinal: u64,
    pub key: String,
    pub role: HistoryBodyRole,
    pub length: u64,
    pub media_type: Option<String>,
    pub digest: Vec<u8>,
}

impl Body {
    pub fn from_event(event: &HistoryEvent, ordinal: usize) -> Self {
        let body = &event.bodies[ordinal];
        Self {
            id: body.body_id.clone(),
            owner: event.event_id.clone(),
            ordinal: ordinal as u64,
            key: body.body_key.clone(),
            role: body.role.clone(),
            length: body.bytes.len() as u64,
            media_type: body.media_type.clone(),
            digest: body.digest(),
        }
    }

    pub fn reference(&self, database: &str) -> HistoryEventBodyRef {
        HistoryEventBodyRef {
            database_id: database.into(),
            owner_event_id: self.owner.clone(),
            body_key: self.key.clone(),
            body_id: self.id.clone(),
            byte_start: 0,
            byte_length: self.length,
        }
    }

    pub fn entry(&self, database: &str) -> HistoryBodyEntry {
        HistoryBodyEntry {
            ordinal: self.ordinal,
            body_key: self.key.clone(),
            role: self.role.clone(),
            reference: self.reference(database),
            media_type: self.media_type.clone(),
        }
    }
}

fn decode_body(row: QueryResult) -> Result<Body> {
    let role: String = row.try_get("", "role")?;
    let ordinal = u64::try_from(row.try_get::<i64>("", "ordinal")?)
        .map_err(|_| HistoryError::Integrity("negative body ordinal".into()))?;
    let length = u64::try_from(row.try_get::<i64>("", "byte_length")?)
        .map_err(|_| HistoryError::Integrity("negative body byte_length".into()))?;
    let digest: Vec<u8> = row.try_get("", "digest")?;
    if digest.len() != 32 {
        return Err(HistoryError::Integrity("invalid body digest length".into()));
    }
    Ok(Body {
        id: row.try_get("", "body_id")?,
        owner: row.try_get("", "owner_event_id")?,
        ordinal,
        key: row.try_get("", "body_key")?,
        role: HistoryBodyRole::from_string(role),
        length,
        media_type: row.try_get("", "media_type")?,
        digest,
    })
}

pub(super) async fn body(db: &impl ConnectionTrait, id: &str) -> Result<Option<Body>> {
    // Import prepares bodies before publishing their event rows.
    query_body(db, id, "").await
}

pub(super) async fn owned_body(db: &impl ConnectionTrait, id: &str) -> Result<Option<Body>> {
    let result = query_body(
        db,
        id,
        "AND EXISTS (SELECT 1 FROM history_events e WHERE e.event_id=b.owner_event_id)",
    )
    .await?;
    let bytes = result.as_ref().map_or(0, |body| {
        body.id.len()
            + body.owner.len()
            + body.key.len()
            + body.role.as_str().len()
            + body.media_type.as_deref().map_or(0, str::len)
            + body.digest.len()
            + 2 * size_of::<i64>()
    });
    tracing::debug!(
        target: "conversation_work",
        history_sql_read = 1u64,
        history_body_metadata_rows = usize::from(result.is_some()),
        history_body_metadata_bytes = bytes,
        "history body identity read"
    );
    Ok(result)
}

async fn query_body(
    db: &impl ConnectionTrait,
    id: &str,
    owner_check: &str,
) -> Result<Option<Body>> {
    db.query_one_raw(statement(
        &format!(
            "SELECT b.body_id,b.owner_event_id,b.ordinal,b.body_key,b.role,b.byte_length,b.media_type,b.digest \
             FROM history_bodies b WHERE b.body_id=? {owner_check}"
        ),
        vec![id.into()],
    ))
    .await?
    .map(decode_body)
    .transpose()
}

pub(super) async fn bodies(
    db: &impl ConnectionTrait,
    owner: &str,
    after: Option<u64>,
    limit: usize,
) -> Result<Vec<Body>> {
    if limit == 0 {
        return Ok(Vec::new());
    }
    let (filter, mut values) = if let Some(after) = after {
        (
            "owner_event_id=? AND ordinal>?",
            vec![owner.into(), number(after)?.into()],
        )
    } else {
        ("owner_event_id=?", vec![owner.into()])
    };
    values.push(number(limit as u64)?.into());
    let rows = db
        .query_all_raw(statement(
            &format!(
                "SELECT body_id,owner_event_id,ordinal,body_key,role,byte_length,media_type,digest \
                 FROM history_bodies WHERE {filter} ORDER BY ordinal ASC LIMIT ?"
            ),
            values,
        ))
        .await
        .inspect(|_| {
            tracing::debug!(target: "conversation_work", history_sql_read = 1u64, "history SQL read completed");
        })?;
    rows.into_iter().map(decode_body).collect()
}

pub(super) async fn window(
    db: &impl ConnectionTrait,
    body: &Body,
    offset: u64,
    length: u32,
) -> Result<Vec<u8>> {
    if offset > body.length {
        return Err(HistoryError::InvalidDemand(
            "body read offset exceeds body length".into(),
        ));
    }
    let want = (body.length - offset).min(length.min(BODY_CHUNK_BYTES as u32) as u64) as usize;
    if want == 0 {
        return Ok(Vec::new());
    }
    let first_chunk = offset / BODY_CHUNK_BYTES as u64;
    let last_chunk = (offset + want as u64 - 1) / BODY_CHUNK_BYTES as u64;
    let rows = db
        .query_all_raw(statement(
            "SELECT chunk_no, data FROM history_body_chunks \
             WHERE body_id=? AND chunk_no>=? AND chunk_no<=? ORDER BY chunk_no ASC",
            vec![
                body.id.clone().into(),
                number(first_chunk)?.into(),
                number(last_chunk)?.into(),
            ],
        ))
        .await
        .inspect(|_| {
            tracing::debug!(target: "conversation_work", history_sql_read = 1u64, "history SQL read completed");
        })?;
    let mut expected_chunk = first_chunk;
    let mut assembled = Vec::with_capacity(want);
    let mut loaded_bytes: u64 = 0;
    let mut chunk_start = (offset % BODY_CHUNK_BYTES as u64) as usize;
    for row in rows {
        let chunk_no = u64::try_from(row.try_get::<i64>("", "chunk_no")?)
            .map_err(|_| HistoryError::Integrity("negative chunk index".into()))?;
        if chunk_no != expected_chunk {
            return Err(HistoryError::Integrity(format!(
                "body {} has chunk gap before {}",
                body.id, expected_chunk
            )));
        }
        let data: Vec<u8> = row.try_get("", "data")?;
        loaded_bytes = loaded_bytes.saturating_add(data.len() as u64);
        if chunk_start >= data.len() {
            return Err(HistoryError::Integrity(format!(
                "body {} chunk {} truncated before offset",
                body.id, chunk_no
            )));
        }
        let remaining = want - assembled.len();
        let end = (chunk_start + remaining).min(data.len());
        assembled.extend_from_slice(&data[chunk_start..end]);
        chunk_start = 0;
        expected_chunk += 1;
    }
    if expected_chunk <= last_chunk || assembled.len() != want {
        return Err(HistoryError::Integrity(format!(
            "body {} truncated while reading window",
            body.id
        )));
    }
    tracing::debug!(
        target: "conversation_work",
        history_body_bytes_read = loaded_bytes,
        history_body_returned_bytes = assembled.len() as u64,
        "history body window read"
    );
    Ok(assembled)
}

async fn validate_chunk_layout(db: &impl ConnectionTrait, body: &Body) -> Result<()> {
    let chunk_size = BODY_CHUNK_BYTES as u64;
    let chunk_count = body.length.div_ceil(chunk_size);
    let final_chunk = chunk_count.saturating_sub(1);
    let final_size = body.length - final_chunk * chunk_size;
    // Range reads can end inside a chunk. Validate the complete layout before hashing the body.
    let layout = db
        .query_one_raw(statement(
            "SELECT count(*) AS chunks, coalesce(sum(length(data)),0) AS bytes,
                count(CASE WHEN chunk_no<0 OR chunk_no>=? OR typeof(data)<>'blob'
                      OR length(data)<>CASE WHEN chunk_no=? THEN ? ELSE ? END
                      THEN 1 END) AS malformed
             FROM history_body_chunks WHERE body_id=?",
            vec![
                number(chunk_count)?.into(),
                number(final_chunk)?.into(),
                number(final_size)?.into(),
                number(chunk_size)?.into(),
                body.id.clone().into(),
            ],
        ))
        .await?
        .ok_or_else(|| {
            HistoryError::Integrity("stored body chunk layout summary is missing".into())
        })?;
    // The body id and chunk number form the primary key, so count plus range
    // validates continuity without reading the BLOBs into a second buffer.
    if layout.try_get::<i64>("", "chunks")? != number(chunk_count)?
        || layout.try_get::<i64>("", "bytes")? != number(body.length)?
        || layout.try_get::<i64>("", "malformed")? != 0
    {
        return Err(HistoryError::Integrity(format!(
            "stored body chunk layout differs from body {}",
            body.id
        )));
    }
    Ok(())
}

/// Materializes one whole immutable body, checking its layout and digest in the same SQL snapshot.
pub(super) async fn read_verified_body(db: &impl ConnectionTrait, body: &Body) -> Result<Vec<u8>> {
    let length = usize::try_from(body.length)
        .map_err(|_| HistoryError::Integrity("history body exceeds addressable memory".into()))?;
    validate_chunk_layout(db, body).await?;
    let mut bytes = Vec::new();
    while bytes.len() < length {
        let chunk = window(db, body, bytes.len() as u64, BODY_CHUNK_BYTES as u32).await?;
        if chunk.is_empty() {
            return Err(HistoryError::Integrity("history body stopped early".into()));
        }
        bytes.try_reserve(chunk.len()).map_err(|error| {
            HistoryError::Integrity(format!("cannot allocate stored history body: {error}"))
        })?;
        bytes.extend_from_slice(&chunk);
    }
    if Sha256::digest(&bytes).as_slice() != body.digest.as_slice() {
        return Err(HistoryError::Integrity(
            "stored body digest mismatch".into(),
        ));
    }
    Ok(bytes)
}

pub(super) async fn insert_bodies(db: &impl ConnectionTrait, event: &HistoryEvent) -> Result<()> {
    for ordinal in 0..event.bodies.len() {
        let header = Body::from_event(event, ordinal);
        insert_body_header(db, &header).await?;
        let raw = &event.bodies[ordinal].bytes;
        for (chunk_no, chunk) in raw.chunks(BODY_CHUNK_BYTES).enumerate() {
            db.execute_raw(statement(
                "INSERT INTO history_body_chunks(body_id,chunk_no,data) VALUES(?,?,?)",
                vec![
                    header.id.clone().into(),
                    number(chunk_no as u64)?.into(),
                    chunk.to_vec().into(),
                ],
            ))
            .await?;
            tracing::debug!(target: "conversation_work", history_sql_write = 1u64, "history SQL chunk write completed");
        }
    }
    Ok(())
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

pub(super) async fn insert_body_header(db: &impl ConnectionTrait, body: &Body) -> Result<()> {
    db.execute_raw(statement(
        "INSERT INTO history_bodies(body_id,owner_event_id,ordinal,body_key,role,byte_length,media_type,digest) \
         VALUES(?,?,?,?,?,?,?,?)",
        vec![
            body.id.clone().into(),
            body.owner.clone().into(),
            number(body.ordinal)?.into(),
            body.key.clone().into(),
            body.role.as_str().to_owned().into(),
            number(body.length)?.into(),
            body.media_type.clone().into(),
            body.digest.clone().into(),
        ],
    ))
    .await
    .map_err(insert_error)?;
    tracing::debug!(target: "conversation_work", history_sql_write = 1u64, "history SQL body header write completed");
    Ok(())
}

fn insert_error(error: DbErr) -> HistoryError {
    if let Some(SqlErr::UniqueConstraintViolation(message)) = error.sql_err() {
        HistoryError::Conflict(message)
    } else {
        error.into()
    }
}
