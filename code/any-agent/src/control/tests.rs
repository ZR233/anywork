use super::*;
use crate::{
    binding::tests::context,
    model::ModelToolDeclaration,
    tool::{
        ToolControl,
        opaque::{ExecutionMode, ToolCatalogEntry, ToolExposure},
    },
};
use pl_agent_tool::ToolDefinition;
use serde_json::json;
use std::sync::Arc;

#[test]
fn ordinary_report_preserves_text_without_review_or_turn_control() {
    assert!(
        pl_agent_tool::typed::decode_json::<submit_report::SubmitReportInput>(
            r#"{"message":"done","review":null}"#
        )
        .is_err()
    );
    assert!(submit_report::report_output(" \n ".into()).is_err());
    let output = submit_report::report_output("  exact report\n".into()).unwrap();
    assert_eq!(output.data(), Some(&json!("  exact report\n")));
    assert_eq!(output.control(), ToolControl::Continue);
    let questions: request_user_input::AskUserInput = pl_agent_tool::typed::decode_json(
        r#"{"questions":[{"id":"plan_confirmation","header":"Confirm","question":"Proceed?","options":null}]}"#,
    ).unwrap();
    assert_eq!(
        questions.into_questions().unwrap()[0].id,
        "plan_confirmation"
    );
}

