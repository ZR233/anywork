//! CardKit streaming response. Each request owns its own sequence and operation identity.
use anyhow::{Context, Result};
use std::{sync::Arc, time::Duration};
use tokio::time::Instant;
use uuid::Uuid;

use super::protocol::{
    cardkit::{CardSettings, FeishuCardKit, validate_card},
    http::FeishuHttp,
    im::FeishuIm,
};
use crate::connectors::{manager::SendRate, session::reply::ReplyStream};

pub(crate) struct FeishuReplyStream {
    token: String,
    chat: String,
    cardkit: FeishuCardKit,
    im: FeishuIm,
    send_rate: Arc<SendRate>,
    card: Option<String>,
    sequence: i32,
    shown: String,
    card_sent: bool,
    update_after: Instant,
}

impl FeishuReplyStream {
    pub(crate) fn new(
        http: FeishuHttp,
        token: String,
        chat: String,
        send_rate: Arc<SendRate>,
    ) -> Self {
        Self {
            token,
            chat,
            cardkit: FeishuCardKit::new(http.clone()),
            im: FeishuIm::new(http),
            send_rate,
            card: None,
            sequence: 0,
            shown: String::new(),
            card_sent: false,
            update_after: Instant::now(),
        }
    }

    async fn next_update(&mut self) -> Result<i32> {
        tokio::time::sleep_until(self.update_after).await;
        self.update_after = Instant::now() + Duration::from_millis(200);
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
            let sequence = self.next_update().await?;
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
            self.update_after = Instant::now() + Duration::from_millis(200);
            let card = self.cardkit.create(&self.token, text).await?;
            // An uncertain IM send must not create a replacement card.
            self.card = Some(card.clone());
            self.send_rate.acquire().await.start();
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
        let sequence = self.next_update().await?;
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
        if text.trim().is_empty() {
            if self.card.is_some() {
                self.content("本轮未生成最终答复。").await?;
                self.stop("回复中断").await?;
            }
            return Ok(());
        }
        validate_card(text, true, "正在回复")?;
        validate_card(text, false, "已完成")?;
        self.content(text).await?;
        self.stop("已完成").await
    }

    async fn fail(&mut self) -> Result<()> {
        self.stop("回复中断").await
    }
}
