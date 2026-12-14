//! Profile-specific argument declarations; Studio owns catalog selection and generation.
use super::thread::{
    AgentSpawn, AgentSpawnProfile, AgentSpawnSchemaError, AgentWorkspaceMode, DelegationMode,
    NewThreadModelRoute, ToolDefinition,
};
use schemars::JsonSchema;
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

pub(super) fn declaration(
    profiles: &[AgentSpawnProfile],
    mode: DelegationMode,
) -> Result<Option<ToolDefinition>, AgentSpawnSchemaError> {
    if profiles.is_empty() {
        return Ok(None);
    }
    let mut modes = BTreeMap::new();
    for profile in profiles {
        if modes
            .insert(&profile.profile_id, profile.workspace_mode.label())
            .is_some()
        {
            return Err(AgentSpawnSchemaError::DuplicateProfile(
                profile.profile_id.clone(),
            ));
        }
    }
    let input_schema = spawn_schema(profiles, mode, modes.keys().copied())?;
    let routing = match mode {
        DelegationMode::Automatic => {
            "当前 Native 分发模式为 automatic（自动）。Profile 仅决定角色和工作区；modelSelection 的 accountId 和 modelId 须取自同一候选，跨模型或账号请省略 handoff.context，直接交接任务和证据。Native 父级单独 return 派发回执时可等报告一起接收，有独立工作可设 parallel=true 立即继续。"
        }
        DelegationMode::Profile => {
            "当前 Native 分发模式为 profile（固定）。使用 Profile 配置的路由，禁止传入 modelSelection。"
        }
    };
    const SUMMARY: &str = pl_agent_tool::checked_tool_description("创建具有独立上下文的子智能体。");
    let mut description = format!(
        "{SUMMARY}\n\nNative 父会话应在派发后按需重新发现后续工具（如 `send_message`、`close_agent`、`evaluate_agent`），以创建回执的 agentId 为操作目标。派发成功后宿主通过唤醒管理器自动保持本轮挂起并在子智能体产生终态报告时唤醒，无需轮询或调用 `wait`。没有子智能体时，工具目录中没有 close_agent；派发前缺少该工具是正常状态，可以继续已授权的派发。ACP 父会话保留受理回执的精确 `runRef`，用 `anywork_wait` 和收到的游标观测报告；需要全部完成时传入 `until=all` 和这些 `runRefs`，不轮询成员列表。顶层属性列出可用参数，请按 profileId 选择对应的 oneOf 分支。{routing} ACP 始终使用其配置的账号，禁止 modelSelection、writablePaths 和结构化审查。所选 Native 模型若声明 effort 候选，必须通过 modelSelection.effort 显式选择其中之一；只有模型不支持 effort 时才可省略或传 null。省略不会继承主代理或 Profile 的强度，也不会选择模型默认值。writablePaths 仅对 Native directory Profile 可选：省略表示整个工作区可写，[] 表示业务目录只读，但本 Thread 的 scratch/artifacts 仍可写。reviewTargetAgentId 仅对 Native review Profile 必填，必须为被审查的直接子智能体 agentId，宿主采用该成员的冻结工作区。宿主独立校验权限、当前可用性与限制。容量统计包含主代理以及树中所有未关闭和准备中的子智能体；因容量不足被拒绝时，先用 close_agent 关闭已完成成员，再创建新成员。Profile 工作区模式：{}。",
        serde_json::to_string(&modes)?
    );
    description.push_str(" ACP 可选传入有序 acpConfig 条目 {id,value}，使用服务声明的字符串值 ID 或布尔值，在首条消息前应用并确认。省略时使用新会话默认值，不继承父代理选择的模型。Native 不接受 ACP 配置。配置失败时，已创建的成员会保留且 messageAccepted=false；应检查或关闭该成员，不能假定没有创建子智能体。");
    Ok(Some(
        ToolDefinition::json("spawn_agent", description, input_schema)
            .expect("valid tool definition"),
    ))
}

/// The envelope owns every field type. Each profile only decides which of the
/// mode-specific fields it allows, and which of those it requires.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Field {
    Forbidden,
    Optional,
    Required,
}

