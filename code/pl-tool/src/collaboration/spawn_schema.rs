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
            "当前分发模式为 automatic（自动）。使用 list_delegation_models：从同一组复制 accountId 与 modelId，并从该组 profileIds 选择 profileId。若声明 reasoningEfforts，必须选其中一个 effort；否则省略。宿主派生的 ACP 入口必须显式选模；不提供模型选项的 ACP 服务仅可通过用户预设按自身默认值启动。自动模式禁止 acpConfig。跨模型或账号时省略 handoff.context，直接交接任务和证据。Native 父级单独 return 派发 Native 子任务的回执时可等报告一起接收，有独立工作可设 parallel=true 立即继续。"
        }
        DelegationMode::Profile => {
            "当前分发模式为 profile（固定）。使用 Profile 配置的路由或账号，禁止 modelSelection。仅 ACP Profile 可提供有序 acpConfig 条目 {id,value}，值必须是服务声明的字符串 ID 或布尔值。"
        }
    };
    const SUMMARY: &str =
        pl_agent_tool::checked_tool_description("创建具有独立上下文的直接子智能体。");
    let description = format!(
        "{SUMMARY}\n\n仅支持直接子智能体，不支持递归派发。按 profileId 选择 oneOf 分支。{routing}\
         ACP Profile 在两种模式下均使用绑定账号，禁止 writablePaths、parallel 和结构化审查。\
         新建同账号 ACP 子智能体时尽力继承父会话已保存的配置。仅在目录发布并逐项回读、全量复核显式配置后才提交首条 prompt。首配失败保留已创建成员，messageAccepted=false。\
         writablePaths 仅对 Native directory Profile 可选：省略表示整个工作区可写，[] 表示业务目录只读，但本 Thread 的 scratch/artifacts 仍可写。reviewTargetAgentId 仅对 Native review Profile 必填，必须为被审查的直接子智能体 agentId，宿主采用该成员的冻结工作区。\
         \nspawn_agent 成功仅代表任务已受理，不代表完成。保留回执中的 backend、agentId 和精确 runRef；observationError 表示父级观察登记失败，不撤销受理。失败或结果未知时禁止自动重放。\
         ACP 父会话用 anywork_wait 和收到的游标观察 runRef；需要全部完成时传入 until=all 和这些 runRefs，不轮询成员列表。Native 父会话由宿主在终态报告到达时自动唤醒，无需调用 wait。派发后按需重新发现 send_message、close_agent、evaluate_agent；没有子智能体时缺少 close_agent 不阻止派发。\
         容量包含主代理及未关闭和准备中的成员，容量不足时先关闭已完成成员。Profile 工作区模式：{}。",
        serde_json::to_string(&modes)?
    );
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
        "modelSelection"
            if (native || profile.requires_model_selection)
                && mode == DelegationMode::Automatic =>
        {
            Required
        }
        "modelSelection" if mode == DelegationMode::Automatic => Optional,
        "reviewTargetAgentId" if review => Required,
        "reviewFeedback" if review => Optional,
        "writablePaths" if native && profile.workspace_mode == AgentWorkspaceMode::Directory => {
            Optional
        }
        "acpConfig" if !native && mode == DelegationMode::Profile => Optional,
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
        // In profile mode or an ACP-only catalog the closed envelope omits
        // parallel entirely. Keep the ACP branch explicit even in that case.
        if profile.backend == pl_protocol::AgentBackendKind::Acp {
            properties.insert("parallel".into(), Value::Bool(false));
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
                requires_model_selection: false,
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
                        requires_model_selection: false,
                    },
                    AgentSpawnProfile {
                        profile_id: "acp".into(),
                        backend: pl_protocol::AgentBackendKind::Acp,
                        workspace_mode: AgentWorkspaceMode::Directory,
                        requires_model_selection: false,
                    },
                    AgentSpawnProfile {
                        profile_id: "review".into(),
                        backend: pl_protocol::AgentBackendKind::Native,
                        workspace_mode: AgentWorkspaceMode::Review,
                        requires_model_selection: false,
                    },
                    AgentSpawnProfile {
                        profile_id: "worktree".into(),
                        backend: pl_protocol::AgentBackendKind::Native,
                        workspace_mode: AgentWorkspaceMode::Worktree,
                        requires_model_selection: false,
                    },
                    AgentSpawnProfile {
                        profile_id: "unrestricted".into(),
                        backend: pl_protocol::AgentBackendKind::Native,
                        workspace_mode: AgentWorkspaceMode::Unrestricted,
                        requires_model_selection: false,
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
                let id = fields["profileId"]["const"].as_str().unwrap();
                let mut expected = envelope.keys().map(String::as_str).collect::<BTreeSet<_>>();
                if id == "acp" {
                    expected.insert("parallel");
                    assert_eq!(fields["parallel"], false);
                } else if mode == DelegationMode::Automatic {
                    assert_eq!(fields["parallel"], true);
                } else {
                    assert!(!fields.contains_key("parallel"));
                }
                assert_eq!(
                    fields.keys().map(String::as_str).collect::<BTreeSet<_>>(),
                    expected
                );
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
            for field in ["writablePaths", "reviewTargetAgentId", "reviewFeedback"] {
                if envelope.contains_key(field) {
                    assert_eq!(acp["properties"][field], false, "{field} must be rejected");
                } else {
                    assert!(acp["properties"].get(field).is_none());
                }
            }
            if mode == DelegationMode::Automatic {
                assert!(!envelope.contains_key("acpConfig"));
                assert_eq!(acp["properties"]["modelSelection"], true);
                assert!(
                    !acp["required"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .any(|field| field == "modelSelection")
                );
            } else {
                assert!(!envelope.contains_key("modelSelection"));
                assert_eq!(acp["properties"]["acpConfig"], true);
                assert_eq!(native["properties"]["acpConfig"], false);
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

    #[test]
    fn acp_only_automatic_schema_offers_selection_without_raw_config() {
        let definition = declaration(
            &[AgentSpawnProfile {
                profile_id: "external".into(),
                backend: pl_protocol::AgentBackendKind::Acp,
                workspace_mode: AgentWorkspaceMode::Unrestricted,
                requires_model_selection: false,
            }],
            DelegationMode::Automatic,
        )
        .unwrap()
        .unwrap();
        let pl_agent_tool::InputFormat::JsonSchema(schema) = definition.input() else {
            panic!("spawn must declare JSON input");
        };
        assert_eq!(
            schema["properties"]["profileId"]["enum"],
            serde_json::json!(["external"])
        );
        assert_eq!(schema["properties"]["modelSelection"]["type"], "object");
        assert!(schema["properties"].get("acpConfig").is_none());
        assert!(
            !schema["required"]
                .as_array()
                .unwrap()
                .iter()
                .any(|name| name == "modelSelection")
        );
    }

    #[test]
    fn automatic_acp_entries_require_selection_without_granting_native_arguments() {
        let definition = declaration(
            &[
                AgentSpawnProfile {
                    profile_id: "from-host".into(),
                    backend: pl_protocol::AgentBackendKind::Acp,
                    workspace_mode: AgentWorkspaceMode::Directory,
                    requires_model_selection: true,
                },
                AgentSpawnProfile {
                    profile_id: "user-preset".into(),
                    backend: pl_protocol::AgentBackendKind::Acp,
                    workspace_mode: AgentWorkspaceMode::Directory,
                    requires_model_selection: false,
                },
            ],
            DelegationMode::Automatic,
        )
        .unwrap()
        .unwrap();
        let pl_agent_tool::InputFormat::JsonSchema(schema) = definition.input() else {
            panic!("spawn must declare JSON input");
        };
        for (branch, expected) in [(0, true), (1, false)] {
            assert_eq!(
                schema["oneOf"][branch]["required"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|name| name == "modelSelection"),
                expected,
            );
            assert_eq!(schema["oneOf"][branch]["properties"]["parallel"], false);
        }
        let fields = schema["properties"].as_object().unwrap();
        for forbidden in [
            "writablePaths",
            "reviewTargetAgentId",
            "reviewFeedback",
            "acpConfig",
        ] {
            assert!(!fields.contains_key(forbidden));
        }
    }
}
