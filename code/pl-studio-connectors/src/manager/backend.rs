//! Host lane-state boundary for one connector lane.
//!
//! The connector owner keeps admission, lanes, platform delivery, persistence and the
//! inbound failure reply; the host supplies the resident session, tools and resources
//! that one lane's turns run on.
use super::feishu_turn::FeishuConversation;
use super::owner::{ConnectorManager, ManagedBot};
use crate::types::{ChatKind, InboundAttachment};
use anyhow::Result;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::AtomicU64;
use tokio_util::sync::CancellationToken;

/// One admitted turn on a connector lane, with everything the host needs from the owner.
pub struct ConnectorLaneTurn<'a> {
    pub manager: &'a ConnectorManager,
    pub bot: &'a Arc<ManagedBot>,
    pub bot_id: &'a str,
    pub chat_id: &'a str,
    pub message_id: &'a str,
    pub open_id: &'a str,
    pub text: &'a str,
    pub attachments: &'a [InboundAttachment],
    pub chat_kind: ChatKind,
    pub platform: &'a FeishuConversation<'a>,
    pub cancel: &'a CancellationToken,
    /// The lane owner's single History budget shared by every resident writer.
    pub history_budget: Arc<AtomicU64>,
}

/// The host's resident state for one lane: its session, tools and resources.
pub trait ConnectorLaneHost: Send + 'static {
    /// Run one admitted turn on this lane's resident state.
    fn run<'a>(
        &'a mut self,
        turn: ConnectorLaneTurn<'a>,
    ) -> Pin<Box<dyn Future<Output = Result<()>> + Send + 'a>>;

    /// Retire the resident session and release its resources. A failed retirement keeps
    /// the state so an explicit close or admission can retry it.
    fn retire(&mut self) -> Pin<Box<dyn Future<Output = Result<()>> + Send + '_>>;
}

/// Creates the host's resident state for one connector lane.
pub trait ConnectorTurnBackend: Send + Sync + 'static {
    fn open_lane(&self) -> Box<dyn ConnectorLaneHost>;
}
