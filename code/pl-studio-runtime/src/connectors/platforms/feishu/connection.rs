use crate::connectors::port::publish_connection_state;
use std::{sync::Arc, time::Duration};

use tokio::sync::watch;
use tokio_util::sync::CancellationToken;

use super::{
    inbound::{InboundPolicy, classify_event},
    protocol::{
        error::FeishuError,
        http::FeishuHttp,
        im::FeishuIm,
        token::TokenLease,
        ws::{ConnectConfig, FeishuWsSession, WsEndpointDiscovery},
    },
};
use crate::{
    BotConnectionState,
    connectors::{
        port::{InboundHost, PlatformConnector},
        types::InboundDecision,
    },
    studio::unix_seconds,
};

pub(crate) struct FeishuConnector {
    pub(crate) bot_id: String,
    pub(crate) http: FeishuHttp,
    pub(crate) config: super::FeishuBotConfig,
    pub(crate) secret: String,
    pub(crate) token: Arc<TokenLease>,
}

impl PlatformConnector for FeishuConnector {
    async fn run_connection(
        self,
        host: impl InboundHost,
        published: watch::Sender<BotConnectionState>,
        cancel: CancellationToken,
    ) {
        let Self {
            bot_id,
            http,
            config,
            secret,
            token,
        } = self;
        let mut bot_open_id = None;
        let discovery = WsEndpointDiscovery::new(http.clone());
        let mut attempt = 0u32;
        loop {
            if cancel.is_cancelled() || !host.is_current() {
                return;
            }
            publish_connection_state(
                &published,
                if attempt == 0 {
                    BotConnectionState::Connecting
                } else {
                    BotConnectionState::Reconnecting {
                        next_attempt_at: Some(unix_seconds()),
                        attempt,
                    }
                },
            );
            match connect_once(
                &ConnectionOnce {
                    bot_id: &bot_id,
                    discovery: &discovery,
                    config: &config,
                    secret: &secret,
                    host: &host,
                    token: &token,
                    http: &http,
                    cancel: &cancel,
                    published: &published,
                },
                &mut bot_open_id,
            )
            .await
            {
                Ok(None) => {
                    if cancel.is_cancelled() || !host.is_current() {
                        return;
                    }
                    attempt = attempt.saturating_add(1);
                    let wait = reconnect_wait(attempt, None);
                    publish_connection_state(
                        &published,
                        BotConnectionState::Reconnecting {
                            next_attempt_at: Some(
                                unix_seconds().saturating_add(wait.as_secs() as i64),
                            ),
                            attempt,
                        },
                    );
                    tokio::select! {
                        _ = cancel.cancelled() => return,
                        _ = tokio::time::sleep(wait) => {}
                    }
                }
                Ok(Some(config)) => {
                    if cancel.is_cancelled() || !host.is_current() {
                        return;
                    }
                    attempt = attempt.saturating_add(1);
                    if config.reconnect_count >= 0 && attempt as i32 > config.reconnect_count {
                        publish_connection_state(
                            &published,
                            BotConnectionState::Failed {
                                code: "reconnectLimit".to_string(),
                                message: "bot reconnect limit reached".to_string(),
                                retryable: true,
                                platform_code: None,
                            },
                        );
                        return;
                    }
                    let wait = reconnect_wait(attempt, Some(&config));
                    publish_connection_state(
                        &published,
                        BotConnectionState::Reconnecting {
                            next_attempt_at: Some(
                                unix_seconds().saturating_add(wait.as_secs() as i64),
                            ),
                            attempt,
                        },
                    );
                    tokio::select! {
                        _ = cancel.cancelled() => return,
                        _ = tokio::time::sleep(wait) => {}
                    }
                }
                Err(error) if error.retryable() && !cancel.is_cancelled() => {
                    if !host.is_current() {
                        return;
                    }
                    tracing::warn!(bot_id = %bot_id, "bot connection retrying");
                    attempt = attempt.saturating_add(1);
                    let wait = Duration::from_secs(u64::from(attempt.min(30)));
                    publish_connection_state(
                        &published,
                        BotConnectionState::Reconnecting {
                            next_attempt_at: Some(
                                unix_seconds().saturating_add(wait.as_secs() as i64),
                            ),
                            attempt,
                        },
                    );
                    tokio::select! {
                        _ = cancel.cancelled() => return,
                        _ = tokio::time::sleep(wait) => {}
                    }
                }
                Err(error) => {
                    if !host.is_current() {
                        return;
                    }
                    let diagnostic = error.diagnostic();
                    publish_connection_state(
                        &published,
                        BotConnectionState::Failed {
                            code: diagnostic.code,
                            message: diagnostic.message,
                            retryable: diagnostic.retryable,
                            platform_code: diagnostic.platform_code,
                        },
                    );
                    return;
                }
            }
        }
    }
}

