#[path = "../../examples/support/typed_authors.rs"]
mod authors;
use crate::binding_host as host;

use any_agent::tool::{
    ToolOutput,
    opaque::{CallContext, ToolError},
};
use any_agent::{
    context::{ContextContent, ContextSource, OpaquePayload},
    model::DynModelSession,
    thread::AgentHost,
};
use pl_agent_tool::{Tool, ToolHandle};
use pl_tool::binding::{JsonOutputError, prepare_json_tool, prepare_native_tool};
use std::sync::atomic::{AtomicUsize, Ordering};

fn context() -> CallContext {
    CallContext {
        thread_id: "binding".into(),
        turn_id: "turn".into(),
        call_id: "call".into(),
        cancellation: Default::default(),
        extensions: Default::default(),
        catalog: Arc::from([]),
        extension_sequence: 0,
        grant: Default::default(),
        context: Default::default(),
        history_fence: 0,
        model_projection: None,
        tasks: None,
    }
}

#[pl_agent_tool::tool_args]
#[serde(deny_unknown_fields)]
pub struct EmptyArgs {}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EncodingArgs {}

static ENCODING_INPUT_SCHEMAS: AtomicUsize = AtomicUsize::new(0);

impl schemars::JsonSchema for EncodingArgs {
    fn schema_name() -> std::borrow::Cow<'static, str> {
        "EncodingArgs".into()
    }

    fn json_schema(generator: &mut schemars::SchemaGenerator) -> schemars::Schema {
        ENCODING_INPUT_SCHEMAS.fetch_add(1, Ordering::SeqCst);
        EmptyArgs::json_schema(generator)
    }
}

struct EncodingTool {
    calls: Arc<AtomicUsize>,
    encodes: Arc<AtomicUsize>,
    fail: bool,
}

struct Encoded {
    encodes: Arc<AtomicUsize>,
    fail: bool,
}

impl serde::Serialize for Encoded {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.encodes.fetch_add(1, Ordering::SeqCst);
        if self.fail {
            return Err(serde::ser::Error::custom("output cannot be encoded"));
        }
        serializer.serialize_str("verbatim")
    }
}

impl schemars::JsonSchema for Encoded {
    fn schema_name() -> std::borrow::Cow<'static, str> {
        "Encoded".into()
    }
    fn json_schema(generator: &mut schemars::SchemaGenerator) -> schemars::Schema {
        String::json_schema(generator)
    }
}

#[pl_agent_tool::tool(name = "encode")]
impl EncodingTool {
    /// Returns an output whose serialization can be observed independently.
    async fn execute(
        &self,
        _args: EncodingArgs,
        _context: (),
    ) -> Result<Encoded, authors::AddError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        Ok(Encoded {
            encodes: self.encodes.clone(),
            fail: self.fail,
        })
    }
}

