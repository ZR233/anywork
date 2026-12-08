//! Boundaries for platform connections and conversation output.
use std::{future::Future, path::PathBuf};

pub trait ReplyStream {
    fn update_preview(&mut self, text: &str) -> impl Future<Output = Result<()>> + Send;
    fn reset_preview(&mut self) -> impl Future<Output = Result<()>> + Send;
    fn finish(&mut self, text: &str) -> impl Future<Output = Result<()>> + Send;
    fn fail(&mut self) -> impl Future<Output = Result<()>> + Send;
}

use anyhow::Result;
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;

use super::types::{InboundAttachment, InboundDecision};
use crate::channel_output::ChannelOutputBinding;
use pl_studio_protocol::BotConnectionState;

pub trait InboundHost: Send + Sync + 'static {
    fn is_current(&self) -> bool;
    fn admit(
        &self,
        connector: &str,
        decision: InboundDecision,
    ) -> impl Future<Output = bool> + Send;
}

/// The manager owns and joins this task. An adapter only serves the connection
/// until it is cancelled or its ingress generation has been replaced.
pub trait PlatformConnector: Send + Sync + 'static {
    fn run_connection(
        self,
        host: impl InboundHost,
        state: watch::Sender<BotConnectionState>,
        cancel: CancellationToken,
    ) -> impl Future<Output = ()> + Send;
}

/// Store connection facts even when no observer is attached.
pub fn publish_connection_state(
    published: &watch::Sender<BotConnectionState>,
    next: BotConnectionState,
) {
    published.send_if_modified(|current| {
        if *current == next {
            return false;
        }
        *current = next;
        true
    });
}

pub trait PlatformConversation: Send + Sync {
    type Reply: ReplyStream + Send;

    fn instructions(&self) -> &'static str;

    fn begin_reply(&self) -> impl Future<Output = Result<Self::Reply>> + Send;

    fn download_attachments(
        &self,
        session: &str,
        message: &str,
        attachments: &[InboundAttachment],
        cancel: &CancellationToken,
    ) -> impl Future<Output = Result<Vec<PathBuf>>> + Send;

    fn file_output(&self) -> ChannelOutputBinding;

    fn send_text(&self, operation: String, text: &str) -> impl Future<Output = Result<()>> + Send;
}
