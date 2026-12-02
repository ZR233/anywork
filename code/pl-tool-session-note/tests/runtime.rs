use std::{num::NonZeroU64, time::Duration};

use any_agent::{
    Agent, CompactionOptions, ModelTarget, TurnOutcome, TurnState,
    model::{HostedTool, HostedWebSearchOptions},
    thread::RuntimeBundle,
};
use pl_provider_fixture::{
    FixtureServer, Protocol, RealtimeToolCall, Reply, Step, responses_text, responses_tool_calls,
};
use pl_tool_session_note::{SessionNoteToolKind, registration};
use pretty_assertions::assert_eq;
use serde_json::{Value, json};

const MODEL: &str = "review-model";
const PROTOCOL: Protocol = Protocol::ResponsesHttp;
const NOTE: &str = "Review finding kept in the session note";
const SUMMARY: &str = "Only the conversation was summarized";

#[tokio::test]
async fn note_survives_compaction_after_same_route_model_update() {
    tokio::time::timeout(Duration::from_secs(15), async {
        let fixture = FixtureServer::start(vec![
            Step::prompt(
                PROTOCOL,
                "Save the review note",
                0,
                note_call(
                    SessionNoteToolKind::Write,
                    "write-note",
                    json!({"expectedRevision": 0, "content": NOTE}),
                ),
            ),
            Step::tool_output(
                PROTOCOL,
                "write-note",
                "written",
                1,
                text_reply("Saved", "saved"),
            ),
            Step::prompt(
                PROTOCOL,
                "Summarize the review discussion\n\nSummarize the preceding conversation for continued work.",
                2,
                text_reply(SUMMARY, "compacted"),
            ),
            Step::prompt(
                PROTOCOL,
                "Read the review note",
                3,
                note_call(SessionNoteToolKind::Read, "read-note", json!({})),
            ),
            Step::tool_output(
                PROTOCOL,
                "read-note",
                NOTE,
                4,
                text_reply("Read", "read"),
            ),
        ])
        .await
        .unwrap();
        let mut route = ModelTarget::openai_with_base_url(
            "fixture-key",
            MODEL,
            Some(fixture.base_url()),
        )
        .resolve()
        .unwrap();
        route.model.extra.capabilities.web_search = true;
        let target = ModelTarget::from_route(route);
        let mut builder = Agent::builder(target.clone());
        for &kind in SessionNoteToolKind::all() {
            builder = builder.register_tool(registration(kind).unwrap());
        }
        let agent = builder.build().await.unwrap();
        let turn = agent.prompt("Save the review note").await.unwrap();
        assert_eq!(turn.state, TurnState::Finished(TurnOutcome::Completed));

        let host = agent.host();
        let before = host.snapshot();
        let model = target
            .runtime_model(
                vec![HostedTool::WebSearch(HostedWebSearchOptions::OpenAi {
                    external_web_access: false,
                    indexed_web_access: None,
                    filters: None,
                    user_location: None,
                    search_context_size: None,
                    search_content_types: None,
                })],
                Some(CompactionOptions::new(
                    NonZeroU64::MAX,
                    "Summarize the review discussion",
                )),
            )
            .unwrap();
        host.apply_runtime_update(RuntimeBundle::model_only(host, &before, model))
            .await
            .unwrap()
            .installed()
            .await
            .unwrap();
        let after = host
            .compact_context(before.context.revision, Default::default())
            .await
            .unwrap();
        assert!(after.revision > before.context.revision);

        let turn = agent.prompt("Read the review note").await.unwrap();
        assert_eq!(turn.state, TurnState::Finished(TurnOutcome::Completed));
        agent.close().await.unwrap();
        let requests = fixture.finish().await.unwrap();
        let hosted_tools = |request: &Value| {
            request["tools"]
                .as_array()
                .unwrap()
                .iter()
                .any(|tool| tool["type"] == "web_search")
        };
        assert_eq!(
            [hosted_tools(&requests[0].body), hosted_tools(&requests[3].body)],
            [false, true],
        );
    })
    .await
    .expect("会话笔记的折叠验证超时");
}

fn note_call(kind: SessionNoteToolKind, id: &str, arguments: Value) -> Reply {
    Reply::Sse(responses_tool_calls(
        id,
        MODEL,
        &[RealtimeToolCall {
            item_id: id,
            call_id: id,
            name: kind.name(),
            arguments: arguments.to_string(),
        }],
    ))
}

fn text_reply(text: &str, id: &str) -> Reply {
    Reply::Sse(responses_text(text, id, MODEL))
}
