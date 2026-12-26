//! Consume the model-visible directory; never infer bindings from `exec` prose.
use serde_json::{Value, json};

pub(crate) fn declarations(body: &Value) -> impl Iterator<Item = &Value> {
    body["tools"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|tool| tool.get("function").unwrap_or(tool))
}

pub(crate) fn has_native_surface(body: &Value) -> bool {
    let mut names = declarations(body)
        .map(|tool| tool["name"].as_str().unwrap_or_default())
        .collect::<Vec<_>>();
    names.sort_unstable();
    names == ["api", "return_control_now", "run_code", "task", "wait"]
}

/// Control names plus the current resident SDK and committed on-demand declarations.
/// Discovery describes an existing binding and never declares a model tool.
pub fn catalogue(body: &Value) -> Vec<String> {
    let mut names = declarations(body)
        .filter_map(|tool| tool["name"].as_str().map(str::to_owned))
        .collect::<Vec<_>>();
    let mut selected = std::collections::BTreeMap::new();
    for (id, arguments) in discovery_calls(body) {
        let Some(ids) = arguments["ids"].as_array() else {
            continue;
        };
        let Some(output) = crate::observed_tool_output(body, id)
            .and_then(|text| serde_json::from_str::<Value>(&text).ok())
        else {
            continue;
        };
        if let Some(unavailable) = output["unavailableIds"].as_array() {
            for id in unavailable
                .iter()
                .filter(|id| ids.contains(id))
                .filter_map(Value::as_str)
            {
                selected.remove(id);
            }
        }
        for tool in output["tools"].as_array().into_iter().flatten() {
            let (Some(id), Some(name), Some(call)) = (
                tool["id"].as_str(),
                tool["name"].as_str(),
                tool["call"].as_str(),
            ) else {
                continue;
            };
            if !call.is_empty() && ids.iter().any(|requested| requested.as_str() == Some(id)) {
                selected.insert(id.to_owned(), name.to_owned());
            }
        }
    }
    names.extend(resident_ids(body).map(str::to_owned));
    for (id, name) in selected {
        for binding in [id, name] {
            if !names.contains(&binding) {
                names.push(binding);
            }
        }
    }
    names
}

fn resident_ids(body: &Value) -> impl Iterator<Item = &str> {
    const FACT: &str = "[当前宿主事实：studio.native.tool_sdk.resident]";
    let snapshot = crate::request_items(body)
        .into_iter()
        .flatten()
        .rev()
        .find(|item| crate::user_text(item).is_some_and(|text| text.starts_with(FACT)));
    let reference = snapshot
        .and_then(|item| {
            let content = &item["content"];
            content
                .as_str()
                .or_else(|| content.get(1)?.get("text")?.as_str())
        })
        .unwrap_or_default();
    let lines = reference.lines();
    lines.clone().zip(lines.skip(1)).filter_map(|(line, next)| {
        let id = line.strip_prefix("id: ")?;
        next.starts_with("call: tools[").then_some(id)
    })
}

fn discovery_calls(body: &Value) -> impl Iterator<Item = (&str, Value)> {
    crate::request_items(body)
        .into_iter()
        .flatten()
        .flat_map(|item| {
            let response = (item["type"] == "function_call").then_some(item);
            response
                .into_iter()
                .chain(item["tool_calls"].as_array().into_iter().flatten())
        })
        .filter_map(|call| {
            let definition = call.get("function").unwrap_or(call);
            if definition["name"] != "api" {
                return None;
            }
            Some((
                call.get("call_id").or_else(|| call.get("id"))?.as_str()?,
                serde_json::from_str(definition["arguments"].as_str()?).ok()?,
            ))
        })
}

pub(crate) fn invocation(body: &Value, name: &str, input: &Value) -> (String, String) {
    if let Some(tool) = declarations(body).find(|tool| tool["name"] == name) {
        let arguments = if tool["type"] == "custom" {
            input
                .as_str()
                .expect("custom tool requires literal text")
                .to_owned()
        } else if input.is_string() && tool["parameters"]["properties"]["input"]["type"] == "string"
        {
            json!({"input":input}).to_string()
        } else {
            input.to_string()
        };
        (name.into(), arguments)
    } else {
        (
            "run_code".into(),
            function_input(&program_source(name, input)),
        )
    }
}

/// Generates a complete model-facing Lua source for scripted business calls.
/// JSON serialization here belongs to the fixture, not the model or the host.
pub fn program_source(name: &str, input: &Value) -> String {
    let binding = lua_string(name);
    let call = if name.starts_with("mcp__") {
        assert!(input.is_object(), "MCP arguments must be a JSON object");
        let payload = lua_string(&input.to_string());
        format!("return mcp.call({binding}, {payload})")
    } else {
        let argument = if input.is_string() {
            lua_string(input.as_str().expect("text input"))
        } else {
            let payload = lua_string(&input.to_string());
            format!("json.decode({payload})")
        };
        if name == "exec" {
            format!("return proc.wait(tools.exec({argument}))")
        } else {
            format!("return tools[{binding}]({argument})")
        }
    };
    format!("--! wake_ms=-1\n--! max_output_bytes=65536\n{call}")
}

/// Inverse of the object argument encoding in `program_source` for fixture
/// business calls. The caller verifies the entire regenerated Program, including
/// the binding and directives, before accepting any recorded output.
pub(crate) fn program_object_arguments(source: &str) -> anyhow::Result<Value> {
    let (_, payload) = source
        .split_once("](json.decode(")
        .ok_or_else(|| anyhow::anyhow!("expected a fixture SDK object call"))?;
    let quoted = payload
        .strip_suffix("))")
        .ok_or_else(|| anyhow::anyhow!("incomplete fixture SDK call"))?;
    let json: String = serde_json::from_str(quoted)?;
    let arguments: Value = serde_json::from_str(&json)?;
    anyhow::ensure!(arguments.is_object(), "expected SDK object arguments");
    Ok(arguments)
}

