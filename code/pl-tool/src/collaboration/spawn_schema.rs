//! Profile-specific argument declarations; Studio owns catalog selection and generation.
use super::thread::{
    AgentSpawn, AgentSpawnProfile, AgentSpawnSchemaError, DelegationMode, NewThreadModelRoute,
    ToolDefinition,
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
    let input_schema = spawn_schema(profiles, modes.keys().copied())?;
    let routing = match mode {
        DelegationMode::Automatic => {
            "当前分发模式为 automatic（自动）。使用 list_delegation_models：从同一组复制 accountId 与 modelId，并从该组 profileIds 选择 profileId。若声明 reasoningEfforts，必须选其中一个 effort；否则省略。自动模式统一通过 modelSelection 选择路由，禁止 sessionOptions。跨模型或账号时省略 handoff.context，直接交接任务和证据。有独立工作可设 parallel=true 立即继续。"
        }
        DelegationMode::Profile => {
            "当前分发模式为 profile（固定）。使用 Profile 配置的路由或账号，禁止 modelSelection。仅支持 sessionOptions 的 Profile 可提供有序条目 {id,value}，值必须是服务声明的字符串 ID 或布尔值。"
        }
    };
    const SUMMARY: &str =
        pl_agent_tool::checked_tool_description("创建具有独立上下文的直接子智能体。");
    let description = format!(
        "{SUMMARY}\n\n仅支持直接子智能体，不支持递归派发。按 profileId 选择 oneOf 分支。{routing}\
         首轮选项核验通过后才提交任务；首配失败保留已创建成员，messageAccepted=false。\
         只填写所选 Profile 分支允许的字段；list_delegation_models 的每个账号组按 profileCapabilities 列出各角色实际能力，不要跨组拼接角色与能力。writablePaths 省略表示工作区默认可写，[] 表示业务目录只读，但本 Thread 的 scratch/artifacts 仍可写。reviewTargetAgentId 必须为被审查的直接子智能体 agentId。\
         \nspawn_agent 成功仅代表任务已受理，不代表完成。保留回执中的 agentId 和精确 runRef；observationError 表示父级观察登记失败，不撤销受理。失败或结果未知时禁止自动重放。\
         按父宿主提供的通知或等待机制接收终态，不轮询成员列表。派发后按需重新发现 send_message、close_agent、evaluate_agent；没有子智能体时缺少 close_agent 不阻止派发。\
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

fn field(profile: &AgentSpawnProfile, name: &str) -> Field {
    use Field::{Forbidden, Optional, Required};
    let capabilities = profile.capabilities;
    match name {
        "parallel" if capabilities.parallel => Optional,
        "modelSelection" if capabilities.model_selection_required => Required,
        "modelSelection" if capabilities.model_selection => Optional,
        "reviewTargetAgentId" if capabilities.review => Required,
        "reviewFeedback" if capabilities.review => Optional,
        "writablePaths" if capabilities.writable_paths => Optional,
        "sessionOptions" if capabilities.session_options => Optional,
        "modelSelection"
        | "reviewTargetAgentId"
        | "reviewFeedback"
        | "writablePaths"
        | "sessionOptions"
        | "parallel" => Forbidden,
        _ => Optional,
    }
}

fn spawn_schema<'a>(
    profiles: &[AgentSpawnProfile],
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
            .any(|profile| field(profile, name) != Field::Forbidden)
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
            let rule = field(profile, name);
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
    use super::super::thread::{AgentSpawnCapabilities, AgentWorkspaceMode};
    use super::*;

    #[test]
    fn single_review_profile_requires_its_route_and_target_in_the_envelope() {
        let definition = declaration(
            &[AgentSpawnProfile {
                profile_id: "review".into(),
                workspace_mode: AgentWorkspaceMode::Review,
                capabilities: AgentSpawnCapabilities {
                    model_selection: true,
                    parallel: true,
                    model_selection_required: true,
                    review: true,
                    ..Default::default()
                },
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
        assert!(schema["properties"].get("sessionOptions").is_none());
    }

    #[test]
    fn mixed_spawn_branches_share_one_closed_envelope_without_relaxing_fields() {
        for mode in [DelegationMode::Automatic, DelegationMode::Profile] {
            let definition = declaration(
                &[
                    AgentSpawnProfile {
                        profile_id: "native".into(),
                        workspace_mode: AgentWorkspaceMode::Directory,
                        capabilities: AgentSpawnCapabilities {
                            model_selection: mode == DelegationMode::Automatic,
                            parallel: mode == DelegationMode::Automatic,
                            model_selection_required: mode == DelegationMode::Automatic,
                            writable_paths: true,
                            ..Default::default()
                        },
                    },
                    AgentSpawnProfile {
                        profile_id: "acp".into(),
                        workspace_mode: AgentWorkspaceMode::Directory,
                        capabilities: AgentSpawnCapabilities {
                            model_selection: mode == DelegationMode::Automatic,
                            parallel: mode == DelegationMode::Automatic,
                            session_options: mode == DelegationMode::Profile,
                            ..Default::default()
                        },
                    },
                    AgentSpawnProfile {
                        profile_id: "review".into(),
                        workspace_mode: AgentWorkspaceMode::Review,
                        capabilities: AgentSpawnCapabilities {
                            model_selection: mode == DelegationMode::Automatic,
                            parallel: mode == DelegationMode::Automatic,
                            model_selection_required: mode == DelegationMode::Automatic,
                            review: true,
                            ..Default::default()
                        },
                    },
                    AgentSpawnProfile {
                        profile_id: "worktree".into(),
                        workspace_mode: AgentWorkspaceMode::Worktree,
                        capabilities: AgentSpawnCapabilities {
                            model_selection: mode == DelegationMode::Automatic,
                            parallel: mode == DelegationMode::Automatic,
                            model_selection_required: mode == DelegationMode::Automatic,
                            ..Default::default()
                        },
                    },
                    AgentSpawnProfile {
                        profile_id: "unrestricted".into(),
                        workspace_mode: AgentWorkspaceMode::Unrestricted,
                        capabilities: AgentSpawnCapabilities {
                            model_selection: mode == DelegationMode::Automatic,
                            parallel: mode == DelegationMode::Automatic,
                            model_selection_required: mode == DelegationMode::Automatic,
                            ..Default::default()
                        },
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
                if mode == DelegationMode::Automatic {
                    expected.insert("parallel");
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
                assert!(!envelope.contains_key("sessionOptions"));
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
                assert_eq!(acp["properties"]["sessionOptions"], true);
                assert_eq!(native["properties"]["sessionOptions"], false);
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
                workspace_mode: AgentWorkspaceMode::Unrestricted,
                capabilities: AgentSpawnCapabilities {
                    model_selection: true,
                    parallel: true,
                    ..Default::default()
                },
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
        assert!(schema["properties"].get("sessionOptions").is_none());
        assert!(
            !schema["required"]
                .as_array()
                .unwrap()
                .iter()
                .any(|name| name == "modelSelection")
        );
    }

    #[test]
    fn shared_executor_does_not_advertise_a_protocol_or_raw_options() {
        let definition = declaration(
            &[AgentSpawnProfile {
                profile_id: "executor".into(),
                workspace_mode: AgentWorkspaceMode::Directory,
                capabilities: AgentSpawnCapabilities {
                    parallel: true,
                    model_selection: true,
                    model_selection_required: true,
                    ..Default::default()
                },
            }],
            DelegationMode::Automatic,
        )
        .unwrap()
        .unwrap();
        let pl_agent_tool::InputFormat::JsonSchema(schema) = definition.input() else {
            panic!("spawn must declare JSON input");
        };
        let properties = &schema["properties"];
        assert_eq!(
            properties["profileId"]["enum"],
            serde_json::json!(["executor"])
        );
        assert_eq!(properties["parallel"]["type"], "boolean");
        assert!(
            schema["required"]
                .as_array()
                .unwrap()
                .contains(&serde_json::json!("modelSelection"))
        );
        for name in [
            "backend",
            "writablePaths",
            "acpConfig",
            "sessionOptions",
            "reviewTargetAgentId",
            "reviewFeedback",
        ] {
            assert!(properties.get(name).is_none());
        }
    }
}