fn field(profile: &AgentSpawnProfile, mode: DelegationMode, name: &str) -> Field {
    use Field::{Forbidden, Optional, Required};
    let native = profile.backend == pl_protocol::AgentBackendKind::Native;
    let review = native && profile.workspace_mode == AgentWorkspaceMode::Review;
    match name {
        "parallel" if !native || mode != DelegationMode::Automatic => Forbidden,
        "modelSelection" if native && mode == DelegationMode::Automatic => Required,
        "reviewTargetAgentId" if review => Required,
        "reviewFeedback" if review => Optional,
        "writablePaths" if native && profile.workspace_mode == AgentWorkspaceMode::Directory => {
            Optional
        }
        "acpConfig" if !native => Optional,
        "modelSelection"
        | "reviewTargetAgentId"
        | "reviewFeedback"
        | "writablePaths"
        | "acpConfig" => Forbidden,
        _ => Optional,
    }
}

fn spawn_schema<'a>(
    profiles: &[AgentSpawnProfile],
    mode: DelegationMode,
    ids: impl Iterator<Item = &'a String>,
) -> Result<Value, AgentSpawnSchemaError> {
    let mut generator = schemars::generate::SchemaSettings::default()
        .with(|settings| settings.inline_subschemas = true)
        .into_generator();
    let mut template = AgentSpawn::json_schema(&mut generator).to_value();
    let required: BTreeSet<String> = serde_json::from_value(template["required"].take())?;
    let fields = template["properties"]
        .as_object_mut()
        .ok_or(AgentSpawnSchemaError::Shape(
            "request properties are missing",
        ))?;
    // Option fields represent the union when deserializing. For the profiles
    // accepting them, null is never a valid route, review target or feedback.
    fields.insert(
        "modelSelection".into(),
        NewThreadModelRoute::json_schema(&mut generator).to_value(),
    );
    fields.insert(
        "reviewTargetAgentId".into(),
        String::json_schema(&mut generator).to_value(),
    );
    fields.insert(
        "reviewFeedback".into(),
        super::thread::ReviewFeedback::json_schema(&mut generator).to_value(),
    );
    fields.retain(|name, _| {
        profiles
            .iter()
            .any(|profile| field(profile, mode, name) != Field::Forbidden)
    });
    fields
        .get_mut("profileId")
        .ok_or(AgentSpawnSchemaError::Shape("profileId is missing"))?["enum"] =
        Value::Array(ids.cloned().map(Value::String).collect());

    let mut common: BTreeSet<_> = fields.keys().collect();
    let mut branches = Vec::with_capacity(profiles.len());
    for profile in profiles {
        let mut properties = serde_json::Map::new();
        let mut branch_required = required.clone();
        for name in fields.keys() {
            let rule = field(profile, mode, name);
            let schema = if name == "profileId" {
                serde_json::json!({"type":"string", "const":profile.profile_id})
            } else {
                Value::Bool(rule != Field::Forbidden)
            };
            properties.insert(name.clone(), schema);
            if rule == Field::Required {
                branch_required.insert(name.clone());
            }
        }
        common.retain(|name| branch_required.contains(*name));
        branches.push(serde_json::json!({
            "type": "object",
            "properties": properties,
            "required": branch_required,
        }));
    }
    Ok(serde_json::json!({
        "type": "object",
        "properties": fields,
        "required": common,
        "additionalProperties": false,
        "oneOf": branches,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn single_review_profile_requires_its_route_and_target_in_the_envelope() {
        let definition = declaration(
            &[AgentSpawnProfile {
                profile_id: "review".into(),
                backend: pl_protocol::AgentBackendKind::Native,
                workspace_mode: AgentWorkspaceMode::Review,
            }],
            DelegationMode::Automatic,
        )
        .unwrap()
        .unwrap();
        let pl_agent_tool::InputFormat::JsonSchema(schema) = definition.input() else {
            panic!("spawn must declare JSON input");
        };
        assert_eq!(schema["required"], schema["oneOf"][0]["required"]);
        let required = schema["required"].as_array().unwrap();
        assert!(required.iter().any(|name| name == "modelSelection"));
        assert!(required.iter().any(|name| name == "reviewTargetAgentId"));
        assert_eq!(
            schema["properties"]["reviewTargetAgentId"]["type"],
            "string"
        );
        assert!(schema["properties"].get("writablePaths").is_none());
        assert!(schema["properties"].get("acpConfig").is_none());
    }

    #[test]
    fn mixed_spawn_branches_share_one_closed_envelope_without_relaxing_fields() {
        for mode in [DelegationMode::Automatic, DelegationMode::Profile] {
            let definition = declaration(
                &[
                    AgentSpawnProfile {
                        profile_id: "native".into(),
                        backend: pl_protocol::AgentBackendKind::Native,
                        workspace_mode: AgentWorkspaceMode::Directory,
                    },
                    AgentSpawnProfile {
                        profile_id: "acp".into(),
                        backend: pl_protocol::AgentBackendKind::Acp,
                        workspace_mode: AgentWorkspaceMode::Directory,
                    },
                    AgentSpawnProfile {
                        profile_id: "review".into(),
                        backend: pl_protocol::AgentBackendKind::Native,
                        workspace_mode: AgentWorkspaceMode::Review,
                    },
                    AgentSpawnProfile {
                        profile_id: "worktree".into(),
                        backend: pl_protocol::AgentBackendKind::Native,
                        workspace_mode: AgentWorkspaceMode::Worktree,
                    },
                    AgentSpawnProfile {
                        profile_id: "unrestricted".into(),
                        backend: pl_protocol::AgentBackendKind::Native,
                        workspace_mode: AgentWorkspaceMode::Unrestricted,
                    },
                ],
                mode,
            )
            .unwrap()
            .unwrap();
            let pl_agent_tool::InputFormat::JsonSchema(schema) = definition.input() else {
                panic!("spawn must declare JSON input");
            };
            let branches = schema["oneOf"].as_array().unwrap();
            let envelope = schema["properties"].as_object().unwrap();
            assert_eq!(schema["additionalProperties"], false);
            assert!(!envelope.contains_key("toolSummary"));
            assert!(!envelope.contains_key("metadata"));
            assert_eq!(envelope["handoff"]["additionalProperties"], false);
            assert_eq!(envelope["handoff"]["properties"]["evidence"]["maxItems"], 8);
            for branch in branches {
                assert!(branch.get("additionalProperties").is_none());
                let fields = branch["properties"].as_object().unwrap();
                assert_eq!(
                    fields.keys().collect::<BTreeSet<_>>(),
                    envelope.keys().collect::<BTreeSet<_>>()
                );
                let id = fields["profileId"]["const"].as_str().unwrap();
                for field in ["reviewTargetAgentId", "reviewFeedback"] {
                    assert_eq!(fields[field] == false, id != "review");
                }
                assert_eq!(fields["writablePaths"] == false, id != "native");
                assert_eq!(fields["handoff"], true);
            }
            let native = branches
                .iter()
                .find(|branch| branch["properties"]["profileId"]["const"] == "native")
                .unwrap();
            let acp = branches
                .iter()
                .find(|branch| branch["properties"]["profileId"]["const"] == "acp")
                .unwrap();
            for field in [
                "modelSelection",
                "writablePaths",
                "reviewTargetAgentId",
                "reviewFeedback",
            ] {
                if envelope.contains_key(field) {
                    assert_eq!(acp["properties"][field], false, "{field} must be rejected");
                } else {
                    assert!(acp["properties"].get(field).is_none());
                }
            }
            assert!(native["properties"].get("writablePaths").is_some());
            assert_eq!(
                native["properties"].get("modelSelection").is_some(),
                mode == DelegationMode::Automatic
            );
            let required = native["required"].as_array().unwrap();
            assert_eq!(
                required.iter().any(|field| field == "modelSelection"),
                mode == DelegationMode::Automatic
            );
        }
    }
}
