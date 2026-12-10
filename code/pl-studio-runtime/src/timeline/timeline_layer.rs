//! Timeline data processing layer: stitches `history.sqlite ∪ Pending` on cold open and paging,
//! buffers live `Work` (`timeline_role = 1`) events, and seals `WorkGroup("work:<first_seq>")`
//! strictly on `Boundary` (`timeline_role = 2`), independently of live status or persistence.

use anyhow::Result;

use crate::history::{
    HistoryCut, HistoryDemand, HistoryEventKind, HistoryEventRecord, HistoryReader,
    HistoryTimelineEntry, HistoryTimelinePage, HistoryTimelineRole, work_projection,
};
use crate::session::WeakSessionTable;
use crate::studio::store::StudioStore;
use crate::{StudioError, StudioErrorCode};
use pl_studio_storage::history::{WorkEndpoint, WorkInterval};
use pl_studio_storage::resource_store::{FileResourceStore, ResourceReference, resource_key};

use super::decoder::{decode_boundary_item, work_group_item_id};
use super::models::{
    ConversationEvent, TimelineItem, TimelinePatch, WorkGroupMemberPage, WorkMemberDetail,
    WorkMemberRef,
};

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
    pending_work: Option<WorkInterval>,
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
            pending_work: None,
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
        Ok(
            work_projection::work_member_page(reader, after_seq, before_seq, cursor, demand(limit))
                .await?,
        )
    }

    pub async fn read_work_member_detail(
        reader: &HistoryReader,
        reference: WorkMemberRef,
        cursor: Option<String>,
    ) -> Result<WorkMemberDetail> {
        Ok(work_projection::work_member_detail(reader, reference, cursor).await?)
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
        recovery_covered: bool,
    ) -> Vec<ConversationEvent> {
        if record.seq <= self.cut_seq {
            return Vec::new();
        }
        self.cut_seq = record.seq;
        let mut out = Vec::new();

        match record.timeline_role {
            HistoryTimelineRole::Work => {
                let end = WorkEndpoint {
                    seq: record.seq,
                    event_time_ms: record.occurred_at.unwrap_or(record.recorded_at),
                };
                self.pending_work
                    .get_or_insert(WorkInterval {
                        first: end,
                        last: end,
                    })
                    .last = end;
            }
            HistoryTimelineRole::Boundary => {
                let mut appended = Vec::new();
                if let Some(group) = self.seal_pending(record.seq) {
                    appended.push(group);
                }
                if recovery_covered {
                    self.last_boundary_seq = Some(record.seq);
                    if !appended.is_empty() {
                        out.push(ConversationEvent::Timeline(TimelinePatch::Append {
                            items: appended,
                        }));
                    }
                    return out;
                }
                let item = boundary_item(record, self.last_boundary_seq);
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
        self.pending_work
            .take()
            .map(|work| work_item(work, self.last_boundary_seq, before_boundary_seq))
    }
}

/// Product presentation only: the original retry row remains a History fact and
/// retains its grouping boundary. Require an earlier, confirmed model reconnect
/// from the same run, turn, attempt and retry; a failure category alone is not proof.
pub(super) async fn covers_model_recovery(
    reader: &HistoryReader,
    record: &HistoryEventRecord,
) -> Result<bool> {
    use crate::history::{EVENT_SCHEMA, decode_event_envelope};

    use any_agent::model::ModelRecoveryPhase;

    if record.timeline_role != HistoryTimelineRole::Boundary
        || record.kind != HistoryEventKind::TextCompleted
        || record.payload_schema != EVENT_SCHEMA
    {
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
    let Some(attempt) =
        crate::studio::thread_projection::order::recovery_attempt_id(entity, notice.retry_count)
    else {
        return Ok(false);
    };
    if record.attempt_id.as_deref().is_some_and(|id| id != attempt) {
        return Ok(false);
    }
    Ok(reader
        .has_model_reconnect(run, turn, attempt, record.seq, notice.retry_count)
        .await?)
}

fn boundary_item(record: &HistoryEventRecord, previous_boundary_seq: Option<u64>) -> TimelineItem {
    let mut item = decode_boundary_item(record);
    if let TimelineItem::ConnectionNotice {
        previous_boundary_seq: previous,
        ..
    } = &mut item
    {
        *previous = previous_boundary_seq;
    }
    item
}

fn work_item(work: WorkInterval, after: Option<u64>, before: u64) -> TimelineItem {
    TimelineItem::WorkGroup {
        id: work_group_item_id(work.first.seq),
        first_seq: work.first.seq,
        last_seq: work.last.seq,
        after_boundary_seq: after,
        before_boundary_seq: Some(before),
        first_event_at_ms: Some(work.first.event_time_ms),
        last_event_at_ms: Some(work.last.event_time_ms),
    }
}

async fn materialize_page_items(
    reader: &HistoryReader,
    page: &HistoryTimelinePage,
    next_page_boundary_seq: Option<u64>,
    is_latest_page: bool,
) -> Result<(Vec<TimelineItem>, Option<u64>, Option<WorkInterval>)> {
    let mut entries: Vec<&HistoryTimelineEntry> = page.entries.iter().collect();
    entries.sort_by_key(|entry| entry.event.seq);

    let mut items = Vec::with_capacity(entries.len() * 2);
    let mut trailing_work = None;
    if page.has_folded_before_oldest && page.next.is_none() {
        let before = entries
            .first()
            .map(|entry| entry.event.seq)
            .or(next_page_boundary_seq);
        let work = reader.work_interval(page.cut.clone(), None, before).await?;
        if before.is_none() && is_latest_page {
            trailing_work = work;
        } else if let (Some(before), Some(work)) = (before, work) {
            items.push(work_item(work, None, before));
        }
    }

    let mut previous_boundary_seq = None;
    for (idx, entry) in entries.iter().enumerate() {
        if !covers_model_recovery(reader, &entry.event).await? {
            items.push(boundary_item(&entry.event, previous_boundary_seq));
        }
        previous_boundary_seq = Some(entry.event.seq);
        if entry.has_folded_after {
            let after = Some(entry.event.seq);
            let before = entries
                .get(idx + 1)
                .map(|next| next.event.seq)
                .or(next_page_boundary_seq);
            let work = reader
                .work_interval(page.cut.clone(), after, before)
                .await?;
            if let Some(before) = before {
                if let Some(work) = work {
                    items.push(work_item(work, after, before));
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
        .acp_file_displays()
        .find_resource(thread_id, id)
        .await?
        .map(|reference| (resources, reference)))
}
