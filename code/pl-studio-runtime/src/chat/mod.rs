//! Public legacy chat read types; canonical content ownership lives in Session.
mod cursor;
mod detail;
mod item;

pub use cursor::{
    CHAT_CURSOR_VERSION, CHAT_INDEX_VERSION, ChatBudget, ChatCompletionCursor, ChatCursor,
    ChatHistoryItemRequest, ChatHistoryPage, ChatHistoryRequest, ChatItemRequest, ChatPage,
    ChatPageItem, ChatPageRequest, MAX_READ_BYTES, MAX_READ_ITEMS, PayloadData, PayloadMode,
    ReadDemand, select_payload,
};
pub use detail::{
    ContentManifestPage, ContentManifestRequest, ContentReadRequest, ContentRef, ContentWindow,
};
pub use item::{ChatItem, ChatItemHeader, ChatPublicationSeed, ChatQuery};
pub use pl_studio_session::chat::{
    ChatContent, ChatContentKey, ChatContents, ChatDraft, ChatError, ChatKey, ContentBytes,
    ContentData, ContentDescriptor, IndexedText, TimelineEpoch,
};