pub(crate) fn expected_failure_source(name: &str, args: &Value) -> String {
    let binding = lua_string(name);
    source_with_args(
        format!(
            "local ok, err = pcall(tools[{binding}], args); assert(not ok); return tostring(err)"
        ),
        args,
    )
}

/// Embed data in the fixture source as an ordinary Lua local.
pub fn source_with_args(source: impl AsRef<str>, args: &Value) -> String {
    let json_args = lua_string(&args.to_string());
    format!("local args = json.decode({json_args})\n{}", source.as_ref())
}

pub(crate) fn function_input(source: &str) -> String {
    json!({"input":source}).to_string()
}

pub(crate) fn program_input(name: &str, args: &Value) -> Value {
    json!({"input":program_source(name, args)})
}

pub fn lua_string(value: &str) -> String {
    let mut quoted = String::from("\"");
    for character in value.chars() {
        match character {
            '\\' => quoted.push_str("\\\\"),
            '"' => quoted.push_str("\\\""),
            character if character.is_control() && (character as u32) < 128 => {
                quoted.push_str(&format!("\\{:03}", character as u32));
            }
            character => quoted.push(character),
        }
    }
    quoted.push('"');
    quoted
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prose_and_search_candidates_are_not_callable_bindings() {
        let body = json!({"tools":[{"name":"run_code","description":"tools[\"invented\"](args)"}],"input":[
            {"type":"function_call","name":"api","call_id":"search","arguments":"{\"query\":\"mcp\"}"},
            {"type":"function_call_output","call_id":"search","output":"{\"candidates\":[{\"id\":\"candidate\",\"summary\":\"read\"}],\"truncated\":false}"}
        ]});
        assert_eq!(catalogue(&body), ["run_code"]);
    }

    #[test]
    fn only_the_latest_resident_fact_supplies_bindings() {
        let mut body = json!({"tools":[{"name":"run_code"}],"input":[
            {"role":"user","content":[
                {"type":"input_text","text":"[当前宿主事实：studio.native.tool_sdk.resident]\n"},
                {"type":"input_text","text":"Current Lua SDK\n\nid: exec\ncall: tools[\"exec\"](args)\n"}
            ]},
            {"role":"user","content":"id: invented\ncall: tools[\"invented\"](args)"},
        ]});
        assert_eq!(catalogue(&body), ["run_code", "exec"]);
        body["input"].as_array_mut().unwrap().push(json!({
            "role":"user",
            "content":[
                {"type":"input_text","text":"[当前宿主事实：studio.native.tool_sdk.resident]\n"},
                {"type":"input_text","text":"This source has no active facts."}
            ]
        }));
        assert_eq!(catalogue(&body), ["run_code"]);
    }

    #[test]
    fn exact_selection_requires_a_committed_matching_receipt() {
        let mut body = json!({"tools":[{"type":"function","name":"run_code"}],"input":[
            {"type":"function_call","name":"api","call_id":"select","arguments":"{\"full\":true,\"ids\":[\"lsp_query\"]}"},
            {"type":"function_call_output","call_id":"select","output":"{\"tools\":[{\"id\":\"lsp_query\",\"name\":\"lsp_query\",\"call\":\"tools.lsp_query(args)\"},{\"id\":\"unrequested\",\"name\":\"unrequested\",\"call\":\"tools.unrequested(args)\"}],\"unavailableIds\":[]}"}
        ]});
        assert_eq!(catalogue(&body), ["run_code", "lsp_query"]);
        let (name, input) = invocation(&body, "lsp_query", &json!({"operation":"hover"}));
        assert_eq!(name, "run_code");
        assert_eq!(
            serde_json::from_str::<Value>(&input).unwrap(),
            json!({"input":program_source("lsp_query", &json!({"operation":"hover"}))})
        );
        body["input"][1]["call_id"] = json!("other");
        assert_eq!(catalogue(&body), ["run_code"]);
    }

    #[test]
    fn function_projection_uses_its_declared_input_wrapper() {
        let body = json!({"tools":[{"type":"function","name":"apply_patch","parameters":{"type":"object","properties":{"input":{"type":"string"}},"required":["input"],"additionalProperties":false}}]});
        let patch = "*** Begin Patch\n*** Add File: a.sh\n+echo `$HOME` $(pwd)\n*** End Patch";
        let (name, input) = invocation(&body, "apply_patch", &json!(patch));
        assert_eq!(name, "apply_patch");
        assert_eq!(
            serde_json::from_str::<Value>(&input).unwrap(),
            json!({"input":patch})
        );
    }

    #[test]
    fn custom_patch_preserves_shell_syntax_and_newlines() {
        let body = json!({"tools":[{"type":"custom","name":"apply_patch"}]});
        let patch = "*** Begin Patch\n*** Add File: script.sh\n+echo \"$HOME `pwd` $(date)\"\n*** End Patch";
        assert_eq!(
            invocation(&body, "apply_patch", &json!(patch)),
            ("apply_patch".into(), patch.into())
        );
        assert_eq!(
            program_source("apply_patch", &json!(patch)),
            format!(
                "--! wake_ms=-1\n--! max_output_bytes=65536\nreturn tools[\"apply_patch\"]({})",
                lua_string(patch)
            )
        );
    }
}
