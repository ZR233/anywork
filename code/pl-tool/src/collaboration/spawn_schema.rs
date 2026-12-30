//! Profile-specific argument declarations; Studio owns catalog selection and generation.
use super::thread::{
    AgentSpawn, AgentSpawnCapabilities, AgentSpawnProfile, AgentSpawnSchemaError, DelegationMode,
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
            "当前分发模式为 automatic（自动）。使用 list_delegation_models：从同一组复制 accountId 与 modelId，并从该组 profileIds 选择 profileId。若声明 reasoningEfforts，必须选其中一个 effort；否则省略。自动模式通过 modelSelection 选择路由，禁止 sessionOptions。仅当用户预设没有可选型号时可省略 modelSelection，使用服务默认值。跨模型或账号时省略 handoff.context，直接交接任务和证据。有独立工作可设 parallel=true 立即继续。"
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
    fields.retain(|name, _| {
        profiles
            .iter()
            .any(|profile| profile.capabilities.field(name).allowed())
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
            let rule = profile.capabilities.field(name);
            let schema = if name == "profileId" {
                serde_json::json!({"type":"string", "const":profile.profile_id})
            } else {
                Value::Bool(rule.allowed())
            };
            properties.insert(name.clone(), schema);
            if matches!(rule, Field::Required(_)) {
                branch_required.insert(name.clone());
            }
        }
        common.retain(|name| branch_required.contains(*name));
        let mut branch = serde_json::json!({
            "type": "object",
            "properties": properties,
            "required": branch_required,
        });
        if !profile.capabilities.fork {
            branch["not"] = serde_json::json!({
                "required": ["handoff"],
                "properties": {"handoff": {
                    "required": ["context"],
                    "properties": {"context": {"const": "fork"}}
                }}
            });
        }
        branches.push(branch);
    }
    Ok(serde_json::json!({
        "type": "object",
        "properties": fields,
        "required": common,
        "additionalProperties": false,
        "oneOf": branches,
    }))
}

/// The envelope owns the types. Both declaration and dispatch use these rules.
enum Field {
    Forbidden(&'static str),
    Optional,
    Required(&'static str),
}

impl AgentSpawnCapabilities {
    /// Validate the concrete account's capabilities, never the union advertised for a role.
    ///
    /// # Errors
    /// Returns the first missing or unsupported dispatch field.
    pub fn validate_fields(self, request: &AgentSpawn) -> Result<(), &'static str> {
        for (name, supplied) in [
            ("modelSelection", request.model_selection.is_some()),
            ("parallel", request.parallel.is_some()),
            ("writablePaths", request.writable_paths.is_some()),
            (
                "reviewTargetAgentId",
                request.review_target_agent_id.is_some(),
            ),
            ("reviewFeedback", request.review_feedback.is_some()),
            ("sessionOptions", request.session_options.is_some()),
        ] {
            match (self.field(name), supplied) {
                (Field::Forbidden(error), true) | (Field::Required(error), false) => {
                    return Err(error);
                }
                _ => {}
            }
        }
        Ok(())
    }

    fn field(self, name: &str) -> Field {
        use Field::{Forbidden, Optional, Required};
        match name {
            "modelSelection" if self.model_selection_required => {
                Required("this role requires modelSelection")
            }
            "modelSelection" if !self.model_selection => {
                Forbidden("fixed Profile delegation forbids modelSelection")
            }
            "parallel" if !self.parallel => {
                Forbidden("parallel is only available in automatic delegation")
            }
            "writablePaths" if !self.writable_paths => {
                Forbidden("selected role does not support writablePaths")
            }
            "reviewTargetAgentId" if self.review => Required("review requires reviewTargetAgentId"),
            "reviewTargetAgentId" | "reviewFeedback" if !self.review => {
                Forbidden("selected role does not support review")
            }
            "sessionOptions" if !self.session_options => {
                Forbidden("selected role does not support sessionOptions")
            }
            _ => Optional,
        }
    }
}

impl Field {
    fn allowed(&self) -> bool {
        !matches!(self, Self::Forbidden(_))
    }
}

#[cfg(test)]
mod tests {
    use super::super::thread::{AgentControlKind, AgentWorkspaceMode};
    use super::*;

