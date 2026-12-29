use std::collections::BTreeMap;

use any_agent::{
    context::OpaquePayload,
    thread::extensions::{ExtensionMutation, ExtensionRecord},
    tool::{ToolOutput, opaque::ToolError},
};
use pl_protocol::PureError;
use serde::Deserialize;
use serde_json::Value;
use sha2::{Digest, Sha256};

use super::SkillViewOutput;
use crate::skill::{SKILL_FILE_NAME, SkillActivation, SkillActivationCause, SkillSummary};

/// 成功正文读取的 Native 线程扩展格式。
pub const SKILL_VIEW_EXTENSION_FORMAT: &str = "pl.tool.skill-view";
// Older checkpoints contain the whole tool result. The current receipt only
// needs the verified document identity, regardless of invocation channel.
const VERSION: u32 = 2;

/// 解码已经持久化的成功正文回执，保留激活时的技能身份和资源位置。
/// 旧版写入的支持文件回执以及失败回执均不是激活，返回 `None`。
///
/// # Errors
/// 拒绝格式、版本不匹配或无法解码的回执。
pub fn saved_skill_document(payload: &OpaquePayload) -> Result<Option<SkillSummary>, PureError> {
    if payload.format() != SKILL_VIEW_EXTENSION_FORMAT || !matches!(payload.version(), 1 | VERSION)
    {
        return Err(PureError::ConfigError(
            "unsupported saved Skill extension".into(),
        ));
    }
    if payload.version() == VERSION {
        return Ok(Some(serde_json::from_str(payload.content())?));
    }
    let view = serde_json::from_str(payload.content())?;
    Ok(successful_main_document(view))
}

/// 从成功工具交付的结果还原时间线激活，不读取当前目录。
///
/// # Errors
/// 拒绝无法解码的工具回执；无数据、失败回执和支持文件返回 `None`。
pub fn saved_skill_activation(
    data: Option<&Value>,
    turn_id: String,
    cause: SkillActivationCause,
) -> Result<Option<SkillActivation>, PureError> {
    Ok(document_from_data(data)?.map(|skill| skill.into_activation(turn_id, cause, 0)))
}

/// 仅为成功正文读取生成扩展变更，参考资料保留为普通工具输出。
pub fn native_skill_view_effect(
    output: ToolOutput,
    extensions: &BTreeMap<String, ExtensionRecord>,
) -> Result<ToolOutput, ToolError> {
    let Some(value) = output.data() else {
        return Err(ToolError::new(PureError::ConfigError(
            "saved Skill view lacks result data".into(),
        ))
        .with_output(output));
    };
    let skill = match document_from_data(Some(value)) {
        Ok(Some(skill)) => skill,
        Ok(None) => return Ok(output),
        Err(error) => return Err(ToolError::new(error).with_output(output)),
    };
    let mutation = skill_activation_write(&skill, extensions)
        .map_err(|error| ToolError::new(error).with_output(output.clone()))?;
    Ok(output.with_extension_mutations(vec![mutation]))
}

fn document_from_data(data: Option<&Value>) -> Result<Option<SkillSummary>, PureError> {
    let Some(data) = data else {
        return Ok(None);
    };
    let view = SkillViewOutput::deserialize(data)?;
    Ok(successful_main_document(view))
}

fn successful_main_document(view: SkillViewOutput) -> Option<SkillSummary> {
    // 工具统一将正文路径写为 SKILL.md；调用参数的别名不属于回执协议。
    (view.success && view.file_path == SKILL_FILE_NAME).then_some(view.skill)
}

/// Stage a successful main-document receipt. Reloading even an identical skill
/// advances its revision so a concurrent compaction cannot clear the new load.
pub fn skill_activation_write(
    skill: &SkillSummary,
    extensions: &BTreeMap<String, ExtensionRecord>,
) -> Result<ExtensionMutation, PureError> {
    let id = format!(
        "{SKILL_VIEW_EXTENSION_FORMAT}:{}",
        hex::encode(Sha256::digest(skill.name.to_ascii_lowercase().as_bytes()))
    );
    let payload = OpaquePayload::new(
        SKILL_VIEW_EXTENSION_FORMAT,
        VERSION,
        serde_json::to_string(skill)?,
    )
    .map_err(|error| PureError::ConfigError(error.to_string()))?;
    Ok(ExtensionMutation::Put {
        expected_revision: extensions.get(&id).map(|record| record.revision),
        id,
        payload,
    })
}
