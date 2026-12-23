pub(super) use staging::AttachmentStaging;

mod remote;
pub(super) mod source;
pub(super) mod staging;
#[cfg(test)]
mod tests;
use crate::StudioRuntime;
use crate::studio::records::SessionDirectoryRecord;
use any_agent::context::ResourceReader;
use anyhow::Result;
use pl_studio_storage::resource_store::RESOURCE_ID_PREFIX;

impl StudioRuntime {
    fn attachment_owner(&self, thread_id: &str) -> Result<SessionDirectoryRecord> {
        let (session, member) = self
            .workspaces
            .directory_state
            .directory_facts(thread_id)
            .ok_or_else(|| crate::StudioError::not_found("session"))?;
        self.lifecycle
            .recovery
            .ensure_member_read_access(&member.thread_id, &session.workspace_id)?;
        Ok(session)
    }

    pub async fn list_thread_attachment_records(
        &self,
        thread_id: String,
    ) -> Result<Vec<crate::AttachmentRecord>> {
        self.attachment_owner(&thread_id)?;
        self.store.list_thread_attachments(&thread_id).await
    }

    pub async fn thread_attachment_location(
        &self,
        thread_id: String,
        attachment_id: String,
    ) -> Result<Option<crate::ThreadAttachmentLocation>> {
        // Cold reads must not repopulate the execution directory removed by archive.
        if self.attachment_owner(&thread_id)?.archived {
            return Ok(None);
        }
        self.store
            .thread_attachment_location(&thread_id, &attachment_id)
            .await
    }

    pub async fn read_thread_attachment(
        &self,
        thread_id: String,
        attachment_id: String,
    ) -> Result<Vec<u8>> {
        self.attachment_owner(&thread_id)?;
        if !attachment_id.starts_with(RESOURCE_ID_PREFIX) {
            return self
                .store
                .read_attachment_bytes(&thread_id, &attachment_id)
                .await
                .map(|(bytes, _)| bytes);
        }
        let reader = match self.store.open_committed_history_reader(&thread_id).await {
            Ok(reader) => Some(reader),
            Err(error)
                if error
                    .downcast_ref::<crate::StudioError>()
                    .is_some_and(|error| error.code == crate::StudioErrorCode::NotFound) =>
            {
                None
            }
            Err(error) => return Err(error),
        };
        let result = crate::timeline::resolve_resource(
            &self.store,
            &self.session_commands.domain.table().downgrade(),
            reader.as_ref(),
            &thread_id,
            &attachment_id,
        )
        .await;
        if let Some(reader) = reader {
            reader.close().await;
        }
        let (resources, reference) = result?;
        Ok(resources
            .read(reference, Default::default())
            .await?
            .to_vec())
    }
}
