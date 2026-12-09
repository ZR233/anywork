//! Timeline display grouping over fixed-cut facts owned by History storage.

use pl_studio_storage::history::{WorkContentField, WorkRevision};

use super::{
    HistoryCut, HistoryDemand, HistoryError, HistoryEventRecord, HistoryReader, Result,
    decode_event_envelope,
};
use crate::timeline::{
    WorkGroupMember, WorkGroupMemberPage, WorkMemberDetail, WorkMemberRef, WorkMemberStage,
    decoder::WorkGroupSummary,
    member_decoder::{
        decode_history_work_member, decode_work_member_list_head, fallback_work_group_member,
        merge_work_member_list_head,
    },
    merge_work_group_member,
};

pub(crate) async fn work_summary(
    reader: &HistoryReader,
    cut: HistoryCut,
    after_seq: Option<u64>,
    before_seq: Option<u64>,
) -> Result<WorkGroupSummary> {
    reader
        .fold_work_heads(
            cut,
            after_seq,
            before_seq,
            WorkGroupSummary::default(),
            |summary, row| {
                summary.push_history(&row.record, row.member_id);
            },
        )
        .await
}

pub(crate) async fn work_member_page(
    reader: &HistoryReader,
    after_seq: Option<u64>,
    before_seq: Option<u64>,
    cursor: Option<String>,
    demand: HistoryDemand,
) -> Result<WorkGroupMemberPage> {
    reader
        .with_work_members(after_seq, before_seq, cursor, demand, move |window| {
            Box::pin(async move {
                let mut heads = std::collections::HashMap::new();
                let mut read_rows = 0;
                let mut read_bytes = 0;
                window
                    .visit_heads(|prior, row| {
                        read_rows += 1;
                        read_bytes += row.record.payload_json.len();
                        let id = row.member_id;
                        let head = decode_work_member_list_head(&row.record, id.clone());
                        if prior {
                            heads.insert(id, head);
                        } else {
                            match heads.entry(id) {
                                std::collections::hash_map::Entry::Occupied(mut existing) => {
                                    merge_work_member_list_head(existing.get_mut(), head);
                                }
                                std::collections::hash_map::Entry::Vacant(slot) => {
                                    slot.insert(head);
                                }
                            }
                        }
                    })
                    .await?;
                let mut page = WorkGroupMemberPage {
                    members: Vec::new(),
                    next: None,
                };
                let mut member_bytes = 0;
                for (index, anchor) in window.anchors().iter().enumerate() {
                    let mut head = heads.remove(&anchor.id).ok_or_else(|| {
                        HistoryError::Integrity(
                            "work group member has no events at its frozen cut".into(),
                        )
                    })?;
                    head.first_seq = anchor.seq;
                    let (reference, next) = window.tokens(index)?;
                    head.reference = reference;
                    let head_bytes =
                        serde_json::to_vec(&head)?.len() + usize::from(!page.members.is_empty());
                    let overhead = serde_json::to_vec(&WorkGroupMemberPage {
                        members: Vec::new(),
                        next: next.clone(),
                    })?
                    .len();
                    if overhead + member_bytes + head_bytes > demand.max_bytes as usize {
                        if page.members.is_empty() {
                            return Err(HistoryError::InvalidDemand(
                                "work member head cannot fit byte demand".into(),
                            ));
                        }
                        break;
                    }
                    member_bytes += head_bytes;
                    page.members.push(head);
                    page.next = next;
                }
                let returned_bytes = serde_json::to_vec(&page)?.len();
                tracing::debug!(target: "conversation_work",
            work_anchors = window.examined(), work_detail_members = 0,
            work_read_rows = read_rows, work_read_payload_bytes = read_bytes,
            work_returned_bytes = returned_bytes, "history work head page read");
                Ok(page)
            })
        })
        .await
}