struct ConnectionOnce<'a, H> {
    bot_id: &'a str,
    discovery: &'a WsEndpointDiscovery,
    config: &'a super::FeishuBotConfig,
    secret: &'a str,
    host: &'a H,
    token: &'a TokenLease,
    http: &'a FeishuHttp,
    cancel: &'a CancellationToken,
    published: &'a watch::Sender<BotConnectionState>,
}

async fn connect_once(
    args: &ConnectionOnce<'_, impl InboundHost>,
    bot_open_id: &mut Option<String>,
) -> Result<Option<ConnectConfig>, FeishuError> {
    let ConnectionOnce {
        bot_id,
        discovery,
        config,
        secret,
        token,
        host,
        http,
        cancel,
        published,
    } = args;
    if bot_open_id.is_none() {
        let token = token.access_token().await?;
        *bot_open_id = Some(FeishuIm::new((*http).clone()).bot_open_id(&token).await?);
    }
    if cancel.is_cancelled() || !host.is_current() {
        return Ok(None);
    }
    let discovered = discovery.discover(&config.app_id, secret).await?;
    if cancel.is_cancelled() || !host.is_current() {
        return Ok(None);
    }
    let mut session = FeishuWsSession::connect(discovered, cancel).await?;
    if !host.is_current() {
        session.close().await;
        return Ok(None);
    }
    publish_connection_state(published, BotConnectionState::Connected);
    let mut ping = tokio::time::interval(session.config.ping_interval);
    ping.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let mut ping_interval = session.config.ping_interval;
    loop {
        if !host.is_current() {
            session.close().await;
            return Ok(None);
        }
        tokio::select! {
            _ = cancel.cancelled() => {
                session.close().await;
                return Ok(None);
            }
            _ = ping.tick() => {
                session.send_ping().await?;
            }
            inbound = session.next_event(cancel) => {
                match inbound? {
                    None => {
                        let config = session.config.clone();
                        session.close().await;
                        return Ok(Some(config));
                    }
                    Some(event) => {
                        let decision = classify_event(&event.payload, InboundPolicy {
                            trusted_users: &config.trusted_open_ids,
                            trusted_chats: &config.trusted_chat_ids,
                            bot_open_id: bot_open_id.as_deref(),
                        });
                        let ack_ok = match decision {
                            InboundDecision::Ignore => true,
                            other => host.admit(bot_id, other).await,
                        };
                        session.send_ack(&event.frame, ack_ok).await?;
                    }
                }
            }
        }
        if ping_interval != session.config.ping_interval {
            ping = tokio::time::interval(session.config.ping_interval);
            ping.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            ping_interval = session.config.ping_interval;
        }
    }
}

fn reconnect_wait(attempt: u32, config: Option<&ConnectConfig>) -> Duration {
    let base = config
        .map(|item| item.reconnect_interval)
        .unwrap_or(Duration::from_secs(u64::from(attempt.min(30))));
    let nonce = config
        .map(|item| item.reconnect_nonce)
        .unwrap_or(Duration::from_secs(1));
    base.saturating_add(Duration::from_millis(
        ((attempt as u64).saturating_mul(37)) % nonce.as_millis().max(1) as u64,
    ))
}
