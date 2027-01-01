use crate::completion::CompletionRequest;
use crate::model::info::ModelSpec;
use crate::protocol::{InstructionWireRole, WireApi};
use pl_protocol::Result;

mod identity;
mod request;
pub mod sse;
pub mod usage;

pub(super) use identity::foreign_call_id;
pub use pl_model_wire::wire_codec::VisibleOutputProtocol;
use request::build_openai_request_body;
pub(super) use request::build_protected_chat;
pub use request::chatgpt::validate_request as validate_chatgpt_request;
pub use request::{
    OpenAiRequestBody, oversized_reasoning, project_responses_history_item, replay_output_items,
    sent_model_from_wire_body,
};

pub fn build_request(
    api: WireApi,
    instruction_role: InstructionWireRole,
    request: &CompletionRequest,
    model: &ModelSpec,
    prompt_cache_key: Option<&str>,
    chatgpt: bool,
) -> Result<OpenAiRequestBody> {
    build_openai_request_body(
        api,
        instruction_role,
        request,
        model,
        prompt_cache_key,
        chatgpt,
    )
}
