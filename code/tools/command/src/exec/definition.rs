use crate::{exec::ExecInput, process::input::input_rejection_schema};
use serde_json::json;

pub fn exec_definition() -> pl_agent_tool::ToolDefinition {
    build_definition(pl_agent_tool::typed::input_schema_for::<ExecInput>())
}

/// Declares the command routes offered by a frozen host installation.
pub fn exec_definition_for_domains<'a>(
    domains: impl IntoIterator<Item = &'a str>,
) -> pl_agent_tool::ToolDefinition {
    let mut schema = pl_agent_tool::typed::input_schema_for::<ExecInput>();
    let values: Vec<_> = domains.into_iter().map(serde_json::Value::from).collect();
    if let Some(domain) = schema["properties"]["domain"].as_object_mut() {
        // Emit an optional string enum without `null` or `anyOf` + `default: null`
        // so strict OpenAPI/Gemini/ACP MCP adapters accept `exec_command`.
        domain.remove("anyOf");
        domain.remove("default");
        domain.insert("type".into(), json!("string"));
        if values.is_empty() {
            domain.remove("enum");
        } else {
            domain.insert("enum".into(), values.into());
        }
    }
    build_definition(schema)
}

fn build_definition(input_schema: serde_json::Value) -> pl_agent_tool::ToolDefinition {
    pl_agent_tool::ToolDefinition::json("exec_command",
        "Run a shell command with the selected domain’s OS permissions, including paths outside the workspace. Set domain to an ID from Platform (default workspace, or host when available). Top-level background returns the original taskId; immediately use that same ID for stdin, EOF, wait, cancellation and result retrieval. Startup may still be pending. Independent commands may run concurrently; Lua children wait for completion and reject background=true. Process results return taskId, exitCode, stdout and stderr. Shell pipelines and later commands determine the final exit status. Check stdoutWasTruncated/stderrWasTruncated and read the corresponding stdoutFile/stderrFile with the same execution.domain from outputRoot (its default cwd, selected with cwd omitted or '.'). Failures before capture preserve processStarted and diagnostic. Other execution failures preserve observed output, signal, diagnostic and captureStatus where available; completed effects are not replayed.",
        input_schema)
        .expect("static tool definition")
        .with_output_schema(json!({"oneOf":[{"type":"object","properties":{
            "taskId":{"type":["string","null"]},
            "exitCode":{"type":["integer","null"]},
            "signal":{"type":"integer"},
            "stdout":{"type":"string"},"stderr":{"type":"string"},
            "stdoutWasTruncated":{"type":"boolean"},"stderrWasTruncated":{"type":"boolean"},
            "stdoutOmittedBytes":{"type":["integer","null"]},"stderrOmittedBytes":{"type":["integer","null"]},
            "stdoutTextLossy":{"type":"boolean"},"stderrTextLossy":{"type":"boolean"},
            "stdoutFile":{"type":"string"},"stderrFile":{"type":"string"},"outputRoot":{"type":"string"},
            "execution":execution_schema(),
            "captureStatus":{"type":"string"},"archiveStatus":{"type":"string"},
            "diagnostic":{"type":"object","properties":{
                "code":{"type":"string"},"detail":{"type":"string"},"nextAction":{"type":"string"}
            },"required":["code","detail","nextAction"],"additionalProperties":false}
        },"required":["taskId","exitCode","stdout","stderr"],"additionalProperties":false},
        {"type":"object","properties":{
            "execution":execution_schema(),"taskId":{"type":["string","null"]},"processStarted":{"type":["boolean","null"]},
            "diagnostic":{"type":"object","properties":{
                "code":{"type":"string"},"detail":{"type":"string"},"nextAction":{"type":"string"}
            },"required":["code","detail","nextAction"],"additionalProperties":false}
        },"required":["taskId","processStarted","diagnostic"],"additionalProperties":false},
        {"type":"object","properties":{
            "processStarted":{"const":false},"diagnostic":{"type":"object","properties":{
                "code":{"const":"exec.permission_denied"},"stage":{"const":"authorize"},"detail":{"type":"string"}
            },"required":["code","stage","detail"],"additionalProperties":false}
        },"required":["processStarted","diagnostic"],"additionalProperties":false},
        input_rejection_schema()]}))
        .expect("static output schema")
}

fn execution_schema() -> serde_json::Value {
    json!({"type":"object","properties":{
        "domain":{"type":"string"},"requestedDomain":{"type":"string"},
        "targetLabel":{"type":"string"},"transport":{"type":"string"},
        "cwd":{"type":"string"}
    },"required":["domain","cwd"],"additionalProperties":false})
}

#[cfg(test)]
mod tests {
    use super::*;
    use pl_agent_tool::InputFormat;

    #[test]
    fn exec_definition_for_domains_emits_optional_string_enum() {
        let def = exec_definition_for_domains(["workspace", "host"]);
        let InputFormat::JsonSchema(schema) = def.input() else {
            panic!("expected JSON schema");
        };
        let domain = &schema["properties"]["domain"];
        assert_eq!(domain["type"], "string");
        assert_eq!(domain["enum"], json!(["workspace", "host"]));
        assert!(domain.get("anyOf").is_none());
        assert!(domain.get("default").is_none());
        assert!(domain.get("description").is_some());
        assert!(
            !schema["required"]
                .as_array()
                .unwrap()
                .contains(&json!("domain"))
        );
    }
}