#[tokio::test]
async fn json_binding_decodes_before_handler_and_encodes_success_exactly_once() {
    for fail in [false, true] {
        let schemas_before = ENCODING_INPUT_SCHEMAS.load(Ordering::SeqCst);
        let calls = Arc::new(AtomicUsize::new(0));
        let encodes = Arc::new(AtomicUsize::new(0));
        let prepared = prepare_json_tool::<EncodingTool>(|_| (), ToolError::new).unwrap();
        assert!(prepared.definition().output_schema().is_none());
        let prepared = prepared.with_output_schema().unwrap();
        assert!(prepared.definition().output_schema().is_some());
        assert_eq!(
            ENCODING_INPUT_SCHEMAS.load(Ordering::SeqCst),
            schemas_before + 1
        );
        let tool = ToolHandle::new(prepared.attach(EncodingTool {
            calls: calls.clone(),
            encodes: encodes.clone(),
            fail,
        }));
        for input in [
            OpaquePayload::text("{}"),
            OpaquePayload::new("application/json", 1, r#"{"unknown":1}"#).unwrap(),
            OpaquePayload::new("application/json", 1, "{} {}").unwrap(),
        ] {
            let error = tool.execute(input, context()).await.unwrap_err();
            assert!(
                error
                    .source
                    .downcast_ref::<pl_agent_tool::typed::ArgumentError>()
                    .is_some()
            );
        }
        assert_eq!(calls.load(Ordering::SeqCst), 0);
        assert_eq!(encodes.load(Ordering::SeqCst), 0);
        let result = tool
            .execute(
                OpaquePayload::new("application/json", 1, "{}").unwrap(),
                context(),
            )
            .await;
        if fail {
            let error = result.unwrap_err();
            let error = error.source.downcast_ref::<JsonOutputError>().unwrap();
            assert_eq!(error.tool, "encode");
            assert!(error.to_string().contains("returned successfully"));
            assert!(error.to_string().contains("side effects may have occurred"));
            assert!(error.to_string().contains("did not retry"));
            assert!(
                std::error::Error::source(error)
                    .unwrap()
                    .is::<pl_tool::binding::JsonError>()
            );
        } else {
            let output = result.unwrap();

            assert_eq!(output.data().unwrap(), "verbatim");
            assert!(
                matches!(&output.content()[0], ContextContent::Text { text } if text.as_ref() == r#""verbatim""#)
            );
        }
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        assert_eq!(encodes.load(Ordering::SeqCst), 1);
        tool.close().await.unwrap();
        assert_eq!(
            ENCODING_INPUT_SCHEMAS.load(Ordering::SeqCst),
            schemas_before + 1,
            "attaching, decoding, serializing and closing must not regenerate the input schema"
        );
    }
}

struct ObservedFailure {
    fail_close: bool,
    storage_source: Option<Arc<any_agent::thread::cold::ColdStoreError>>,
}

#[derive(Debug, thiserror::Error)]
#[error("native producer failed after observing output")]
struct NativeFailure;

impl ObservedFailure {
    fn failure(&self) -> ToolError {
        match &self.storage_source {
            Some(source) => ToolError::new(any_agent::thread::cold::OutputStorageFault::new(
                any_agent::thread::cold::StorageFaultKind::WriteFailed,
                source.clone(),
            )),
            None => ToolError::new(NativeFailure),
        }
    }
}

#[pl_agent_tool::tool(name = "observed_failure")]
impl ObservedFailure {
    /// Fails after producing facts; these are not successful control proposals.
    async fn execute(
        &self,
        _args: EmptyArgs,
        _context: CallContext,
    ) -> Result<ToolOutput, ToolError> {
        Err(self.failure().with_output(ToolOutput::from_data(
            serde_json::json!("observed before failure"),
            vec![ContextContent::Text {
                text: "delivered before failure".into(),
            }],
        )))
    }

    async fn close(&self) -> Result<(), ToolError> {
        if self.fail_close {
            Err(self.failure())
        } else {
            Ok(())
        }
    }
}

#[tokio::test]
async fn native_errors_keep_source_output_and_close_identity() {
    let source = Arc::new(any_agent::thread::cold::ColdStoreError {
        source: Box::new(NativeFailure),
    });
    let tool = prepare_native_tool::<ObservedFailure>()
        .unwrap()
        .attach(ObservedFailure {
            fail_close: true,
            storage_source: Some(source.clone()),
        });
    let error = tool
        .execute(
            OpaquePayload::new("application/json", 1, "{}").unwrap(),
            context(),
        )
        .await
        .unwrap_err();
    let fault = error
        .source
        .downcast_ref::<any_agent::thread::cold::OutputStorageFault>()
        .unwrap();
    assert!(Arc::ptr_eq(&fault.source, &source));
    let error = tool.close().await.unwrap_err();
    let fault = error
        .source
        .downcast_ref::<any_agent::thread::cold::OutputStorageFault>()
        .unwrap();
    assert!(Arc::ptr_eq(&fault.source, &source));
    let tool = prepare_native_tool::<ObservedFailure>().unwrap();
    let prepared = pl_tool::binding::prepare_registration(
        "native.observed",
        tool.definition(),
        pl_tool::binding::ToolCallPolicy::DirectOnly,
    )
    .unwrap();
    let thread = AgentHost::start(
        "native-observed".into(),
        DynModelSession::new(host::Calls {
            calls: [(
                "run_code".into(),
                format!(
                    "--! wake_ms=-1\n{}",
                    r#"
                    local used_mcp, wrong_api = pcall(mcp.call, "observed_failure", "{}")
                    assert(not used_mcp and wrong_api:find('Call tools["observed_failure"]', 1, true))
                    local ok, err = pcall(function() return tools.observed_failure({}) end)
                    assert(not ok and err.output == 'observed before failure')
                    return 'caught native failure'
                "#
                ),
            )]
            .into(),
            requests: Arc::new(Mutex::new(Vec::new())),
        }),
    )
    .unwrap();
    thread
        .register_tools(host::native_tools(
            pl_tool::lua::LuaTool::new(),
            [
                prepared.attach(ToolHandle::new(tool.attach(ObservedFailure {
                    fail_close: false,
                    storage_source: None,
                }))),
            ],
        ))
        .await
        .unwrap();
    thread.run_turn(host::turn("native")).await.unwrap();
    let effects = thread.effects().await.unwrap();
    let deliveries = effects
        .iter()
        .flat_map(|effect| effect.deliveries.iter())
        .filter(|delivery| delivery.tool_id == "native.observed")
        .collect::<Vec<_>>();
    assert_eq!(deliveries.len(), 1);
    assert_eq!(
        deliveries[0].output.data().unwrap(),
        "observed before failure"
    );
    assert!(
        matches!(&deliveries[0].output.content()[0], ContextContent::Text { text } if text.as_ref() == "delivered before failure")
    );
    thread.close().await.unwrap();
}

use std::sync::{Arc, Mutex};

#[test]
fn host_advertises_programmatic_calling_only_with_policy_and_output_schema() {
    use pl_tool::binding::{ToolCallPolicy, prepare_registration};

    for (policy, has_output, allowed) in [
        (ToolCallPolicy::DirectAndProgrammatic, false, false),
        (ToolCallPolicy::DirectOnly, true, false),
        (ToolCallPolicy::DirectAndProgrammatic, true, true),
    ] {
        let mut tool = prepare_native_tool::<ObservedFailure>().unwrap();
        if has_output {
            tool = tool
                .with_output_schema(serde_json::json!({"type":"string"}))
                .unwrap();
        }
        let definition = tool.definition().clone();
        let registration = prepare_registration("native.observed", &definition, policy)
            .unwrap()
            .attach(ToolHandle::new(tool.attach(ObservedFailure {
                fail_close: false,
                storage_source: None,
            })));
        assert_eq!(registration.declaration().allow_programmatic, allowed);
        assert_eq!(registration.declaration().definition, definition);
    }
}

#[tokio::test]
async fn typed_business_tools_are_discoverable_and_callable_only_through_lua() {
    use any_agent::thread::ToolOutcome;
    use any_agent::tool::opaque::ExecutionMode;
    use serde_json::json;

    let requests = Arc::new(Mutex::new(Vec::new()));
    let thread = AgentHost::start(
        "typed-add".into(),
        DynModelSession::new(host::Calls {
            calls: [
                ("discover_tools".into(), json!({"op":"details","ids":["example.add", "submit_report", "run_code"]}).to_string()),
                ("example.add".into(), r#"{"left":2,"right":3}"#.into()),
                ("run_code".into(), format!("--! wake_ms=-1\n{}", pl_provider_fixture::source_with_args(r#"
                    local sum = tools.add(args)
                    local report = tools.submit_report({message = '# Result\n\nSum = ' .. sum.value})
                    return {value = sum.value, report = report}
                "#, &json!({"left":2,"right":3})))),
            ].into(),
            requests: requests.clone(),
        }),
    ).unwrap();
    let add = authors::register_add(10).unwrap();
    assert_eq!(add.execution_mode(), ExecutionMode::Awaited);
    assert!(add.permits_nesting());
    let lua = pl_tool::lua::LuaTool::new().registration().unwrap();
    assert_eq!(lua.execution_mode(), ExecutionMode::Spawned);
    assert!(!lua.permits_nesting());
    thread
        .register_tools(vec![
            add,
            lua,
            any_agent::control::discover_tools::register().unwrap(),
            any_agent::control::task_control::register().unwrap(),
            any_agent::control::return_control_now::register().unwrap(),
            any_agent::control::wait::register().unwrap(),
            any_agent::control::submit_report::register().unwrap(),
        ])
        .await
        .unwrap();
    let completion = thread.run_turn(host::turn("add")).await.unwrap();
    assert_eq!(completion.model_steps, 4);
    let effects = thread.effects().await.unwrap();
    let find = |id: &'static str| {
        effects
            .iter()
            .flat_map(|effect| effect.deliveries.iter())
            .filter(move |delivery| delivery.tool_id == id)
    };
    let discovery = find("discover_tools")
        .next()
        .unwrap()
        .output
        .data()
        .unwrap();
    assert_eq!(discovery["unavailableIds"], json!(["run_code"]));
    let add = &discovery["tools"][0];
    assert_eq!(add["id"], "example.add");
    assert_eq!(add["name"], "add");
    assert_eq!(add["call"], "tools[\"add\"](args)");
    assert_eq!(add["execution"], "awaited");
    assert_eq!(add["input"]["schema"]["required"], json!(["left", "right"]));
    assert_eq!(
        add["outputSchema"]["properties"]["value"]["type"],
        "integer"
    );
    let report = &discovery["tools"][1];
    assert_eq!(report["id"], "submit_report");
    assert_eq!(report["execution"], "awaited");
    assert_eq!(report["outputSchema"]["type"], "string");

    let context = thread.snapshot().context;
    let direct = context
        .records
        .iter()
        .find(|record| {
            matches!(&record.source,
                ContextSource::ToolResult { tool_id, .. } if tool_id == "example.add"
            )
        })
        .unwrap();
    assert_eq!(direct.tool_data.as_value().unwrap()["notStarted"], true);
    assert_eq!(
        find("example.add")
            .filter(|delivery| matches!(delivery.outcome, ToolOutcome::Succeeded))
            .count(),
        1
    );
    let saved = find("submit_report").next().unwrap();
    assert!(matches!(saved.outcome, ToolOutcome::Succeeded));
    assert_eq!(saved.output.data(), Some(&json!("# Result\n\nSum = 15")));
    assert!(saved.delivered_context.is_empty());
    let [(_, receipt)]: [_; 1] = crate::program_evidence::program_receipts(&context)
        .try_into()
        .unwrap();
    let [report]: [_; 1] = crate::program_evidence::program_reports(&context)
        .try_into()
        .unwrap();
    assert_eq!(report.event["id"], receipt["id"]);
    assert_eq!(report.event["status"], "succeeded");
    let [ContextContent::Text { text }] = report.content else {
        panic!("missing Lua result");
    };
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(text).unwrap(),
        json!({"value":15,"report":"# Result\n\nSum = 15"})
    );
    assert!(requests.lock().unwrap().iter().all(|request| {
        request
            .tools
            .iter()
            .map(|tool| tool.tool_id.as_str())
            .collect::<Vec<_>>()
            == [
                "discover_tools",
                "return_control_now",
                "run_code",
                "task",
                "wait",
            ]
    }));
    thread.close().await.unwrap();
}

fn assert_dynamic_argument_error(error: &ToolError, expected_path: Option<&str>) {
    use pl_agent_tool::typed::{ArgumentError, JsonError};
    let argument = error
        .source
        .downcast_ref::<ArgumentError>()
        .expect("dynamic adapter must retain ArgumentError identity");
    match (argument, expected_path) {
        (ArgumentError::Decode { path, source }, Some(expected)) => {
            assert_eq!(path, expected);
            assert!(source.is_data());
        }
        (ArgumentError::Trailing { source }, None) => assert!(source.is_syntax()),
        _ => panic!("unexpected argument error classification: {argument:?}"),
    }
    assert!(
        std::error::Error::source(argument)
            .unwrap()
            .is::<JsonError>()
    );
}

#[tokio::test]
async fn dynamic_note_adapter_retains_argument_types_paths_and_trailing_source() {
    use pl_tool::session_note::{NoteTool, SessionNoteToolKind};
    let kind = SessionNoteToolKind::Write;
    let definition = pl_tool::thread_catalog::ThreadBuiltin::Note(kind).declaration();
    let tool = NoteTool::new(kind, definition);
    for (raw, path) in [
        (
            r#"{"content":"x","expectedRevision":null}"#,
            Some("expectedRevision"),
        ),
        (r#"{"content":7,"expectedRevision":0}"#, Some("content")),
        (r#"{"content":"x","expectedRevision":0} true"#, None),
    ] {
        let error = tool
            .execute(
                OpaquePayload::new("application/json", 1, raw).unwrap(),
                context(),
            )
            .await
            .unwrap_err();
        assert_dynamic_argument_error(&error, path);
    }
    // The same adapter can produce a real mutation only after successful decoding.
    let output = tool
        .execute(
            OpaquePayload::new(
                "application/json",
                1,
                r#"{"content":"x","expectedRevision":0}"#,
            )
            .unwrap(),
            context(),
        )
        .await
        .unwrap();
    assert_eq!(output.extension_mutations().len(), 1);
    tool.close().await.unwrap();
}

#[derive(Debug)]
struct UnreachableBotHost;

impl pl_tool::bots::BotSessionHost for UnreachableBotHost {
    type Error = std::io::Error;
    type Connection = ();
    type Conversation = ();
    type Message = ();
    type Segment = ();
    type Receipt = ();
    async fn list_bots(&self, _: &str) -> Result<Vec<pl_tool::bots::Bot<()>>, std::io::Error> {
        panic!("argument failure entered a business handler")
    }
    async fn list_conversations(
        &self,
        _: &str,
        _: String,
        _: Option<String>,
        _: Option<u32>,
    ) -> Result<pl_tool::bots::Page<()>, std::io::Error> {
        panic!("argument failure entered a business handler")
    }
    async fn read_messages(
        &self,
        _: &str,
        _: pl_tool::bots::ReadMessages,
    ) -> Result<pl_tool::bots::Page<()>, std::io::Error> {
        panic!("argument failure entered a business handler")
    }
    async fn send_message(
        &self,
        _: &str,
        _: String,
        _: String,
        _: String,
        _: String,
    ) -> Result<pl_tool::bots::Sent<(), ()>, std::io::Error> {
        panic!("argument failure entered a business handler")
    }
}

#[tokio::test]
async fn typed_bot_adapter_rejects_arguments_before_entering_business_handler() {
    let (_, tool) = pl_tool::bots::BotToolKind::ListConversations
        .prepare(Arc::new(UnreachableBotHost), "workspace".into())
        .unwrap();
    for (raw, path) in [
        (r#"{"botId":7}"#, Some("botId")),
        (r#"{"botId":"bot"} true"#, None),
    ] {
        let error = tool
            .execute(
                OpaquePayload::new("application/json", 1, raw).unwrap(),
                context(),
            )
            .await
            .unwrap_err();
        assert_dynamic_argument_error(&error, path);
    }
    tool.close().await.unwrap();
}
