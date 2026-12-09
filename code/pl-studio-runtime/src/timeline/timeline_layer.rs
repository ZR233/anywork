//! Timeline data processing layer: stitches `history.sqlite ∪ Pending` on cold open and paging,
//! buffers live `Work` (`timeline_role = 1`) events, and seals `WorkGroup("work:<first_seq>")`
//! strictly on `Boundary` (`timeline_role = 2`), independently of live status or persistence.

use anyhow::Result;

use crate::history::{
    HistoryCut, HistoryDemand, HistoryEventKind, HistoryEventRecord, HistoryReader,
    HistoryTimelineEntry, HistoryTimelinePage, HistoryTimelineRole,
};
use crate::resource_store::{FileResourceStore, ResourceReference, resource_key};
use crate::session::WeakSessionTable;
use crate::studio::store::StudioStore;
use crate::{StudioError, StudioErrorCode};

use super::decoder::{WorkGroupSummary, decode_boundary_item};
use super::models::{
    ConversationEvent, TimelineItem, TimelinePatch, WorkGroupMemberPage, WorkMemberDetail,
    WorkMemberRef,
};

pub const DEFAULT_TIMELINE_PAGE_ROWS: u32 = 64;
pub const TIMELINE_DEMAND_BYTES: u32 = 1024 * 1024;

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
    last_boundary_seq: Option<u64>,
    last_emitted_connection: Option<TimelineItem>,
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
            last_boundary_seq: None,
            last_emitted_connection: None,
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
    ) -> Result<TimelinePatch> {
        let (cut, through) = reader.capture_position().await?;
        let page = reader.timeline_page(Some(cut), None, demand(limit)).await?;
        let (items, last_boundary, trailing_work) =
            materialize_page_items(reader, &page, None, true).await?;

        self.cut = Some(page.cut.clone());
        self.cut_seq = through;
        self.last_boundary_seq = last_boundary;
        self.last_emitted_connection = items
            .last()
            .filter(|item| Some(item.seq()) == last_boundary)
            .and_then(trackable_disconnect);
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
    /// preserving the `WorkGroup` that ends at the later boundary recorded in the cursor.
    pub async fn load_older(
        &mut self,
        reader: &HistoryReader,
        cursor: String,
        limit: u32,
    ) -> Result<TimelinePatch> {
        let (page, next_boundary) = reader
            .timeline_page_with_boundary(self.cut.clone(), Some(cursor), demand(limit))
            .await?;
        let (items, _, _) = materialize_page_items(reader, &page, next_boundary, false).await?;
        Ok(TimelinePatch::PrependOlder {
            items,
            has_more_older: page.next.is_some(),
            older_cursor: page.next,
        })
    }

    /// Reads a page of member heads in discovery order at a frozen history cut.
    pub async fn load_work_group_members(
        reader: &HistoryReader,
        after_seq: Option<u64>,
        before_seq: Option<u64>,
        cursor: Option<String>,
        limit: u32,
    ) -> Result<WorkGroupMemberPage> {
        Ok(reader
            .work_member_page(after_seq, before_seq, cursor, demand(limit))
            .await?)
    }

    pub async fn read_work_member_detail(
        reader: &HistoryReader,
        reference: WorkMemberRef,
        cursor: Option<String>,
    ) -> Result<WorkMemberDetail> {
        Ok(reader.work_member_detail(reference, cursor).await?)
    }

    /// Resolves a thread's resource grant before opening its session-scoped file.
    pub(crate) async fn resolve_resource(
        store: &StudioStore,
        sessions: &WeakSessionTable,
        reader: Option<&HistoryReader>,
        thread_id: &str,
        resource_id: &str,
    ) -> Result<(FileResourceStore, ResourceReference), StudioError> {
        resource_key(resource_id)
            .map_err(|_| StudioError::invalid_argument("Invalid resource ID"))?;
        resolve_thread_resource(store, sessions, reader, thread_id, resource_id)
            .await
            .map_err(resource_read_error)?
            .ok_or_else(|| {
                StudioError::new(
                    StudioErrorCode::NotFound,
                    "Resource is not visible to this thread",
                    false,
                )
            })
    }

    /// Applies the next committed history record.
    /// Buffers `Work` (`1`) in `pending_work` and seals `WorkGroup` only on a grouping separator.
    pub fn on_history_record(
        &mut self,
        record: &HistoryEventRecord,
        input_id: Option<&str>,
        member_id: Option<String>,
        recovery_covered: bool,
    ) -> Vec<ConversationEvent> {
        if record.seq <= self.cut_seq {
            return Vec::new();
        }
        self.cut_seq = record.seq;
        let mut out = Vec::new();

        match record.timeline_role {
            HistoryTimelineRole::Work => {
                if let Some(member_id) = member_id {
                    self.pending_work.push_history(record, member_id);
                } else {
                    self.pending_work.push(record);
                }
            }
            HistoryTimelineRole::Boundary => {
                let mut appended = Vec::new();
                if let Some(group) = self.seal_pending(record.seq) {
                    self.last_emitted_connection = None;
                    appended.push(group);
                }
                if recovery_covered {
                    self.last_boundary_seq = Some(record.seq);
                    self.last_emitted_connection = None;
                    if !appended.is_empty() {
                        out.push(ConversationEvent::Timeline(TimelinePatch::Append {
                            items: appended,
                        }));
                    }
                    return out;
                }
                let item = decode_boundary_item(record);
                if appended.is_empty()
                    && let Some(mut prev) = self.last_emitted_connection.take()
                    && super::decoder::try_pair_connection_notice(&mut prev, &item)
                {
                    self.last_boundary_seq = Some(record.seq);
                    out.push(ConversationEvent::Timeline(TimelinePatch::Update {
                        item: prev,
                    }));
                    return out;
                }
                self.last_emitted_connection = trackable_disconnect(&item);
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

async fn materialize_page_items(
    reader: &HistoryReader,
    page: &HistoryTimelinePage,
    next_page_boundary_seq: Option<u64>,
    is_latest_page: bool,
) -> Result<(Vec<TimelineItem>, Option<u64>, WorkGroupSummary)> {
    let mut entries: Vec<&HistoryTimelineEntry> = page.entries.iter().collect();
    entries.sort_by_key(|entry| entry.event.seq);

    let mut items = Vec::with_capacity(entries.len() * 2);
    let mut trailing_work = WorkGroupSummary::default();
    if page.has_folded_before_oldest && page.next.is_none() {
        let before = entries
            .first()
            .map(|entry| entry.event.seq)
            .or(next_page_boundary_seq);
        let work = reader.work_summary(page.cut.clone(), None, before).await?;
        if before.is_none() && is_latest_page {
            trailing_work = work;
        } else if let Some(before) = before
            && let Some(group) = work.seal(None, Some(before), false)
        {
            items.push(group);
        }
    }

    let mut previous_boundary_visible = false;
    for (idx, entry) in entries.iter().enumerate() {
        if !reader.covers_model_recovery(&entry.event).await? {
            let item = decode_boundary_item(&entry.event);
            if !previous_boundary_visible
                || !items
                    .last_mut()
                    .is_some_and(|prev| super::decoder::try_pair_connection_notice(prev, &item))
            {
                items.push(item);
            }
            previous_boundary_visible = true;
        } else {
            previous_boundary_visible = false;
        }
        if entry.has_folded_after {
            let after = Some(entry.event.seq);
            let before = entries
                .get(idx + 1)
                .map(|next| next.event.seq)
                .or(next_page_boundary_seq);
            let work = reader.work_summary(page.cut.clone(), after, before).await?;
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
        entries.last().map(|entry| entry.event.seq),
        trailing_work,
    ))
}

fn trackable_disconnect(item: &TimelineItem) -> Option<TimelineItem> {
    match item {
        TimelineItem::ConnectionNotice {
            state,
            entity_id: Some(eid),
            incident_resolved: false,
            ..
        } if state == "disconnected" && !eid.is_empty() => Some(item.clone()),
        _ => None,
    }
}

pub(crate) fn resource_read_error(_: impl std::fmt::Display) -> StudioError {
    StudioError::new(
        StudioErrorCode::Internal,
        "Could not read thread resource",
        false,
    )
}

async fn resolve_thread_resource(
    store: &StudioStore,
    sessions: &WeakSessionTable,
    reader: Option<&HistoryReader>,
    thread_id: &str,
    id: &str,
) -> Result<Option<(FileResourceStore, ResourceReference)>> {
    let resources = store.session_resources(thread_id)?;
    let handle = sessions
        .upgrade()
        .and_then(|sessions| sessions.holding(thread_id))
        .and_then(|session| session.observed_thread(thread_id));
    // Read pending effects before history: removing a pending effect implies the writer
    // has committed its ownership facts.
    if let Some(handle) = handle {
        let mut deliveries = handle.snapshot().deliveries.to_vec();
        let effects = handle.effects().await?;
        for effect in &effects {
            deliveries.extend(effect.deliveries.iter().cloned());
        }
        let mut reference = crate::studio::thread_projection::persisted_reference(&deliveries, id)?;
        for repair in effects
            .iter()
            .flat_map(|effect| effect.delivery_repairs.iter())
            .filter(|repair| repair.reference.id() == id)
        {
            if let Some(found) = &reference {
                anyhow::ensure!(
                    found.same_material(&repair.reference),
                    "archived resource facts conflict"
                );
            } else {
                reference = Some(repair.reference.clone());
            }
        }
        if let Some(reference) = reference {
            return Ok(Some((resources, reference)));
        }
    }
    if let Some(reader) = reader {
        if let Some(reference) =
            crate::studio::history_resources::find_retained(reader, &resources, id).await?
        {
            return Ok(Some((resources, reference)));
        }
        if let Some(reference) = reader.timeline_resource(id).await? {
            return Ok(Some((resources, reference)));
        }
    }
    if let Some(reference) = store.attachment_resource(thread_id, id).await? {
        return Ok(Some((resources, reference)));
    }
    Ok(store
        .find_acp_file_display_resource(thread_id, id)
        .await?
        .map(|reference| (resources, reference)))
}
