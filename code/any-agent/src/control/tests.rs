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
    use discover_tools::{DiscoverTools, DiscoveryInput};
    let long_description = format!("{}\n\nComplete details.", "查".repeat(125));
    let tool = |id: &str, name: &str, exposure, execution| {
        let description = if id == "z.lookup" {
            long_description.as_str()
        } else {
            "Look up a value\n\nPass the registered lookup key."
        };
        ToolCatalogEntry {
        instance_id: uuid::Uuid::new_v4(),
        document: crate::tool::opaque::ProgramCatalogEntry {
        declaration: Arc::new(ModelToolDeclaration {
            tool_id: id.into(),
            definition: ToolDefinition::json(
                name, description,
                json!({"type":"object","properties":{"value":{"type":"string"}},"required":["value"]}),
            ).unwrap().with_output_schema(json!({"type":"integer"})).unwrap(),
            allow_programmatic: false,
            presentation_contract: None,
        }),
        exposure,
        execution,
        documentation: Default::default(),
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
    let first = DiscoverTools
        .execute(
            DiscoveryInput::List {
                query: None,
                cursor: None,
                limit: Some(1),
            },
            context.clone(),
        )
        .await
        .unwrap();
    assert!(first.revealed_tools().is_empty());
    let first = first.data().unwrap();
    assert_eq!(
        first["tools"],
        json!([{"id":"a.lookup","name":"lookup_a","summary":"Look up a value"}])
    );
    let cursor = first["nextCursor"].as_str().unwrap().to_owned();
    let second = DiscoverTools
        .execute(
            DiscoveryInput::List {
                query: None,
                cursor: Some(cursor.clone()),
                limit: Some(1),
            },
            context.clone(),
        )
        .await
        .unwrap();
    assert_eq!(second.data().unwrap()["tools"][0]["id"], json!("z.lookup"));
    assert_eq!(
        second.data().unwrap()["tools"][0]["summary"],
        json!(format!("{}…", "查".repeat(119)))
    );
    assert_eq!(second.data().unwrap()["nextCursor"], json!(null));
    let error = DiscoverTools
        .execute(
            DiscoveryInput::List {
                query: Some("LOOKUP".into()),
                cursor: Some(cursor),
                limit: Some(1),
            },
            context.clone(),
        )
        .await
        .unwrap_err();
    assert_eq!(error.control_error_code(), "stale_cursor");

    let details = DiscoverTools
        .execute(
            DiscoveryInput::Details {
                ids: vec![
                    "a.lookup".into(),
                    "run_code".into(),
                    "a.lookup".into(),
                    "z.lookup".into(),
                ],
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
fn resident_sdk_preserves_the_same_lua_declarations_as_discovery() {
    use crate::tool::{
        documentation::{on_demand_documentation_digest, render_resident},
        opaque::{ProgramCatalogEntry, ToolDocumentation},
    };
    use discover_tools::{DiscoveryInput, discover};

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
                required_review_report: false,
            },
        }
    })
    .collect::<Vec<_>>();

    let result = discover(
        DiscoveryInput::Details {
            ids: ["typed", "raw", "patch", "mcp__remote"]
                .map(str::to_owned)
                .to_vec(),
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
    let sdk = render_resident(&catalog).unwrap().unwrap();
    let digest = on_demand_documentation_digest(&catalog).unwrap().unwrap();
    let typed_input = sdk
        .lines()
        .find_map(|line| line.strip_prefix("input (json schema): "))
        .unwrap();
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(typed_input).unwrap(),
        schema
    );
    assert!(typed_input.starts_with(r#"{"$defs":"#));
    assert!(sdk.contains(r#"output (json schema): {"type":"string"}"#));
    assert!(sdk.contains("execution: spawned; parallel: true"));
    assert!(sdk.contains("input: raw text"));
    assert!(sdk.contains("input (grammar lark):\nstart: \"patch\""));
    assert!(!sdk.contains("mcp__remote"));
    catalog.reverse();
    assert_eq!(
        render_resident(&catalog).unwrap().as_deref(),
        Some(sdk.as_str())
    );
    assert_eq!(
        on_demand_documentation_digest(&catalog).unwrap().as_deref(),
        Some(digest.as_str())
    );
    catalog[0].execution = ExecutionMode::Spawned;
    assert_ne!(
        on_demand_documentation_digest(&catalog).unwrap().as_deref(),
        Some(digest.as_str())
    );
    assert_eq!(
        render_resident(&catalog).unwrap().as_deref(),
        Some(sdk.as_str())
    );
}
