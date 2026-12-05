//! Registers independent bot authors through the standard typed JSON adapter.
use any_agent::binding::{
    BindingError, CallContext, OpaquePayload, PreparedRegistration, ToolCallPolicy, ToolError,
    ToolOutput, prepare_json_tool, prepare_registration,
};
use pl_agent_tool::{ToolHandle, typed::TypedTool};
pub use pl_tool_bots::support::{Bot, BotSessionHost, Page, ReadMessages, SendStatus, Sent};
use pl_tool_bots::tools::{
    list_bot_conversations::ListBotConversations, list_bots::ListBots,
    read_bot_messages::ReadBotMessages, send_bot_message::SendBotMessage,
};
use std::sync::Arc;

type BotTool = ToolHandle<OpaquePayload, CallContext, ToolOutput, ToolError>;

#[derive(Debug, Clone, Copy)]
pub enum BotToolKind {
    ListBots,
    ListConversations,
    ReadMessages,
    SendMessage,
}

impl BotToolKind {
    pub fn prepare<H: BotSessionHost>(
        self,
        host: Arc<H>,
        workspace_id: String,
    ) -> Result<(PreparedRegistration, BotTool), BindingError>
    where
        H::Connection: serde::Serialize,
        H::Conversation: serde::Serialize,
        H::Message: serde::Serialize,
        H::Segment: serde::Serialize,
        H::Receipt: serde::Serialize,
    {
        match self {
            Self::ListBots => bind(ListBots::new(host, workspace_id), |_| ()),
            Self::ListConversations => bind(ListBotConversations::new(host, workspace_id), |_| ()),
            Self::ReadMessages => bind(ReadBotMessages::new(host, workspace_id), |_| ()),
            Self::SendMessage => bind(SendBotMessage::new(host, workspace_id), |context| {
                context.call_id
            }),
        }
    }
}

fn bind<T: TypedTool>(
    tool: T,
    map_context: fn(CallContext) -> T::Context,
) -> Result<(PreparedRegistration, BotTool), BindingError>
where
    T::Output: serde::Serialize,
{
    let adapter = prepare_json_tool::<T>(map_context, ToolError::new)?;
    let registration =
        prepare_registration(T::NAME, adapter.definition(), ToolCallPolicy::DirectOnly)?;
    Ok((registration, ToolHandle::new(adapter.attach(tool))))
}
