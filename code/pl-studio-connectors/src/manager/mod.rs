//! 飞书中国版自建应用的原生接入：协议、存储、连接与产品命令。
//!
//! 本模块是机器人配置、连接、入站受理、会话映射与发送的唯一 owner。
//! HTTP、WebSocket、Protobuf 复用成熟组件，产品只维护所需飞书协议。

pub mod backend;
mod compat;
mod config;
mod connect;
mod credentials;
mod feishu_turn;
pub(super) mod files;
mod host;
#[cfg(test)]
mod inbound;
mod ingress;
mod lane;
mod media;
mod occupancy;
mod operation;
pub(super) mod owner;
mod query;
mod registration;
mod registry;
mod send;
mod storage;
mod workspace;

pub use crate::platforms::feishu::protocol::error::FeishuError;
pub use backend::{ConnectorLaneHost, ConnectorLaneTurn, ConnectorTurnBackend};
pub use compat::BotCompatibility;
pub use config::validate_bot_id;
pub use feishu_turn::FeishuConversation;
pub use host::StudioBotSessionHost;
pub use ingress::connector_operation;
pub use owner::{ConnectorAssembly, ConnectorManager, DefaultModelRoute, ManagedBot};
pub(super) use send::SendRate;

#[derive(Debug, Clone)]
pub(crate) enum SendAuthority {
    Owner,
    AutoReply,
    Tool { workspace_id: String },
}
