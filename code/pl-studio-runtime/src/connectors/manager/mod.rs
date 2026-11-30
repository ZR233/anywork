//! 飞书中国版自建应用的原生接入：协议、存储、连接与产品命令。
//!
//! 本模块是机器人配置、连接、入站受理、会话映射与发送的唯一 owner。
//! HTTP、WebSocket、Protobuf 复用成熟组件，产品只维护所需飞书协议。

mod config;
mod connect;
mod credentials;
pub(super) mod files;
mod host;
#[cfg(test)]
mod inbound;
mod isolated;
mod media;
mod occupancy;
mod operation;
pub(super) mod owner;
mod query;
mod registration;
mod registry;
mod send;
mod storage;
#[cfg(test)]
mod test_support;
mod workspace;

pub(crate) use crate::connectors::platforms::feishu::protocol::error::FeishuError;
pub(crate) use config::load_config;
pub(crate) use config::validate_bot_id;
pub(crate) use host::StudioBotSessionHost;
pub(crate) use owner::ConnectorManager;
pub(super) use send::SendRate;

/// Borrow the handle while waiting so cancellation of the waiter leaves it in the owner's slot.
async fn join_owned_task(
    slot: &mut Option<tokio::task::JoinHandle<()>>,
) -> Result<(), tokio::task::JoinError> {
    let Some(handle) = slot.as_mut() else {
        return Ok(());
    };
    let joined = handle.await;
    *slot = None;
    match joined {
        Err(error) if error.is_cancelled() => Ok(()),
        result => result,
    }
}

#[derive(Debug, Clone)]
pub(crate) enum SendAuthority {
    Owner,
    AutoReply,
    Tool { workspace_id: String },
}
