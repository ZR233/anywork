//! Timeline data processing layer: stitches `history.sqlite ∪ Pending` on cold open and paging,
//! buffers live `Work` (`timeline_role = 1`) events, and seals `WorkGroup("work:<first_seq>")`
//! strictly on `Boundary` (`timeline_role = 2`), independently of live status or persistence.

use anyhow::Result;
use base64::Engine as _;

use crate::history::{
    HistoryCut, HistoryDemand, HistoryEventKind, HistoryEventRecord, HistoryReader,
    HistoryTimelineEntry, HistoryTimelinePage, HistoryTimelineRole,
};

use super::decoder::{WorkGroupSummary, decode_boundary_item, fold_work_group_members};
use super::models::{
    BodyRef, BodyWindow, ConversationEvent, TimelineItem, TimelinePatch, WorkGroupMember,
};

pub const DEFAULT_TIMELINE_PAGE_ROWS: u32 = 64;
pub const TIMELINE_DEMAND_BYTES: u32 = 1024 * 1024;
pub const BODY_CHUNK_READ_BYTES: u32 = 64 * 1024;

fn demand(max_rows: u32) -> HistoryDemand {
    HistoryDemand {
        max_rows: max_rows.clamp(1, 512),
        max_bytes: TIMELINE_DEMAND_BYTES,
    }
}

/// Stateful per-subscription timeline stream & cold-history stitcher.
#[derive(Debug)]
pub struct TimelineDataLayer {
    cut: Option<HistoryCut>,
    cut_seq: u64,
    oldest_boundary_seq: Option<u64>,
    last_boundary_seq: Option<u64>,
    pending_work: WorkGroupSummary,
    revision: u64,
}

impl Default for TimelineDataLayer {
    fn default() -> Self {
        Self::new()
    }
}

impl TimelineDataLayer {
    #[must_use]
    pub fn new() -> Self {
        Self {
            cut: None,
            cut_seq: 0,
            oldest_boundary_seq: None,
            last_boundary_seq: None,
            pending_work: WorkGroupSummary::default(),
            revision: 0,
        }
    }

    #[must_use]
    pub fn cut_seq(&self) -> u64 {
        self.cut_seq
    }

    #[must_use]
    pub fn cut(&self) -> Option<&HistoryCut> {
        self.cut.as_ref()
    }

    /// Loads the latest page (`history.sqlite ∪ Pending`) anchored at a consistent `cut`
    /// captured AFTER subscribing to `MetaEventBus`, preventing any miss or duplicate frame.
    ///
    /// Trailing `Work` after the newest boundary always remains buffered until the next boundary,
    /// including idle subscriptions and process restarts. Live status does not determine grouping.
    pub async fn load_initial_page(
        &mut self,
        reader: &HistoryReader,
        limit: u32,
        _is_working_live: bool,
    ) -> Result<TimelinePatch> {
        let (cut, through) = reader.capture_position().await?;
        let page = reader.timeline_page(Some(cut), None, demand(limit)).await?;
        let (items, oldest_boundary, last_boundary, trailing_work) =
            materialize_page_items(reader, &page, None, true).await?;

        self.cut = Some(page.cut.clone());
        self.cut_seq = through;
        self.oldest_boundary_seq = oldest_boundary;
        self.last_boundary_seq = last_boundary;
        self.pending_work = trailing_work;
        self.revision += 1;

        Ok(TimelinePatch::Reset {
            items,
            has_more_older: page.next.is_some(),
            older_cursor: page.next,
            revision: self.revision,
        })
    }

