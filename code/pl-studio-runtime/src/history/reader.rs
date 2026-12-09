use std::{
    future::Future,
    sync::{Arc, Mutex},
};

use sea_orm::{DatabaseTransaction, TransactionTrait};
use tokio_util::{sync::CancellationToken, task::TaskTracker};
use tracing::Instrument;

use super::{
    db,
    event::decode_business_head_from_record,
    store::Inner,
    token::{Codec, Query, Token},
    *,
};

struct ReaderState {
    closed: bool,
    source: Option<Arc<Inner>>,
}

struct ReaderInner {
    database_id: String,
    codec: Codec,
    cancel: CancellationToken,
    tasks: TaskTracker,
    state: Mutex<ReaderState>,
}

#[derive(Clone)]
pub struct HistoryReader {
    inner: Arc<ReaderInner>,
}

#[derive(Debug, Clone)]
pub(crate) struct HistorySessionWindowFilter {
    pub include_boundary: bool,
    pub include_work: bool,
    pub include_hidden: bool,
    pub turn_id: Option<String>,
    pub call_id: Option<String>,
    pub after_seq: Option<u64>,
    pub before_seq: Option<u64>,
}

pub(crate) struct HistorySessionWindowItem {
    pub record: HistoryEventRecord,
    pub work_after: Option<(Option<u64>, Option<u64>, u64)>,
}

pub(crate) struct HistorySessionWindowPage {
    pub through: u64,
    pub items: Vec<HistorySessionWindowItem>,
    pub work_before_oldest: Option<(Option<u64>, Option<u64>, u64)>,
    pub has_more: bool,
}

// An admitted query keeps the connection and its operation accounting alive.
struct ReaderQuery {
    inner: Arc<ReaderInner>,
    store: Arc<Inner>,
}

struct Snapshot {
    head: u64,
    tx: DatabaseTransaction,
}

impl HistoryReader {
    pub(super) fn new(store: Arc<Inner>) -> Self {
        Self {
            inner: Arc::new(ReaderInner {
                codec: Codec::new(&store.database_id),
                database_id: store.database_id.clone(),
                cancel: CancellationToken::new(),
                tasks: TaskTracker::new(),
                state: Mutex::new(ReaderState {
                    closed: false,
                    source: Some(store),
                }),
            }),
        }
    }

    pub fn database_id(&self) -> &str {
        &self.inner.database_id
    }

    async fn run<T, F>(&self, make: impl FnOnce(ReaderQuery) -> F + Send + 'static) -> Result<T>
    where
        T: Send + 'static,
        F: Future<Output = Result<T>> + Send + 'static,
    {
        let request_cancel = CancellationToken::new();
        let _cancel = request_cancel.clone().drop_guard();
        let task = {
            let reader = self
                .inner
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if reader.closed {
                return Err(HistoryError::Closed);
            }
            let source = reader.source.as_ref().ok_or(HistoryError::Closed)?;
            let store = source
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if store.closing {
                return Err(HistoryError::Closed);
            }
            let store_task = source.operations.token();
            let owner = ReaderQuery {
                inner: self.inner.clone(),
                store: source.clone(),
            };
            self.inner.tasks.spawn(async move {
                let cancel = owner.inner.cancel.clone();
                let source_cancel = owner.store.cancel.clone();
                let span = tracing::debug_span!(
                    target: "conversation_work", "history_read",
                    thread_id = owner.store.thread_id,
                );
                let result = tokio::select! {
                    biased;
                    _ = request_cancel.cancelled() => Err(HistoryError::Closed),
                    _ = cancel.cancelled() => Err(HistoryError::Closed),
                    _ = source_cancel.cancelled() => Err(HistoryError::Closed),
                    result = make(owner).instrument(span) => result,
                };
                drop(store_task);
                result
            })
        };
        task.await
            .map_err(|error| HistoryError::Storage(error.into()))?
    }

    pub async fn capture(&self) -> Result<HistoryCut> {
        self.capture_position().await.map(|(cut, _)| cut)
    }

    /// The opaque committed cut and its event position.
    pub async fn capture_position(&self) -> Result<(HistoryCut, u64)> {
        self.run(move |reader| async move {
            let snapshot = reader.snapshot().await?;
            let cut = reader.inner.codec.cut(snapshot.head)?;
            let head = snapshot.head;
            snapshot.tx.commit().await?;
            Ok((cut, head))
        })
        .await
    }

    pub async fn head(&self) -> Result<u64> {
        self.capture_position().await.map(|(_, head)| head)
    }

    pub async fn timeline_page(
        &self,
        cut: Option<HistoryCut>,
        cursor: Option<String>,
        demand: HistoryDemand,
    ) -> Result<HistoryTimelinePage> {
        self.timeline_page_with_boundary(cut, cursor, demand)
            .await
            .map(|(page, _)| page)
    }

    /// Returns the later boundary from the validated cursor alongside its page.
    pub(crate) async fn timeline_page_with_boundary(
        &self,
        cut: Option<HistoryCut>,
        cursor: Option<String>,
        demand: HistoryDemand,
    ) -> Result<(HistoryTimelinePage, Option<u64>)> {
        self.run(move |reader| async move {
            demand.validate()?;
            let snapshot = reader.snapshot().await?;
            let (cut, through, mut upper_seq, mut upper_boundary_seq) =
                if let Some(cursor_token) = cursor {
                    match reader.inner.codec.decode(&cursor_token)? {
                        Token::TimelinePage {
                            cut: saved,
                            upper_seq,
                            upper_boundary_seq,
                        } if cut.as_ref().is_none_or(|c| c == &saved) => {
                            let through = reader.inner.codec.through(&saved)?;
                            if through > snapshot.head
                                || upper_seq > through
                                || upper_boundary_seq
                                    .is_some_and(|bound| bound > through || bound <= upper_seq)
                            {
                                return Err(HistoryError::InvalidCursor);
                            }
                            (saved, through, upper_seq, upper_boundary_seq)
                        }
                        _ => return Err(HistoryError::InvalidCursor),
                    }
                } else {
                    let saved = match cut {
                        Some(cut) => cut,
                        None => reader.inner.codec.cut(snapshot.head)?,
                    };
                    let through = reader.inner.codec.through(&saved)?;
                    if through > snapshot.head {
                        return Err(HistoryError::InvalidCursor);
                    }
                    (saved, through, through, None)
                };

            let page_upper_boundary = upper_boundary_seq;
            let max_rows = demand.max_rows as usize;
            let mut entries: Vec<HistoryTimelineEntry> = Vec::new();
            let mut examined: u64 = 0;
            let mut next_cursor: Option<String> = None;
            let mut oldest_returned_seq: Option<u64> = None;

            'outer: while entries.len() < max_rows && upper_seq > 0 {
                let remaining_slots = max_rows - entries.len();
                let batch_size = remaining_slots.min(64);
                let fetch_limit = batch_size + 1;
                let upper_excl = upper_boundary_seq.unwrap_or_else(|| through.saturating_add(1));
                let include_tail_end = upper_boundary_seq.is_none();
                let direct_rows = db::direct_timeline_entries_at_or_before(
                    &snapshot.tx,
                    upper_seq,
                    upper_excl,
                    include_tail_end,
                    fetch_limit,
                )
                .await?;
                let exhausted_all_direct = direct_rows.len() < fetch_limit;
                let process_count = direct_rows.len().min(batch_size);

                for (i, row) in direct_rows.into_iter().take(process_count).enumerate() {
                    examined += 1;
                    let entry_seq = row.record.record.seq;
                    let has_more_below = i + 1 < process_count || !exhausted_all_direct;
                    let candidate_next = if has_more_below {
                        Some(reader.inner.codec.encode(Token::TimelinePage {
                            cut: cut.clone(),
                            upper_seq: entry_seq.saturating_sub(1),
                            upper_boundary_seq: Some(entry_seq),
                        })?)
                    } else {
                        None
                    };
                    entries.push(HistoryTimelineEntry {
                        event: public_event(row.record.record)?,
                        has_folded_after: row.has_folded_after,
                        tail_folded_ended_at: row.tail_folded_ended_at,
                    });
                    let probe = HistoryTimelinePage {
                        cut: cut.clone(),
                        entries: entries.clone(),
                        has_folded_before_oldest: false,
                        next: candidate_next.clone(),
                    };
                    if !demand.fits(&probe)? {
                        entries.pop();
                        if entries.is_empty() {
                            return Err(HistoryError::InvalidDemand(
                                "single timeline entry exceeds byte demand".into(),
                            ));
                        }
                        next_cursor = Some(reader.inner.codec.encode(Token::TimelinePage {
                            cut: cut.clone(),
                            upper_seq,
                            upper_boundary_seq,
                        })?);
                        break 'outer;
                    }
                    oldest_returned_seq = Some(entry_seq);
                    upper_boundary_seq = Some(entry_seq);
                    upper_seq = entry_seq.saturating_sub(1);
                    if candidate_next.is_none() {
                        next_cursor = None;
                        break 'outer;
                    }
                    if entries.len() >= max_rows {
                        next_cursor = candidate_next;
                        break 'outer;
                    }
                }

                if exhausted_all_direct {
                    upper_seq = 0;
                }
            }

            let has_folded_before_oldest = if next_cursor.is_none() {
                let oldest_excl = oldest_returned_seq
                    .or(upper_boundary_seq)
                    .unwrap_or_else(|| through.saturating_add(1));
                if oldest_excl > 1 {
                    db::has_work_in_range(&snapshot.tx, 0, oldest_excl).await?
                } else {
                    false
                }
            } else {
                false
            };

            snapshot.tx.commit().await?;
            let page = HistoryTimelinePage {
                cut,
                entries,
                has_folded_before_oldest,
                next: next_cursor,
            };
            let returned_bytes = serde_json::to_vec(&page)?.len() as u64;
            tracing::debug!(
                target: "conversation_work",
                timeline_examined_anchors = examined,
                timeline_returned_bytes = returned_bytes,
                through,
                "history timeline page read"
            );
            Ok((page, page_upper_boundary))
        })
        .await
    }

