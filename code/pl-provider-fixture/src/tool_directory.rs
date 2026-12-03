//! Scripted models select missing tools on a separate response, then consume
//! the real next-step declarations/selection receipt without advancing the script.
use std::collections::BTreeMap;

use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};

use crate::{RealtimeToolCall, Reply, lua, responses_tool_calls};

/// Prepare only the model's outgoing calls. No catalog entry is synthesized.
/// Protocol-only fixtures without a discovery declaration retain their wire data.
pub(crate) fn prepare(reply: &mut Reply, body: &Value, scope: &str) -> Result<Option<Reply>> {
    if !lua::declarations(body).any(|tool| tool["name"] == "discover_tools") {
        return Ok(None);
    }
    ensure!(
        lua::has_native_surface(body),
        "Native provider must declare exactly the three control tools"
    );
    let mut calls = BTreeMap::new();
    for frame in frames(reply) {
        if frame["type"] == "response.output_item.done" {
            let item = &frame["item"];
            if item["type"] == "function_call" {
                let id = item["id"].as_str().context("fixture tool item id")?;
                let name = item["name"].as_str().context("fixture tool name")?;
                if matches!(name, "run_code" | "discover_tools" | "task") {
                    continue;
                }
                let input = item["arguments"]
                    .as_str()
                    .context("fixture tool arguments")?;
                calls.insert(
                    id.to_owned(),
                    (name.to_owned(), serde_json::from_str::<Value>(input)?),
                );
            }
        }
    }
    let names = calls
        .values()
        .map(|(name, _)| name.as_str())
        .collect::<Vec<_>>();
    if let Some(selection) = select_missing(body, &names, scope)? {
        return Ok(Some(match reply {
            Reply::WebSocket(_) | Reply::WebSocketScript(_) => match selection {
                Reply::Sse(events) => Reply::WebSocket(events),
                _ => unreachable!("selection uses SSE"),
            },
            _ => selection,
        }));
    }
    let declaration = lua::declarations(body)
        .find(|tool| tool["name"] == "run_code")
        .context("missing run_code declaration")?;
    let custom = declaration["type"] == "custom";
    let source_input =
        custom || declaration["parameters"]["properties"]["input"]["type"] == "string";
    let arguments = calls
        .into_iter()
        .map(|(id, (name, input))| {
            let payload = if source_input {
                let source = lua::program_source(&name, &input);
                if custom {
                    source
                } else {
                    json!({"input": source}).to_string()
                }
            } else {
                // Old protocol-only fixture declarations are migrated separately.
                lua::arguments(&name, &input).to_string()
            };
            (id, (payload, custom))
        })
        .collect::<BTreeMap<_, _>>();
    for frame in frames(reply) {
        rewrite(frame, &arguments);
    }
    Ok(None)
}

pub(crate) fn select_missing(body: &Value, names: &[&str], scope: &str) -> Result<Option<Reply>> {
    let available = lua::catalogue(body);
    let mut missing = names
        .iter()
        .filter(|name| !available.iter().any(|id| id == **name))
        .map(|name| (*name).to_owned())
        .collect::<Vec<_>>();
    missing.sort();
    missing.dedup();
    if !missing.is_empty() {
        let id = format!("fixture-select-{scope}-{}", missing.join("-"));
        ensure!(
            crate::observed_tool_output(body, &id).is_none(),
            "exact selection did not make requested tools callable: {missing:?}"
        );
        let arguments = json!({"ids":missing}).to_string();
        let events = responses_tool_calls(
            &id,
            "fixture-model",
            &[RealtimeToolCall {
                item_id: &id,
                call_id: &id,
                name: "discover_tools",
                arguments,
            }],
        );
        return Ok(Some(Reply::Sse(events)));
    }
    Ok(None)
}

fn frames(reply: &mut Reply) -> Vec<&mut Value> {
    match reply {
        Reply::Sse(events)
        | Reply::WebSocket(events)
        | Reply::PacedEvents { events, .. }
        | Reply::HangingSse(events) => events.iter_mut().collect(),
        Reply::GatedSse { before, after, .. } => before.iter_mut().chain(after).collect(),
        Reply::SegmentedSse { segments, .. } => segments.iter_mut().flatten().collect(),
        Reply::WebSocketScript(actions) => actions
            .iter_mut()
            .filter_map(|action| match action {
                crate::WebSocketAction::Event(frame) => Some(frame),
                _ => None,
            })
            .collect(),
        _ => Vec::new(),
    }
}

