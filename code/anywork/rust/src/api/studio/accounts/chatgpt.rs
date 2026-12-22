use crate::api::studio::{
    bridge_runtime::active_bridge,
    convert::chatgpt_auth::bridge_chatgpt_login_reply,
    types::{BridgeChatGptLoginCommandReply, BridgeError},
};
use pl_studio_runtime::{CancelChatGptLoginRequest, StartChatGptLoginRequest};

/// Starts an editor-bound authorization without creating or changing an account.
pub async fn start_chatgpt_login(
    login_id: String,
    editor_id: String,
    account_id: String,
    confirm_legacy_rebind: bool,
    request_plan_consent: bool,
) -> Result<BridgeChatGptLoginCommandReply, BridgeError> {
    let bridge = active_bridge().await?;
    Ok(bridge_chatgpt_login_reply(
        bridge
            .studio
            .accounts()
            .start_chatgpt_login(StartChatGptLoginRequest {
                login_id,
                editor_id,
                account_id,
                confirm_legacy_rebind,
                request_plan_consent,
            })
            .await?,
    ))
}

/// Cancels and joins this attempt, including a completed but unsaved grant.
pub async fn cancel_chatgpt_login(
    login_id: String,
    editor_id: String,
    account_id: String,
) -> Result<BridgeChatGptLoginCommandReply, BridgeError> {
    let bridge = active_bridge().await?;
    Ok(bridge_chatgpt_login_reply(
        bridge
            .studio
            .accounts()
            .cancel_chatgpt_login(CancelChatGptLoginRequest {
                login_id,
                editor_id,
                account_id,
            })
            .await?,
    ))
}

pub async fn discard_chatgpt_pending_registration(account_id: String) -> Result<(), BridgeError> {
    let bridge = active_bridge().await?;
    Ok(bridge
        .studio
        .accounts()
        .discard_chatgpt_pending_registration(account_id)
        .await?)
}

pub async fn sign_out_chatgpt(
    account_id: String,
) -> Result<crate::api::studio::types::BridgeChatGptSignOutResult, BridgeError> {
    let bridge = active_bridge().await?;
    Ok(bridge
        .studio
        .accounts()
        .sign_out_chatgpt(account_id)
        .await?
        .into())
}
