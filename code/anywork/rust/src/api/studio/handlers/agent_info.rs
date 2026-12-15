use crate::api::studio::bridge_runtime::active_bridge;
use crate::api::studio::convert::acp_business;
use crate::api::studio::types::{
    BridgeAcpAgentInfoSnapshot, BridgeAcpBusinessError, BridgeAcpSessionTarget, BridgeError,
    BridgeNativeAgentInfoSnapshot,
};

pub async fn studio_read_thread_agent_info(
    thread_id: String,
) -> Result<BridgeNativeAgentInfoSnapshot, BridgeError> {
    let bridge = active_bridge().await?;
    Ok(bridge
        .studio
        .read_thread_agent_info(&thread_id)
        .await?
        .into())
}

pub async fn studio_read_acp_agent_info(
    target: BridgeAcpSessionTarget,
) -> Result<BridgeAcpAgentInfoSnapshot, BridgeAcpBusinessError> {
    let bridge = active_bridge().await?;
    bridge
        .studio
        .acp()
        .read_agent_info(target.into())
        .await
        .map(Into::into)
        .map_err(acp_business::runtime_error)
}