fn rewrite(frame: &mut Value, calls: &BTreeMap<String, (String, bool)>) {
    if let Some(item) = frame.get_mut("item")
        && let Some((input, custom)) = item["id"].as_str().and_then(|id| calls.get(id))
    {
        item["name"] = "run_code".into();
        if *custom {
            item["type"] = "custom_tool_call".into();
            if item.get("arguments").is_some() {
                item.as_object_mut().expect("tool item").remove("arguments");
                item["input"] = input.clone().into();
            }
        } else if item.get("arguments").is_some() {
            item["arguments"] = input.clone().into();
        }
    }
    if let Some((input, custom)) = frame["item_id"].as_str().and_then(|id| calls.get(id)) {
        match frame["type"].as_str() {
            Some("response.function_call_arguments.delta") => {
                if *custom {
                    frame["type"] = "response.custom_tool_call_input.delta".into();
                }
                frame["delta"] = input.clone().into();
            }
            Some("response.function_call_arguments.done") => {
                if *custom {
                    frame["type"] = "response.custom_tool_call_input.done".into();
                    frame.as_object_mut().expect("tool frame").remove("arguments");
                    frame["input"] = input.clone().into();
                } else {
                    frame["arguments"] = input.clone().into();
                }
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reply(name: &str, input: Value) -> Reply {
        Reply::Sse(responses_tool_calls(
            "r",
            "fixture-model",
            &[RealtimeToolCall {
                item_id: "item",
                call_id: "call",
                name,
                arguments: input.to_string(),
            }],
        ))
    }

    #[test]
    fn selected_business_call_uses_the_declared_program_wire_shape() -> Result<()> {
        let input = json!({"operation":"hover"});
        let source = lua::program_source("lsp_query", &input);
        for custom in [false, true] {
            let declaration = if custom {
                json!({"type":"custom","name":"run_code","format":{"type":"text"}})
            } else {
                json!({"type":"function","name":"run_code","parameters":{"type":"object","properties":{"input":{"type":"string"}}}})
            };
            let body = json!({"tools":[declaration,{"name":"discover_tools"},{"name":"task"}],"input":[
                {"type":"function_call","name":"discover_tools","call_id":"select","arguments":"{\"ids\":[\"lsp_query\"]}"},
                {"type":"function_call_output","call_id":"select","output":"{\"tools\":[{\"id\":\"lsp_query\",\"name\":\"lsp_query\",\"call\":\"tools.lsp_query(args)\"}],\"unavailableIds\":[]}"}
            ]});
            let mut business = reply("lsp_query", input.clone());
            assert!(prepare(&mut business, &body, "0")?.is_none());
            let events = frames(&mut business);
            let item = &events
                .iter()
                .find(|frame| frame["type"] == "response.output_item.done")
                .unwrap()["item"];
            assert_eq!(item["name"], "run_code");
            assert_eq!(item["call_id"], "call");
            if custom {
                assert_eq!(item["type"], "custom_tool_call");
                assert_eq!(item["input"], source);
                assert!(item.get("arguments").is_none());
                assert!(events.iter().any(|event| event["type"] == "response.custom_tool_call_input.delta" && event["delta"] == source));
            } else {
                assert_eq!(item["type"], "function_call");
                assert_eq!(
                    serde_json::from_str::<Value>(item["arguments"].as_str().unwrap())?,
                    json!({"input":source})
                );
            }
        }
        Ok(())
    }

    #[test]
    fn selection_is_exclusive_and_does_not_emit_business_calls_early() -> Result<()> {
        let body = json!({"tools":[{"name":"run_code"},{"name":"discover_tools"},{"name":"task"}]});
        let mut business = reply("lsp_query", json!({"operation":"hover"}));
        let mut selection = prepare(&mut business, &body, "0")?.context("selection response")?;
        let calls = frames(&mut selection)
            .into_iter()
            .filter(|frame| frame["type"] == "response.output_item.done")
            .map(|frame| frame["item"].clone())
            .collect::<Vec<_>>();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0]["name"], "discover_tools");
        assert_eq!(
            serde_json::from_str::<Value>(calls[0]["arguments"].as_str().unwrap())?,
            json!({"ids":["lsp_query"]})
        );
        Ok(())
    }

    #[test]
    fn native_request_rejects_direct_business_declaration() {
        let body = json!({"tools":[{"name":"run_code"},{"name":"discover_tools"},{"name":"task"},{"type":"custom","name":"apply_patch"}]});
        let mut business = reply("apply_patch", json!("*** Begin Patch"));
        assert!(prepare(&mut business, &body, "0").is_err());
    }

    #[test]
    fn planning_keeps_authored_program_argument_bytes() -> Result<()> {
        let body = json!({"tools":[{"name":"run_code"},{"name":"discover_tools"},{"name":"task"}]});
        let original = crate::replay_tool_arguments();
        let mut reply = Reply::Sse(responses_tool_calls(
            "replay",
            "fixture-model",
            &[RealtimeToolCall {
                name: "run_code",
                arguments: original.clone(),
                item_id: "item",
                call_id: "call",
            }],
        ));
        assert!(prepare(&mut reply, &body, "replay")?.is_none());
        let frames = frames(&mut reply);
        assert!(frames.iter().any(|event| event["type"]
            == "response.function_call_arguments.delta"
            && event["delta"] == original));
        assert!(
            frames
                .iter()
                .any(|event| event["type"] == "response.output_item.done"
                    && event["item"]["arguments"] == original)
        );
        Ok(())
    }

    #[tokio::test]
    async fn discovery_preserves_an_optional_script_step_and_its_business_history() -> Result<()> {
        use crate::{FixtureServer, Protocol, Step};
        let server = FixtureServer::start(vec![
            Step::prompt(
                Protocol::ResponsesHttp,
                "inspect",
                0,
                reply("lsp_query", json!({"operation":"hover"})),
            )
            .optional(),
            Step::tool_output(
                Protocol::ResponsesHttp,
                "call",
                "fixture hover",
                1,
                Reply::Sse(crate::responses_text("done", "done", "fixture-model")),
            ),
        ])
        .await?;
        let result = async {
            let client = reqwest::Client::new();
            let mut body = json!({"stream":true,"tools":[{"type":"function","name":"discover_tools"},{"type":"function","name":"run_code"},{"type":"function","name":"task"}],"input":[{"role":"user","content":"inspect"}]});
            let send = |body: Value| client.post(format!("{}/responses", server.base_url())).json(&body).send();
            let first = send(body.clone()).await?.error_for_status()?.text().await?;
            ensure!(first.contains("discover_tools") && !first.contains("tools["));
            let id = "fixture-select-0-lsp_query";
            body["input"].as_array_mut().unwrap().extend([
                json!({"type":"function_call","name":"discover_tools","call_id":id,"arguments":json!({"ids":["lsp_query"]}).to_string()}),
                json!({"type":"function_call_output","call_id":id,"output":json!({"tools":[{"id":"lsp_query","name":"lsp_query","call":"tools.lsp_query(args)"}],"unavailableIds":[]}).to_string()}),
            ]);
            let second = send(body.clone()).await?.error_for_status()?.text().await?;
            ensure!(second.contains("lsp_query") && second.contains("hover") && second.contains("run_code"));
            body["input"].as_array_mut().unwrap().extend([
                json!({"type":"function_call","name":"run_code","call_id":"call","arguments":lua::arguments("lsp_query", &json!({"operation":"hover"})).to_string()}),
                json!({"type":"function_call_output","call_id":"call","output":crate::tool_running_receipt("call")}),
                crate::test_completion("task:call", "succeeded", "fixture hover"),
            ]);
            let third = send(body).await?.error_for_status()?.text().await?;
            ensure!(third.contains("done"));
            ensure!(server.recorded().len() == 3);
            Ok(())
        }.await;
        let finished = server.finish().await;
        result?;
        finished.map(|_| ())
    }
}