    pub(crate) async fn work_summary(
        &self,
        cut: HistoryCut,
        after_seq: Option<u64>,
        before_seq: Option<u64>,
    ) -> Result<crate::timeline::decoder::WorkGroupSummary> {
        use crate::timeline::decoder::WorkGroupSummary;

        self.run(move |reader| async move {
            let snapshot = reader.snapshot().await?;
            let through = reader.inner.codec.through(&cut)?;
            if through > snapshot.head {
                return Err(HistoryError::InvalidCursor);
            }
            let mut after = after_seq.unwrap_or(0);
            let upper = before_seq.map_or(through, |before| before.saturating_sub(1).min(through));
            let mut summary = WorkGroupSummary::default();
            const BATCH: usize = 64;
            loop {
                let rows = db::work_heads(&snapshot.tx, after, upper, BATCH, false).await?;
                let complete = rows.len() < BATCH;
                for row in rows {
                    after = row.record.seq;
                    summary.push_history(&row.record, row.member_id);
                }
                if complete {
                    break;
                }
            }
            snapshot.tx.commit().await?;
            Ok(summary)
        })
        .await
    }

    pub(crate) async fn work_member_page(
        &self,
        after_seq: Option<u64>,
        before_seq: Option<u64>,
        cursor: Option<String>,
        demand: HistoryDemand,
    ) -> Result<crate::timeline::WorkGroupMemberPage> {
        use crate::timeline::{
            WorkGroupMemberPage,
            member_decoder::{decode_work_member_list_head, merge_work_member_list_head},
        };

        let lower = after_seq.unwrap_or(0);
        if before_seq.is_some_and(|before| before <= lower) {
            return Err(HistoryError::InvalidDemand(
                "invalid work group bounds".into(),
            ));
        }
        self.run(move |reader| async move {
            demand.validate()?;
            let snapshot = reader.snapshot().await?;
            let (cut, after_member) = match cursor {
                None => {
                    let through =
                        before_seq.map_or(snapshot.head, |before| before.min(snapshot.head));
                    (reader.inner.codec.cut(through)?, lower)
                }
                Some(cursor) => match reader.inner.codec.decode(&cursor)? {
                    Token::WorkMemberPage {
                        cut,
                        after_seq: saved_after,
                        before_seq: saved_before,
                        after_member,
                    } if (saved_after, saved_before) == (after_seq, before_seq) => {
                        (cut, after_member)
                    }
                    _ => return Err(HistoryError::InvalidCursor),
                },
            };
            let through = reader.inner.codec.through(&cut)?;
            if through > snapshot.head {
                return Err(HistoryError::InvalidCursor);
            }
            let upper = before_seq.map_or(through, |before| (before - 1).min(through));
            let anchors = db::work_member_anchors(
                &snapshot.tx,
                lower,
                upper,
                after_member,
                demand.max_rows + 1,
            )
            .await?;
            let count = anchors.len().min(demand.max_rows as usize);
            let anchors_on_page = &anchors[..count];
            let mut heads = std::collections::HashMap::new();
            let mut read_rows = 0;
            let mut read_bytes = 0;
            let priors = work_prior_ids(anchors_on_page)?;
            if let Some(priors) = priors {
                let mut position = 0;
                loop {
                    let rows = db::prior_work_calls(
                        &snapshot.tx,
                        &priors,
                        lower,
                        position,
                        0,
                        db::WorkProjection::Head,
                    )
                    .await?;
                    let more = rows.last().is_some_and(|row| row.has_more);
                    for row in rows {
                        position = row.record.seq;
                        read_rows += 1;
                        read_bytes += row.record.payload_json.len();
                        let id = row.member_id;
                        heads.insert(id.clone(), decode_work_member_list_head(&row.record, id));
                    }
                    if !more {
                        break;
                    }
                }
            }
            if !anchors_on_page.is_empty() {
                let ids = serde_json::to_string(
                    &anchors_on_page.iter().map(|a| &a.id).collect::<Vec<_>>(),
                )?;
                let mut position = lower;
                loop {
                    let rows = db::work_member_events(
                        &snapshot.tx,
                        &ids,
                        position,
                        upper,
                        0,
                        db::WorkProjection::Head,
                    )
                    .await?;
                    let more = rows.last().is_some_and(|row| row.has_more);
                    for row in rows {
                        position = row.record.seq;
                        read_rows += 1;
                        read_bytes += row.record.payload_json.len();
                        let id = row.member_id;
                        let head = decode_work_member_list_head(&row.record, id.clone());
                        match heads.entry(id) {
                            std::collections::hash_map::Entry::Occupied(mut existing) => {
                                merge_work_member_list_head(existing.get_mut(), head);
                            }
                            std::collections::hash_map::Entry::Vacant(slot) => {
                                slot.insert(head);
                            }
                        }
                    }
                    if !more {
                        break;
                    }
                }
            }
            let mut page = WorkGroupMemberPage {
                members: Vec::new(),
                next: None,
            };
            let mut member_bytes = 0;
            for anchor in anchors_on_page {
                let mut head = heads.remove(&anchor.id).ok_or_else(|| {
                    HistoryError::Integrity(
                        "work group member has no events at its frozen cut".into(),
                    )
                })?;
                head.first_seq = anchor.seq;
                head.reference = reader.inner.codec.encode(Token::WorkMember {
                    through,
                    lower,
                    upper,
                    first_seq: anchor.seq,
                })?;
                let next = (Some(anchor.seq) != anchors.last().map(|last| last.seq))
                    .then(|| {
                        reader.inner.codec.encode(Token::WorkMemberPage {
                            cut: cut.clone(),
                            after_seq,
                            before_seq,
                            after_member: anchor.seq,
                        })
                    })
                    .transpose()?;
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
                work_anchors = anchors.len(), work_detail_members = 0,
                work_read_rows = read_rows, work_read_payload_bytes = read_bytes,
                work_returned_bytes = returned_bytes, "history work head page read");
            snapshot.tx.commit().await?;
            Ok(page)
        })
        .await
    }