    /// Loads an older page (`< cursor`) without disturbing the live subscription frontier,
    /// preserving any `WorkGroup` that sits between this page's newest boundary and the
    /// previously loaded oldest boundary.
    pub async fn load_older(
        &mut self,
        reader: &HistoryReader,
        cursor: String,
        limit: u32,
    ) -> Result<TimelinePatch> {
        let page = reader
            .timeline_page(self.cut.clone(), Some(cursor), demand(limit))
            .await?;
        let (items, oldest_boundary, _, _) =
            materialize_page_items(reader, &page, self.oldest_boundary_seq, false).await?;
        if let Some(oldest) = oldest_boundary {
            self.oldest_boundary_seq = Some(match self.oldest_boundary_seq {
                Some(prev) => prev.min(oldest),
                None => oldest,
            });
        }
        Ok(TimelinePatch::PrependOlder {
            items,
            has_more_older: page.next.is_some(),
            older_cursor: page.next,
        })
    }

    /// On-demand 1-shot fetch & folding of all `timeline_role = 1` work events in `(after_seq, before_seq)`,
    /// merging `history.sqlite ∪ Pending` at the latest live head and backfilling cross-range
    /// `tool_called` metadata if missing.
    pub async fn load_work_group_members(
        reader: &HistoryReader,
        after_seq: Option<u64>,
        before_seq: Option<u64>,
    ) -> Result<Vec<WorkGroupMember>> {
        let mut records = Vec::new();
        fold_work_range(reader, None, after_seq, before_seq, |events| {
            records.extend(events)
        })
        .await?;
        // Backfill arguments/contract for tools whose `ToolCalled` started before `after_seq`.
        if let Some(after) = after_seq {
            let mut missing_call_ids = Vec::new();
            let mut seen_called = std::collections::HashSet::new();
            for r in &records {
                if let Some(cid) = &r.call_id {
                    if r.kind == HistoryEventKind::ToolCalled {
                        seen_called.insert(cid.clone());
                    } else if !seen_called.contains(cid) && !missing_call_ids.contains(cid) {
                        missing_call_ids.push(cid.clone());
                    }
                }
            }
            for call_id in missing_call_ids {
                let page = reader
                    .events_page(
                        crate::history::HistoryEventsQuery::Call {
                            call_id: call_id.clone(),
                        },
                        None,
                        None,
                        demand(32),
                    )
                    .await?;
                for prior in page.entries {
                    if prior.seq <= after && prior.kind == HistoryEventKind::ToolCalled {
                        records.insert(0, prior);
                    }
                }
            }
        }
        Ok(fold_work_group_members(records))
    }

    /// Reads one bounded 64 KiB body chunk window (seamlessly merging `Pending` + `history.sqlite`).
    pub async fn read_body_window(
        reader: &HistoryReader,
        body_ref: &BodyRef,
        offset: u64,
        max_bytes: u32,
    ) -> Result<BodyWindow> {
        let clamped = max_bytes.clamp(1, BODY_CHUNK_READ_BYTES);
        let window = reader
            .read_body(
                crate::history::HistoryEventBodyRef {
                    database_id: body_ref.database_id.clone(),
                    body_id: body_ref.body_id.clone(),
                    owner_event_id: body_ref.owner_event_id.clone(),
                    body_key: body_ref.body_key.clone(),
                    byte_start: 0,
                    byte_length: body_ref.byte_length,
                },
                offset,
                clamped,
            )
            .await?;
        let eof = window.offset.saturating_add(window.bytes.len() as u64) >= window.total_length;
        let (text, bytes_base64) = match String::from_utf8(window.bytes) {
            Ok(text) => (Some(text), None),
            Err(error) => (
                None,
                Some(base64::engine::general_purpose::STANDARD.encode(error.as_bytes())),
            ),
        };
        Ok(BodyWindow {
            offset: window.offset,
            text,
            bytes_base64,
            total_bytes: window.total_length,
            eof,
        })
    }

