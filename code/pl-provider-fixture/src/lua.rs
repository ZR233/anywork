//! Consume the model-visible directory; never infer bindings from `exec` prose.
use serde_json::{Value, json};

pub(crate) fn declarations(body: &Value) -> impl Iterator<Item = &Value> {
    body["tools"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|tool| tool.get("function").unwrap_or(tool))
}

/// Names that can actually be called: native declarations plus exact selections
/// acknowledged in committed history. Search candidates do not activate bindings.
pub fn catalogue(body: &Value) -> Vec<String> {
    let mut names = declarations(body)
        .filter_map(|tool| tool["name"].as_str().map(str::to_owned))
        .collect::<Vec<_>>();
    for item in body["input"].as_array().into_iter().flatten() {
        if item["type"] != "function_call" || item["name"] != "discover_tools" {
            continue;
        }
        let Some(id) = item["call_id"].as_str() else {
            continue;
        };
        let Some(arguments) = item["arguments"]
            .as_str()
            .and_then(|text| serde_json::from_str::<Value>(text).ok())
        else {
            continue;
        };
        let Some(ids) = arguments["ids"].as_array() else {
            continue;
        };
        let Some(output) = crate::observed_tool_output(body, id)
            .and_then(|text| serde_json::from_str::<Value>(&text).ok())
        else {
            continue;
        };
        for name in output["tools"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|tool| {
                tool["lua"]["call"]
                    .as_str()
                    .is_some_and(|call| !call.is_empty())
            })
            .filter_map(|tool| tool["id"].as_str())
        {
            if ids.iter().any(|id| id.as_str() == Some(name)) && !names.iter().any(|id| id == name)
            {
                names.push(name.into());
            }
        }
    }
    names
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
        assert!(
            catalogue(body).iter().any(|binding| binding == name),
            "tool {name} was neither declared nor selected"
        );
        ("run_code".into(), arguments(name, input).to_string())
    }
}

/// Keep Lua-only scenarios explicit. Ordinary calls use the native declaration.
pub(crate) fn arguments(name: &str, input: &Value) -> Value {
    if name.starts_with("mcp__") {
        assert!(input.is_object(), "MCP arguments must be a JSON object");
        return json!({
            "code": format!("return mcp.call({}, args_json)", value(&Value::String(name.into()))),
            "args": input,
            "timeoutMs": 600000,
            "maxOutputBytes": 65536
        });
    }
    let (argument, args) = if input.is_string() {
        ("args.text", json!({"text":input}))
    } else {
        ("args", input.clone())
    };
    json!({"code":format!("return tools[{}]({argument})", value(&Value::String(name.into()))),"args":args,"timeoutMs":600000,"maxOutputBytes":65536})
}

pub(crate) fn background_arguments(name: &str, input: &Value) -> Value {
    let mut call = arguments(name, input);
    call["background"] = Value::Bool(true);
    call
}

fn value(input: &Value) -> String {
    let Value::String(value) = input else {
        unreachable!("binding name is text")
    };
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
            {"type":"function_call","name":"discover_tools","call_id":"search","arguments":"{\"query\":\"mcp\"}"},
            {"type":"function_call_output","call_id":"search","output":"{\"candidates\":[{\"id\":\"candidate\",\"summary\":\"read\"}],\"truncated\":false}"}
        ]});
        assert_eq!(catalogue(&body), ["run_code"]);
    }

    #[test]
    fn exact_selection_requires_a_committed_matching_receipt() {
        let mut body = json!({"tools":[{"type":"function","name":"run_code"}],"input":[
            {"type":"function_call","name":"discover_tools","call_id":"select","arguments":"{\"ids\":[\"lsp_query\"]}"},
            {"type":"function_call_output","call_id":"select","output":"{\"tools\":[{\"id\":\"lsp_query\",\"lua\":{\"call\":\"tools.lsp_query(args)\"}},{\"id\":\"unrequested\",\"lua\":{\"call\":\"tools.unrequested(args)\"}}],\"unavailableIds\":[]}"}
        ]});
        assert_eq!(catalogue(&body), ["run_code", "lsp_query"]);
        let (name, input) = invocation(&body, "lsp_query", &json!({"operation":"hover"}));
        assert_eq!(name, "run_code");
        assert_eq!(
            serde_json::from_str::<Value>(&input).unwrap()["args"]["operation"],
            "hover"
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
            arguments("apply_patch", &json!(patch))["args"]["text"],
            patch
        );
    }
}
