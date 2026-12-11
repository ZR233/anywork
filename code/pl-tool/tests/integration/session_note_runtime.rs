use std::{num::NonZeroU64, time::Duration};

use any_agent::{
    Agent, CompactionOptions, ModelTarget, TurnOutcome, TurnState, thread::RuntimeBundle,
};
use pl_provider_fixture::{
    FixtureServer, Protocol, RealtimeToolCall, Reply, Step, responses_text, responses_tool_calls,
};
use pl_tool::lua::LuaTool;
use pl_tool::session_note::{SessionNoteToolKind, registration};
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
        let target = ModelTarget::openai_with_base_url(
            "fixture-key",
            MODEL,
            Some(fixture.base_url()),
        );
        let mut builder = Agent::builder(target.clone())
            .register_tool(LuaTool::new().registration().unwrap());
        for &kind in SessionNoteToolKind::all() {
            builder = builder.register_tool(registration(kind).unwrap());
        }
        let agent = builder.build().await.unwrap();
        let turn = agent.prompt("Save the review note").await.unwrap();
        assert_eq!(turn.state, TurnState::Finished(TurnOutcome::Completed));

        let host = agent.host();
        let before = host.snapshot();
        let model = target
            .runtime_model(Some(CompactionOptions::new(
                    NonZeroU64::MAX,
                    "Summarize the review discussion",
                )))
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
        for index in [0, 1, 3, 4] {
            let mut tool_names = requests[index].body["tools"]
                .as_array()
                .unwrap()
                .iter()
                .map(|tool| tool["name"].as_str().unwrap())
                .collect::<Vec<_>>();
            tool_names.sort_unstable();
            assert_eq!(tool_names, ["discover_tools", "return_control_now", "run_code", "task", "wait"]);
        }
    })
    .await
    .expect("会话笔记的折叠验证超时");
}

fn note_call(kind: SessionNoteToolKind, id: &str, arguments: Value) -> Reply {
    let code = format!("return tools.{}(args)", kind.name());
    Reply::Sse(responses_tool_calls(
        id,
        MODEL,
        &[RealtimeToolCall {
            item_id: id,
            call_id: id,
            name: "run_code",
            arguments: json!({"input": format!("--! wake_ms=-1\n{}", pl_provider_fixture::source_with_args(code, &arguments))}).to_string(),
        }],
    ))
}

fn lua_call(id: &str, source: &str) -> Reply {
    Reply::Sse(responses_tool_calls(
        id,
        MODEL,
        &[RealtimeToolCall {
            item_id: id,
            call_id: id,
            name: "run_code",
            arguments: json!({"input": format!("--! wake_ms=-1\n{source}")}).to_string(),
        }],
    ))
}

