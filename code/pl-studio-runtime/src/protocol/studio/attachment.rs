use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord, ToSchema)]
#[serde(rename_all = "camelCase")]
pub enum StudioAttachmentModality {
    Image,
    Video,
    File,
}

impl From<StudioAttachmentModality> for pl_model::completion::AttachmentModality {
    fn from(value: StudioAttachmentModality) -> Self {
        match value {
            StudioAttachmentModality::Image => Self::Image,
            StudioAttachmentModality::Video => Self::Video,
            StudioAttachmentModality::File => Self::File,
        }
    }
}

/// One ordered source in a Composer operation. Transport JSON can only deserialize
/// an opaque, operation-bound `SourceRef` issued by the upload endpoint.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, ToSchema)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum ComposerAttachmentSource {
    SourceRef {
        source_ref: String,
    },
    #[serde(skip)]
    LocalFile {
        path: std::path::PathBuf,
        security_bookmark: Option<Vec<u8>>,
    },
    #[serde(skip)]
    Bytes {
        filename: String,
        bytes: std::sync::Arc<[u8]>,
    },
    #[serde(skip)]
    RemoteUrl {
        url: String,
        filename: Option<String>,
    },
    #[serde(skip)]
    Retained {
        store: crate::resource_store::FileResourceStore,
        reference: any_agent::context::ResourceReference,
        filename: String,
    },
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, ToSchema)]
#[serde(rename_all = "camelCase")]
pub enum AttachmentDomain {
    Host,
    Workspace,
}

/// A Thread-owned Location projected by the attachment store.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ThreadAttachmentLocation {
    pub domain: AttachmentDomain,
    pub display_path: String,
    /// Present only when the authorized file is still reachable on this host.
    pub local_path: Option<String>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum AttachmentOriginKind {
    HostFile,
    Memory,
    HttpUpload,
    RemoteUrl,
    Retained,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum AttachmentLocationLifetime {
    External,
    SessionTemporary,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct StagedAttachmentRef {
    pub source_ref: String,
}

/// Attachment presentation shared by live and historical Studio messages.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ThreadAttachment {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resource_ref: Option<crate::resource_store::ResourceContentRef>,
    pub modality: pl_model::completion::AttachmentModality,
    pub media_type: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub filename: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub width: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub height: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub byte_size: Option<u64>,
    #[serde(default)]
    pub storage: AttachmentPresentationStorage,
}

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum AttachmentPresentationStorage {
    #[default]
    Snapshot,
    Location {
        domain: AttachmentDomain,
        #[serde(default)]
        has_preview: bool,
    },
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn location_presentation_defaults_to_no_preview_and_writes_camel_case() -> anyhow::Result<()> {
        let old = serde_json::json!({"kind": "location", "domain": "host"});
        assert_eq!(
            serde_json::from_value::<AttachmentPresentationStorage>(old)?,
            AttachmentPresentationStorage::Location {
                domain: AttachmentDomain::Host,
                has_preview: false,
            }
        );
        let current = AttachmentPresentationStorage::Location {
            domain: AttachmentDomain::Workspace,
            has_preview: true,
        };
        assert_eq!(
            serde_json::to_value(current)?,
            serde_json::json!({"kind": "location", "domain": "workspace", "hasPreview": true})
        );
        Ok(())
    }
}
