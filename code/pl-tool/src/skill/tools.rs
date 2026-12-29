use super::{SkillResourceBase, SkillSummary};
mod actions;
mod reader;
mod receipt;
#[cfg(test)]
mod tests;
mod thread;
pub use reader::SkillDirectoryMapping;
pub use receipt::{
    SKILL_VIEW_EXTENSION_FORMAT, native_skill_view_effect, saved_skill_activation,
    saved_skill_document, skill_activation_write,
};
pub use thread::{ThreadSkillKind, ThreadSkillManageTool, ThreadSkillTool};
type SkillViewOutput = pl_tool_skill::support::ViewedSkill<SkillSummary, SkillResourceBase>;

/// 供消费方显示的已激活技能名称与来源。
pub type ActiveSkill = (String, String);
