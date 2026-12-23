use pl_studio_protocol::{AttachmentPresentationStorage, ThreadAttachment};
use pl_studio_storage::records::{AttachmentRecord, AttachmentStorage};

pub fn attachment_content_ref(
    record: &AttachmentRecord,
) -> Option<pl_studio_storage::resource_store::ResourceReference> {
    let (id, bytes, media_type) = match &record.storage {
        AttachmentStorage::Snapshot {
            resource_id,
            byte_size,
        } => (resource_id, *byte_size, &record.media_type),
        AttachmentStorage::Retained {
            preview: Some(preview),
            ..
        }
        | AttachmentStorage::Location {
            preview: Some(preview),
            ..
        } => (&preview.resource_id, preview.byte_size, &preview.media_type),
        AttachmentStorage::Retained { preview: None, .. }
        | AttachmentStorage::Location { preview: None, .. } => return None,
    };
    pl_studio_storage::resource_store::ResourceReference::new(id.clone(), bytes, media_type.clone())
        .ok()
}

pub(super) fn thread_attachment(record: &AttachmentRecord) -> ThreadAttachment {
    ThreadAttachment {
        id: record.id.clone(),
        resource_ref: attachment_content_ref(record),
        modality: record.modality.into(),
        media_type: record.media_type.clone(),
        filename: record.filename.clone(),
        width: record.width,
        height: record.height,
        byte_size: record.storage.byte_size(),
        storage: match &record.storage {
            AttachmentStorage::Snapshot { .. } => AttachmentPresentationStorage::Snapshot,
            AttachmentStorage::Retained {
                domain, preview, ..
            }
            | AttachmentStorage::Location {
                domain, preview, ..
            } => AttachmentPresentationStorage::Location {
                domain: *domain,
                has_preview: preview.is_some(),
            },
        },
    }
}
