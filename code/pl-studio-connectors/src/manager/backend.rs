//! Host turn backend boundary for one admitted inbound Bot message.
//!
//! The connector owner keeps admission, lanes, platform delivery and persistence; the
//! host supplies the session, skill, tool and MCP assembly for one Bot turn.
use super::owner::{ConnectorManager, ManagedBot};
use crate::platforms::feishu::protocol::error::FeishuError;
use crate::types::{ChatKind, InboundAttachment};
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

/// One admitted inbound message with everything its turn needs from the connector owner.
pub struct ConnectorTurn {
    pub manager: ConnectorManager,
    pub bot: Arc<ManagedBot>,
    pub bot_id: String,
    pub chat_id: String,
    pub message_id: String,
    pub content_hash: String,
    pub open_id: String,
    pub text: String,
    pub attachments: Vec<InboundAttachment>,
    pub chat_kind: ChatKind,
}

/// The host's Bot turn assembly. One live backend serves every lane of one manager.
pub trait ConnectorTurnBackend: Send + Sync + 'static {
    /// Admit the turn on its serialized lane and return once the lane accepted it.
    fn admit(
        &self,
        turn: ConnectorTurn,
    ) -> Pin<Box<dyn Future<Output = Result<(), FeishuError>> + Send>>;

    /// Retire every lane of one connector and join their tasks.
    fn close_connector(
        &self,
        bot_id: String,
    ) -> Pin<Box<dyn Future<Output = Result<(), FeishuError>> + Send>>;

    /// Retire every resident lane and join their tasks.
    fn close(&self) -> Pin<Box<dyn Future<Output = Result<(), FeishuError>> + Send>>;
}