#[tokio::test]
async fn lua_pagination_stops_on_nil_rejects_json_null_cursors_and_preserves_json_null() {
    tokio::time::timeout(Duration::from_secs(15), async {
        let pagination_program = r#"--! args=raw
local created = tools.write_session_note({expectedRevision = 0, content = args.initial})
assert(created.status == "written" and created.revision >= 1)

-- Issue #843 original loop pattern on a 3-line single-page note must terminate in 1 read.
local singleReads = 0
local startLine = 1
local singleText = ""
repeat
  singleReads = singleReads + 1
  local page = tools.read_session_note({startLine = startLine, maxLines = 500, expectedRevision = created.revision})
  singleText = singleText .. page.text
  startLine = page.nextStartLine
until startLine == nil or singleReads == 5
assert(singleReads == 1, "expected 1 read for single-page note, got " .. singleReads)
assert(startLine == nil, "expected nil cursor on final page")
assert(singleText == args.initial)

-- Multi-page bounded read must advance strictly and stop at nil.
local patched = tools.apply_session_note_patch({expectedRevision = created.revision, patch = args.patch})
assert(patched.status == "patched" and patched.totalLines == 5)

local unchanged = tools.apply_session_note_patch({expectedRevision = patched.revision, patch = args.noopPatch})
assert(unchanged.status == "unchanged" and unchanged.revision == patched.revision)

local multiReads = 0
local lineCursor = 1
local lines = {}
while true do
  multiReads = multiReads + 1
  local page = tools.read_session_note({startLine = lineCursor, maxLines = 2, expectedRevision = patched.revision})
  lines[#lines + 1] = page.text
  local nextLine = page.nextStartLine
  if nextLine == nil or nextLine == json.null then break end
  assert(type(nextLine) == "number" and nextLine > lineCursor, "read cursor did not advance")
  lineCursor = nextLine
  assert(multiReads < 10, "bounded read guard triggered")
end
assert(multiReads == 3, "expected 3 pages for 5 lines at maxLines=2, got " .. multiReads)

-- Multi-page search must advance strictly and stop at nil.
local searchReads = 0
local searchCursor = nil
local hitCount = 0
while true do
  searchReads = searchReads + 1
  local req = {query = "line-", limit = 2}
  if searchCursor ~= nil then req.cursor = searchCursor end
  local page = tools.search_session_note(req)
  hitCount = hitCount + page.count
  local nextCursor = page.nextCursor
  if nextCursor == nil or nextCursor == json.null then break end
  assert(type(nextCursor) == "string" and nextCursor ~= searchCursor, "search cursor did not advance")
  searchCursor = nextCursor
  assert(searchReads < 10, "bounded search guard triggered")
end
assert(searchReads == 3 and hitCount == 5)

-- Explicit json.null passed as pagination cursor must fail cleanly instead of resetting to page 1.
local okRead, errRead = pcall(tools.read_session_note, {startLine = json.null})
assert(not okRead and errRead.code == "invalid_argument" and errRead.path == "startLine", json.encode(errRead))

local okSearch, errSearch = pcall(tools.search_session_note, {query = "line-", cursor = json.null})
assert(not okSearch and errSearch.code == "invalid_argument" and errSearch.path == "cursor", json.encode(errSearch))

-- Standard json.decode / json.null / array null fidelity remains intact.
local decoded = json.decode('{"v":null,"arr":[1,null,3]}')
assert(decoded.v == json.null and type(decoded.v) == "userdata")
assert(decoded.arr[2] == json.null and decoded.arr[3] == 3)

return {
  singleReads = singleReads,
  multiReads = multiReads,
  searchReads = searchReads,
  hitCount = hitCount,
  unchangedStatus = unchanged.status,
  readNullPath = errRead.path,
  searchNullPath = errSearch.path,
}
--! arg initial
line-1
line-2
line-3
--! arg patch
*** Begin Patch
*** Update File: session-note.md
@@
 line-2
 line-3
+line-4
+line-5
*** End Patch
--! arg noopPatch
*** Begin Patch
*** Update File: session-note.md
@@
-line-5
+line-5
*** End Patch"#;

        let fixture = FixtureServer::start(vec![
            Step::prompt(
                PROTOCOL,
                "Exercise session note Lua pagination",
                0,
                lua_call("exercise-note", pagination_program),
            ),
            Step::tool_output(
                PROTOCOL,
                "exercise-note",
                "\"singleReads\":1",
                1,
                text_reply("Verified", "done"),
            ),
        ])
        .await
        .unwrap();
        let target =
            ModelTarget::openai_with_base_url("fixture-key", MODEL, Some(fixture.base_url()));
        let mut builder = Agent::builder(target)
            .register_tool(LuaTool::new().registration().unwrap());
        for &kind in SessionNoteToolKind::all() {
            builder = builder.register_tool(registration(kind).unwrap());
        }
        let agent = builder.build().await.unwrap();
        let turn = agent
            .prompt("Exercise session note Lua pagination")
            .await
            .unwrap();
        assert_eq!(turn.state, TurnState::Finished(TurnOutcome::Completed));
        agent.close().await.unwrap();
        let requests = fixture.finish().await.unwrap();
        let delivered = serde_json::to_string(&requests[1].body["input"]).unwrap();
        assert!(delivered.contains(r#"\"singleReads\":1"#) || delivered.contains(r#""singleReads":1"#), "{delivered}");
        assert!(delivered.contains(r#"\"multiReads\":3"#) || delivered.contains(r#""multiReads":3"#), "{delivered}");
        assert!(delivered.contains(r#"\"searchReads\":3"#) || delivered.contains(r#""searchReads":3"#), "{delivered}");
        assert!(delivered.contains(r#"\"hitCount\":5"#) || delivered.contains(r#""hitCount":5"#), "{delivered}");
        assert!(delivered.contains(r#"\"unchangedStatus\":\"unchanged\""#) || delivered.contains(r#""unchangedStatus":"unchanged""#), "{delivered}");
        assert!(delivered.contains(r#"\"readNullPath\":\"startLine\""#) || delivered.contains(r#""readNullPath":"startLine""#), "{delivered}");
        assert!(delivered.contains(r#"\"searchNullPath\":\"cursor\""#) || delivered.contains(r#""searchNullPath":"cursor""#), "{delivered}");
    })
    .await
    .expect("session note Lua pagination regression timed out");
}

fn text_reply(text: &str, id: &str) -> Reply {
    Reply::Sse(responses_text(text, id, MODEL))
}
