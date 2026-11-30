//! CardKit streaming response. Each request owns its own sequence and operation identity.
use anyhow::{Context, Result};
use uuid::Uuid;

use super::protocol::{
    cardkit::{CardSettings, FeishuCardKit, validate_card},
    http::FeishuHttp,
    im::FeishuIm,
};
use crate::connectors::session::reply::ReplyStream;

pub(crate) struct FeishuReplyStream {
    token: String,
    chat: String,
    cardkit: FeishuCardKit,
    im: FeishuIm,
    card: Option<String>,
    sequence: i32,
    shown: String,
    card_sent: bool,
}

impl FeishuReplyStream {
    pub(crate) fn new(http: FeishuHttp, token: String, chat: String) -> Self {
        Self {
            token,
            chat,
            cardkit: FeishuCardKit::new(http.clone()),
            im: FeishuIm::new(http),
            card: None,
            sequence: 0,
            shown: String::new(),
            card_sent: false,
        }
    }

    fn next(&mut self) -> Result<i32> {
        self.sequence = self
            .sequence
            .checked_add(1)
            .context("card sequence exhausted")?;
        Ok(self.sequence)
    }

    async fn content(&mut self, text: &str) -> Result<()> {
        if self.shown == text && self.card.is_some() {
            return Ok(());
        }
        if let Some(card) = self.card.clone() {
            anyhow::ensure!(self.card_sent, "card delivery was not confirmed");
            let sequence = self.next()?;
            self.cardkit
                .content(
                    &self.token,
                    &card,
                    text,
                    sequence,
                    &Uuid::new_v4().to_string(),
                )
                .await?;
        } else {
            let card = self.cardkit.create(&self.token, text).await?;
            // An uncertain IM send must not create a replacement card.
            self.card = Some(card.clone());
            self.im
                .send_card(&self.token, &self.chat, &card, &Uuid::new_v4().to_string())
                .await?;
            self.card_sent = true;
        }
        self.shown = text.to_owned();
        Ok(())
    }

    async fn stop(&mut self, summary: &str) -> Result<()> {
        let Some(card) = self.card.clone() else {
            return Ok(());
        };
        let sequence = self.next()?;
        self.cardkit
            .settings(
                &self.token,
                &card,
                CardSettings {
                    streaming: false,
                    summary,
                    sequence,
                    uuid: &Uuid::new_v4().to_string(),
                },
            )
            .await?;
        Ok(())
    }
}

impl ReplyStream for FeishuReplyStream {
    async fn update_preview(&mut self, text: &str) -> Result<()> {
        if text.trim().is_empty() || validate_card(text, true, "正在回复").is_err() {
            return Ok(());
        }
        validate_card(text, false, "回复中断")?;
        self.content(text).await
    }

    async fn reset_preview(&mut self) -> Result<()> {
        if self.card.is_some() {
            self.content("正在处理工具结果…").await?;
        }
        Ok(())
    }

    async fn finish(&mut self, text: &str) -> Result<()> {
        validate_card(text, true, "正在回复")?;
        validate_card(text, false, "已完成")?;
        self.content(text).await?;
        self.stop("已完成").await
    }

    async fn fail(&mut self) -> Result<()> {
        self.stop("回复中断").await
    }
}
