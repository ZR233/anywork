//! Runtime assembly of the Native feed and its resource authorization.
use crate::{
    StudioError, StudioErrorCode, history::HistoryReader, session::WeakSessionTable,
    studio::store::StudioStore,
};
use anyhow::Result;
pub use pl_studio_session::timeline::models::*;
pub(crate) use pl_studio_session::timeline::resource_read_error;
pub use pl_studio_session::timeline::{
    ConversationFeed, FeedCloseHandle, LiveStatusDataLayer, STREAMING_TEXT_COALESCE_INTERVAL,
    SessionDetailKind, SessionDetailWindow, SessionMetaLayer, ThreadPresentationSource,
    TimelineDataLayer, boundary_item_id, conversation_feed, decode_boundary_item,
    decode_work_group_member, decoder, latest_reasoning_summary_preview, live_status_layer,
    member_decoder, merge_work_group_member, models, presentation_source, timeline_layer,
    work_group_item_id,
};
use pl_studio_storage::resource_store::{FileResourceStore, ResourceReference, resource_key};
use tokio::sync::watch;

#[cfg(test)]
#[path = "timeline_integration_tests.rs"]
pub(crate) mod tests;

pub(crate) async fn open_conversation_feed(
    store: StudioStore,
    thread_id: impl Into<String>,
    reader: HistoryReader,
    source_rx: watch::Receiver<Option<ThreadPresentationSource>>,
    meta: SessionMetaSnapshot,
    limit: u32,
    sessions: WeakSessionTable,
) -> Result<ConversationFeed> {
    ConversationFeed::open(
        thread_id,
        reader,
        source_rx,
        meta,
        limit,
        std::sync::Arc::new(move |reader, thread_id, resource_id| {
            let store = store.clone();
            let sessions = sessions.clone();
            Box::pin(async move {
                resolve_resource(&store, &sessions, Some(reader), thread_id, resource_id).await
            })
        }),
    )
    .await
}

/// Resolves a thread's resource grant before opening its session-scoped file.
pub(crate) async fn resolve_resource(
    store: &StudioStore,
    sessions: &WeakSessionTable,
    reader: Option<&HistoryReader>,
    thread_id: &str,
    resource_id: &str,
) -> Result<(FileResourceStore, ResourceReference), StudioError> {
    resource_key(resource_id).map_err(|_| StudioError::invalid_argument("Invalid resource ID"))?;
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

async fn resolve_thread_resource(
    store: &StudioStore,
    sessions: &WeakSessionTable,
    reader: Option<&HistoryReader>,
    thread_id: &str,
    id: &str,
) -> Result<Option<(FileResourceStore, ResourceReference)>> {
    let resources = store.product().session_resources(thread_id)?;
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
        let mut reference =
            pl_studio_session::thread_projection::persisted_reference(&deliveries, id)?;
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
            pl_studio_storage::thread_writer::resources::find_retained(reader, &resources, id)
                .await?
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