    /// Applies the next committed history record.
    /// Buffers `Work` (`1`) in `pending_work` and seals `WorkGroup` only on a grouping separator.
    pub fn on_history_record(
        &mut self,
        record: &HistoryEventRecord,
        input_id: Option<&str>,
    ) -> Vec<ConversationEvent> {
        if record.seq <= self.cut_seq {
            return Vec::new();
        }
        self.cut_seq = record.seq;
        let mut out = Vec::new();

        match record.timeline_role {
            HistoryTimelineRole::Work => {
                self.pending_work.push(record);
            }
            HistoryTimelineRole::Boundary => {
                let mut appended = Vec::new();
                if let Some(group) = self.seal_pending(record.seq) {
                    appended.push(group);
                }
                let item = decode_boundary_item(record);
                let item_id = item.id().to_owned();
                appended.push(item);
                self.last_boundary_seq = Some(record.seq);
                out.push(ConversationEvent::Timeline(TimelinePatch::Append {
                    items: appended,
                }));
                if record.kind == HistoryEventKind::InputAccepted
                    && let Some(input_id) = input_id
                {
                    out.push(ConversationEvent::InputPresented {
                        input_id: input_id.to_owned(),
                        item_id,
                    });
                }
            }
            HistoryTimelineRole::Hidden => {}
        }
        out
    }

    fn seal_pending(&mut self, before_boundary_seq: u64) -> Option<TimelineItem> {
        let after_seq = self.last_boundary_seq;
        std::mem::take(&mut self.pending_work).seal(after_seq, Some(before_boundary_seq), false)
    }
}

async fn fold_work_range(
    reader: &HistoryReader,
    cut: Option<&HistoryCut>,
    after_seq: Option<u64>,
    before_seq: Option<u64>,
    mut consume: impl FnMut(Vec<HistoryEventRecord>),
) -> Result<()> {
    let mut cursor = None;
    loop {
        let page = reader
            .work_range_page(after_seq, before_seq, cut.cloned(), cursor, demand(256))
            .await?;
        consume(page.events);
        match page.next {
            Some(next) => cursor = Some(next),
            None => return Ok(()),
        }
    }
}

async fn read_work_summary(
    reader: &HistoryReader,
    cut: &HistoryCut,
    after_seq: Option<u64>,
    before_seq: Option<u64>,
) -> Result<WorkGroupSummary> {
    let mut summary = WorkGroupSummary::default();
    fold_work_range(reader, Some(cut), after_seq, before_seq, |events| {
        for event in events {
            summary.push(&event);
        }
    })
    .await?;
    Ok(summary)
}

async fn materialize_page_items(
    reader: &HistoryReader,
    page: &HistoryTimelinePage,
    next_page_boundary_seq: Option<u64>,
    is_latest_page: bool,
) -> Result<(
    Vec<TimelineItem>,
    Option<u64>,
    Option<u64>,
    WorkGroupSummary,
)> {
    let mut entries: Vec<&HistoryTimelineEntry> = page.entries.iter().collect();
    entries.sort_by_key(|entry| entry.event.seq);

    let mut items = Vec::with_capacity(entries.len() * 2);
    let mut trailing_work = WorkGroupSummary::default();
    if page.has_folded_before_oldest && page.next.is_none() {
        let before = entries
            .first()
            .map(|entry| entry.event.seq)
            .or(next_page_boundary_seq);
        let work = read_work_summary(reader, &page.cut, None, before).await?;
        if before.is_none() && is_latest_page {
            trailing_work = work;
        } else if let Some(before) = before
            && let Some(group) = work.seal(None, Some(before), false)
        {
            items.push(group);
        }
    }

    for (idx, entry) in entries.iter().enumerate() {
        items.push(decode_boundary_item(&entry.event));
        if entry.has_folded_after {
            let after = Some(entry.event.seq);
            let before = entries
                .get(idx + 1)
                .map(|next| next.event.seq)
                .or(next_page_boundary_seq);
            let work = read_work_summary(reader, &page.cut, after, before).await?;
            if let Some(before) = before {
                if let Some(group) = work.seal(after, Some(before), false) {
                    items.push(group);
                }
            } else if is_latest_page {
                trailing_work = work;
            }
        }
    }

    Ok((
        items,
        entries.first().map(|entry| entry.event.seq),
        entries.last().map(|entry| entry.event.seq),
        trailing_work,
    ))
}
