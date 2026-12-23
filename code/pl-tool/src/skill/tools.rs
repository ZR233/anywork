use super::{SkillResourceBase, SkillSummary, is_main_skill_path};
use pl_protocol::PureError;
mod actions;
mod thread;
pub use thread::{
    ThreadSkillKind, ThreadSkillManageTool, ThreadSkillTool, native_skill_view_effect,
};
type SkillViewOutput = pl_tool_skill::support::ViewedSkill<SkillSummary, SkillResourceBase>;

/// Reads the identity of a previously loaded Skill from its frozen result data.
pub fn saved_skill_name(data: Option<&serde_json::Value>) -> Result<String, PureError> {
    data.and_then(|data| data.get("skill"))
        .and_then(|skill| skill.get("name"))
        .and_then(serde_json::Value::as_str)
        .map(str::to_owned)
        .ok_or_else(|| PureError::ConfigError("saved Skill view lacks its identity".into()))
}

/// Name and source label recorded together when a skill entered the thread.
pub type ActiveSkill = (String, String);

/// Reads the frozen identity from the separately persisted Skill extension.
pub fn saved_skill_extension(
    payload: &any_agent::context::OpaquePayload,
) -> Result<ActiveSkill, PureError> {
    if payload.format() != "pl.tool.skill-view" || payload.version() != 1 {
        return Err(PureError::ConfigError(
            "unsupported saved Skill extension".into(),
        ));
    }
    let view: SkillViewOutput = serde_json::from_str(payload.content())?;
    Ok((
        view.skill.name,
        super::provider::source_label(view.skill.source).into(),
    ))
}

/// Decodes a successful main-document load without consulting the current catalog.
///
/// # Errors
/// Rejects malformed supported receipts; unrelated formats and support resources return None.
pub fn saved_skill_activation(
    data: Option<&serde_json::Value>,
    turn_id: String,
    cause: crate::skill::SkillActivationCause,
) -> Result<Option<crate::skill::SkillActivation>, PureError> {
    let Some(view) = successful_skill_document(data)? else {
        return Ok(None);
    };
    Ok(Some(crate::skill::SkillActivation {
        name: view.skill.name,
        source: super::provider::source_label(view.skill.source).into(),
        provider_id: view.skill.provider_id.as_str().into(),
        resource_base: super::provider::activation_resource_base(&view.resource_base),
        turn_id,
        cause,
        activated_at: 0,
    }))
}

/// Reads the name of a successfully loaded main document for callers with no Native turn.
pub fn loaded_skill_name(data: Option<&serde_json::Value>) -> Result<Option<String>, PureError> {
    Ok(successful_skill_document(data)?.map(|view| view.skill.name))
}

fn successful_skill_document(
    data: Option<&serde_json::Value>,
) -> Result<Option<SkillViewOutput>, PureError> {
    let Some(data) = data else {
        return Ok(None);
    };
    let view: SkillViewOutput = serde_json::from_value(data.clone())?;
    Ok((view.success && is_main_skill_path(&view.file_path)).then_some(view))
}