pub(crate) async fn work_member_detail(
    reader: &HistoryReader,
    reference: WorkMemberRef,
    cursor: Option<String>,
) -> Result<WorkMemberDetail> {
    reader
        .with_work_revisions(reference, cursor, |window| {
            Box::pin(async move {
                let first_seq = window.first_seq();
                let mut detail = WorkMemberDetail {
                    member: None,
                    start: None,
                    latest: None,
                    stages: Vec::new(),
                    next: None,
                };
                let mut read_rows = 0;
                let mut read_bytes = 0;
                if let Some(after) = window.continuation() {
                    for row in window.stages_after(after).await? {
                        read_rows += 1;
                        read_bytes += row.payload_bytes();
                        let has_more = row.has_more() && row.seq() < window.upper();
                        let seq = row.seq();
                        detail.stages.push(member_stage(row.into_public_record()?));
                        detail.next = has_more.then(|| window.next(seq)).transpose()?;
                    }
                } else {
                    // A damaged revision remains inspectable as a stage but cannot
                    // overwrite the last valid public card.
                    let mut tail = window.upper();
                    let mut invalid = None;
                    let (latest, mut member) = loop {
                        let Some(row) = window.latest_at_or_before(tail).await? else {
                            break invalid.ok_or_else(|| {
                                HistoryError::NotFound("work group member".into())
                            })?;
                        };
                        read_rows += 1;
                        read_bytes += row.payload_bytes();
                        let member = read_work_member(&row);
                        if !matches!(member, WorkGroupMember::Fallback { .. }) {
                            break (row, member);
                        }
                        tail = row.seq().saturating_sub(1);
                        if invalid.is_none() {
                            invalid = Some((row, member));
                        }
                    };
                    if latest.seq() > first_seq
                        && matches!(member, WorkGroupMember::ToolCall { .. })
                        && let Ok(mut envelope) = latest.decode_envelope()
                    {
                        // Preserve named content supplied by an intervening revision.
                        let mut changed = false;
                        for (key, field) in [
                            ("arguments", WorkContentField::Arguments),
                            ("result", WorkContentField::Result),
                        ] {
                            if envelope
                                .fields
                                .get(key)
                                .is_some_and(|value| !value.is_null())
                            {
                                continue;
                            }
                            if let Some(value) = window
                                .content_provider(first_seq..latest.seq(), field)
                                .await?
                            {
                                envelope.fields.insert(key.into(), value);
                                changed = true;
                            }
                        }
                        if changed {
                            let mut display = latest.public_record()?;
                            display.payload_json = serde_json::to_string(&envelope)?;
                            if let Some(projected) =
                                decode_history_work_member(&display, &envelope, latest.member_id())
                            {
                                member = projected;
                            }
                        }
                    }
                    let has_stages = latest.seq() > first_seq || read_rows > 1;
                    if let Some(start) = window.start(latest.seq()).await? {
                        read_rows += 1;
                        read_bytes += start.payload_bytes();
                        let mut start_member = read_work_member(&start);
                        merge_work_group_member(&mut start_member, member);
                        member = start_member;
                        detail.start = Some(Box::new(member_stage(start.into_public_record()?)));
                    }
                    // Stage cursors exclude any cross-group start.
                    detail.latest = Some(Box::new(member_stage(latest.into_public_record()?)));
                    detail.member = Some(Box::new(member));
                    if has_stages {
                        detail.next = Some(window.next(window.lower())?);
                    }
                }
                let encoded_bytes = serde_json::to_vec(&detail)?.len();
                if encoded_bytes > 1024 * 1024 {
                    return Err(HistoryError::Integrity(
                        "member detail exceeds the response budget".into(),
                    ));
                }
                tracing::debug!(target: "conversation_work",
            work_detail_members = usize::from(detail.member.is_some()),
            work_read_rows = read_rows, work_read_payload_bytes = read_bytes,
            work_returned_bytes = encoded_bytes, "history work member detail read");
                Ok(detail)
            })
        })
        .await
}

fn member_stage(record: HistoryEventRecord) -> WorkMemberStage {
    let contract = decode_event_envelope(&record)
        .ok()
        .map(|envelope| {
            envelope
                .meta
                .presentation_contract
                .unwrap_or(envelope.contract)
        })
        .unwrap_or_else(|| record.payload_schema.clone());
    WorkMemberStage {
        seq: record.seq,
        event_id: record.event_id,
        contract,
        payload_json: record.payload_json,
    }
}

fn read_work_member(row: &WorkRevision) -> WorkGroupMember {
    let record = row.public_record().unwrap_or_else(|_| row.record_header());
    decode_event_envelope(&record)
        .ok()
        .and_then(|envelope| decode_history_work_member(&record, &envelope, row.member_id()))
        .unwrap_or_else(|| {
            fallback_work_group_member(
                &record,
                row.member_id().to_owned(),
                "Invalid or unsupported work event payload".into(),
            )
        })
}
