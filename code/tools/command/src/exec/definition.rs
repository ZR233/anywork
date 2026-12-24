use crate::exec::ExecInput;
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
        // so strict OpenAPI/Gemini/ACP MCP adapters accept `exec`.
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

fn build_definition(mut input_schema: serde_json::Value) -> pl_agent_tool::ToolDefinition {
    for name in ["domain", "cwd", "timeoutMs", "maxOutputBytes"] {
        if let Some(property) = input_schema["properties"][name].as_object_mut() {
            if let Some(serde_json::Value::Array(choices)) = property.remove("anyOf")
                && let Some(choice) = choices.into_iter().find(|choice| choice["type"] != "null")
                && let Some(choice) = choice.as_object()
            {
                property.extend(choice.clone());
            }
            if let Some(serde_json::Value::Array(types)) = property.get("type")
                && let Some(kind) = types.iter().find(|kind| **kind != json!("null")).cloned()
            {
                property.insert("type".into(), kind);
            }
            property.remove("default");
        }
    }
    input_schema["properties"]["timeoutMs"]["minimum"] = json!(1);
    input_schema["properties"]["timeoutMs"]["maximum"] = json!(9_007_199_254_740_991_u64);
    input_schema["properties"]["maxOutputBytes"]["minimum"] = json!(1);
    input_schema["properties"]["maxOutputBytes"]["maximum"] = json!(65_536);
    input_schema["properties"]["purpose"]["minLength"] = json!(1);
    pl_agent_tool::ToolDefinition::json("exec",
        const { pl_agent_tool::checked_tool_description("Shell: read file contents, search, test.\n\nEven read-only commands need shell permission. Both command and purpose are required; purpose must be a nonblank single-line action and goal in the conversation language, not a command copy or predicted result. Returns a process handle. Use proc.wait(pid) for exit status, stdout and stderr. Use proc.ps/read/write/close/kill for process control. Set domain to an authorized Platform domain (default workspace). The pid stays bound to its original domain and connection. Omitted timeoutMs imposes no wall-clock deadline. Use a quoted heredoc (<<'EOF') in POSIX shell to preserve literal dollar signs, backticks and backslashes. Use interactive=true to open a stdin pipe for proc.write. The default starts with stdin closed. Shell pipelines determine the actual final exit code. Nonzero exits and startup failures are returned by proc.wait as process results. Check status before reading code or signal: absent optional fields in proc.wait and proc.ps are Lua nil. A proc.wait observation timeout does not stop the process. Completed effects are never replayed.") },
        input_schema)
        .expect("static tool definition")
        .with_output_schema(json!({"type":"string"}))
        .expect("static output schema")
}

#[cfg(test)]
mod tests {
    use super::*;
    use pl_agent_tool::InputFormat;

    #[test]
    fn exec_definition_for_domains_emits_optional_string_enum() {
        let def = exec_definition_for_domains(["workspace", "host"]);
        assert_eq!(def.name(), "exec");
        assert_eq!(def.output_schema(), Some(&json!({"type":"string"})));
        let InputFormat::JsonSchema(schema) = def.input() else {
            panic!("expected JSON schema");
        };
        let domain = &schema["properties"]["domain"];
        assert_eq!(domain["type"], "string");
        assert_eq!(domain["enum"], json!(["workspace", "host"]));
        assert!(domain.get("anyOf").is_none());
        assert!(domain.get("default").is_none());
        assert!(domain.get("description").is_some());
        assert!(schema["properties"].get("timeoutSeconds").is_none());
        assert!(schema["properties"].get("background").is_none());
        assert_eq!(schema["properties"]["purpose"]["type"], "string");
        assert_eq!(schema["properties"]["purpose"]["minLength"], 1);
        assert!(
            schema["required"]
                .as_array()
                .unwrap()
                .contains(&json!("purpose"))
        );
        assert!(
            !schema["required"]
                .as_array()
                .unwrap()
                .contains(&json!("domain"))
        );
    }
}
