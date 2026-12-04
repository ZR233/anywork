use std::{
    future::Future,
    sync::{Arc, Mutex},
};

use sea_orm::{DatabaseTransaction, TransactionTrait};
use sha2::{Digest, Sha256};
use tokio_util::{sync::CancellationToken, task::TaskTracker};
use tracing::Instrument;

use crate::studio::thread_projection::order::tool_id;
use crate::timeline::public_tool_history::{
    ToolBodyVisibility, ToolCompletion, ToolCompletionOrigin, tool_completion,
};

use super::{
    body::decode_business_head_from_record,
    db::{self, Body},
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
                        event: public_event(&snapshot.tx, row.record.record).await?,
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
            WorkGroupMemberPage, member_decoder::fallback_work_group_member,
            merge_work_group_member,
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
                None => (reader.inner.codec.cut(snapshot.head)?, lower),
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
            let mut page = WorkGroupMemberPage {
                members: Vec::new(),
                next: None,
            };
            let defer = |mut fallback: crate::timeline::WorkGroupMember| {
                if let crate::timeline::WorkGroupMember::Fallback {
                    event_id,
                    seq,
                    detail_ref,
                    ..
                } = &mut fallback
                {
                    *detail_ref = Some(crate::timeline::BodyRef {
                        database_id: reader.database_id().to_owned(),
                        body_id: event_id.clone(),
                        owner_event_id: event_id.clone(),
                        body_key: "event.payload".into(),
                        role: "body".into(),
                        byte_length: 0, // The public length is determined after redaction.
                        media_type: Some("application/json".into()),
                        inline_text: None,
                        event_payload_token: Some(reader.inner.codec.encode(
                            Token::WorkPayload {
                                cut: cut.clone(),
                                event_id: event_id.clone(),
                                seq: *seq,
                            },
                        )?),
                    });
                }
                Ok::<_, HistoryError>(fallback)
            };
            let mut member_bytes = 0;
            let mut read_rows = 0;
            let mut read_bytes = 0;
            let mut detail_members = 0;
            const MEMBER_BATCH: usize = 8;
            'page: for batch in anchors[..count].chunks(MEMBER_BATCH) {
                let mut prior = std::collections::HashMap::new();
                let calls = batch
                    .iter()
                    .filter(|anchor| anchor.needs_prior)
                    .map(|anchor| anchor.id.as_str())
                    .collect::<Vec<_>>();
                let byte_budget = demand.max_bytes;
                if !calls.is_empty() {
                    let calls = serde_json::to_string(&calls)?;
                    let mut after = 0;
                    loop {
                        let rows =
                            db::prior_work_calls(&snapshot.tx, &calls, lower, after, byte_budget)
                                .await?;
                        let has_more = rows.last().is_some_and(|row| row.has_more);
                        for row in rows {
                            after = row.record.seq;
                            read_rows += 1;
                            read_bytes += row.record.payload_json.len();
                            let id = row.member_id.clone();
                            let (member, deferred) = read_work_member(&snapshot.tx, row).await?;
                            prior.insert(
                                id,
                                if deferred {
                                    (defer(member)?, true)
                                } else {
                                    (member, false)
                                },
                            );
                        }
                        if !has_more {
                            break;
                        }
                    }
                }

                let ids = serde_json::to_string(
                    &batch
                        .iter()
                        .map(|anchor| anchor.id.as_str())
                        .collect::<Vec<_>>(),
                )?;
                let mut folded = std::collections::HashMap::new();
                let mut after = lower;
                loop {
                    let records = db::work_member_events(
                        &snapshot.tx,
                        &ids,
                        after,
                        upper,
                        byte_budget,
                        batch[0].legacy,
                    )
                    .await?;
                    let has_more = records.last().is_some_and(|row| row.has_more);
                    for row in records {
                        after = row.record.seq;
                        read_rows += 1;
                        read_bytes += row.record.payload_json.len();
                        let id = row.member_id.clone();
                        let deferred = row.deferred;
                        let called = row.record.kind == HistoryEventKind::ToolCalled;
                        let fallback = fallback_work_group_member(
                            &row.record,
                            id.clone(),
                            "Work member detail exceeds the page byte limit".into(),
                        );
                        let member = read_work_member(&snapshot.tx, row).await?;
                        let (candidate, incomplete, latest) =
                            folded.entry(id).or_insert_with_key(|id| {
                                let previous = if called { None } else { prior.remove(id) };
                                let incomplete =
                                    previous.as_ref().is_some_and(|(_, deferred)| *deferred);
                                (previous.map(|(member, _)| member), incomplete, None)
                            });
                        *latest = Some(fallback.clone());
                        if !*incomplete {
                            if let Some(candidate) = candidate {
                                merge_work_group_member(candidate, member.0);
                            } else {
                                *candidate = Some(member.0);
                            }
                            if deferred
                                || serde_json::to_vec(candidate)?.len() > demand.max_bytes as usize
                            {
                                *candidate = Some(defer(fallback)?);
                                *incomplete = true;
                            }
                        }
                    }
                    if !has_more {
                        break;
                    }
                }
                detail_members = detail_members.max(folded.len());
                for anchor in batch {
                    let (Some(mut member), incomplete, latest) =
                        folded.remove(&anchor.id).ok_or_else(|| {
                            HistoryError::Integrity(
                                "work group member has no events at its frozen cut".into(),
                            )
                        })?
                    else {
                        return Err(HistoryError::Integrity(
                            "work member was not materialized".into(),
                        ));
                    };
                    let next = (anchor.seq != anchors.last().expect("nonempty batch").seq)
                        .then(|| {
                            reader.inner.codec.encode(Token::WorkMemberPage {
                                cut: cut.clone(),
                                after_seq,
                                before_seq,
                                after_member: anchor.seq,
                            })
                        })
                        .transpose()?;
                    let overhead = serde_json::to_vec(&WorkGroupMemberPage {
                        members: Vec::new(),
                        next: next.clone(),
                    })?
                    .len();
                    let mut added_bytes =
                        serde_json::to_vec(&member)?.len() + usize::from(!page.members.is_empty());
                    if page.members.is_empty()
                        && !incomplete
                        && overhead + added_bytes > demand.max_bytes as usize
                        && let Some(fallback) = latest
                    {
                        member = defer(fallback)?;
                        added_bytes = serde_json::to_vec(&member)?.len();
                    }
                    if overhead + member_bytes + added_bytes > demand.max_bytes as usize {
                        if page.members.is_empty() {
                            return Err(HistoryError::InvalidDemand(
                                "work group page header and member do not fit".into(),
                            ));
                        }
                        break 'page;
                    }
                    member_bytes += added_bytes;
                    page.members.push(member);
                    page.next = next;
                }
            }
            tracing::debug!(target: "conversation_work",
                work_anchors = anchors.len(), work_detail_members = detail_members,
                work_read_rows = read_rows, work_read_payload_bytes = read_bytes,
                "history work page read");
            snapshot.tx.commit().await?;
            Ok(page)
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
                events.push(public_event(&snapshot.tx, row.record.clone()).await?);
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
    fn database_id(&self) -> &str {
        &self.inner.database_id
    }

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
                entries.push(public_event(&snapshot.tx, row.record.clone()).await?);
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
                    public_event(&tx, row.record).await?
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
                entries.push(public_event(&snapshot.tx, row.record.clone()).await?);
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
            let event = public_event(&snapshot.tx, found.record).await?;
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

    pub(crate) async fn read_committed_tool_receipt(
        &self,
        call_id: String,
        original_id: String,
        key: &'static str,
    ) -> Result<Option<Vec<u8>>> {
        self.run(move |reader| async move {
            let tx = reader.store.reader.begin().await?;
            if let Some(original) = db::event(&tx, &original_id).await?
                && original.record.call_id.as_deref() != Some(call_id.as_str())
            {
                return Err(HistoryError::Integrity(
                    "tool original call identity mismatch".into(),
                ));
            }
            let mut result = None;
            for (event, chunked) in
                db::tool_receipt_events(&tx, &call_id, &original_id, key).await?
            {
                let body = super::body::committed_named_body(
                    &tx,
                    reader.database_id(),
                    &event.record,
                    key,
                )
                .await?;
                match body {
                    Some(bytes) if result.is_none() => result = Some(bytes),
                    Some(_) => {
                        return Err(HistoryError::Integrity(
                            "multiple original receipts for one call".into(),
                        ));
                    }
                    None if chunked => {
                        return Err(HistoryError::Integrity(
                            "stored tool receipt has no body manifest".into(),
                        ));
                    }
                    None => {}
                }
            }
            tx.commit().await?;
            Ok(result)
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
                let event = public_event(&snapshot.tx, rec.record).await?;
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

    pub async fn list_bodies(
        &self,
        event_id: String,
        cursor: Option<String>,
        demand: HistoryDemand,
    ) -> Result<HistoryBodyPage> {
        if event_id.is_empty() {
            return Err(HistoryError::InvalidDemand("empty event identity".into()));
        }
        self.run(move |reader| async move {
            demand.validate()?;
            let after = if let Some(cursor_token) = cursor {
                match reader.inner.codec.decode(&cursor_token)? {
                    Token::Bodies {
                        event_id: saved,
                        after,
                    } if saved == event_id => Some(after),
                    _ => return Err(HistoryError::InvalidCursor),
                }
            } else {
                None
            };
            let snapshot = reader.snapshot().await?;
            let db_id = reader.database_id();
            let owner = db::event(&snapshot.tx, &event_id)
                .await?
                .ok_or_else(|| HistoryError::NotFound(event_id.clone()))?;
            let visibility = public_body_visibility(&snapshot.tx, &owner.record).await?;
            // Each key can occupy at most one physical body in this event. Fetch past those
            // private rows so a short or empty public page cannot lose the remaining cursor.
            let fetch_limit = (demand.max_rows as usize) + 1 + visibility.hidden_key_count();
            let all_bodies: Vec<_> = db::bodies(&snapshot.tx, &event_id, after, fetch_limit)
                .await?
                .into_iter()
                .filter(|body| !visibility.hides(&body.key))
                .collect();
            snapshot.tx.commit().await?;

            let mut entries = Vec::new();
            let mut last_ordinal = after;
            let mut has_more = false;
            for (idx, body) in all_bodies.iter().enumerate() {
                if entries.len() >= demand.max_rows as usize {
                    has_more = true;
                    break;
                }
                let might_have_more = idx + 1 < all_bodies.len();
                let candidate_next = if might_have_more {
                    Some(reader.inner.codec.encode(Token::Bodies {
                        event_id: event_id.clone(),
                        after: body.ordinal,
                    })?)
                } else {
                    None
                };
                entries.push(body.entry(db_id));
                let probe = HistoryBodyPage {
                    owner_event_id: event_id.clone(),
                    entries: entries.clone(),
                    next: candidate_next,
                };
                if !demand.fits(&probe)? {
                    entries.pop();
                    if entries.is_empty() {
                        return Err(HistoryError::InvalidDemand(
                            "single body entry exceeds byte demand".into(),
                        ));
                    }
                    has_more = true;
                    break;
                }
                last_ordinal = Some(body.ordinal);
            }
            let next = if has_more {
                last_ordinal
                    .map(|ord| {
                        reader.inner.codec.encode(Token::Bodies {
                            event_id: event_id.clone(),
                            after: ord,
                        })
                    })
                    .transpose()?
            } else {
                None
            };
            Ok(HistoryBodyPage {
                owner_event_id: event_id,
                entries,
                next,
            })
        })
        .await
    }

    pub(crate) async fn read_work_payload_window(
        &self,
        token: String,
        event_id: String,
        offset: u64,
        length: u32,
    ) -> Result<HistoryBodyWindow> {
        self.run(move |reader| async move {
            let Token::WorkPayload {
                cut,
                event_id: saved_id,
                seq,
            } = reader.inner.codec.decode(&token)?
            else {
                return Err(HistoryError::InvalidCursor);
            };
            let snapshot = reader.snapshot().await?;
            let through = reader.inner.codec.through(&cut)?;
            if saved_id != event_id || seq > through || through > snapshot.head {
                return Err(HistoryError::InvalidCursor);
            }
            let found = db::work_payload_event(&snapshot.tx, &event_id, seq).await?;
            let record = public_event(&snapshot.tx, found.record).await?;
            // Corrupt envelopes must never pass through the raw payload view.
            decode_event_envelope(&record)?;
            let payload = record.payload_json;
            let start = usize::try_from(offset).map_err(|_| HistoryError::InvalidCursor)?;
            if !payload.is_char_boundary(start) {
                return Err(HistoryError::InvalidDemand(
                    "invalid work payload offset".into(),
                ));
            }
            let mut end = start.saturating_add(length as usize).min(payload.len());
            while end > start && !payload.is_char_boundary(end) {
                end -= 1;
            }
            if end == start && start < payload.len() {
                return Err(HistoryError::InvalidDemand(
                    "work payload demand splits a character".into(),
                ));
            }
            snapshot.tx.commit().await?;
            Ok(HistoryBodyWindow {
                offset,
                bytes: payload.as_bytes()[start..end].to_vec(),
                total_length: payload.len() as u64,
                media_type: Some("application/json".into()),
            })
        })
        .await
    }

    pub async fn read_body(
        &self,
        reference: HistoryEventBodyRef,
        offset: u64,
        length: u32,
    ) -> Result<HistoryBodyWindow> {
        if reference.database_id != self.database_id() || reference.byte_start != 0 {
            return Err(HistoryError::InvalidCursor);
        }
        if length == 0 || length as usize > BODY_CHUNK_BYTES {
            return Err(HistoryError::InvalidDemand(
                "body read length must be 1..=65536".into(),
            ));
        }
        self.run(move |reader| async move {
            let snapshot = reader.snapshot().await?;
            let body = db::body(&snapshot.tx, &reference.body_id)
                .await?
                .ok_or_else(|| HistoryError::NotFound(reference.body_id.clone()))?;
            validate_body_ref(&reference, &body)?;
            require_public_body(&snapshot.tx, &body).await?;
            let bytes = db::window(&snapshot.tx, &body, offset, length).await?;
            snapshot.tx.commit().await?;
            Ok(HistoryBodyWindow {
                offset,
                bytes,
                total_length: body.length,
                media_type: body.media_type,
            })
        })
        .await
    }

    pub async fn verify_body(&self, reference: HistoryEventBodyRef) -> Result<()> {
        if reference.database_id != self.database_id() || reference.byte_start != 0 {
            return Err(HistoryError::InvalidCursor);
        }
        self.run(move |reader| async move {
            let snapshot = reader.snapshot().await?;
            let body = db::body(&snapshot.tx, &reference.body_id)
                .await?
                .ok_or_else(|| HistoryError::NotFound(reference.body_id.clone()))?;
            validate_body_ref(&reference, &body)?;
            require_public_body(&snapshot.tx, &body).await?;
            let mut hasher = Sha256::new();
            let mut offset = 0u64;
            while offset < body.length {
                let bytes =
                    db::window(&snapshot.tx, &body, offset, BODY_CHUNK_BYTES as u32).await?;
                if bytes.is_empty() {
                    return Err(HistoryError::Integrity("body verify stopped early".into()));
                }
                hasher.update(&bytes);
                offset += bytes.len() as u64;
            }
            snapshot.tx.commit().await?;
            if hasher.finalize().as_slice() != body.digest.as_slice() {
                return Err(HistoryError::Integrity(
                    "stored body digest mismatch".into(),
                ));
            }
            Ok(())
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

async fn read_work_member(
    tx: &DatabaseTransaction,
    mut row: db::WorkRecord,
) -> Result<(crate::timeline::WorkGroupMember, bool)> {
    use crate::timeline::member_decoder::{decode_history_work_member, fallback_work_group_member};

    if row.deferred {
        return Ok((
            fallback_work_group_member(
                &row.record,
                row.member_id,
                "Work member detail exceeds the page byte limit".into(),
            ),
            true,
        ));
    }
    let Ok(mut envelope) = decode_event_envelope(&row.record) else {
        return Ok((
            fallback_work_group_member(
                &row.record,
                row.member_id,
                "Invalid work event payload".into(),
            ),
            false,
        ));
    };
    if let Some(call) = row.member_id.strip_prefix("call:")
        && row.record.call_id.as_deref().is_none_or(str::is_empty)
    {
        row.record.call_id = Some(call.to_owned());
    }
    if matches!(
        row.record.kind,
        HistoryEventKind::ToolCompleted | HistoryEventKind::ToolBackgrounded
    ) {
        let visibility = public_body_visibility(tx, &row.record).await?;
        let count = envelope.bodies.len();
        envelope
            .bodies
            .retain(|entry| visibility.shows_manifest(entry));
        if envelope.bodies.len() != count {
            row.record.payload_json = serde_json::to_string(&envelope)?;
        }
    }
    let mut member = decode_history_work_member(&row.record, &envelope, &row.member_id)
        .unwrap_or_else(|| {
            fallback_work_group_member(&row.record, row.member_id, "Unhandled work event".into())
        });
    if let crate::timeline::WorkGroupMember::ToolCall {
        arguments,
        result_preview,
        payload_json,
        ..
    } = &mut member
    {
        let mut redundant = false;
        for entry in &mut envelope.bodies {
            let inline = match entry.key.as_str() {
                "tool.arguments" => arguments.as_ref(),
                "tool.result" => result_preview.as_ref(),
                _ => None,
            };
            if inline.is_some() && inline == entry.inline_text.as_ref() && entry.reference.is_none()
            {
                // Flutter consumes the typed value for this key. Keep the manifest
                // entry in place to preserve order and metadata.
                entry.inline_text = None;
                redundant = true;
            }
        }
        if redundant {
            *payload_json = serde_json::to_string(&envelope)?;
        }
    }
    Ok((member, false))
}

async fn public_event(
    tx: &DatabaseTransaction,
    event: HistoryEventRecord,
) -> Result<HistoryEventRecord> {
    public_body_visibility(tx, &event)
        .await?
        .public_record(event)
}

async fn public_body_visibility(
    tx: &DatabaseTransaction,
    record: &HistoryEventRecord,
) -> Result<ToolBodyVisibility> {
    let visibility = match tool_completion(record)? {
        ToolCompletion::SensitiveQuestion => ToolBodyVisibility::SensitiveQuestion,
        ToolCompletion::ForwardedCalls(calls) => {
            let Some(parent) = record
                .call_id
                .as_deref()
                .and_then(|call| ToolCompletionOrigin::from_record(record, call))
            else {
                // Imported records may lack the indexed provenance needed to prove
                // that a forwarding result is public.
                return Ok(ToolBodyVisibility::SensitiveForwarder);
            };
            // The producer's forwarding proof already associates these exact child calls
            // with this Program. Resolve each immutable original in the same transaction.
            let mut visibility = ToolBodyVisibility::Ordinary;
            for call in calls {
                tracing::debug!(target: "conversation_work", history_privacy_sql_read = 1u64, "reading public forwarding provenance");
                let child = db::event(tx, &tool_id(&call)).await?;
                if let Some(child) = child.map(|child| child.record)
                    && ToolCompletionOrigin::from_record(&child, &call)
                        .is_none_or(|origin| origin.precedes_in_original_run(&parent))
                    && !matches!(
                        tool_completion(&child),
                        Ok(ToolCompletion::Other | ToolCompletion::ForwardedCalls(_))
                    )
                {
                    visibility = ToolBodyVisibility::SensitiveForwarder;
                }
            }
            visibility
        }
        ToolCompletion::Other => ToolBodyVisibility::Ordinary,
    };
    Ok(visibility)
}

async fn require_public_body(tx: &DatabaseTransaction, body: &Body) -> Result<()> {
    if ToolBodyVisibility::Ordinary.hides(&body.key) {
        return Err(HistoryError::NotFound(body.id.clone()));
    }
    if ToolBodyVisibility::SensitiveForwarder.hides(&body.key) {
        let owner = db::event(tx, &body.owner)
            .await?
            .ok_or_else(|| HistoryError::Integrity("body has no owning event".into()))?;
        if public_body_visibility(tx, &owner.record)
            .await?
            .hides(&body.key)
        {
            return Err(HistoryError::NotFound(body.id.clone()));
        }
    }
    Ok(())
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

fn validate_body_ref(reference: &HistoryEventBodyRef, body: &Body) -> Result<()> {
    if body.owner != reference.owner_event_id
        || body.key != reference.body_key
        || reference.byte_start != 0
        || reference
            .byte_start
            .checked_add(reference.byte_length)
            .is_none_or(|end| end > body.length)
        || reference.byte_length != body.length
    {
        return Err(HistoryError::InvalidCursor);
    }
    Ok(())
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
