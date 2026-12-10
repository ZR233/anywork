//! Freeze the Feishu destination for one turn.
use anyhow::{Result, ensure};
use tokio_util::sync::CancellationToken;

use super::{ConnectorManager, SendAuthority, files::feishu_reply_binding};
use crate::channel_output::ChannelOutputBinding;
use crate::{
    platforms::feishu::reply_stream::FeishuReplyStream, port::PlatformConversation,
    types::InboundAttachment,
};

pub struct FeishuConversation<'a> {
    pub manager: &'a ConnectorManager,
    pub bot: &'a str,
    pub chat: &'a str,
}

impl PlatformConversation for FeishuConversation<'_> {
    type Reply = FeishuReplyStream;

    fn instructions(&self) -> &'static str {
        "Replies go directly to Feishu. Use Markdown for text and show_files for attachments. If user input is needed, ask in the final reply and continue when the next message arrives."
    }

    async fn begin_reply(&self) -> Result<Self::Reply> {
        let bot = self.manager.managed(self.bot).await?;
        let token = self
            .manager
            .prepare_auto_reply_token(&bot, self.chat)
            .await?;
        Ok(FeishuReplyStream::new(
            self.manager.inner.http.clone(),
            token,
            self.chat.into(),
            bot.send_rate.clone(),
        ))
    }

    async fn download_attachments(
        &self,
        session: &str,
        message: &str,
        attachments: &[InboundAttachment],
        cancel: &CancellationToken,
    ) -> Result<Vec<std::path::PathBuf>> {
        Ok(self
            .manager
            .download_inbound_files(self.bot, session, message, attachments, cancel)
            .await?)
    }

    fn file_output(&self) -> ChannelOutputBinding {
        feishu_reply_binding(self.manager.clone(), self.bot, self.chat)
    }

    async fn send_text(&self, operation: String, text: &str) -> Result<()> {
        let result = self
            .manager
            .send_message_as(
                operation,
                self.bot.into(),
                self.chat.into(),
                text.into(),
                "connector",
                SendAuthority::AutoReply,
            )
            .await?;
        ensure!(
            result.status == pl_studio_protocol::BotSendStatus::Succeeded,
            "Feishu text delivery was not confirmed"
        );
        Ok(())
    }
}
