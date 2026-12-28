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
use crate::skill::{
    SKILL_FILE_NAME, SkillActivation, SkillActivationCause, SkillSummary,
    provider::activation_resource_base,
};

/// 成功正文读取的 Native 线程扩展格式。
pub const SKILL_VIEW_EXTENSION_FORMAT: &str = "pl.tool.skill-view";
const VERSION: u32 = 1;

/// 解码已经持久化的成功正文回执，保留激活时的技能身份和资源位置。
/// 旧版写入的支持文件回执以及失败回执均不是激活，返回 `None`。
///
/// # Errors
/// 拒绝格式、版本不匹配或无法解码的回执。
pub fn saved_skill_document(payload: &OpaquePayload) -> Result<Option<SkillSummary>, PureError> {
    if payload.format() != SKILL_VIEW_EXTENSION_FORMAT || payload.version() != VERSION {
        return Err(PureError::ConfigError(
            "unsupported saved Skill extension".into(),
        ));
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
    Ok(document_from_data(data)?.map(|skill| SkillActivation {
        name: skill.name,
        source: skill.source.as_str().into(),
        provider_id: skill.provider_id.as_str().into(),
        resource_base: activation_resource_base(&skill.resource_base),
        turn_id,
        cause,
        activated_at: 0,
    }))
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
    let id = format!(
        "{SKILL_VIEW_EXTENSION_FORMAT}:{}",
        hex::encode(Sha256::digest(skill.name.to_ascii_lowercase().as_bytes()))
    );
    let previous = extensions.get(&id);
    if previous.is_some_and(|record| {
        record.payload.format() == SKILL_VIEW_EXTENSION_FORMAT
            && record.payload.version() == VERSION
            && serde_json::from_str::<Value>(record.payload.content())
                .is_ok_and(|saved| &saved == value)
    }) {
        return Ok(output);
    }
    let payload = OpaquePayload::new(SKILL_VIEW_EXTENSION_FORMAT, VERSION, value.to_string())
        .map_err(ToolError::new)?;
    Ok(
        output.with_extension_mutations(vec![ExtensionMutation::Put {
            id,
            expected_revision: previous.map(|record| record.revision),
            payload,
        }]),
    )
}