#[tokio::test]
async fn discovery_pages_programs_and_rejects_a_cursor_from_another_query() {
    use api::{Api, ApiInput};
    let long_description = format!("{}\n\nComplete details.", "查".repeat(125));
    let tool = |id: &str, name: &str, exposure, execution| {
        let description = if id == "z.lookup" {
            long_description.as_str()
        } else {
            "Look up a value\n\nPass the registered lookup key."
        };
        let input = json!({
            "type":"object",
            "properties":{"value":{"type":"string"}},
            "required":["value"]
        });
        let definition = ToolDefinition::json(name, description, input)
            .unwrap()
            .with_output_schema(json!({"type":"integer"}))
            .unwrap();
        ToolCatalogEntry {
            instance_id: uuid::Uuid::new_v4(),
            document: crate::tool::opaque::ProgramCatalogEntry {
                declaration: Arc::new(ModelToolDeclaration {
                    tool_id: id.into(),
                    definition,
                    allow_programmatic: false,
                    presentation_contract: None,
                }),
                exposure,
                execution,
                documentation: Default::default(),
                group: if id == "z.lookup" { "mcp:z" } else { "builtin" }.into(),
                required_review_report: false,
            },
        }
    };
    let mut context = context();
    context.catalog = Arc::from([
        tool(
            "z.lookup",
            "lookup_z",
            ToolExposure::Program { parallel: false },
            ExecutionMode::Awaited,
        ),
        tool(
            "run_code",
            "run_code",
            ToolExposure::Control,
            ExecutionMode::Spawned,
        ),
        tool(
            "a.lookup",
            "lookup_a",
            ToolExposure::Program { parallel: true },
            ExecutionMode::Spawned,
        ),
    ]);
    let call = |input| Api.execute(input, context.clone());
    let groups = call(ApiInput::default()).await.unwrap();
    assert_eq!(
        groups.data().unwrap(),
        &json!({"groups":{"builtin":1,"mcp:z":1},"nextCursor":null})
    );
    let page = call(ApiInput {
        limit: Some(1),
        ..Default::default()
    })
    .await
    .unwrap();
    let page = page.data().unwrap();
    assert_eq!(page["groups"], json!({"builtin":1}));
    let cursor = page["nextCursor"].as_str().unwrap();
    let last = call(ApiInput {
        cursor: Some(cursor.into()),
        ..Default::default()
    })
    .await
    .unwrap();
    assert_eq!(
        last.data().unwrap(),
        &json!({"groups":{"mcp:z":1},"nextCursor":null})
    );
    let stale = call(ApiInput {
        cursor: Some(cursor.into()),
        group: Some("mcp:z".into()),
        ..Default::default()
    })
    .await
    .unwrap_err();
    assert_eq!(stale.control_error_code(), "stale_cursor");
    let exact = call(ApiInput {
        ids: Some(vec![
            "a.lookup".into(),
            "a.lookup".into(),
            "run_code".into(),
        ]),
        ..Default::default()
    })
    .await
    .unwrap();
    assert_eq!(exact.data().unwrap()["unavailableIds"], json!(["run_code"]));
    let grouped = call(ApiInput {
        group: Some("builtin".into()),
        query: Some("lookup".into()),
        ..Default::default()
    })
    .await
    .unwrap();
    let grouped = &grouped.data().unwrap()["tools"];
    assert_eq!(grouped.as_array().unwrap().len(), 1);
    assert_eq!(grouped[0]["id"], "a.lookup");
    assert_eq!(
        exact.data().unwrap()["tools"][0]["summary"],
        "Look up a value"
    );
    assert_eq!(grouped[0]["returns"], "integer");
    assert!(serde_json::from_value::<ApiInput>(json!({"op":"list"})).is_err());
    for invalid in [
        json!({"full":true}),
        json!({"ids":[]}),
        json!({"group":" "}),
        json!({"ids":["a.lookup"],"limit":3}),
        json!({"query":"look","ids":["a.lookup"]}),
    ] {
        assert!(
            call(serde_json::from_value(invalid).unwrap())
                .await
                .is_err()
        );
    }
    let first = Api
        .execute(
            ApiInput {
                query: Some("lookup".into()),
                cursor: None,
                limit: Some(1),
                ..Default::default()
            },
            context.clone(),
        )
        .await
        .unwrap();
    assert!(first.revealed_tools().is_empty());
    let first = first.data().unwrap();
    assert_eq!(
        first["tools"],
        json!([{
            "id":"a.lookup","name":"lookup_a","summary":"Look up a value\n\nPass the registered lookup key.","returns":"integer",
            "call":r#"tools["lookup_a"](args)"#, "args":"{value: string} (open)",
            "parallel":true, "spawned":true
        }])
    );
    let cursor = first["nextCursor"].as_str().unwrap().to_owned();
    let second = Api
        .execute(
            ApiInput {
                query: Some("lookup".into()),
                cursor: Some(cursor.clone()),
                limit: Some(1),
                ..Default::default()
            },
            context.clone(),
        )
        .await
        .unwrap();
    assert_eq!(second.data().unwrap()["tools"][0]["id"], json!("z.lookup"));
    assert_eq!(
        second.data().unwrap()["tools"][0]["summary"],
        json!(long_description)
    );
    assert_eq!(second.data().unwrap()["nextCursor"], json!(null));
    let error = Api
        .execute(
            ApiInput {
                query: Some("value".into()),
                cursor: Some(cursor),
                limit: Some(1),
                ..Default::default()
            },
            context.clone(),
        )
        .await
        .unwrap_err();
    assert_eq!(error.control_error_code(), "stale_cursor");

    let details = Api
        .execute(
            ApiInput {
                full: true,
                ids: Some(vec![
                    "a.lookup".into(),
                    "run_code".into(),
                    "a.lookup".into(),
                    "z.lookup".into(),
                ]),
                ..Default::default()
            },
            context,
        )
        .await
        .unwrap();
    assert!(details.revealed_tools().is_empty());
    let details = details.data().unwrap();
    assert_eq!(details["tools"].as_array().unwrap().len(), 2);
    assert_eq!(details["unavailableIds"], json!(["run_code"]));
    let lookup = &details["tools"][0];
    assert_eq!(lookup["id"], json!("a.lookup"));
    assert_eq!(lookup["input"]["schema"]["required"], json!(["value"]));
    assert_eq!(lookup["outputSchema"], json!({"type":"integer"}));
    assert_eq!(lookup["parallel"], json!(true));
    assert_eq!(lookup["execution"], json!("spawned"));
    assert_eq!(details["tools"][1]["description"], json!(long_description));
}

