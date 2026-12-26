/// Explicit source identity and presentation only; history cuts remain host-private.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BridgeSessionReference {
    pub thread_id: String,
    pub title: String,
    pub workspace_id: String,
}

impl From<BridgeSessionReference> for pl_studio_runtime::SessionReference {
    fn from(value: BridgeSessionReference) -> Self {
        Self {
            thread_id: value.thread_id,
            title: value.title,
            workspace_id: value.workspace_id,
        }
    }
}

impl From<pl_studio_runtime::SessionReference> for BridgeSessionReference {
    fn from(value: pl_studio_runtime::SessionReference) -> Self {
        Self {
            thread_id: value.thread_id,
            title: value.title,
            workspace_id: value.workspace_id,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BridgeStudioPromptInput {
    /// Also used as the operation identity for the ordered attachment sources.
    pub input_id: String,
    pub text: String,
    pub attachments: Vec<BridgeComposerAttachmentSource>,
    pub session_references: Vec<BridgeSessionReference>,
}

impl From<BridgeStudioPromptInput> for pl_studio_runtime::StudioPromptInput {
    fn from(value: BridgeStudioPromptInput) -> Self {
        Self {
            input_id: value.input_id,
            text: value.text,
            session_references: value
                .session_references
                .into_iter()
                .map(Into::into)
                .collect(),
            attachments: value.attachments.into_iter().map(Into::into).collect(),
        }
    }
}

/// Sources frozen by a single Composer operation. A local caller keeps any
/// security-scoped file access active until the submit future completes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BridgeComposerAttachmentSource {
    LocalFile {
        path: String,
        security_bookmark: Option<Vec<u8>>,
    },
    Bytes {
        filename: String,
        bytes: Vec<u8>,
    },
    RemoteUrl {
        url: String,
        filename: Option<String>,
    },
}

impl From<BridgeComposerAttachmentSource> for pl_studio_runtime::ComposerAttachmentSource {
    fn from(value: BridgeComposerAttachmentSource) -> Self {
        match value {
            BridgeComposerAttachmentSource::LocalFile {
                path,
                security_bookmark,
            } => Self::LocalFile {
                path: path.into(),
                security_bookmark,
            },
            BridgeComposerAttachmentSource::Bytes { filename, bytes } => Self::Bytes {
                filename,
                bytes: bytes.into(),
            },
            BridgeComposerAttachmentSource::RemoteUrl { url, filename } => {
                Self::RemoteUrl { url, filename }
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BridgeAttachmentModality {
    Image,
    Video,
    File,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BridgeAttachmentDomain {
    Host,
    Workspace,
}

impl From<pl_studio_runtime::AttachmentDomain> for BridgeAttachmentDomain {
    fn from(value: pl_studio_runtime::AttachmentDomain) -> Self {
        match value {
            pl_studio_runtime::AttachmentDomain::Host => Self::Host,
            pl_studio_runtime::AttachmentDomain::Workspace => Self::Workspace,
        }
    }
}

/// Read-only projection for a precise historical attachment identity.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BridgeThreadAttachmentLocation {
    pub domain: BridgeAttachmentDomain,
    pub display_path: String,
    pub local_path: Option<String>,
}

impl From<pl_studio_runtime::ThreadAttachmentLocation> for BridgeThreadAttachmentLocation {
    fn from(value: pl_studio_runtime::ThreadAttachmentLocation) -> Self {
        Self {
            domain: value.domain.into(),
            display_path: value.display_path,
            local_path: value.local_path,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BridgeAttachmentStorage {
    Snapshot,
    Location {
        domain: BridgeAttachmentDomain,
        has_preview: bool,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BridgeAttachmentRecord {
    pub id: String,
    pub modality: BridgeAttachmentModality,
    pub media_type: String,
    pub filename: Option<String>,
    pub byte_size: Option<u64>,
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub storage: BridgeAttachmentStorage,
}

impl From<pl_studio_runtime::AttachmentRecord> for BridgeAttachmentRecord {
    fn from(value: pl_studio_runtime::AttachmentRecord) -> Self {
        use pl_studio_runtime::{AttachmentDomain, AttachmentStorage, StudioAttachmentModality};
        Self {
            id: value.id,
            modality: match value.modality {
                StudioAttachmentModality::Image => BridgeAttachmentModality::Image,
                StudioAttachmentModality::Video => BridgeAttachmentModality::Video,
                StudioAttachmentModality::File => BridgeAttachmentModality::File,
            },
            media_type: value.media_type,
            filename: value.filename,
            byte_size: value.storage.byte_size(),
            width: value.width,
            height: value.height,
            storage: match value.storage {
                AttachmentStorage::Snapshot { .. } => BridgeAttachmentStorage::Snapshot,
                AttachmentStorage::Retained {
                    domain, preview, ..
                }
                | AttachmentStorage::Location {
                    domain, preview, ..
                } => BridgeAttachmentStorage::Location {
                    domain: match domain {
                        AttachmentDomain::Host => BridgeAttachmentDomain::Host,
                        AttachmentDomain::Workspace => BridgeAttachmentDomain::Workspace,
                    },
                    has_preview: preview.is_some(),
                },
            },
        }
    }
}