    #[test]
    fn list_description_uses_member_axes_and_action_hints() {
        let definition = AgentControlKind::List
            .declaration(&[], DelegationMode::Profile)
            .unwrap()
            .unwrap();
        for token in [
            "top-level array",
            "ipairs(tools.list_agents({}))",
            "id and parentId",
            "residency=preparing|resident|cold",
            "lifecycle.kind=preparing|open|closing|closed|closeRequested|closeFailed|unknown",
            "activity.kind=idle|queued|running|waitingInteraction|cancelling|faulted|unknown",
            "send/interrupt/close",
            "not a guarantee",
            "Never use diagnostic fields for decisions",
        ] {
            assert!(definition.description().contains(token), "{token}");
        }
    }

    #[test]
    fn spawn_wire_rejects_explicit_nulls_and_private_metadata() {
        let input = serde_json::json!({
            "profileId":"worker", "taskSummary":"title", "message":"task"
        });
        let request = serde_json::from_value::<AgentSpawn>(input.clone()).unwrap();
        assert!(request.metadata.is_null());
        for field in [
            "sessionOptions",
            "modelSelection",
            "writablePaths",
            "reviewTargetAgentId",
            "reviewFeedback",
            "parallel",
            "metadata",
        ] {
            let mut invalid = input.clone();
            invalid[field] = Value::Null;
            assert!(
                serde_json::from_value::<AgentSpawn>(invalid).is_err(),
                "{field}"
            );
        }
        let mut injected = input;
        injected["metadata"] = serde_json::json!({"trusted":true});
        assert!(serde_json::from_value::<AgentSpawn>(injected).is_err());
    }

    #[test]
    fn required_and_forbidden_fields_apply_to_typed_spawns_too() {
        let mut request = serde_json::from_value::<AgentSpawn>(serde_json::json!({
            "profileId":"worker", "taskSummary":"title", "message":"task"
        }))
        .unwrap();
        let preset = AgentSpawnCapabilities {
            model_selection: true,
            parallel: true,
            ..Default::default()
        };
        assert!(preset.validate_fields(&request).is_ok());
        request.parallel = Some(false);
        assert!(
            AgentSpawnCapabilities::default()
                .validate_fields(&request)
                .is_err()
        );
        assert!(preset.validate_fields(&request).is_ok());
        request.parallel = None;
        let review = AgentSpawnCapabilities {
            review: true,
            ..preset
        };
        assert!(review.validate_fields(&request).is_err());
        request.review_target_agent_id = Some("worker".into());
        assert!(review.validate_fields(&request).is_ok());
        assert!(preset.validate_fields(&request).is_err());
        request.review_target_agent_id = None;
        request.session_options = Some(Vec::new());
        assert!(preset.validate_fields(&request).is_err());
        request.session_options = None;
        request.writable_paths = Some(Vec::new());
        assert!(preset.validate_fields(&request).is_err());
    }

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
        assert_eq!(
            schema["oneOf"][0]["not"]["properties"]["handoff"]["properties"]["context"]["const"],
            "fork"
        );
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
            assert_eq!(envelope["writablePaths"]["type"], "array");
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
    fn shared_roles_do_not_advertise_a_protocol_or_raw_options() {
        let definition = declaration(
            &[
                ("executor", AgentWorkspaceMode::Directory),
                ("explorer", AgentWorkspaceMode::Unrestricted),
                ("worktree_executor", AgentWorkspaceMode::Worktree),
            ]
            .map(|(id, workspace_mode)| AgentSpawnProfile {
                profile_id: id.into(),
                workspace_mode,
                capabilities: AgentSpawnCapabilities {
                    parallel: true,
                    model_selection: true,
                    model_selection_required: true,
                    ..Default::default()
                },
            }),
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
            serde_json::json!(["executor", "explorer", "worktree_executor"])
        );
        let branches = schema["oneOf"].as_array().unwrap();
        assert_eq!(branches.len(), 3);
        for branch in branches {
            assert_eq!(branch["properties"]["modelSelection"], true);
            assert!(
                branch["required"]
                    .as_array()
                    .unwrap()
                    .contains(&serde_json::json!("modelSelection"))
            );
            assert_eq!(
                branch["not"]["properties"]["handoff"]["properties"]["context"]["const"],
                "fork"
            );
        }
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