#[test]
fn compact_reference_keeps_complex_arguments_in_full_discovery() {
    use crate::tool::{
        documentation::render_resident_reference,
        opaque::{ProgramCatalogEntry, ToolDocumentation},
    };
    use api::{ApiInput, discover};

    let schema = json!({
        "type": "object",
        "required": ["mode"],
        "properties": {"mode": {"oneOf": [{"$ref": "#/$defs/mode"}, {"type": "null"}]}},
        "$defs": {"mode": {"enum": ["one", "two"]}}
    });
    let entries = [
        ToolDefinition::json("typed", "Choose a mode.", schema.clone())
            .unwrap()
            .with_output_schema(json!({"type": "string"}))
            .unwrap(),
        ToolDefinition::text("raw", "Read raw text.").unwrap(),
        ToolDefinition::grammar("patch", "Read a patch.", "lark", "start: \"patch\"").unwrap(),
        ToolDefinition::json("mcp__remote", "Read a remote value.", schema.clone()).unwrap(),
    ]
    .into_iter()
    .enumerate()
    .map(|(index, definition)| {
        let external = index == 3;
        ToolCatalogEntry {
            instance_id: uuid::Uuid::new_v4(),
            document: ProgramCatalogEntry {
                declaration: Arc::new(ModelToolDeclaration {
                    tool_id: definition.name().into(),
                    definition,
                    allow_programmatic: false,
                    presentation_contract: None,
                }),
                exposure: ToolExposure::Program {
                    parallel: index == 0,
                },
                execution: if index == 0 {
                    ExecutionMode::Spawned
                } else {
                    ExecutionMode::Awaited
                },
                documentation: if external {
                    ToolDocumentation::OnDemand
                } else {
                    ToolDocumentation::Resident
                },
                group: "builtin".into(),
                required_review_report: false,
            },
        }
    })
    .collect::<Vec<_>>();

    let result = discover(
        ApiInput {
            full: true,
            ids: Some(
                ["typed", "raw", "patch", "mcp__remote"]
                    .map(str::to_owned)
                    .to_vec(),
            ),
            ..Default::default()
        },
        &entries,
    )
    .unwrap();
    let tools = result.data().unwrap()["tools"].as_array().unwrap();
    assert_eq!(tools[0]["input"]["schema"], schema);
    assert_eq!(tools[0]["outputSchema"], json!({"type": "string"}));
    assert_eq!(tools[0]["call"], r#"tools["typed"](args)"#);
    assert_eq!(tools[0]["execution"], "spawned");
    assert_eq!(tools[0]["parallel"], true);
    assert_eq!(tools[1]["input"], json!({"kind":"text"}));
    assert_eq!(
        tools[2]["input"],
        json!({"kind":"grammar","syntax":"lark","definition":"start: \"patch\""})
    );
    assert_eq!(tools[3]["call"], r#"mcp.call("mcp__remote", json_text)"#);

    let mut catalog = entries
        .iter()
        .map(|entry| entry.document.clone())
        .collect::<Vec<_>>();
    let reference = render_resident_reference(&catalog).unwrap();
    assert!(reference.contains("Complex input; use api with full=true"));
    assert!(reference.contains("returns: string"));
    assert!(reference.contains("execution: spawned; parallel: true"));
    assert!(reference.contains("input: raw text"));
    assert!(reference.contains("input: raw lark grammar\nstart: \"patch\""));
    assert!(!reference.contains("$defs"));
    assert!(!reference.contains("mcp__remote"));
    catalog.reverse();
    assert_eq!(render_resident_reference(&catalog), Some(reference.clone()));
    catalog[0].execution = ExecutionMode::Spawned;
    assert_eq!(render_resident_reference(&catalog), Some(reference));
}

#[test]
fn discovery_matches_multi_token_queries_and_ranks_by_coverage() {
    use api::{ApiInput, discover};
    let entry = |id: &str, group: &str, description: &str| {
        discovery_entry(id, group, description, json!({"type":"object"}))
    };
    let catalog = vec![
        entry(
            "deepseek_web_search",
            "builtin",
            "Search the web through DeepSeek when other configured search tools are unavailable.",
        ),
        entry(
            "deepseek_web_fetch",
            "builtin",
            "Fetch a web page as Markdown through DeepSeek when other extraction tools are unavailable.",
        ),
        entry(
            "read_file",
            "workspace",
            "Read lines from a workspace file.",
        ),
        entry("exec", "workspace", "Run a shell command in the workspace."),
    ];

    let ids = |query: &str| -> Vec<String> {
        let output = discover(
            ApiInput {
                query: Some(query.into()),
                ..Default::default()
            },
            &catalog,
        )
        .unwrap();
        output.data().unwrap()["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|item| item["id"].as_str().unwrap().to_owned())
            .collect()
    };

    assert_eq!(ids("web，search"), ids("web search"));
    assert_eq!(ids("webSearch"), ids("web search"));
    assert_eq!(ids("searches"), ids("search"));
    assert!(ids("sea").is_empty());
    assert_eq!(ids("web web"), ids("web"));
    assert_eq!(ids("web,"), ids("web"));
    // Multi-keyword natural query (e.g. model searching for weather/web/search/fetch tools)
    // matches both DeepSeek web tools and excludes unrelated workspace tools.
    assert_eq!(
        ids("weather web search fetch http"),
        vec!["deepseek_web_search", "deepseek_web_fetch"]
    );

    // Space-separated tokens rank tools matching more distinct tokens ahead of partial matches.
    assert_eq!(
        ids("web search"),
        vec!["deepseek_web_search", "deepseek_web_fetch"]
    );
    assert_eq!(
        ids("web web search"),
        vec!["deepseek_web_search", "deepseek_web_fetch"]
    );

    // Punctuation-separated tokens are also split cleanly.
    assert_eq!(
        ids("web,fetch/search"),
        vec!["deepseek_web_search", "deepseek_web_fetch"]
    );

    // Description terms also participate in ranking.
    assert_eq!(ids("read lines"), vec!["read_file"]);

    // Pure delimiter queries return empty without failing.
    assert!(ids(", / |").is_empty());
}

fn discovery_entry(
    id: &str,
    group: &str,
    description: &str,
    schema: serde_json::Value,
) -> ToolCatalogEntry {
    use crate::tool::opaque::{ProgramCatalogEntry, ToolDocumentation};
    ToolCatalogEntry {
        instance_id: uuid::Uuid::new_v4(),
        document: ProgramCatalogEntry {
            declaration: Arc::new(ModelToolDeclaration {
                tool_id: id.into(),
                definition: ToolDefinition::json(id, description, schema).unwrap(),
                allow_programmatic: false,
                presentation_contract: None,
            }),
            exposure: ToolExposure::Program { parallel: false },
            execution: ExecutionMode::Awaited,
            documentation: ToolDocumentation::OnDemand,
            group: group.into(),
            required_review_report: false,
        },
    }
}

#[test]
fn discovery_ranks_reachable_parameters_and_expands_only_the_best_hits() {
    let mut catalog = vec![discovery_entry(
        "web_search",
        "builtin",
        "Search the web.\n\nCheck sources.",
        json!({
            "type":"object","properties":{"weather":{"type":"array","items":{"$ref":"#/$defs/location"}}},
            "$defs":{
                "location":{"oneOf":[{"type":"object","properties":{"postalCode":{"description":"Forecast region"},"next":{"$ref":"#/$defs/location"}}}]},
                "unused":{"description":"unreachable"}
            }
        }),
    )];
    for i in 0..6 {
        catalog.push(discovery_entry(&format!("mcp__server{i}__web_fetch"), "remote", "Fetch a web page.\n\nExtra details.", json!({
            "type":"object", "properties":{"url":{"type":"string"},"timeout":{"type":"integer"}}, "required":["url"]
        })));
    }
    let search = |q: &str, cursor| {
        let result = api::discover(
            api::ApiInput {
                query: Some(q.into()),
                cursor,
                ..Default::default()
            },
            &catalog,
        )
        .unwrap();
        result.data().unwrap().clone()
    };
    for q in ["weather", "postal code", "forecast", "sources"] {
        assert_eq!(search(q, None)["tools"][0]["id"], "web_search");
    }
    assert_eq!(search("unreachable", None)["tools"], json!([]));
    let q = "weather web search fetch http";
    let first = search(q, None);
    let tools = first["tools"].as_array().unwrap();
    assert_eq!(tools.len(), 6);
    assert_eq!(tools[0]["id"], "web_search");
    assert_eq!(tools[0]["args"], "(weather?)");
    assert!(
        tools[1]["summary"]
            .as_str()
            .unwrap()
            .contains("Extra details.")
    );
    assert!(tools[1]["args"].as_str().unwrap().contains("url: string"));
    assert_eq!(tools[2]["summary"], "Fetch a web page.");
    assert_eq!(tools[2]["args"], "(timeout?, url)");
    let last = search(q, Some(first["nextCursor"].as_str().unwrap().into()));
    assert_eq!(last["tools"][0]["id"], "mcp__server5__web_fetch");
    assert_eq!(last["nextCursor"], json!(null));
}

#[test]
fn discovery_prioritizes_exact_mcp_suffix_and_rejects_incidental_substrings() {
    let entry =
        |name: &str, text: &str| discovery_entry(name, "remote", text, json!({"type":"object"}));
    let catalog = [
        entry("a_reader", "Read a thread. Thread read."),
        entry("mcp__app__threadRead", "Open a conversation."),
        entry("mcp__app__thread", "Open a conversation."),
    ];
    let search = |query: &str| {
        let result = api::discover(
            api::ApiInput {
                query: Some(query.into()),
                ..Default::default()
            },
            &catalog,
        )
        .unwrap();
        result.data().unwrap()["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|tool| tool["id"].as_str().unwrap().to_owned())
            .collect::<Vec<_>>()
    };
    assert_eq!(search("threadread"), ["mcp__app__threadRead"]);
    assert_eq!(search("threadRead")[0], "mcp__app__threadRead");
    assert_eq!(search("read"), ["mcp__app__threadRead", "a_reader"]);
}

#[test]
fn discovery_expands_long_builtin_descriptions_but_bounds_external_mcp_previews() {
    let long_builtin = format!(
        "Run builtin diagnostic.\n\n{}",
        "Detailed builtin rule with verified semantics. "
            .repeat(20)
            .trim_end()
    );
    let long_external = format!(
        "Run external tool.\n\n{}",
        "Verbose third-party explanation text. "
            .repeat(25)
            .trim_end()
    );
    assert!(long_builtin.chars().count() > 600);
    assert!(long_external.chars().count() > 600);

    let catalog = [
        discovery_entry(
            "builtin_diag",
            "workspace",
            &long_builtin,
            json!({"type": "object"}),
        ),
        discovery_entry(
            "mcp__third__diag",
            "mcp:third",
            &long_external,
            json!({"type": "object"}),
        ),
    ];

    let search = api::discover(
        api::ApiInput {
            query: Some("diag".into()),
            ..Default::default()
        },
        &catalog,
    )
    .unwrap();
    let tools = search.data().unwrap()["tools"].as_array().unwrap();
    let builtin = tools
        .iter()
        .find(|t| t["id"] == "builtin_diag")
        .expect("builtin hit");
    let external = tools
        .iter()
        .find(|t| t["id"] == "mcp__third__diag")
        .expect("external hit");
    assert_eq!(builtin["summary"], json!(long_builtin));
    assert_eq!(external["summary"], json!("Run external tool."));

    let full = api::discover(
        api::ApiInput {
            ids: Some(vec!["mcp__third__diag".into()]),
            full: true,
            ..Default::default()
        },
        &catalog,
    )
    .unwrap();
    assert_eq!(
        full.data().unwrap()["tools"][0]["description"],
        json!(long_external)
    );
}
