//! Timeline data processing layer: stitches `history.sqlite ∪ Pending` on cold open and paging,
//! buffers live `Work` (`timeline_role = 1`) events, and seals `WorkGroup("work:<first_seq>")`
//! strictly on `Boundary` (`timeline_role = 2`), independently of live status or persistence.

use anyhow::Result;

use crate::history::{
    HistoryCut, HistoryDemand, HistoryEventKind, HistoryEventRecord, HistoryReader,
    HistoryTimelineEntry, HistoryTimelinePage, HistoryTimelineRole,
};
use crate::resource_store::{RESOURCE_ID_PREFIX, ResourceContentRef, ResourceWindow};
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

    /// Reads a window only after resolving a committed visible event or an owned attachment.
    pub(crate) async fn read_resource_window(
        store: &StudioStore,
        reader: Option<&HistoryReader>,
        thread_id: &str,
        resource_id: &str,
        offset: u64,
        max_bytes: u32,
    ) -> std::result::Result<ResourceWindow, StudioError> {
        let valid = resource_id
            .strip_prefix(RESOURCE_ID_PREFIX)
            .is_some_and(|digest| {
                digest.len() == 64
                    && digest
                        .bytes()
                        .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
            });
        if !valid {
            return Err(StudioError::invalid_argument("Invalid resource ID"));
        }

        let unavailable = || {
            StudioError::new(
                StudioErrorCode::NotFound,
                "Resource is not visible to this thread",
                false,
            )
        };
        let storage = || {
            StudioError::new(
                StudioErrorCode::Internal,
                "Could not read thread resource",
                false,
            )
        };
        let mut reference = match reader {
            Some(reader) => reader
                .timeline_resource(resource_id)
                .await
                .map_err(|_| storage())?,
            None => None,
        };
        if reference.is_none() {
            reference = store
                .attachment_resource(thread_id, resource_id)
                .await
                .map_err(|_| storage())?;
        }
        if reference.is_none() {
            reference = store
                .find_acp_file_display_resource(thread_id, resource_id)
                .await
                .map_err(|_| storage())?
                .as_ref()
                .map(ResourceContentRef::from);
        }
        let reference = reference.ok_or_else(unavailable)?;
        let resources = store.session_resources(thread_id).map_err(|_| storage())?;
        let window = resources
            .read_range(
                resource_id,
                Some(&reference.media_type),
                offset,
                max_bytes as usize,
            )
            .await
            .map_err(|_| storage())?;
        if window.total_bytes != reference.bytes {
            return Err(storage());
        }
        Ok(window)
    }

    /// Applies the next committed history record.
    /// Buffers `Work` (`1`) in `pending_work` and seals `WorkGroup` only on a grouping separator.
    pub fn on_history_record(
        &mut self,
        record: &HistoryEventRecord,
        input_id: Option<&str>,
        member_id: Option<String>,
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

    for (idx, entry) in entries.iter().enumerate() {
        items.push(decode_boundary_item(&entry.event));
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
