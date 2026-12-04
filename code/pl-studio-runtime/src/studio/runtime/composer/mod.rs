pub(super) use staging::AttachmentStaging;
pub use staging::ComposerAttachmentUpload;

mod remote;
pub(super) mod source;
pub(super) mod staging;
#[cfg(test)]
mod tests;
use crate::{
    StudioRuntime,
    resource_store::{FileResourceStore, RESOURCE_ID_PREFIX},
};
use any_agent::context::ResourceReader;
use anyhow::Result;

impl StudioRuntime {
    fn attachment_owner(
        &self,
        thread_id: &str,
    ) -> Result<(
        crate::studio::records::SessionDirectoryRecord,
        crate::studio::records::AgentDirectoryRecord,
    )> {
        self.agent_facility
            .product_events
            .directory_facts(thread_id)
            .ok_or_else(|| crate::StudioError::not_found("session").into())
    }

    fn ensure_attachment_owner(&self, thread_id: &str) -> Result<()> {
        self.attachment_owner(thread_id).map(|_| ())
    }

    pub async fn list_thread_attachment_records(
        &self,
        thread_id: String,
    ) -> Result<Vec<crate::AttachmentRecord>> {
        self.ensure_attachment_owner(&thread_id)?;
        self.store.list_thread_attachments(&thread_id).await
    }

    pub async fn thread_attachment_location(
        &self,
        thread_id: String,
        attachment_id: String,
    ) -> Result<Option<crate::ThreadAttachmentLocation>> {
        self.ensure_attachment_owner(&thread_id)?;
        self.store
            .thread_attachment_location(&thread_id, &attachment_id)
            .await
    }

    pub async fn read_thread_attachment(
        &self,
        thread_id: String,
        attachment_id: String,
    ) -> Result<Vec<u8>> {
        let (session, agent) = self.attachment_owner(&thread_id)?;
        if attachment_id.starts_with(RESOURCE_ID_PREFIX) {
            if matches!(agent.backend, crate::AgentBackend::Acp { .. }) {
                let resources = FileResourceStore::new(
                    self.store
                        .session_resources_dir_for(&session.workspace_id, &thread_id)?,
                );
                if let Some(reference) = self
                    .store
                    .find_acp_file_display_resource(&thread_id, &attachment_id)
                    .await?
                {
                    let bytes = resources
                        .read(reference, tokio_util::sync::CancellationToken::new())
                        .await?;
                    return Ok(bytes.to_vec());
                }
                let history = self.store.open_history_reader(&thread_id).await?;
                return crate::studio::history_resources::read(
                    &history,
                    &resources,
                    &attachment_id,
                )
                .await;
            }
            let facts = self.read_thread_state(&thread_id).await?;
            let mut deliveries = facts.deliveries.to_vec();
            // A completed delivery leaves the resident snapshot. Read pending effects first:
            // once the writer releases an effect from this window, its full delivery is already
            // committed in history. The following history read therefore closes that race.
            if let Some(handle) = self
                .session_of(&thread_id)
                .and_then(|session| session.observed_thread(&thread_id))
            {
                for effect in handle.effects().await? {
                    deliveries.extend(effect.deliveries.iter().cloned());
                }
            }
            let resources = FileResourceStore::new(self.store.session_resources_dir(&thread_id)?);
            // Current and the reliable RAM queue provide still-live deliveries. Historical proof
            // is an exact resource-entity query, never a scan over unrelated tool originals.
            if let Some(bytes) = crate::studio::thread_projection::read_persisted_media(
                &resources,
                &deliveries,
                &attachment_id,
            )
            .await?
            {
                return Ok(bytes);
            }
            let history = self.store.open_history_reader(&thread_id).await?;
            return crate::studio::history_resources::read(&history, &resources, &attachment_id)
                .await;
        }
        self.store
            .read_attachment_bytes(&thread_id, &attachment_id)
            .await
            .map(|(bytes, _)| bytes)
    }
}
