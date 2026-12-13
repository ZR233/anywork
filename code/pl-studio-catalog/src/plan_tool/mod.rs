//! Product Plan state machine and dynamic tools powered by `pl-tool-plan`.
mod context;
mod dynamic;
pub mod state;
pub use pl_studio_protocol::plan_types as types;

pub use types::*;

pub use context::plan_model_context_section;
#[cfg(feature = "current-migration")]
pub use dynamic::migrate_plan_payload;
pub use dynamic::{
    PLAN_EXTENSION, PlanConfirmationPrompt, confirmation_question, decode_plan_state,
    encode_plan_state, plan_registrations,
};
pub const PLAN_CONTEXT_SECTION_ID: &str = "pl.plan";
pub use pl_studio_session::plan_confirmation::PLAN_ANSWER_FORMAT;
