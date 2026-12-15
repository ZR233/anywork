#[cfg(feature = "bot")]
use crate::api::studio::bridge_runtime::active_bridge;
#[cfg(feature = "bot")]
use crate::api::studio::convert::runtime::{
    bridge_bots_command_reply, bridge_conversation_page, bridge_message_page, bridge_send_result,
    protocol_cancel_registration, protocol_delete_bot, protocol_list_conversations,
    protocol_read_messages, protocol_retry_connection, protocol_save_bot, protocol_send_message,
    protocol_set_enabled, protocol_set_trusted_chat, protocol_set_trusted_user,
    protocol_start_registration,
};
use crate::api::studio::types::{
    BridgeBotConversationPage, BridgeBotMessagePage, BridgeBotSendResult, BridgeBotsCommandReply,
    BridgeCancelBotRegistrationRequest, BridgeDeleteBotRequest, BridgeError,
    BridgeListBotConversationsRequest, BridgeReadBotMessagesRequest,
    BridgeRetryBotConnectionRequest, BridgeSaveBotRequest, BridgeSendBotMessageRequest,
    BridgeSetBotEnabledRequest, BridgeSetBotTrustedChatRequest, BridgeSetBotTrustedUserRequest,
    BridgeStartBotRegistrationRequest,
};

// FRB sees the same signatures in both builds; the disabled branch never opens Studio.
#[cfg(feature = "bot")]
macro_rules! bot_command {
    ($request:ident, $execute:block) => {
        $execute
    };
}

#[cfg(not(feature = "bot"))]
macro_rules! bot_command {
    ($request:ident, $execute:block) => {{
        let _ = $request;
        Err(bridge_bot_disabled())
    }};
}

pub async fn save_bot(
    request: BridgeSaveBotRequest,
) -> Result<BridgeBotsCommandReply, BridgeError> {
    bot_command!(request, {
        let bridge = active_bridge().await?;
        Ok(bridge_bots_command_reply(
            bridge
                .studio
                .bots()
                .save(protocol_save_bot(request))
                .await?,
        ))
    })
}

pub async fn delete_bot(
    request: BridgeDeleteBotRequest,
) -> Result<BridgeBotsCommandReply, BridgeError> {
    bot_command!(request, {
        let bridge = active_bridge().await?;
        Ok(bridge_bots_command_reply(
            bridge
                .studio
                .bots()
                .delete(protocol_delete_bot(request))
                .await?,
        ))
    })
}

pub async fn start_bot_registration(
    request: BridgeStartBotRegistrationRequest,
) -> Result<BridgeBotsCommandReply, BridgeError> {
    bot_command!(request, {
        let bridge = active_bridge().await?;
        Ok(bridge_bots_command_reply(
            bridge
                .studio
                .bots()
                .start_registration(protocol_start_registration(request))
                .await?,
        ))
    })
}

pub async fn cancel_bot_registration(
    request: BridgeCancelBotRegistrationRequest,
) -> Result<BridgeBotsCommandReply, BridgeError> {
    bot_command!(request, {
        let bridge = active_bridge().await?;
        Ok(bridge_bots_command_reply(
            bridge
                .studio
                .bots()
                .cancel_registration(protocol_cancel_registration(request))
                .await?,
        ))
    })
}

pub async fn set_bot_enabled(
    request: BridgeSetBotEnabledRequest,
) -> Result<BridgeBotsCommandReply, BridgeError> {
    bot_command!(request, {
        let bridge = active_bridge().await?;
        Ok(bridge_bots_command_reply(
            bridge
                .studio
                .bots()
                .set_enabled(protocol_set_enabled(request))
                .await?,
        ))
    })
}

pub async fn retry_bot_connection(
    request: BridgeRetryBotConnectionRequest,
) -> Result<BridgeBotsCommandReply, BridgeError> {
    bot_command!(request, {
        let bridge = active_bridge().await?;
        Ok(bridge_bots_command_reply(
            bridge
                .studio
                .bots()
                .retry_connection(protocol_retry_connection(request))
                .await?,
        ))
    })
}

pub async fn set_bot_trusted_user(
    request: BridgeSetBotTrustedUserRequest,
) -> Result<BridgeBotsCommandReply, BridgeError> {
    bot_command!(request, {
        let bridge = active_bridge().await?;
        Ok(bridge_bots_command_reply(
            bridge
                .studio
                .bots()
                .set_trusted_user(protocol_set_trusted_user(request))
                .await?,
        ))
    })
}

pub async fn set_bot_trusted_chat(
    request: BridgeSetBotTrustedChatRequest,
) -> Result<BridgeBotsCommandReply, BridgeError> {
    bot_command!(request, {
        let bridge = active_bridge().await?;
        Ok(bridge_bots_command_reply(
            bridge
                .studio
                .bots()
                .set_trusted_chat(protocol_set_trusted_chat(request))
                .await?,
        ))
    })
}

pub async fn list_bot_conversations(
    request: BridgeListBotConversationsRequest,
) -> Result<BridgeBotConversationPage, BridgeError> {
    bot_command!(request, {
        let bridge = active_bridge().await?;
        Ok(bridge_conversation_page(
            bridge
                .studio
                .bots()
                .list_conversations(protocol_list_conversations(request))
                .await?,
        ))
    })
}

pub async fn read_bot_messages(
    request: BridgeReadBotMessagesRequest,
) -> Result<BridgeBotMessagePage, BridgeError> {
    bot_command!(request, {
        let bridge = active_bridge().await?;
        Ok(bridge_message_page(
            bridge
                .studio
                .bots()
                .read_messages(protocol_read_messages(request))
                .await?,
        ))
    })
}

pub async fn send_bot_message(
    request: BridgeSendBotMessageRequest,
) -> Result<BridgeBotSendResult, BridgeError> {
    bot_command!(request, {
        let bridge = active_bridge().await?;
        Ok(bridge_send_result(
            bridge
                .studio
                .bots()
                .send_message(protocol_send_message(request))
                .await?,
        ))
    })
}

#[cfg(not(feature = "bot"))]
pub(crate) fn bridge_bot_disabled() -> BridgeError {
    pl_studio_runtime::StudioError::new(
        pl_studio_runtime::StudioErrorCode::Unavailable,
        "Bot support is disabled in this build",
        false,
    )
    .into()
}
