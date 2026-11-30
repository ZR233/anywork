//! Per-conversation services used by the shared native turn runner.
use std::{future::Future, path::PathBuf};

use anyhow::Result;
use tokio_util::sync::CancellationToken;

use super::{session::reply::ReplyStream, types::InboundAttachment};
use crate::channel_output::ChannelOutputBinding;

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