    pub(crate) async fn work_member_detail(
        &self,
        reference: crate::timeline::WorkMemberRef,
        cursor: Option<String>,
    ) -> Result<crate::timeline::WorkMemberDetail> {
        use crate::timeline::{WorkGroupMember, WorkMemberDetail, merge_work_group_member};

        self.run(move |reader| async move {
            let Token::WorkMember {
                through,
                lower,
                upper,
                first_seq,
            } = reader.inner.codec.decode(&reference)?
            else {
                return Err(HistoryError::InvalidCursor);
            };
            let snapshot = reader.snapshot().await?;
            if through > snapshot.head || upper > through || first_seq <= lower || first_seq > upper
            {
                return Err(HistoryError::InvalidCursor);
            }
            let anchor = db::work_member_anchor(&snapshot.tx, first_seq)
                .await?
                .ok_or_else(|| HistoryError::NotFound("work group member".into()))?;
            let ids = serde_json::to_string(&[&anchor.id])?;
            let mut detail = WorkMemberDetail {
                member: None,
                start: None,
                latest: None,
                stages: Vec::new(),
                next: None,
            };
            let mut read_rows = 0;
            let mut read_bytes = 0;
            if let Some(cursor) = cursor {
                let Token::WorkMemberDetail {
                    reference: owner,
                    after,
                } = reader.inner.codec.decode(&cursor)?
                else {
                    return Err(HistoryError::InvalidCursor);
                };
                if owner != reference || after < lower || after >= upper {
                    return Err(HistoryError::InvalidCursor);
                }
                let rows = db::work_member_events(
                    &snapshot.tx,
                    &ids,
                    after,
                    upper,
                    128 * 1024,
                    db::WorkProjection::Detail,
                )
                .await?;
                for row in rows {
                    read_rows += 1;
                    read_bytes += row.record.payload_json.len();
                    let has_more = row.has_more && row.record.seq < upper;
                    let after = row.record.seq;
                    detail.stages.push(reader.member_stage(&row.record)?);
                    detail.next = has_more
                        .then(|| {
                            reader.inner.codec.encode(Token::WorkMemberDetail {
                                reference: reference.clone(),
                                after,
                            })
                        })
                        .transpose()?;
                }
            } else {
                // Search backwards by the member's indexes. A damaged revision can be
                // inspected as a stage but cannot overwrite the last valid public card.
                let mut tail = upper;
                let mut invalid = None;
                let latest = loop {
                    let rows =
                        db::latest_work_revisions(&snapshot.tx, &anchor.id, lower, tail, 1).await?;
                    let Some(row) = rows.into_iter().next() else {
                        break invalid
                            .ok_or_else(|| HistoryError::NotFound("work group member".into()))?;
                    };
                    read_rows += 1;
                    read_bytes += row.record.payload_json.len();
                    let member = read_work_member(&row);
                    if !matches!(member, WorkGroupMember::Fallback { .. }) {
                        break (row, member);
                    }
                    tail = row.record.seq.saturating_sub(1);
                    if invalid.is_none() {
                        invalid = Some((row, member));
                    }
                };
                let (latest, mut member) = latest;
                if latest.record.seq > first_seq
                    && matches!(member, WorkGroupMember::ToolCall { .. })
                    && let Ok(mut envelope) = decode_event_envelope(&latest.record)
                {
                    // The narrow lookup preserves arguments/results from intervening revisions
                    // even when the first and last revision don't carry that leaf.
                    let mut changed = false;
                    for key in ["arguments", "result"] {
                        if envelope
                            .fields
                            .get(key)
                            .is_some_and(|value| !value.is_null())
                        {
                            continue;
                        }
                        if let Some(provider) = db::work_content_provider(
                            &snapshot.tx,
                            &anchor.id,
                            first_seq..latest.record.seq,
                            key,
                        )
                        .await?
                            && let Ok(mut source) = decode_event_envelope(&provider.record)
                            && let Some(value) = source.fields.remove(key)
                        {
                            envelope.fields.insert(key.into(), value);
                            changed = true;
                        }
                    }
                    if changed {
                        let mut display = public_event(latest.record.clone())?;
                        envelope.receipt_ref = None;
                        display.payload_json = serde_json::to_string(&envelope)?;
                        if let Some(projected) =
                            crate::timeline::member_decoder::decode_history_work_member(
                                &display,
                                &envelope,
                                &latest.member_id,
                            )
                        {
                            member = projected;
                        }
                    }
                }
                let has_stages = latest.record.seq > first_seq || read_rows > 1;
                let start = if anchor.needs_prior {
                    db::prior_work_calls(
                        &snapshot.tx,
                        &ids,
                        lower,
                        0,
                        128 * 1024,
                        db::WorkProjection::Detail,
                    )
                    .await?
                    .into_iter()
                    .next()
                } else if latest.record.seq != first_seq {
                    db::work_member_events(
                        &snapshot.tx,
                        &ids,
                        first_seq - 1,
                        first_seq,
                        128 * 1024,
                        db::WorkProjection::Detail,
                    )
                    .await?
                    .into_iter()
                    .next()
                } else {
                    None
                };
                if let Some(start) = start {
                    read_rows += 1;
                    read_bytes += start.record.payload_json.len();
                    let mut start_member = read_work_member(&start);
                    merge_work_group_member(&mut start_member, member);
                    member = start_member;
                    detail.start = Some(Box::new(reader.member_stage(&start.record)?));
                }
                // The last real revision controls the public state. The stage cursor
                // starts at the group's lower bound, excluding any cross-group start.
                detail.latest = Some(Box::new(reader.member_stage(&latest.record)?));
                detail.member = Some(Box::new(member));
                if has_stages {
                    detail.next = Some(reader.inner.codec.encode(Token::WorkMemberDetail {
                        reference,
                        after: lower,
                    })?);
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
            snapshot.tx.commit().await?;
            Ok(detail)
        })
        .await
    }

    pub async fn work_range_page(
        &self,
        after_seq: Option<u64>,
        before_seq: Option<u64>,
        cut: Option<HistoryCut>,
        cursor: Option<String>,
        demand: HistoryDemand,
    ) -> Result<HistoryWorkRangePage> {
        if before_seq == Some(0) {
            return Err(HistoryError::InvalidDemand(
                "work_range_page before_seq must be positive".into(),
            ));
        }
        if let (Some(after), Some(before)) = (after_seq, before_seq)
            && after >= before
        {
            return Err(HistoryError::InvalidDemand(
                "work_range_page after_seq must be less than before_seq".into(),
            ));
        }
        self.run(move |reader| async move {
            demand.validate()?;
            let snapshot = reader.snapshot().await?;
            let (cut, through, cur_after) = if let Some(cursor_token) = cursor {
                match reader.inner.codec.decode(&cursor_token)? {
                    Token::WorkRangePage {
                        cut: saved,
                        after_seq: saved_after,
                        before_seq: saved_before,
                        after,
                    } if saved_after == after_seq
                        && saved_before == before_seq
                        && cut.as_ref().is_none_or(|c| c == &saved) =>
                    {
                        let through = reader.inner.codec.through(&saved)?;
                        let min_excl = after_seq.unwrap_or(0);
                        let max_incl =
                            before_seq.map_or(through, |b| b.saturating_sub(1).min(through));
                        if through > snapshot.head || after < min_excl || after > max_incl {
                            return Err(HistoryError::InvalidCursor);
                        }
                        (saved, through, after)
                    }
                    _ => return Err(HistoryError::InvalidCursor),
                }
            } else {
                let saved = match cut {
                    Some(cut) => cut,
                    None => reader.inner.codec.cut(snapshot.head)?,
                };
                let through = reader.inner.codec.through(&saved)?;
                if through > snapshot.head {
                    return Err(HistoryError::InvalidCursor);
                }
                (saved, through, after_seq.unwrap_or(0))
            };

            let max_incl = before_seq.map_or(through, |b| b.saturating_sub(1).min(through));
            let fetch_limit = (demand.max_rows as usize) + 1;
            let rows =
                db::work_range_events(&snapshot.tx, cur_after, max_incl, fetch_limit).await?;
            let mut events = Vec::new();
            let mut last_seq = cur_after;
            let mut has_more = false;
            for (idx, row) in rows.iter().enumerate() {
                if events.len() >= demand.max_rows as usize {
                    has_more = true;
                    break;
                }
                let might_have_more = idx + 1 < rows.len();
                let candidate_next = if might_have_more {
                    Some(reader.inner.codec.encode(Token::WorkRangePage {
                        cut: cut.clone(),
                        after_seq,
                        before_seq,
                        after: row.record.seq,
                    })?)
                } else {
                    None
                };
                events.push(public_event(row.record.clone())?);
                let probe = HistoryWorkRangePage {
                    cut: cut.clone(),
                    after_seq,
                    before_seq,
                    events: events.clone(),
                    next: candidate_next,
                };
                if !demand.fits(&probe)? {
                    events.pop();
                    if events.is_empty() {
                        return Err(HistoryError::InvalidDemand(
                            "single work event exceeds byte demand".into(),
                        ));
                    }
                    has_more = true;
                    break;
                }
                last_seq = row.record.seq;
            }
            let next = if has_more {
                Some(reader.inner.codec.encode(Token::WorkRangePage {
                    cut: cut.clone(),
                    after_seq,
                    before_seq,
                    after: last_seq,
                })?)
            } else {
                None
            };
            snapshot.tx.commit().await?;
            let page = HistoryWorkRangePage {
                cut,
                after_seq,
                before_seq,
                events,
                next,
            };
            let returned_bytes = serde_json::to_vec(&page)?.len() as u64;
            tracing::debug!(
                target: "conversation_work",
                timeline_returned_bytes = returned_bytes,
                "history work_range_page read"
            );
            Ok(page)
        })
        .await
    }

    pub async fn turns_page(
        &self,
        cut: Option<HistoryCut>,
        cursor: Option<String>,
        demand: HistoryDemand,
    ) -> Result<HistoryBusinessPage> {
        self.run(move |reader| async move {
            reader
                .business_rows(HistoryBusinessRowScope::Turn, cut, cursor, demand)
                .await
        })
        .await
    }

    pub async fn costs_page(
        &self,
        cut: Option<HistoryCut>,
        cursor: Option<String>,
        demand: HistoryDemand,
    ) -> Result<HistoryBusinessPage> {
        self.run(move |reader| async move {
            reader
                .business_rows(HistoryBusinessRowScope::Cost, cut, cursor, demand)
                .await
        })
        .await
    }
}

impl ReaderQuery {
    async fn snapshot(&self) -> Result<Snapshot> {
        let tx = self.store.reader.begin().await?;
        let head = db::event_head(&tx).await?;
        Ok(Snapshot { head, tx })
    }

    async fn business_rows(
        &self,
        scope: HistoryBusinessRowScope,
        cut: Option<HistoryCut>,
        cursor: Option<String>,
        demand: HistoryDemand,
    ) -> Result<HistoryBusinessPage> {
        demand.validate()?;
        let snapshot = self.snapshot().await?;
        let query = Query::BusinessRows(scope);
        let (cut, through, before) = self.page_cut(&query, cut, cursor, snapshot.head)?;
        let fetch_limit = (demand.max_rows as usize) + 1;

        let anchors =
            db::business_anchors(&snapshot.tx, scope, through, before, fetch_limit).await?;

        let mut entries = Vec::new();
        let mut last_anchor_seq: Option<u64> = None;
        let mut has_more = false;
        let mut examined: u64 = 0;

        for (idx, (row_key, anchor_seq)) in anchors.iter().enumerate() {
            if entries.len() >= demand.max_rows as usize {
                has_more = true;
                break;
            }
            examined += 1;
            let head_rec = resolve_row_head(&snapshot, row_key, through)
                .await?
                .ok_or_else(|| {
                    HistoryError::Integrity(format!("anchor row_key {row_key} has no head"))
                })?;
            let head = decode_business_head_from_record(&head_rec)?;
            let might_have_more = idx + 1 < anchors.len();
            let candidate_next = if might_have_more {
                Some(self.next(&cut, &query, *anchor_seq)?)
            } else {
                None
            };
            entries.push(HistoryBusinessRowEntry {
                row_key: row_key.clone(),
                anchor_seq: *anchor_seq,
                head_seq: head_rec.seq,
                head,
            });
            let probe = HistoryBusinessPage {
                cut: cut.clone(),
                entries: entries.clone(),
                next: candidate_next,
            };
            if !demand.fits(&probe)? {
                entries.pop();
                if entries.is_empty() {
                    return Err(HistoryError::InvalidDemand(
                        "single business row exceeds byte demand".into(),
                    ));
                }
                has_more = true;
                break;
            }
            last_anchor_seq = Some(*anchor_seq);
        }
        snapshot.tx.commit().await?;

        let next = if has_more {
            last_anchor_seq
                .map(|seq| self.next(&cut, &query, seq))
                .transpose()?
        } else {
            None
        };
        let page = HistoryBusinessPage { cut, entries, next };
        let returned_bytes = serde_json::to_vec(&page)?.len() as u64;
        tracing::debug!(
            target: "conversation_work",
            timeline_examined_anchors = examined,
            timeline_returned_bytes = returned_bytes,
            "history business rows page read"
        );
        Ok(page)
    }

    fn page_cut(
        &self,
        query: &Query,
        cut: Option<HistoryCut>,
        cursor: Option<String>,
        head: u64,
    ) -> Result<(HistoryCut, u64, Option<u64>)> {
        let (cut, before) = if let Some(cursor) = cursor {
            match self.inner.codec.decode(&cursor)? {
                Token::Page {
                    cut: saved,
                    query: saved_query,
                    before,
                } if saved_query == *query && cut.as_ref().is_none_or(|cut| cut == &saved) => {
                    (saved, Some(before))
                }
                _ => return Err(HistoryError::InvalidCursor),
            }
        } else {
            (cut.unwrap_or(self.inner.codec.cut(head)?), None)
        };
        let through = self.inner.codec.through(&cut)?;
        if through > head {
            return Err(HistoryError::InvalidCursor);
        }
        if before.is_some_and(|b| b > through + 1) {
            return Err(HistoryError::InvalidCursor);
        }
        Ok((cut, through, before))
    }

    fn next(&self, cut: &HistoryCut, query: &Query, before: u64) -> Result<String> {
        self.inner.codec.encode(Token::Page {
            cut: cut.clone(),
            query: query.clone(),
            before,
        })
    }
}

impl HistoryReader {
    pub(crate) async fn session_window(
        &self,
        filter: HistorySessionWindowFilter,
        through: Option<u64>,
        pivot: Option<u64>,
        ascending: bool,
        limit: usize,
    ) -> Result<HistorySessionWindowPage> {
        if limit == 0 {
            return Err(HistoryError::InvalidDemand(
                "session_window limit must be positive".into(),
            ));
        }
        if filter.before_seq == Some(0) {
            return Err(HistoryError::InvalidDemand(
                "beforeSeq must be positive".into(),
            ));
        }
        if let (Some(after), Some(before)) = (filter.after_seq, filter.before_seq)
            && after >= before
        {
            return Err(HistoryError::InvalidDemand(
                "afterSeq must be less than beforeSeq".into(),
            ));
        }
        self.run(move |reader| async move {
            let snapshot = reader.snapshot().await?;
            let ceiling = match through {
                Some(through) => {
                    if through > snapshot.head {
                        return Err(HistoryError::InvalidCursor);
                    }
                    through
                }
                None => snapshot.head,
            };
            let base_min = filter.after_seq.unwrap_or(0);
            let base_max = filter
                .before_seq
                .map_or(ceiling, |b| b.saturating_sub(1).min(ceiling));
            if base_min >= base_max {
                snapshot.tx.commit().await?;
                return Ok(HistorySessionWindowPage {
                    through: ceiling,
                    items: Vec::new(),
                    work_before_oldest: None,
                    has_more: false,
                });
            }
            let (min_excl, max_incl) = if ascending {
                (pivot.map_or(base_min, |p| base_min.max(p)), base_max)
            } else {
                let max_incl = match pivot {
                    Some(0) => {
                        snapshot.tx.commit().await?;
                        return Ok(HistorySessionWindowPage {
                            through: ceiling,
                            items: Vec::new(),
                            work_before_oldest: None,
                            has_more: false,
                        });
                    }
                    Some(p) => p.saturating_sub(1).min(base_max),
                    None => base_max,
                };
                (base_min, max_incl)
            };

            let fetch_limit = limit + 1;
            let mut rows = db::events_session_filtered(
                &snapshot.tx,
                &filter,
                min_excl,
                max_incl,
                ascending,
                fetch_limit,
            )
            .await?;
            let has_more = rows.len() > limit;
            rows.truncate(limit);

            let compute_work_ranges = filter.include_boundary
                && !filter.include_work
                && !filter.include_hidden
                && filter.call_id.is_none();

            let mut items = Vec::with_capacity(rows.len());
            let mut work_before_oldest = None;

            if compute_work_ranges {
                let window_upper_excl = base_max.saturating_add(1);
                let turn_filter = filter.turn_id.as_deref();

                for (idx, row) in rows.iter().enumerate() {
                    let entry_seq = row.record.seq;
                    let adjacent_next = if ascending {
                        rows.get(idx + 1).map(|next| next.record.seq)
                    } else if idx > 0 {
                        rows.get(idx - 1).map(|prev| prev.record.seq)
                    } else {
                        None
                    };
                    let next_bound_seq = match adjacent_next {
                        Some(seq) => Some(seq),
                        None => {
                            db::next_boundary_seq_after(
                                &snapshot.tx,
                                entry_seq,
                                window_upper_excl,
                                turn_filter,
                            )
                            .await?
                        }
                    };
                    let upper_excl = next_bound_seq.unwrap_or(window_upper_excl);
                    let count =
                        db::count_work_in_range(&snapshot.tx, entry_seq, upper_excl, turn_filter)
                            .await?;
                    let work_after = (count > 0)
                        .then(|| (Some(entry_seq), next_bound_seq.or(filter.before_seq), count));
                    items.push(HistorySessionWindowItem {
                        record: public_event(row.record.clone())?,
                        work_after,
                    });
                }

                let at_oldest_edge = (!ascending && !has_more) || (ascending && pivot.is_none());
                if at_oldest_edge {
                    let oldest_upper_excl = if items.is_empty() {
                        window_upper_excl
                    } else if ascending {
                        items[0].record.seq
                    } else {
                        items.last().expect("non-empty items").record.seq
                    };
                    let count = db::count_work_in_range(
                        &snapshot.tx,
                        base_min,
                        oldest_upper_excl,
                        turn_filter,
                    )
                    .await?;
                    if count > 0 {
                        let before = if items.is_empty() {
                            filter.before_seq
                        } else {
                            Some(oldest_upper_excl)
                        };
                        work_before_oldest = Some((filter.after_seq, before, count));
                    }
                }
            } else {
                for row in rows {
                    items.push(HistorySessionWindowItem {
                        record: public_event(row.record)?,
                        work_after: None,
                    });
                }
            }

            snapshot.tx.commit().await?;
            Ok(HistorySessionWindowPage {
                through: ceiling,
                items,
                work_before_oldest,
                has_more,
            })
        })
        .await
    }

    pub(crate) async fn read_event_public(&self, event_id: String) -> Result<HistoryEventRecord> {
        if event_id.is_empty() {
            return Err(HistoryError::InvalidDemand("empty event identity".into()));
        }
        self.run(move |reader| async move {
            let snapshot = reader.snapshot().await?;
            let found = db::event(&snapshot.tx, &event_id)
                .await?
                .ok_or_else(|| HistoryError::NotFound(event_id.clone()))?;
            let event = public_event(found.record)?;
            snapshot.tx.commit().await?;
            Ok(event)
        })
        .await
    }

    pub async fn events_page(
        &self,
        query: HistoryEventsQuery,
        cut: Option<HistoryCut>,
        cursor: Option<String>,
        demand: HistoryDemand,
    ) -> Result<HistoryEventsPage> {
        validate::query(&query)?;
        self.run(move |reader| async move {
            demand.validate()?;
            let snapshot = reader.snapshot().await?;
            let token_query = Query::Events(query.clone());
            let (cut, through, before) =
                reader.page_cut(&token_query, cut, cursor, snapshot.head)?;
            let max_incl = before.map_or(through, |b| b.saturating_sub(1).min(through));
            let fetch_limit = (demand.max_rows as usize) + 1;
            let rows =
                db::events_filtered(&snapshot.tx, &query, 0, max_incl, false, fetch_limit).await?;
            let mut entries = Vec::new();
            let mut last_seq = None;
            let mut has_more = false;
            for (idx, row) in rows.iter().enumerate() {
                if entries.len() >= demand.max_rows as usize {
                    has_more = true;
                    break;
                }
                let might_have_more = idx + 1 < rows.len();
                let candidate_next = if might_have_more {
                    Some(reader.next(&cut, &token_query, row.record.seq)?)
                } else {
                    None
                };
                entries.push(public_event(row.record.clone())?);
                let probe = HistoryEventsPage {
                    cut: cut.clone(),
                    entries: entries.clone(),
                    next: candidate_next,
                };
                if !demand.fits(&probe)? {
                    entries.pop();
                    if entries.is_empty() {
                        return Err(HistoryError::InvalidDemand(
                            "single history event exceeds byte demand".into(),
                        ));
                    }
                    has_more = true;
                    break;
                }
                last_seq = Some(row.record.seq);
            }
            let next = if has_more {
                last_seq
                    .map(|seq| reader.next(&cut, &token_query, seq))
                    .transpose()?
            } else {
                None
            };
            snapshot.tx.commit().await?;
            Ok(HistoryEventsPage { cut, entries, next })
        })
        .await
    }

    /// Product presentation only: the original retry row remains a History fact and
    /// retains its grouping boundary. Require an earlier, confirmed model reconnect
    /// from the same run, turn, attempt and retry; a failure category alone is not proof.
    pub(crate) async fn covers_model_recovery(&self, record: &HistoryEventRecord) -> Result<bool> {
        use any_agent::model::ModelRecoveryPhase;

        if record.kind != HistoryEventKind::TextCompleted || record.payload_schema != EVENT_SCHEMA {
            return Ok(false);
        }
        let (Some(run), Some(turn), Some(entity)) =
            (&record.run_id, &record.turn_id, &record.entity_id)
        else {
            return Ok(false);
        };
        let Some(notice) = decode_event_envelope(record)
            .ok()
            .and_then(|envelope| envelope.meta.model_recovery)
        else {
            return Ok(false);
        };
        if notice.failure_kind != Some(pl_protocol::ProviderFailureKind::Transport)
            || !matches!(
                notice.phase,
                ModelRecoveryPhase::Recovered | ModelRecoveryPhase::Retrying
            )
        {
            return Ok(false);
        }
        // Model recovery text has a canonical response identity even when the
        // original text row has no attempt_id column. Don't guess from its neighbors.
        let Some(attempt) = crate::studio::thread_projection::order::recovery_attempt_id(
            entity,
            notice.retry_count,
        ) else {
            return Ok(false);
        };
        if record.attempt_id.as_deref().is_some_and(|id| id != attempt) {
            return Ok(false);
        }
        let (run, turn, attempt) = (run.clone(), turn.clone(), attempt.to_owned());
        let before = record.seq;
        self.run(move |reader| async move {
            db::has_model_reconnect(
                &reader.store.reader,
                &run,
                &turn,
                &attempt,
                before,
                notice.retry_count,
            )
            .await
        })
        .await
    }

    pub(crate) async fn committed_events_after(
        &self,
        after: u64,
        through: u64,
        limit: usize,
    ) -> Result<Vec<(HistoryEventRecord, String)>> {
        self.run(move |reader| async move {
            let tx = reader.store.reader.begin().await?;
            let records = db::work_heads(&tx, after, through, limit, true).await?;
            let mut events = Vec::with_capacity(records.len());
            for row in records {
                let record = if row.record.timeline_role == HistoryTimelineRole::Boundary {
                    public_event(row.record)?
                } else {
                    row.record
                };
                events.push((record, row.member_id));
            }
            tx.commit().await?;
            Ok(events)
        })
        .await
    }

    pub(crate) async fn events_window(
        &self,
        query: HistoryEventsQuery,
        through: Option<u64>,
        pivot: Option<u64>,
        ascending: bool,
        demand: HistoryDemand,
    ) -> Result<(u64, Vec<HistoryEventRecord>, bool)> {
        self.read_events_window(query, through, pivot, ascending, demand, public_event)
            .await
    }

    /// RunExport needs the stored original, including the private tool receipt.
    /// This does not confer any public History or timeline resource grant.
    pub(crate) async fn export_originals_window(
        &self,
        through: u64,
        pivot: u64,
        demand: HistoryDemand,
    ) -> Result<(u64, Vec<HistoryEventRecord>, bool)> {
        self.read_events_window(
            HistoryEventsQuery::Originals {
                scope: crate::ChatScope {
                    query_class: crate::ChatClassFilter::All {},
                    parent_id: None,
                },
            },
            Some(through),
            Some(pivot),
            true,
            demand,
            Ok,
        )
        .await
    }

    async fn read_events_window(
        &self,
        query: HistoryEventsQuery,
        through: Option<u64>,
        pivot: Option<u64>,
        ascending: bool,
        demand: HistoryDemand,
        project: fn(HistoryEventRecord) -> Result<HistoryEventRecord>,
    ) -> Result<(u64, Vec<HistoryEventRecord>, bool)> {
        validate::query(&query)?;
        self.run(move |reader| async move {
            demand.validate()?;
            let snapshot = reader.snapshot().await?;
            let ceiling = match through {
                Some(through) => {
                    if through > snapshot.head {
                        return Err(HistoryError::InvalidCursor);
                    }
                    through
                }
                None => snapshot.head,
            };
            let (min_excl, max_incl) = if ascending {
                (pivot.unwrap_or(0), ceiling)
            } else {
                let max_incl = match pivot {
                    Some(0) => {
                        snapshot.tx.commit().await?;
                        return Ok((ceiling, Vec::new(), false));
                    }
                    Some(pivot) => pivot.saturating_sub(1).min(ceiling),
                    None => ceiling,
                };
                (0, max_incl)
            };
            let fetch_limit = (demand.max_rows as usize) + 1;
            let rows = db::events_filtered(
                &snapshot.tx,
                &query,
                min_excl,
                max_incl,
                ascending,
                fetch_limit,
            )
            .await?;
            let mut entries = Vec::new();
            let mut has_more = false;
            for (idx, row) in rows.iter().enumerate() {
                if entries.len() >= demand.max_rows as usize {
                    has_more = true;
                    break;
                }
                entries.push(project(row.record.clone())?);
                if !demand.fits(&entries)? {
                    entries.pop();
                    if entries.is_empty() {
                        return Err(HistoryError::InvalidDemand(
                            "single history event exceeds window byte demand".into(),
                        ));
                    }
                    has_more = true;
                    break;
                }
                if idx + 1 < rows.len() && entries.len() == demand.max_rows as usize {
                    has_more = true;
                    break;
                }
            }
            if !has_more && rows.len() > entries.len() {
                has_more = true;
            }
            snapshot.tx.commit().await?;
            Ok((ceiling, entries, has_more))
        })
        .await
    }

    pub(crate) async fn unsettled_source_events(
        &self,
        source: HistorySource,
        kind: String,
        settled_prefix: String,
    ) -> Result<Vec<HistoryEventRecord>> {
        self.run(move |reader| async move {
            let snapshot = reader.snapshot().await?;
            let events =
                db::unsettled_source_events(&snapshot.tx, &source, &kind, &settled_prefix).await?;
            snapshot.tx.commit().await?;
            Ok(events)
        })
        .await
    }

    pub async fn read_event(
        &self,
        event_id: String,
        demand: HistoryDemand,
    ) -> Result<HistoryEventRecord> {
        if event_id.is_empty() {
            return Err(HistoryError::InvalidDemand("empty event identity".into()));
        }
        self.run(move |reader| async move {
            demand.validate()?;
            let snapshot = reader.snapshot().await?;
            let found = db::event(&snapshot.tx, &event_id)
                .await?
                .ok_or_else(|| HistoryError::NotFound(event_id.clone()))?;
            let event = public_event(found.record)?;
            snapshot.tx.commit().await?;
            if !demand.fits(&event)? {
                return Err(HistoryError::InvalidDemand(
                    "history event exceeds byte demand".into(),
                ));
            }
            Ok(event)
        })
        .await
    }

    /// Reads internal receipt metadata only. The producer's caller owns the file store.
    pub(crate) async fn committed_tool_receipt_ref(
        &self,
        call_id: String,
        original_id: String,
    ) -> Result<Option<crate::resource_store::ResourceReference>> {
        self.run(move |reader| async move {
            let snapshot = reader.snapshot().await?;
            if let Some(original) = db::event(&snapshot.tx, &original_id).await?
                && original.record.call_id.as_deref() != Some(call_id.as_str())
            {
                return Err(HistoryError::Integrity(
                    "tool original call identity mismatch".into(),
                ));
            }
            let mut found = None;
            for event in db::tool_receipt_events(&snapshot.tx, &call_id, &original_id).await? {
                let document: serde_json::Value = serde_json::from_str(&event.record.payload_json)?;
                if let Some(value) = document.get("receiptRef") {
                    let reference = serde_json::from_value::<
                        crate::resource_store::ResourceReference,
                    >(value.clone())?;
                    if found.replace(reference).is_some() {
                        return Err(HistoryError::Integrity(
                            "multiple original receipts for one call".into(),
                        ));
                    }
                }
            }
            snapshot.tx.commit().await?;
            Ok(found)
        })
        .await
    }

    /// Returns the authoritative reference only if a committed visible event refers to it.
    /// The caller must use the same session's resource store and the returned media type.
    pub async fn timeline_resource(
        &self,
        resource_id: &str,
    ) -> Result<Option<crate::resource_store::ResourceReference>> {
        let id = resource_id.to_owned();
        self.run(move |reader| async move {
            let snapshot = reader.snapshot().await?;
            let resource = db::timeline_resource(&snapshot.tx, &id).await?;
            snapshot.tx.commit().await?;
            Ok(resource)
        })
        .await
    }

    pub async fn original_for_entity(
        &self,
        entity_id: String,
        cut: Option<HistoryCut>,
        demand: HistoryDemand,
    ) -> Result<Option<HistoryEventRecord>> {
        if entity_id.is_empty() {
            return Err(HistoryError::InvalidDemand("empty entity identity".into()));
        }
        self.run(move |reader| async move {
            demand.validate()?;
            let snapshot = reader.snapshot().await?;
            let through = match cut {
                Some(cut) => {
                    let pos = reader.inner.codec.through(&cut)?;
                    if pos > snapshot.head {
                        return Err(HistoryError::InvalidCursor);
                    }
                    pos
                }
                None => snapshot.head,
            };
            let rec = db::original_by_entity(&snapshot.tx, &entity_id, through).await?;
            if let Some(rec) = rec {
                let event = public_event(rec.record)?;
                snapshot.tx.commit().await?;
                if !demand.fits(&event)? {
                    return Err(HistoryError::InvalidDemand(
                        "original history event exceeds byte demand".into(),
                    ));
                }
                Ok(Some(event))
            } else {
                snapshot.tx.commit().await?;
                Ok(None)
            }
        })
        .await
    }

    pub async fn latest_row(
        &self,
        row_key: String,
        cut: Option<HistoryCut>,
    ) -> Result<Option<HistoryBusinessRowEntry>> {
        if row_key.is_empty() {
            return Err(HistoryError::InvalidDemand("empty row_key".into()));
        }
        self.run(move |reader| async move {
            let snapshot = reader.snapshot().await?;
            let through = match cut {
                Some(cut) => {
                    let pos = reader.inner.codec.through(&cut)?;
                    if pos > snapshot.head {
                        return Err(HistoryError::InvalidCursor);
                    }
                    pos
                }
                None => snapshot.head,
            };
            let Some(head_rec) = resolve_row_head(&snapshot, &row_key, through).await? else {
                snapshot.tx.commit().await?;
                return Ok(None);
            };
            let anchor_seq = db::anchor(&snapshot.tx, &row_key)
                .await?
                .map_or(head_rec.seq, |anchor| anchor.record.seq);
            snapshot.tx.commit().await?;
            let head = decode_business_head_from_record(&head_rec)?;
            Ok(Some(HistoryBusinessRowEntry {
                row_key,
                anchor_seq,
                head_seq: head_rec.seq,
                head,
            }))
        })
        .await
    }

    pub async fn accounting(
        &self,
        cut: Option<HistoryCut>,
    ) -> Result<Option<HistoryAccountingHead>> {
        let Some(entry) = self.latest_row("accounting:session".into(), cut).await? else {
            return Ok(None);
        };
        match entry.head {
            HistoryBusinessRowHead::Accounting(head) => Ok(Some(head)),
            _ => Err(HistoryError::Integrity(
                "accounting row head has wrong variant".into(),
            )),
        }
    }

    pub async fn wait_changed(&self, after: HistoryCut) -> Result<HistoryCut> {
        self.run(move |reader| async move {
            let after = reader.inner.codec.through(&after)?;
            let mut changed = reader.store.committed.subscribe();
            let mut poll = tokio::time::interval(std::time::Duration::from_millis(50));
            loop {
                let snapshot = reader.snapshot().await?;
                let head = snapshot.head;
                snapshot.tx.commit().await?;
                if after > head {
                    return Err(HistoryError::InvalidCursor);
                }
                if head > after {
                    return reader.inner.codec.cut(head);
                }
                if reader.store.read_only {
                    // Cold readers can observe a writer in another process. Poll only while an
                    // explicit change request is outstanding; there is no extra store task.
                    poll.tick().await;
                } else {
                    changed.changed().await.map_err(|_| HistoryError::Closed)?;
                }
            }
        })
        .await
    }

    pub fn request_close(&self) {
        {
            let mut reader = self
                .inner
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            reader.closed = true;
        }
        self.inner.cancel.cancel();
        self.inner.tasks.close();
    }

    pub async fn close(&self) {
        self.request_close();
        self.inner.tasks.wait().await;
        let source = self
            .inner
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .source
            .take();
        drop(source);
    }
}

fn work_prior_ids(anchors: &[db::WorkMemberAnchor]) -> Result<Option<String>> {
    let ids = anchors
        .iter()
        .filter(|anchor| anchor.needs_prior)
        .map(|anchor| &anchor.id)
        .collect::<Vec<_>>();
    if ids.is_empty() {
        Ok(None)
    } else {
        Ok(Some(serde_json::to_string(&ids)?))
    }
}

impl ReaderQuery {
    fn member_stage(
        &self,
        record: &HistoryEventRecord,
    ) -> Result<crate::timeline::WorkMemberStage> {
        let public = public_event(record.clone())?;
        let contract = decode_event_envelope(&public)
            .ok()
            .map(|envelope| {
                envelope
                    .meta
                    .presentation_contract
                    .unwrap_or(envelope.contract)
            })
            .unwrap_or_else(|| public.payload_schema.clone());
        Ok(crate::timeline::WorkMemberStage {
            seq: record.seq,
            event_id: record.event_id.clone(),
            contract,
            payload_json: public.payload_json,
        })
    }
}

fn read_work_member(row: &db::WorkRecord) -> crate::timeline::WorkGroupMember {
    use crate::timeline::member_decoder::{decode_history_work_member, fallback_work_group_member};
    // Keep internal receipt references out of the open payload.
    let decoded = public_event(row.record.clone()).ok().and_then(|record| {
        let envelope = decode_event_envelope(&record).ok()?;
        decode_history_work_member(&record, &envelope, &row.member_id)
    });
    decoded.unwrap_or_else(|| {
        fallback_work_group_member(
            &row.record,
            row.member_id.clone(),
            "Invalid or unsupported work event payload".into(),
        )
    })
}

async fn resolve_row_head(
    snapshot: &Snapshot,
    row_key: &str,
    through: u64,
) -> Result<Option<HistoryEventRecord>> {
    Ok(db::head(&snapshot.tx, row_key, through)
        .await?
        .map(|row| row.record))
}

#[cfg(test)]
mod source_tests {
    use super::*;
    use std::time::Duration;
    use tokio::sync::oneshot;

    #[tokio::test]
    async fn read_only_source_observes_only_commits_and_preserves_old_cut() -> anyhow::Result<()> {
        let temp = tempfile::tempdir()?;
        let path = temp.path().join("history.sqlite");
        let store = HistoryStore::open(&path, "source", HistoryLimits::default()).await?;
        let reader = HistoryStore::open_reader(&path, "source", HistoryLimits::default()).await?;
        let cut = reader.capture().await?;
        let event = HistoryEvent::new(
            "new-owner-event",
            HistoryEventKind::RunStarted,
            HistoryTimelineRole::Hidden,
            1,
        );
        assert_eq!(reader.head().await?, 0);
        store.accept_batch(&[event]).await?;
        assert_eq!(reader.head().await?, 1);

        let old_page = reader
            .events_page(
                HistoryEventsQuery::AllEvents,
                Some(cut),
                None,
                HistoryDemand {
                    max_rows: 4,
                    max_bytes: 64 * 1024,
                },
            )
            .await?;
        assert!(old_page.entries.is_empty());
        store.close().await?;
        assert_eq!(reader.head().await?, 1);
        reader.close().await;
        Ok(())
    }

    #[tokio::test]
    async fn closing_source_cancels_and_joins_its_query() -> anyhow::Result<()> {
        let temp = tempfile::tempdir()?;
        let path = temp.path().join("history.sqlite");
        let store = HistoryStore::open(&path, "source", HistoryLimits::default()).await?;
        let reader = HistoryStore::open_reader(&path, "source", HistoryLimits::default()).await?;
        let cold = HistoryStore {
            inner: reader
                .inner
                .state
                .lock()
                .unwrap()
                .source
                .as_ref()
                .unwrap()
                .clone(),
        };
        let (admitted_tx, admitted_rx) = oneshot::channel();
        let query_reader = reader.clone();
        let query = tokio::spawn(async move {
            query_reader
                .run(|query| async move {
                    let _source = query;
                    admitted_tx.send(()).unwrap();
                    std::future::pending::<Result<()>>().await
                })
                .await
        });
        tokio::time::timeout(Duration::from_secs(2), admitted_rx).await??;
        assert_eq!(cold.inner.operations.len(), 1);
        tokio::time::timeout(Duration::from_secs(2), cold.close()).await??;
        assert!(matches!(
            tokio::time::timeout(Duration::from_secs(2), query).await??,
            Err(HistoryError::Closed)
        ));
        assert!(cold.inner.operations.is_empty());
        assert!(matches!(reader.head().await, Err(HistoryError::Closed)));
        assert_eq!(store.reader().head().await?, 0);
        reader.close().await;
        store.close().await?;
        Ok(())
    }

    #[tokio::test]
    async fn reader_close_revokes_queries_without_closing_owner() -> anyhow::Result<()> {
        let temp = tempfile::tempdir()?;
        let store = HistoryStore::open(
            temp.path().join("history.sqlite"),
            "source",
            HistoryLimits::default(),
        )
        .await?;
        let owner_operations = store.inner.operations.len();
        let reader = store.reader();
        let (admitted_tx, admitted_rx) = oneshot::channel();
        let query_reader = reader.clone();
        let query = tokio::spawn(async move {
            query_reader
                .run(|query| async move {
                    let _source = query;
                    admitted_tx.send(()).unwrap();
                    std::future::pending::<Result<()>>().await
                })
                .await
        });
        tokio::time::timeout(Duration::from_secs(2), admitted_rx).await??;
        assert_eq!(store.inner.operations.len(), owner_operations + 1);
        reader.request_close();
        assert!(matches!(reader.head().await, Err(HistoryError::Closed)));
        tokio::time::timeout(Duration::from_secs(2), reader.close()).await?;
        assert!(matches!(
            tokio::time::timeout(Duration::from_secs(2), query).await??,
            Err(HistoryError::Closed)
        ));
        assert!(reader.inner.state.lock().unwrap().source.is_none());
        assert!(reader.inner.tasks.is_empty());
        assert_eq!(store.inner.operations.len(), owner_operations);
        assert!(!store.inner.cancel.is_cancelled());
        let owner_reader = store.reader();
        assert_eq!(owner_reader.head().await?, 0);
        owner_reader.close().await;
        store.close().await?;
        Ok(())
    }
}
