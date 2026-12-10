//! Runtime query DTOs for the public legacy chat read surface.
use crate::chat::{ChatContentKey, ContentBytes, ContentDescriptor, ReadDemand, TimelineEpoch};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ContentRef {
    ItemPayload(String),
    Body(ChatContentKey),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContentReadRequest {
    pub epoch: TimelineEpoch,
    pub reference: ContentRef,
    pub offset: u64,
    pub max_bytes: usize,
    pub generation: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContentWindow {
    pub offset: u64,
    pub bytes: ContentBytes,
    pub generation: u64,
    pub available_through: u64,
    pub sealed: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContentManifestRequest {
    pub epoch: TimelineEpoch,
    pub item_id: String,
    pub after: Option<ChatContentKey>,
    pub demand: ReadDemand,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContentManifestPage {
    pub entries: Vec<ContentDescriptor>,
    pub next: Option<ChatContentKey>,
}
