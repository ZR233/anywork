//! Studio 产品层的内置目录、指令装配、工作模式、工作流与计划状态机/工具。
//!
//! 本 crate 承载无运行期 IO 生命周期的纯领域目录与状态机：
//! - 内置 Agent 声明目录与身份边界（[`agent`]）
//! - Agent / Mode 指令来源、统一装配与快照（[`instruction`]）
//! - Thread 工作模式注册、编辑、内置模式与快照（[`mode`]）
//! - 工作流状态机与动态工具适配（[`workflow_tool`]）
//! - 计划状态机与动态工具适配（[`plan_tool`]）
//!
//! 不持有 Studio Runtime、数据库、网络连接器或异步任务所有者，不反向依赖 `pl-studio-runtime`。

pub mod agent;
pub mod hash;
pub mod instruction;
pub mod mode;
pub mod plan_tool;
pub mod tool_json;
pub mod workflow_tool;

pub(crate) use any_agent::context::content_hash as canonical_content_hash;
pub(crate) use pl_model::completion::MessagePresentation;
pub(crate) use pl_protocol::{
    AgentWorkspaceMode, DelegationPreference, DelegationSettings, PureError, Result,
    UnknownLabelError,
};
pub(crate) use pl_studio_protocol::prelude::*;
pub(crate) use pl_studio_protocol::thread_mode_id;
pub(crate) use pl_tool::request_user_input::{
    AGENT_SESSION_PLAN_CONFIRMATION_QUESTION_ID, UserQuestion, UserQuestionOption,
};

#[cfg(test)]
pub(crate) mod test_assets {
    use std::path::{Path, PathBuf};
    use std::sync::Arc;

    use crate::instruction::InstructionCatalog;

    pub(crate) fn builtin_instructions_dir() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../pl-studio-runtime/assets/instructions")
    }

    pub(crate) fn load_builtin_catalog() -> InstructionCatalog {
        InstructionCatalog::load_from_dir(&builtin_instructions_dir())
            .expect("valid builtin instruction assets")
    }

    pub(crate) fn test_instructions() -> Arc<InstructionCatalog> {
        Arc::new(load_builtin_catalog())
    }
}
