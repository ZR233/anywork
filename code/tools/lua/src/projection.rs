//! Lua views of known host result contracts. Unlisted fields and arbitrary JSON stay intact.
use serde_json::Value;

/// A native result contract selected by the host, never inferred from its payload or name.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum ResultProjection {
    #[default]
    Preserve,
    ListAgents,
    WaitAgent,
    SpawnAgent,
    CloseAgent,
    SkillView,
    LspStatus,
    LspQuery,
    ShowFiles,
    WebSearch,
}

impl ResultProjection {
    pub(super) fn apply(self, value: &mut Value) {
        match self {
            Self::Preserve => {}
            Self::ListAgents => project_rows(value, agent_row),
            Self::WaitAgent => {
                omit_nulls(value, &["cursor"]);
                if let Some(current) = value.get_mut("current") {
                    agent_row(current);
                }
            }
            Self::SpawnAgent => project_model(value.get_mut("model")),
            Self::CloseAgent => omit_nulls(value, &["error"]),
            Self::SkillView => {
                if let Some(skill) = value.get_mut("skill") {
                    omit_nulls(skill, &["category"]);
                }
            }
            Self::LspStatus => {
                if let Some(servers) = value.get_mut("servers") {
                    project_rows(servers, |server| {
                        omit_nulls(
                            server,
                            &[
                                "configurationPath",
                                "message",
                                "activityTitle",
                                "activityMessage",
                                "activityPercentage",
                                "lastError",
                            ],
                        );
                    });
                }
            }
            Self::LspQuery => omit_nulls(value, &["serverId", "resultCount", "fileCount"]),
            Self::ShowFiles => omit_nulls(value, &["caption"]),
            Self::WebSearch => omit_nulls(value, &["results"]),
        }
    }
}

pub(super) fn process_row(value: &mut Value) {
    omit_nulls(value, &["code", "signal"]);
}

pub(super) fn process_status(value: &mut Value) {
    if value.is_array() {
        project_rows(value, process_row);
    } else {
        process_row(value);
    }
}

fn agent_row(value: &mut Value) {
    match value.get("backend").and_then(Value::as_str) {
        Some("acp") => {
            // lastCompleted.result belongs to the external agent, not this row's contract.
            omit_nulls(
                value,
                &["parentId", "deliveryError", "activeRun", "lastCompleted"],
            );
        }
        None | Some("native") => {
            omit_nulls(
                value,
                &[
                    "parentId",
                    "delegationMode",
                    "delegationPreference",
                    "frozenModel",
                    "lastTurn",
                ],
            );
            if let Some(turn) = value.get_mut("lastTurn") {
                omit_nulls(turn, &["elapsedMs", "inputId"]);
            }
            project_model(value.get_mut("frozenModel"));
        }
        _ => {}
    }
}

fn project_model(model: Option<&mut Value>) {
    if let Some(model) = model {
        omit_nulls(model, &["effort"]);
    }
}

fn project_rows(value: &mut Value, project: impl Fn(&mut Value)) {
    if let Some(rows) = value.as_array_mut() {
        for row in rows {
            project(row);
        }
    }
}

fn omit_nulls(value: &mut Value, fields: &[&str]) {
    if let Some(fields_by_name) = value.as_object_mut() {
        for field in fields {
            if fields_by_name.get(*field).is_some_and(Value::is_null) {
                fields_by_name.remove(*field);
            }
        }
    }
}
