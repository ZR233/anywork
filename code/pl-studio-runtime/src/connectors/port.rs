//! Boundaries for platform connections and conversation output.
use std::{future::Future, path::PathBuf};

use anyhow::Result;
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;

use super::{
    session::reply::ReplyStream,
    types::{InboundAttachment, InboundDecision},
};
use crate::{BotConnectionState, channel_output::ChannelOutputBinding};

pub(crate) trait InboundHost: Send + Sync + 'static {
    fn is_current(&self) -> bool;
    fn admit(
        &self,
        connector: &str,
        decision: InboundDecision,
    ) -> impl Future<Output = bool> + Send;
}

/// The manager owns and joins this task. An adapter only serves the connection
/// until it is cancelled or its ingress generation has been replaced.
pub(crate) trait PlatformConnector: Send + Sync + 'static {
    fn run_connection(
        self,
        host: impl InboundHost,
        state: watch::Sender<BotConnectionState>,
        cancel: CancellationToken,
    ) -> impl Future<Output = ()> + Send;
}

/// Store connection facts even when no observer is attached.
pub(crate) fn publish_connection_state(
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

pub(crate) trait PlatformConversation: Send + Sync {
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
