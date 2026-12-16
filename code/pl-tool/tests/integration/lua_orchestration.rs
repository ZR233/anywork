use crate::binding_host as host;
use any_agent::{
    context::{ContextContent, OpaquePayload},
    model::{DynModelSession, ModelFactory, ModelSession},
    thread::{
        AgentHost, HistoryExport, ThreadEffectBatch, ToolDeliveryTarget, UsageSummary,
        cold::{ColdStoreError, StorageIdleStatus, StoragePressure},
        history_sink::{HistorySink, HistorySinkHandle},
    },
    tool::{
        ToolOutput,
        opaque::{CallContext, ToolError, ToolExposure},
    },
};
use pl_agent_tool::{Tool, ToolDefinition, ToolHandle};
use pl_model::{
    model::{ModelDefinition, ModelTransportProfile},
    protocol::providers::openai::compatible_endpoint,
    runtime::{ThreadModel, new_with_account_id},
};
use pl_provider_fixture::{
    FixtureServer, Protocol, RealtimeToolCall, Reply, Step, responses_text, responses_tool_calls,
};
use pl_tool::binding::{ToolCallPolicy, prepare_registration};
use serde_json::{Value, json};
use std::{
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};
use tokio::sync::Barrier;

struct Child {
    definition: ToolDefinition,
    calls: Arc<AtomicUsize>,
    fail: bool,
}

fn image_reference(id: &str) -> any_agent::context::ResourceReference {
    any_agent::context::ResourceReference::new(id.into(), 0, "image/png".into()).unwrap()
}

fn declared_image(id: &str) -> ContextContent {
    pl_model::runtime::attachment_content(
        image_reference(id),
        pl_model::completion::AttachmentModality::Image,
    )
    .unwrap()
}

#[derive(Debug)]
struct Policy {
    denied: bool,
}
impl any_agent::tool::execution_policy::ExecutionPolicy for Policy {
    async fn authorize(
        &self,
        _input: &OpaquePayload,
        _context: &CallContext,
    ) -> Result<any_agent::tool::execution_policy::ExecutionGrant, ToolError> {
        if self.denied {
            Err(ToolError::new(std::io::Error::other("host policy denied")))
        } else {
            Ok(Default::default())
        }
    }
}

struct Projected(host::Calls);
impl ModelSession for Projected {
    async fn prepare(
        &mut self,
        request: any_agent::model::ModelRequest,
    ) -> Result<any_agent::model::PreparedModelCall, any_agent::model::ModelError> {
        assert!(
            request
                .solo_tool_ids
                .iter()
                .all(|id| request.tools.iter().any(|tool| &tool.tool_id == id)),
            "nested scheduling must not refer to an undeclared model tool"
        );
        self.0
            .prepare(request)
            .await
            .map(|call| call.with_tool_projection(OpaquePayload::text("frozen image capabilities")))
    }
    async fn close(&mut self) -> Result<(), any_agent::model::ModelError> {
        self.0.close().await
    }
}
impl Tool for Child {
    type Input = OpaquePayload;
    type Context = CallContext;
    type Output = ToolOutput;
    type Error = ToolError;
    fn definition(&self) -> &ToolDefinition {
        &self.definition
    }
    async fn execute(
        &self,
        input: OpaquePayload,
        context: CallContext,
    ) -> Result<ToolOutput, ToolError> {
        assert_eq!(input.content(), "{\"n\":7}");
        if context.thread_id == "lua-test" {
            assert_eq!(
                context.model_projection.as_ref().unwrap().content(),
                "frozen image capabilities"
            );
            assert!(
                !serde_json::to_string(&context.context)
                    .unwrap()
                    .contains("PRIVATE_INTERMEDIATE")
            );
        }
        self.calls.fetch_add(1, Ordering::SeqCst);
        let data = json!({"selected":7,"hidden":"PRIVATE_INTERMEDIATE","reference":"PLAIN_IMAGE"});
        let output = ToolOutput::from_data(
            data.clone(),
            vec![
                ContextContent::Text {
                    text: data.to_string().into(),
                },
                declared_image("LUA_IMAGE"),
                ContextContent::Resource {
                    reference: image_reference("PLAIN_IMAGE"),
                },
            ],
        );
        if self.fail {
            Err(ToolError::new(std::io::Error::other("child failed")).with_output(output))
        } else {
            Ok(output)
        }
    }
}

#[derive(Debug, Clone, Default)]
struct RecordingSink(Arc<Mutex<Vec<Arc<HistoryExport>>>>);

impl HistorySink for RecordingSink {
    fn fold_usage(&self, summary: &mut UsageSummary, effect: &ThreadEffectBatch) {
        let _ = (summary, effect);
    }

    fn reserve_observed_item(&self, _: &str, _: &str, _: &str) -> Result<(), ColdStoreError> {
        Ok(())
    }

    fn reserve_operation_output(&self, _: &str, _: &str, max: u64) -> Result<u64, ColdStoreError> {
        Ok(max)
    }

    fn charge_operation_output(&self, _: &str, _: &str, _: u64) -> Result<(), ColdStoreError> {
        Ok(())
    }

    fn release_operation_output(&self, _: &str, _: &str) {}

    fn pressure(&self, _: &str) -> StoragePressure {
        StoragePressure::default()
    }

    fn idle_status(&self, thread_id: &str) -> StorageIdleStatus {
        StorageIdleStatus {
            pressure: self.pressure(thread_id),
            reclaimable_thread_bytes: None,
        }
    }

    fn subscribe_pressure(&self, _: &str) -> Option<tokio::sync::watch::Receiver<()>> {
        None
    }

    fn admit(&self, _: &str, write: Arc<HistoryExport>) -> Result<(), ColdStoreError> {
        self.0.lock().unwrap().push(write);
        Ok(())
    }
}

#[tokio::test]
async fn real_thread_retains_nested_originals_without_putting_them_into_model_history() {
    for (fail, denied, select_reference, full_return) in [
        (false, false, false, false),
        (false, false, true, false),
        (false, false, true, true),
        (true, false, false, false),
        (false, true, false, false),
    ] {
        let expected_calls = if denied { 0 } else { 3 };
        let sink = RecordingSink::default();
        let calls = Arc::new(AtomicUsize::new(0));
        let requests = Arc::new(Mutex::new(Vec::new()));
        let code = if fail || denied {
            "local function child() local ok,err=pcall(function() return tools.child(args) end); assert(not ok); if err.output then assert(err.output.reference=='PLAIN_IMAGE') end end; parallel({child,child,child}); return 'handled'".to_owned()
        } else if full_return {
            "local function child() return tools.child(args) end; return parallel({child,child,child})".to_owned()
        } else {
            let selection = if select_reference {
                "reference"
            } else {
                "selected"
            };
            format!(
                "local r=parallel({{function() return tools.child(args) end,function() return tools.child(args) end,function() return tools.child(args) end}}); return r[1].{selection}"
            )
        };
        let model = host::Calls {
            calls: std::collections::VecDeque::from([(
                "run_code".into(),
                pl_provider_fixture::source_with_args(code, &json!({"n":7})),
            )]),
            requests: requests.clone(),
        };
        let thread =
            AgentHost::start("lua-test".into(), DynModelSession::new(Projected(model))).unwrap();
        thread
            .attach_history(HistorySinkHandle::new(sink.clone()))
            .await
            .unwrap();
        let definition = ToolDefinition::json(
            "child",
            "Test child",
            json!({"type":"object","properties":{"n":{"type":"integer"}},"required":["n"]}),
        )
        .unwrap();
        let child = prepare_registration("child", &definition, ToolCallPolicy::DirectOnly)
            .unwrap()
            .attach(ToolHandle::new(Child {
                definition,
                calls: calls.clone(),
                fail,
            }))
            .with_execution_policy(
                any_agent::tool::execution_policy::ExecutionPolicyHandle::new(Policy { denied }),
            )
            .with_exposure(ToolExposure::Program { parallel: true });
        thread.register_tools(lua_tools([child])).await.unwrap();
        tokio::time::timeout(
            std::time::Duration::from_secs(5),
            thread.run_turn(host::turn("turn")),
        )
        .await
        .expect("nested dispatch must not deadlock")
        .unwrap();
        thread.flush().await.unwrap();
        let current = thread
            .capture_current(tokio_util::sync::CancellationToken::new())
            .await
            .unwrap();
        thread.close().await.unwrap();
        let exports = sink.0.lock().unwrap().clone();
        let deliveries: Vec<_> = exports
            .iter()
            .flat_map(|export| export.effect.deliveries.iter().cloned())
            .collect();
        let child = deliveries
            .iter()
            .find(|delivery| delivery.tool_id == "child")
            .expect("nested call retained");
        let parent = deliveries
            .iter()
            .find(|delivery| delivery.tool_id == "run_code")
            .unwrap();
        assert!(pl_tool::lua::saved_forwarded_call_ids(parent.output.details()).is_empty());
        assert!(
            matches!(&child.target,ToolDeliveryTarget::Nested{parent_call_id} if parent_call_id==&parent.call_id)
        );
        assert!(child.delivered_context.is_empty());
        if denied {
            assert!(child.output.data().is_none());
            assert!(
                matches!(&child.outcome, any_agent::thread::ToolOutcome::Failed(error)
                if error.to_string().contains("host policy denied"))
            );
        } else {
            assert_eq!(
                child.output.data().unwrap()["hidden"],
                "PRIVATE_INTERMEDIATE"
            );
            assert!(
                child
                    .output
                    .content()
                    .iter()
                    .any(|part| matches!(part, ContextContent::Media { .. }))
            );
        }
        let call_id = child.call_id.clone();
        let serialized = serde_json::to_string(
            &requests
                .lock()
                .unwrap()
                .iter()
                .map(|request| &request.context)
                .collect::<Vec<_>>(),
        )
        .unwrap();
        assert_eq!(serialized.contains("PRIVATE_INTERMEDIATE"), full_return);
        assert_eq!(serialized.contains("LUA_IMAGE"), !fail && !denied);
        assert_eq!(parent.output.content().iter().any(|part| matches!(part, ContextContent::Resource { reference } if reference.id() == "PLAIN_IMAGE")), select_reference);
        assert_eq!(
            deliveries
                .iter()
                .filter(|delivery| delivery.tool_id == "child")
                .count(),
            3
        );
        assert_eq!(calls.load(Ordering::SeqCst), expected_calls);
        let saved_task = exports
            .iter()
            .flat_map(|export| export.effect.tasks.iter())
            .find(|task| task.call_id == call_id)
            .cloned()
            .expect("nested task exported");
        assert!(saved_task.parent_call_id.is_some());
        assert_eq!(
            saved_task.invocation.unwrap().arguments.content(),
            "{\"n\":7}"
        );
        assert_eq!(
            calls.load(Ordering::SeqCst),
            expected_calls,
            "cold reads must not replay tools"
        );
        let resumed = AgentHost::restore_current(current, None).unwrap();
        resumed.register_tools(lua_tools([])).await.unwrap();
        resumed.flush().await.unwrap();
        resumed.close().await.unwrap();
        assert_eq!(
            calls.load(Ordering::SeqCst),
            expected_calls,
            "restoring the owner must not replay child commands"
        );
    }
}

fn lua_tools(
    business_tools: impl IntoIterator<Item = any_agent::tool::opaque::Registration>,
) -> Vec<any_agent::tool::opaque::Registration> {
    host::native_tools(pl_tool::lua::LuaTool::new(), business_tools)
}

#[tokio::test]
async fn run_code_propagates_any_tools_typed_failure_to_the_program_receipt() {
    #[derive(serde::Deserialize, schemars::JsonSchema)]
    struct Input {
        values: Vec<u32>,
    }

    struct CheckFixture(ToolDefinition);
    impl Tool for CheckFixture {
        type Input = OpaquePayload;
        type Context = CallContext;
        type Output = ToolOutput;
        type Error = ToolError;
        fn definition(&self) -> &ToolDefinition {
            &self.0
        }
        async fn execute(
            &self,
            input: OpaquePayload,
            _: CallContext,
        ) -> Result<ToolOutput, ToolError> {
            let input: Input =
                pl_agent_tool::typed::decode_json(input.content()).map_err(ToolError::new)?;
            Ok(ToolOutput::json(json!({"count":input.values.len()})))
        }
    }

    let definition = ToolDefinition::json(
        "check_fixture",
        "Check the fixture values.",
        pl_agent_tool::typed::input_schema_for::<Input>(),
    )
    .unwrap();
    let tool = prepare_registration("check_fixture", &definition, ToolCallPolicy::DirectOnly)
        .unwrap()
        .attach(ToolHandle::new(CheckFixture(definition)));
    let requests = Arc::new(Mutex::new(Vec::new()));
    let thread = AgentHost::start(
        "lua-error-propagation".into(),
        DynModelSession::new(host::Calls {
            calls: [(
                "run_code".into(),
                "print(string.rep('x', 40000))\nlocal values = {1, 'wrong type'}\nlocal result = tools.check_fixture{values=values}\nreturn result".into(),
            )]
            .into(),
            requests,
        }),
    )
    .unwrap();
    thread.register_tools(lua_tools([tool])).await.unwrap();
    thread
        .run_turn(host::turn("check typed errors"))
        .await
        .unwrap();
    let effects = thread.effects().await.unwrap();
    let snapshot = thread.snapshot();
    thread.close().await.unwrap();

    let [report]: [_; 1] = crate::program_evidence::program_reports(&snapshot.context)
        .try_into()
        .unwrap();
    assert_eq!(report.event["status"], "failed");
    let output = report
        .content
        .iter()
        .filter_map(|item| match item {
            ContextContent::Text { text } => Some(text.as_ref()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n");
    for expected in [
        "check_fixture",
        "values[1]",
        "line 3",
        "declared input schema",
    ] {
        assert!(output.contains(expected), "{output}");
    }
    let program = effects
        .iter()
        .flat_map(|effect| effect.deliveries.iter())
        .find(|delivery| delivery.tool_id == "run_code")
        .unwrap();
    let diagnostic = &program.output.data().unwrap()["diagnostic"];
    assert_eq!(diagnostic["tool"], "check_fixture");
    assert_eq!(diagnostic["code"], "invalid_argument");
    assert_eq!(diagnostic["path"], "values[1]");
    assert_eq!(diagnostic["line"], 3);
    assert!(
        diagnostic["message"]
            .as_str()
            .unwrap()
            .contains("invalid type")
    );
    assert!(
        diagnostic["suggestion"]
            .as_str()
            .unwrap()
            .contains("input schema")
    );
    let any_agent::thread::ToolOutcome::Failed(error) = &program.outcome else {
        panic!("program did not fail");
    };
    assert!(error.to_string().contains("check_fixture"));
    assert!(error.to_string().contains("values[1]"));
}

#[tokio::test]
async fn run_code_validates_submission_before_admission_and_reports_compile_failure_afterward() {
    let mut calls = [
        " \n\t",
        "--! wake_ms=0\nreturn 1",
        "--! wake_ms=-2\nreturn 1",
        "--! wake_ms=null\nreturn 1",
        "--! timeout_ms=0\nreturn 1",
        "--! timeout_ms=9007199254740992\nreturn 1",
        "--! max_output_bytes=0\nreturn 1",
        "--! background=true\nreturn 1",
        "--! wake_ms=-1",
        "--! args=raw\nreturn 1",
        "--! args=raw\nreturn 1\n--! arg bad name",
    ]
    .map(|source| ("run_code".into(), source.to_string()))
    .into_iter()
    .collect::<std::collections::VecDeque<_>>();
    let invalid_count = calls.len();
    calls.push_back((
        "run_code".into(),
        "--! wake_ms=-1\n--! timeout_ms=5000\n--! max_output_bytes=2048\nreturn tools.example({options = {enabled = true})".into(),
    ));
    let requests = Arc::new(Mutex::new(Vec::new()));
    let thread = AgentHost::start(
        "lua-validation".into(),
        DynModelSession::new(host::Calls {
            calls,
            requests: requests.clone(),
        }),
    )
    .unwrap();
    thread.register_tools(lua_tools([])).await.unwrap();
    let mut turn = host::turn("validation");
    turn.max_model_steps =
        any_agent::thread::ModelStepLimit::Limited((invalid_count as u32 + 2).try_into().unwrap());
    tokio::time::timeout(Duration::from_secs(10), thread.run_turn(turn))
        .await
        .unwrap()
        .unwrap();
    let snapshot = thread.snapshot();
    let effects = thread.effects().await.unwrap();
    thread.close().await.unwrap();

    let context = &snapshot.context;
    let receipts = crate::program_evidence::program_receipts(context);
    assert_eq!(receipts.len(), invalid_count + 1);
    for (call_id, rejection) in &receipts[..invalid_count] {
        assert_eq!(rejection["notStarted"], true, "{call_id}: {rejection}");
        assert!(
            rejection["error"]["message"]
                .as_str()
                .is_some_and(|message| message.contains("0 child operations started")),
            "{rejection}"
        );
    }
    let (call_id, receipt) = &receipts[invalid_count];
    let id = receipt["id"].as_str().unwrap();
    assert_eq!(*receipt, json!({"id":id,"status":"running"}));
    let program_ids: std::collections::BTreeSet<_> = effects
        .iter()
        .flat_map(|effect| effect.tasks.iter())
        .filter(|task| task.kind == any_agent::thread::task::TaskKind::Program)
        .map(|task| task.id.as_str())
        .collect();
    assert_eq!(program_ids, [id].into());
    let [report]: [_; 1] = crate::program_evidence::program_reports(context)
        .try_into()
        .unwrap();
    assert_eq!(report.source_id, id);
    assert_eq!(report.event["status"], "failed");
    let delivery = effects
        .iter()
        .flat_map(|effect| effect.deliveries.iter())
        .find(|delivery| delivery.call_id == *call_id)
        .unwrap();
    assert!(matches!(
        delivery.outcome,
        any_agent::thread::ToolOutcome::Failed(_)
    ));
    let diagnostic = delivery.output.data().unwrap()["error"].as_str().unwrap();
    assert!(
        diagnostic.contains(r#"[string "run_code"]:4:"#),
        "{diagnostic}"
    );
    assert!(diagnostic.contains("compilation error at line 4; 0 child operations started"));
    assert!(diagnostic.contains("resubmit explicitly"));
    assert!(diagnostic.contains("for a missing }"));
    let delivered = report
        .content
        .iter()
        .filter_map(|part| match part {
            ContextContent::Text { text } => Some(text.as_ref()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n");
    assert_eq!(delivered.matches("for a missing }").count(), 1);
    assert!(delivered.contains("[lua_syntax_error]"));
    assert!(delivered.contains("compilation error at line 4; 0 child operations started"));
    assert!(!diagnostic.contains("JSON args object"));

    let requests = requests.lock().unwrap();
    let definition = &requests[0]
        .tools
        .iter()
        .find(|tool| tool.tool_id == "run_code")
        .unwrap()
        .definition;
    assert!(matches!(
        definition.input(),
        pl_agent_tool::InputFormat::Text
    ));
    assert_eq!(
        definition.output_schema().unwrap()["required"],
        json!(["id", "status"])
    );
}

struct CatalogQuery {
    definition: ToolDefinition,
    expected_input: Value,
    result: Value,
    search_barrier: Option<Arc<Barrier>>,
}

impl Tool for CatalogQuery {
    type Input = OpaquePayload;
    type Context = CallContext;
    type Output = ToolOutput;
    type Error = ToolError;

    fn definition(&self) -> &ToolDefinition {
        &self.definition
    }

    async fn execute(&self, input: OpaquePayload, _: CallContext) -> Result<ToolOutput, ToolError> {
        assert_eq!(
            serde_json::from_str::<Value>(input.content()).unwrap(),
            self.expected_input,
            "arguments to {}",
            self.definition.name()
        );
        if let Some(barrier) = &self.search_barrier {
            tokio::time::timeout(Duration::from_secs(5), barrier.wait())
                .await
                .map_err(|_| {
                    ToolError::new(std::io::Error::other("catalog searches did not overlap"))
                })?;
        }
        Ok(ToolOutput::from_data(
            self.result.clone(),
            vec![ContextContent::Text {
                text: self.result.to_string().into(),
            }],
        ))
    }
}

#[tokio::test]
async fn presentation_metadata_never_rewrites_native_program_values() {
    for builtin in [false, true] {
        let original = json!([{"id":"waiting","lastTurn":null}, null]);
        let definition =
            ToolDefinition::json("list_agents", "List child agents", json!({"type":"object"}))
                .expect("test declaration");
        let mut registration =
            prepare_registration("list_agents", &definition, ToolCallPolicy::DirectOnly)
                .expect("test registration")
                .attach(ToolHandle::new(CatalogQuery {
                    definition,
                    expected_input: json!({"probe":true}),
                    result: original.clone(),
                    search_barrier: None,
                }))
                .with_exposure(ToolExposure::Program { parallel: false });
        if builtin {
            registration = registration.with_presentation_contract(
                any_agent::model::ToolPresentationContract::new("builtin.list_agents@1"),
            );
        }
        let thread = AgentHost::start(
            "lua-null-projection".into(),
            DynModelSession::new(host::Calls {
                calls: [(
                    "run_code".into(),
                    "return tools.list_agents{probe=true}".into(),
                )]
                .into(),
                requests: Default::default(),
            }),
        )
        .expect("test Thread");
        thread
            .register_tools(lua_tools([registration]))
            .await
            .expect("tool catalog");
        let turn = tokio::time::timeout(
            Duration::from_secs(10),
            thread.run_turn(host::turn("projection")),
        )
        .await;
        let effects = thread.effects().await.expect("Thread effects");
        thread.close().await.expect("Thread stopped");
        turn.expect("turn settled").expect("successful program");
        let deliveries: Vec<_> = effects
            .iter()
            .flat_map(|effect| effect.deliveries.iter())
            .collect();
        let child = deliveries
            .iter()
            .find(|delivery| delivery.tool_id == "list_agents")
            .expect("child result");
        let parent = deliveries
            .iter()
            .find(|delivery| delivery.tool_id == "run_code")
            .expect("Program result");
        assert_eq!(child.output.data(), Some(&original));
        let data = parent.output.data().expect("program data");
        assert_eq!(data["error"], Value::Null);
        let view: Value = serde_json::from_str(data["output"].as_str().expect("Lua JSON"))
            .expect("decoded Lua JSON");
        assert_eq!(view, original);
        assert_eq!(
            pl_tool::lua::saved_forwarded_call_ids(parent.output.details()).as_slice(),
            std::slice::from_ref(&child.call_id)
        );
    }
}

#[tokio::test]
async fn one_exec_overlaps_catalog_searches_and_queries_the_selected_ids() {
    let code = r#"
        local batches = parallel({
            function() return tools.search_east(args.east) end,
            function() return tools.search_west(args.west) end
        })
        local best_by_id = {}
        for _, batch in ipairs(batches) do
            for _, candidate in ipairs(batch.items) do
                local previous = best_by_id[candidate.id]
                if candidate.available and (not previous or candidate.score > previous.score) then
                    best_by_id[candidate.id] = candidate
                end
            end
        end
        local ranked = {}
        for _, candidate in pairs(best_by_id) do
            ranked[#ranked + 1] = candidate
        end
        table.sort(ranked, function(a, b) return a.score > b.score end)
        local ids = {}
        for i, candidate in ipairs(ranked) do
            ids[i] = candidate.id
        end
        local details = tools.catalog_details({ids=ids})
        return {ids=ids, revision=details.revision}
    "#;
    let requests = Arc::new(Mutex::new(Vec::new()));
    let thread = AgentHost::start(
        "lua-catalog".into(),
        DynModelSession::new(host::Calls {
            calls: [(
                "run_code".into(),
                pl_provider_fixture::source_with_args(
                    code,
                    &json!({"east":{"category":"books"},"west":{"inStock":true}}),
                ),
            )]
            .into(),
            requests: requests.clone(),
        }),
    )
    .unwrap();
    let barrier = Arc::new(Barrier::new(2));
    let query = |name, expected_input, result, search_barrier: Option<Arc<Barrier>>| {
        let definition =
            ToolDefinition::json(name, "Catalog query", json!({"type":"object"})).unwrap();
        let parallel = search_barrier.is_some();
        prepare_registration(name, &definition, ToolCallPolicy::DirectOnly)
            .unwrap()
            .attach(ToolHandle::new(CatalogQuery {
                definition,
                expected_input,
                result,
                search_barrier,
            }))
            .with_exposure(ToolExposure::Program { parallel })
    };
    let selected_ids = json!(["shared-item", "west-item", "east-item"]);
    thread
        .register_tools(lua_tools([
            query(
                "search_east",
                json!({"category":"books"}),
                json!({"items":[
                    {"id":"east-item","score":20,"available":true},
                    {"id":"shared-item","score":10,"available":true},
                    {"id":"archived-item","score":100,"available":false}
                ],"raw":"EAST_INTERMEDIATE"}),
                Some(barrier.clone()),
            ),
            query(
                "search_west",
                json!({"inStock":true}),
                json!({"items":[
                    {"id":"shared-item","score":90,"available":true},
                    {"id":"west-item","score":45,"available":true}
                ],"raw":"WEST_INTERMEDIATE"}),
                Some(barrier),
            ),
            query(
                "catalog_details",
                json!({"ids":selected_ids}),
                json!({"revision":"catalog-v2","raw":"DETAIL_INTERMEDIATE"}),
                None,
            ),
        ]))
        .await
        .unwrap();
    let turn = tokio::time::timeout(
        Duration::from_secs(10),
        thread.run_turn(host::turn("catalog")),
    )
    .await;
    thread.close().await.unwrap();
    turn.expect("catalog orchestration must settle").unwrap();

    let requests = requests.lock().unwrap();
    let [_, continuation] = requests.as_slice() else {
        panic!("expected one program followed by its completion wake");
    };
    let [(_, receipt)]: [_; 1] = crate::program_evidence::program_receipts(&continuation.context)
        .try_into()
        .unwrap();
    let id = receipt["id"].as_str().unwrap();
    assert_eq!(receipt, json!({"id":id,"status":"running"}));
    let [report]: [_; 1] = crate::program_evidence::program_reports(&continuation.context)
        .try_into()
        .unwrap();
    assert_eq!(report.source_id, id);
    assert_eq!(report.event["id"], id);
    assert_eq!(report.event["kind"], "program");
    assert_eq!(report.event["status"], "succeeded");
    let [ContextContent::Text { text }] = report.content else {
        panic!("expected selected JSON text: {:?}", report.content);
    };
    assert_eq!(
        serde_json::from_str::<Value>(text).unwrap_or_else(|error| panic!("{error}: {text}")),
        json!({"ids":selected_ids,"revision":"catalog-v2"})
    );
    assert!(
        !serde_json::to_string(&continuation.context)
            .unwrap()
            .contains("_INTERMEDIATE")
    );
}

#[tokio::test]
async fn real_thread_admits_more_than_256_children_under_ordinary_owner_governance() {
    let calls = Arc::new(AtomicUsize::new(0));
    let model = host::Calls {
        calls: std::collections::VecDeque::from([(
            "run_code".into(),
            format!(
                "--! wake_ms=-1\n{}",
                "for i=1,257 do tools.child({n=7}) end; return 'done'"
            ),
        )]),
        requests: Default::default(),
    };
    let thread = AgentHost::start(
        "lua-many-children".into(),
        DynModelSession::new(Projected(model)),
    )
    .unwrap();
    let definition = ToolDefinition::json("child", "read", json!({"type":"object"})).unwrap();
    let child = prepare_registration("child", &definition, ToolCallPolicy::DirectOnly)
        .unwrap()
        .attach(ToolHandle::new(Child {
            definition,
            calls: calls.clone(),
            fail: false,
        }))
        .with_extension_updates()
        .with_exposure(ToolExposure::Program { parallel: false });
    assert!(child.permits_nesting());
    thread.register_tools(lua_tools([child])).await.unwrap();
    let turn = thread.run_turn(host::turn("many-children")).await.unwrap();
    assert_eq!(calls.load(Ordering::SeqCst), 257);
    assert_eq!(
        turn.model_steps, 2,
        "one submission and one terminal report"
    );
    thread.close().await.unwrap();
}

struct DiscoveryProbe {
    definition: ToolDefinition,
    calls: Arc<AtomicUsize>,
}
impl Tool for DiscoveryProbe {
    type Input = OpaquePayload;
    type Context = CallContext;
    type Output = ToolOutput;
    type Error = ToolError;
    fn definition(&self) -> &ToolDefinition {
        &self.definition
    }
    async fn execute(&self, input: OpaquePayload, _: CallContext) -> Result<ToolOutput, ToolError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        Ok(ToolOutput::from_data(
            json!(input.content()),
            vec![ContextContent::Text {
                text: "model text only".into(),
            }],
        ))
    }
}

fn discovery_probe(
    id: &str,
    definition: ToolDefinition,
    exposure: ToolExposure,
    calls: &Arc<AtomicUsize>,
) -> any_agent::tool::opaque::Registration {
    prepare_registration(id, &definition, ToolCallPolicy::DirectOnly)
        .unwrap()
        .attach(ToolHandle::new(DiscoveryProbe {
            definition,
            calls: calls.clone(),
        }))
        .with_exposure(exposure)
}

const RESPONSES: Protocol = Protocol::ResponsesHttp;
const FIXTURE_MODEL: &str = "discovery-fixture";

fn response_call(id: &str, name: &str, input: Value) -> Reply {
    Reply::Sse(responses_tool_calls(
        id,
        FIXTURE_MODEL,
        &[RealtimeToolCall {
            item_id: id,
            call_id: id,
            name,
            arguments: input.to_string(),
        }],
    ))
}

fn assert_program_wire_delivery(body: &Value, provider_call_id: &str, expected: &str) {
    let items = body["input"].as_array().unwrap();
    let outputs: Vec<_> = items
        .iter()
        .filter(|item| {
            item["type"] == "function_call_output" && item["call_id"] == provider_call_id
        })
        .collect();
    let [output] = outputs.as_slice() else {
        panic!("expected one submission receipt for {provider_call_id}: {outputs:?}");
    };
    let receipt: Value = serde_json::from_str(
        &pl_provider_fixture::responses_output_text(&output["output"]).unwrap(),
    )
    .unwrap();
    let id = receipt["id"].as_str().unwrap();
    assert!(!id.is_empty());
    assert_eq!(receipt, json!({"id":id,"status":"running"}));
    let completions = items
        .iter()
        .filter(|item| item["role"] == "user")
        .filter_map(|item| item["content"].as_array())
        .filter(|parts| {
            let Some(text) = parts.first().and_then(|part| part["text"].as_str()) else {
                return false;
            };
            serde_json::from_str::<Value>(text)
                .is_ok_and(|event| event["event"] == "task_completed" && event["id"] == id)
        })
        .collect::<Vec<_>>();
    let [parts] = completions.as_slice() else {
        panic!("expected one terminal user message for {id}: {completions:?}");
    };
    let event: Value = serde_json::from_str(parts[0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(event["status"], "succeeded");
    assert_eq!(parts[1]["text"], expected);
}

async fn discovery_thread(fixture: &FixtureServer) -> AgentHost {
    let mut model = ModelDefinition::compatible(FIXTURE_MODEL);
    model
        .extra
        .binding
        .set_transport(ModelTransportProfile::responses_http());
    let runtime = new_with_account_id(
        "fixture",
        compatible_endpoint("fixture", fixture.base_url()),
        model,
    )
    .unwrap();
    let session = ModelFactory::new(ThreadModel::new(runtime, None))
        .open_session()
        .await
        .unwrap();
    AgentHost::start("discovery".into(), session).unwrap()
}

#[tokio::test]
async fn program_source_survives_fragmented_responses_http_and_websocket() {
    const SOURCE: &str = concat!(
        "--! wake_ms=-1\r\n--! args=raw\r\nassert(args_json == nil and raw_args == nil)\r\n",
        "return args.payload\r\n--! arg payload\r\n",
        "雪 \\ \"quoted\" ]] {\"n\":null}\r\n",
    );
    for (protocol, custom) in [
        (Protocol::ResponsesHttp, false),
        (Protocol::ResponsesHttp, true),
        (Protocol::ResponsesWebSocket, true),
    ] {
        let ws = protocol == Protocol::ResponsesWebSocket;
        let reply = |events| {
            if ws {
                Reply::WebSocket(events)
            } else {
                Reply::Sse(events)
            }
        };
        let Reply::Sse(mut events) = response_call("lua", "run_code", json!({"input":SOURCE}))
        else {
            unreachable!();
        };
        let delta_index = events
            .iter()
            .position(|event| event["type"] == "response.function_call_arguments.delta")
            .unwrap();
        if custom {
            events[delta_index]["type"] = json!("response.custom_tool_call_input.delta");
            events[delta_index]["delta"] = json!(SOURCE);
            for event in &mut events {
                if let Some(item) = event.get_mut("item") {
                    let item = item.as_object_mut().expect("tool call object");
                    item.insert("type".into(), json!("custom_tool_call"));
                    if item.remove("arguments").is_some() {
                        item.insert("input".into(), json!(SOURCE));
                    }
                }
            }
        }
        let mut first = events[delta_index].clone();
        let arguments = first["delta"].as_str().unwrap();
        let split = arguments
            .find(if custom { "\r" } else { r"\r" })
            .expect("fixture contains a CRLF boundary")
            + 1;
        let (prefix, suffix) = arguments.split_at(split);
        events[delta_index]["delta"] = json!(suffix);
        first["delta"] = json!(prefix);
        events.insert(delta_index, first);
        let after = Step::delivery(
            protocol,
            "task_completed",
            1,
            reply(responses_text("checked", "final", FIXTURE_MODEL)),
        );
        let after = if ws {
            after.with_replay(pl_provider_fixture::ReplayExpectation {
                history: vec![json!({"type":"custom_tool_call","id":"lua","call_id":"lua","name":"run_code","input":SOURCE})],
                previous_response_id: Some("lua".into()),
            })
        } else {
            after
        };
        let fixture = FixtureServer::start(vec![
            Step::prompt(protocol, "Run the registered tool", 0, reply(events)),
            after,
        ])
        .await
        .unwrap();
        let mut model = ModelDefinition::compatible(FIXTURE_MODEL);
        model.extra.binding.set_transport(if ws {
            ModelTransportProfile::responses_websocket()
        } else {
            ModelTransportProfile::responses_http()
        });
        let mut endpoint = compatible_endpoint("fixture", fixture.base_url());
        if custom {
            endpoint.tool_wire_policy = pl_model::protocol::ToolWirePolicy::NativeCustomTools;
            let caps = &mut model.extra.capabilities.tools;
            caps.custom_tools = true;
            caps.freeform_tools = true;
        }
        let runtime = new_with_account_id("fixture", endpoint, model).unwrap();
        let session = ModelFactory::new(ThreadModel::new(runtime, None))
            .open_session()
            .await
            .unwrap();
        let thread = AgentHost::start("freeform-program".into(), session).unwrap();
        thread.register_tools(lua_tools([])).await.unwrap();
        let mut turn = host::turn("source");
        turn.max_model_steps = any_agent::thread::ModelStepLimit::Limited(2.try_into().unwrap());
        let result = thread.run_turn(turn).await;
        let snapshot = thread.snapshot();
        let effects = thread.effects().await.unwrap();
        thread.close().await.unwrap();
        let report = fixture.shutdown().await.unwrap();
        report.verify().unwrap_or_else(|error| {
            panic!("{}: expected a committed Program result: {error:#}; request input and continuation: {:?}",
                if ws { "WebSocket" } else { "HTTP" },
                report.requests.last().map(|request| (
                    &request.body["input"],
                    &request.body["previous_response_id"],
                )));
        });
        let requests = report.requests;
        result.unwrap();
        assert_eq!(requests.len(), 2);
        let declaration = requests[0].body["tools"]
            .as_array()
            .unwrap()
            .iter()
            .find(|tool| tool["name"] == "run_code")
            .unwrap();
        let (call_kind, output_kind) = if custom {
            assert_eq!(declaration["type"], "custom");
            assert_eq!(declaration["format"]["type"], "text");
            ("custom_tool_call", "custom_tool_call_output")
        } else {
            assert_eq!(declaration["type"], "function");
            assert_eq!(declaration["parameters"]["required"], json!(["input"]));
            ("function_call", "function_call_output")
        };
        let items = requests[1].body["input"].as_array().unwrap();
        if ws {
            assert_eq!(requests[1].body["previous_response_id"], "lua");
        } else {
            let frozen = items
                .iter()
                .find(|item| item["type"] == call_kind && item["call_id"] == "lua")
                .unwrap();
            let source = if custom {
                frozen["input"].as_str().unwrap().to_owned()
            } else {
                serde_json::from_str::<Value>(frozen["arguments"].as_str().unwrap())
                    .unwrap()["input"].as_str().unwrap().to_owned()
            };
            assert_eq!(source, SOURCE);
        }
        let committed = snapshot
            .context
            .records
            .iter()
            .flat_map(|record| &record.tool_calls)
            .find(|call| call.tool_id == "run_code")
            .unwrap();
        assert_eq!(committed.arguments.format(), "text/plain");
        assert_eq!(committed.arguments.content(), SOURCE);
        assert_eq!(
            items
                .iter()
                .filter(|item| item["type"] == output_kind && item["call_id"] == "lua")
                .count(),
            1
        );
        let parent = effects
            .iter()
            .flat_map(|effect| effect.deliveries.iter())
            .find(|delivery| {
                delivery.tool_id == "run_code"
                    && delivery
                        .output
                        .data()
                        .is_some_and(|data| data.get("output").is_some())
            })
            .unwrap();
        assert_eq!(
            parent.output.data().expect("committed Program data")["output"],
            "雪 \\ \"quoted\" ]] {\"n\":null}\r\n"
        );
    }
}

#[tokio::test]
async fn discovery_delivers_only_selected_guides_and_keeps_the_wire_declaration_stable() {
    let literal = json!({"title":"literal title","default":7,"examples":[4]});
    let input = json!({
        "$schema":"https://json-schema.org/draft/2020-12/schema", "title":"GeneratedInput",
        "type":"object", "required":["n"], "additionalProperties":false,
        "properties":{"n":{"$ref":"#/$defs/Number"},"hint":{"const":literal}},
        "$defs":{"Number":{"type":"integer","minimum":1,"title":"GeneratedNumber"},
            "Unused":{"type":"string"}},
    });
    let output = json!({"title":"GeneratedOutput", "description":"Original JSON text",
        "anyOf":[{"type":"string","minLength":1,"examples":["example"]},{"enum":[literal]}],
    });
    let description = format!("{}\nDetailed author guidance", "读".repeat(135));
    let mut first_requests = Vec::new();
    for family_size in [1, 100] {
        let exercise_discovery = family_size == 100;
        let done = || Reply::Sse(responses_text("checked", "final", FIXTURE_MODEL));
        let first_reply = if exercise_discovery {
            response_call("search", "api", json!({"query":"  MCP__FIXTURE__  "}))
        } else {
            done()
        };
        let mut steps = vec![
            Step::prompt(RESPONSES, "Run the registered tool", 0, first_reply),
            Step::tool_output(
                RESPONSES,
                "search",
                "nextCursor",
                1,
                response_call(
                    "probe",
                    "run_code",
                    json!({"input": pl_provider_fixture::source_with_args(r#"
                    assert(json.decode(mcp.call("mcp__fixture__read", json.encode(args))) == '{"n":6}')
                    assert(not pcall(function() tools.api({}) end))
                    return "available before discovery"
                "#, &json!({"n":6}))}),
                ),
            ),
            Step::delivery(
                RESPONSES,
                "task_completed",
                2,
                response_call(
                    "select",
                    "api",
                    json!({"full":true,"ids":[
                        "fixture.write", "fixture.read", "fixture.write", "Fixture.read", "api"
                    ]}),
                ),
            ),
            Step::tool_output(
                RESPONSES,
                "select",
                "Detailed author guidance",
                3,
                response_call(
                    "run",
                    "run_code",
                    json!({"input": pl_provider_fixture::source_with_args(r#"
                    assert(json.decode(mcp.call("mcp__fixture__write", json.encode(args.first))) == '{"n":7}')
                    assert(json.decode(mcp.call("mcp__fixture__read", json.encode(args.second))) == '{"n":8}')
                    assert(json.decode(mcp.call("mcp__fixture__spare_02", json.encode(args.first))) == '{"n":7}')
                    return "selected and unselected tools ran"
                "#, &json!({"first":{"n":7},"second":{"n":8}}))}),
                ),
            ),
            Step::delivery(RESPONSES, "task_completed", 4, done()),
        ];
        if !exercise_discovery {
            steps.truncate(1);
        }
        let step_count = steps.len();
        let fixture = FixtureServer::start(steps).await.unwrap();
        let thread = discovery_thread(&fixture).await;
        let calls = Arc::new(AtomicUsize::new(0));
        let mut registrations = lua_tools([]);
        for index in 0..family_size {
            let name = match index {
                0 => "read".into(),
                1 => "write".into(),
                _ => format!("spare_{index:02}"),
            };
            let definition =
                ToolDefinition::json(format!("mcp__fixture__{name}"), &description, input.clone())
                    .unwrap()
                    .with_output_schema(output.clone())
                    .unwrap();
            registrations.push(discovery_probe(
                &format!("fixture.{name}"),
                definition,
                ToolExposure::Program {
                    parallel: index == 0,
                },
                &calls,
            ));
        }
        thread.register_tools(registrations).await.unwrap();
        let mut turn = host::turn("discover");
        turn.max_model_steps = any_agent::thread::ModelStepLimit::Limited(5.try_into().unwrap());
        let result = thread.run_turn(turn).await;
        let effects = thread.effects().await.unwrap();
        thread.close().await.unwrap();
        let requests = fixture.finish().await.unwrap();
        result.unwrap();
        assert_eq!(requests.len(), step_count);
        let tools = &requests[0].body["tools"];
        let count = tools.as_array().unwrap().len();
        let bytes = serde_json::to_vec(tools).unwrap();
        assert_eq!(count, 5);
        eprintln!(
            "MCP family size {family_size}: first request tools = {count}, compact JSON = {} B",
            bytes.len()
        );
        first_requests.push(bytes);
        if !exercise_discovery {
            assert_eq!(calls.load(Ordering::SeqCst), 0);
            continue;
        }
        assert_program_wire_delivery(&requests[2].body, "probe", "available before discovery");
        assert_program_wire_delivery(
            &requests[4].body,
            "run",
            "selected and unselected tools ran",
        );
        assert_eq!(calls.load(Ordering::SeqCst), 4);
        let receipts: Vec<_> = effects
            .iter()
            .flat_map(|effect| effect.deliveries.iter())
            .filter(|delivery| delivery.tool_id == "api")
            .map(|delivery| delivery.output.data().unwrap().clone())
            .collect();
        let [search, selection] = receipts.as_slice() else {
            panic!("unexpected discovery receipts")
        };
        assert!(search["nextCursor"].as_str().is_some());
        let candidates = search["tools"].as_array().unwrap();
        assert_eq!(candidates.len(), 6);
        assert_eq!(candidates[1]["summary"], description);
        for brief in &candidates[2..] {
            assert_eq!(brief["summary"], format!("{}…", "读".repeat(119)));
            assert_eq!(brief["args"], "(hint?, n)");
        }
        assert_eq!(
            candidates[0],
            json!({"id":"fixture.read","name":"mcp__fixture__read","summary":description, "args":"(hint?, n)", "call":r#"mcp.call("mcp__fixture__read", json_text)"#, "parallel":true})
        );
        assert_eq!(selection["unavailableIds"], json!(["Fixture.read", "api"]));
        let tools = selection["tools"].as_array().unwrap();
        assert_eq!(
            tools
                .iter()
                .map(|tool| tool["id"].as_str().unwrap())
                .collect::<Vec<_>>(),
            ["fixture.write", "fixture.read"]
        );
        assert_eq!(
            tools[0],
            json!({"id":"fixture.write", "name":"mcp__fixture__write", "description":description,
            "call":"mcp.call(\"mcp__fixture__write\", json_text)", "execution":"awaited",
            "parallel":false,"input":{"kind":"json","schema":input},"outputSchema":output})
        );
        assert_eq!(tools[1]["parallel"], true);
        let delivered = requests[3].body["input"]
            .as_array()
            .unwrap()
            .iter()
            .find(|item| item["type"] == "function_call_output" && item["call_id"] == "select")
            .and_then(|item| pl_provider_fixture::responses_output_text(&item["output"]))
            .unwrap();
        assert_eq!(
            serde_json::from_str::<Value>(&delivered).unwrap(),
            *selection
        );
        let mut exec_declaration = None;
        for request in &requests {
            let tools = request.body["tools"].as_array().unwrap();
            assert!(
                tools
                    .iter()
                    .all(|tool| !tool["name"].as_str().unwrap().starts_with("mcp__"))
            );
            let exec = tools
                .iter()
                .find(|tool| tool["name"] == "run_code")
                .unwrap();
            let bytes = serde_json::to_vec(exec).unwrap();
            assert_eq!(
                exec_declaration.get_or_insert_with(|| bytes.clone()),
                &bytes
            );
            assert!(tools.iter().all(|tool| matches!(
                tool["name"].as_str(),
                Some("run_code" | "api" | "task" | "wait" | "return_control_now")
            )));
        }
    }
    assert_eq!(first_requests[0], first_requests[1]);
}

#[tokio::test]
async fn discovery_can_repeat_after_compaction_and_revoked_guidance_cannot_be_used() {
    use any_agent::thread::{ContextReplacementReason, ReplaceContext};
    use any_agent::tool::opaque::ToolAuthorization;

    let select = |id| response_call(id, "api", json!({"full":true,"ids":["edit"]}));
    let done = |id| Reply::Sse(responses_text("checked", id, FIXTURE_MODEL));
    let fixture = FixtureServer::start(vec![
        Step::prompt(RESPONSES, "Run the registered tool", 0, select("first")),
        Step::tool_output(RESPONSES, "first", "Edit authored text", 1, done("selected")),
        Step::prompt(RESPONSES, "Run the registered tool", 2, select("repeat")),
        Step::tool_output(RESPONSES, "repeat", "Edit authored text", 3, done("repeated")),
        Step::prompt(RESPONSES, "Run the registered tool", 4, select("revoked")),
        Step::tool_output(RESPONSES, "revoked", "unavailableIds", 5, response_call("stale", "run_code", json!({"input": r#"local ok, err = pcall(function() return tools["edit_text"]("edit") end)
                assert(not ok and tostring(err):find("frozen bindings", 1, true))
                return "stale guidance denied""#}))),
        Step::delivery(RESPONSES, "task_completed", 6, done("denied")),
    ]).await.unwrap();
    let thread = discovery_thread(&fixture).await;
    let authorization = ToolAuthorization::unique();
    let calls = Arc::new(AtomicUsize::new(0));
    let editor = discovery_probe(
        "edit",
        ToolDefinition::grammar("edit_text", "Edit authored text", "lark", "start: \"edit\"")
            .unwrap(),
        ToolExposure::Program { parallel: false },
        &calls,
    )
    .with_authorization(authorization.clone());
    thread.register_tools(lua_tools([editor])).await.unwrap();

    thread.run_turn(host::turn("first")).await.unwrap();
    thread
        .replace_context(ReplaceContext {
            expected_revision: thread.snapshot().context.revision,
            reason: ContextReplacementReason::Compaction,
            records: vec![],
        })
        .await
        .unwrap();
    thread.run_turn(host::turn("repeat")).await.unwrap();
    authorization.revoke();
    thread.run_turn(host::turn("revoked")).await.unwrap();

    let receipts: Vec<_> = thread
        .effects()
        .await
        .unwrap()
        .iter()
        .flat_map(|effect| effect.deliveries.iter())
        .filter(|delivery| delivery.tool_id == "api")
        .map(|delivery| delivery.output.data().unwrap().clone())
        .collect();
    let [first, repeat, revoked] = receipts.as_slice() else {
        panic!("unexpected discovery receipts")
    };
    assert_eq!(first, repeat);
    assert_eq!(
        first["tools"][0],
        json!({
            "id":"edit", "name":"edit_text", "description":"Edit authored text",
            "call":"tools[\"edit_text\"](text)","parallel":false,"execution":"awaited",
            "input":{"kind":"grammar","syntax":"lark","definition":"start: \"edit\""},
            "outputSchema":null,
        })
    );
    assert_eq!(revoked, &json!({"tools":[],"unavailableIds":["edit"]}));
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    thread.close().await.unwrap();
    let requests = fixture.finish().await.unwrap();
    assert_program_wire_delivery(&requests[6].body, "stale", "stale guidance denied");
    let has_editor = |step: usize| {
        requests[step].body["tools"]
            .as_array()
            .unwrap()
            .iter()
            .any(|tool| tool["name"] == "edit_text")
    };
    assert!((0..requests.len()).all(|step| !has_editor(step)));
    assert!(
        !requests[2].body["input"]
            .to_string()
            .contains("Edit authored text")
    );
}

#[tokio::test]
async fn discovery_uses_the_originating_requests_exclusions_and_catalog() {
    use any_agent::model::{ModelError, ModelRequest, PreparedModelCall};
    use any_agent::thread::context_preparation::{
        ContextPreparation, ContextPreparationHook, ContextPreparationRequest, ContextPreparer,
    };
    use any_agent::tool::opaque::ToolAuthorization;
    use std::time::Duration;
    use tokio::sync::Notify;

    #[derive(Debug)]
    struct Restricted;
    impl ContextPreparationHook for Restricted {
        async fn before_step(&self, request: ContextPreparationRequest) -> ContextPreparation {
            ContextPreparation::Prepared {
                inputs: Default::default(),
                instruction_binding: None,
                rejected_mutations: vec![],
                replacement: None,
                facts: request.current_facts.to_vec(),
                mutations: vec![],
                excluded_tool_ids: vec!["scope_private".into(), "scope_excluded".into()],
            }
        }
    }

    struct HoldFirstRequest {
        model: host::Calls,
        gate: Option<(Arc<Notify>, Arc<Notify>)>,
    }
    impl ModelSession for HoldFirstRequest {
        async fn prepare(
            &mut self,
            request: ModelRequest,
        ) -> Result<PreparedModelCall, ModelError> {
            let prepared = self.model.prepare(request).await?;
            if let Some((entered, release)) = self.gate.take() {
                return Ok(PreparedModelCall::new(async move {
                    entered.notify_one();
                    release.notified().await;
                    prepared.execute().await
                }));
            }
            Ok(prepared)
        }

        async fn close(&mut self) -> Result<(), ModelError> {
            self.model.close().await
        }
    }

    let requests = Arc::new(Mutex::new(Vec::new()));
    let entered = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let thread = AgentHost::start(
        "discovery-exclusions".into(),
        DynModelSession::new(HoldFirstRequest {
            model: host::Calls {
                calls: [
                    (
                        "api".into(),
                        json!({"full":true,"ids":["scope_added_later","scope_revoked","scope_visible"]}).to_string(),
                    ),
                    (
                        "api".into(),
                        json!({"full":true,"ids":["scope_private","scope_excluded","scope_revoked","scope_visible"]})
                            .to_string(),
                    ),
                    (
                        "run_code".into(),
                        (r#"
                    for _, name in ipairs({"scope_private", "scope_excluded"}) do
                        assert(not pcall(function() return tools[name]({}) end))
                    end
                    assert(tools.scope_visible({}) == '{}')
                    return 'only visible tool ran'
                "#).to_string(),
                    ),
                ]
                .into(),
                requests: requests.clone(),
            },
            gate: Some((entered.clone(), release.clone())),
        }),
    )
    .unwrap();
    let excluded_calls = Arc::new(AtomicUsize::new(0));
    let visible_calls = Arc::new(AtomicUsize::new(0));
    let authorization = ToolAuthorization::unique();
    let make_tool = |id, description, calls| {
        discovery_probe(
            id,
            ToolDefinition::json(id, description, json!({"type":"object"})).unwrap(),
            ToolExposure::Program { parallel: false },
            calls,
        )
    };
    let registrations = || {
        lua_tools([
            make_tool("scope_private", "Private guidance", &excluded_calls),
            make_tool("scope_excluded", "Excluded guidance", &excluded_calls),
            make_tool("scope_revoked", "Revoked guidance", &excluded_calls)
                .with_authorization(authorization.clone()),
            make_tool("scope_visible", "Visible guidance", &visible_calls),
        ])
    };
    thread.register_tools(registrations()).await.unwrap();
    thread
        .set_context_preparation(Some(ContextPreparer::new(Restricted)))
        .await
        .unwrap();
    let running = tokio::spawn({
        let thread = thread.clone();
        async move { thread.run_turn(host::turn("restricted-discovery")).await }
    });
    tokio::time::timeout(Duration::from_secs(5), entered.notified())
        .await
        .unwrap();
    let mut replacement = registrations();
    replacement.push(make_tool(
        "scope_added_later",
        "Later guidance",
        &excluded_calls,
    ));
    thread.register_tools(replacement).await.unwrap();
    authorization.revoke();
    release.notify_one();
    running.await.unwrap().unwrap();

    let effects = thread.effects().await.unwrap();
    let receipts: Vec<_> = effects
        .iter()
        .flat_map(|effect| effect.deliveries.iter())
        .filter(|delivery| delivery.tool_id == "api")
        .map(|delivery| delivery.output.data().unwrap())
        .collect();
    let [search, selection] = receipts.as_slice() else {
        panic!("unexpected discovery receipts")
    };
    assert_eq!(
        **search,
        json!({"tools":[selection["tools"][0].clone()],"unavailableIds":["scope_added_later","scope_revoked"]})
    );
    assert_eq!(
        selection["unavailableIds"],
        json!(["scope_private", "scope_excluded", "scope_revoked"])
    );
    assert_eq!(selection["tools"].as_array().unwrap().len(), 1);
    assert_eq!(selection["tools"][0]["id"], "scope_visible");
    assert!(!selection.to_string().contains("Excluded"));
    let exec = effects
        .iter()
        .flat_map(|effect| effect.deliveries.iter())
        .find(|delivery| delivery.tool_id == "run_code")
        .unwrap();
    assert_eq!(
        exec.output.data().unwrap()["output"],
        "only visible tool ran"
    );
    assert_eq!(visible_calls.load(Ordering::SeqCst), 1);
    assert_eq!(excluded_calls.load(Ordering::SeqCst), 0);
    assert!(requests.lock().unwrap().iter().all(|request| {
        request.tools.iter().map(|tool| tool.tool_id.as_str()).eq([
            "api",
            "return_control_now",
            "run_code",
            "task",
            "wait",
        ])
    }));
    thread.close().await.unwrap();
}

struct Gate {
    definition: ToolDefinition,
    entered: Arc<tokio::sync::Notify>,
    release: Arc<tokio::sync::Notify>,
    exited: Arc<std::sync::atomic::AtomicBool>,
}
impl Tool for Gate {
    type Input = OpaquePayload;
    type Context = CallContext;
    type Output = ToolOutput;
    type Error = ToolError;
    fn definition(&self) -> &ToolDefinition {
        &self.definition
    }
    async fn execute(
        &self,
        _: OpaquePayload,
        context: CallContext,
    ) -> Result<ToolOutput, ToolError> {
        self.entered.notify_one();
        let cancelled = tokio::select! { _=context.cancellation.cancelled()=>true, _=self.release.notified()=>false };
        self.exited.store(true, Ordering::SeqCst);
        if cancelled {
            return Err(
                ToolError::new(any_agent::thread::ThreadError::Cancelled).with_output(
                    ToolOutput::from_data(
                        json!({"observed": true}),
                        vec![declared_image("CANCELLED_IMAGE")],
                    ),
                ),
            );
        }
        Ok(ToolOutput::from_data(json!("gate completed"), vec![]))
    }
}

#[tokio::test]
async fn running_lua_tick_contains_bounded_print_tail_and_one_terminal() {
    use any_agent::{
        context::{AgentMessageKind, ContextSource},
        thread::task::TaskStatus,
    };

    let entered = Arc::new(tokio::sync::Notify::new());
    let release = Arc::new(tokio::sync::Notify::new());
    let definition =
        ToolDefinition::json("gate", "Hold the program", json!({"type":"object"})).unwrap();
    let gate = prepare_registration("gate", &definition, ToolCallPolicy::DirectOnly)
        .unwrap()
        .attach(ToolHandle::new(Gate {
            definition,
            entered: entered.clone(),
            release: release.clone(),
            exited: Default::default(),
        }))
        .with_exposure(ToolExposure::Program { parallel: false });
    let script = r#"
        print("discarded head")
        for i = 1, 100 do print(string.rep("界", 30)) end
        print('ready' .. string.char(0) .. '"')
        tools.gate({})
        return "finished"
    "#;
    let requests = Arc::new(Mutex::new(Vec::new()));
    let thread = AgentHost::start(
        "lua-tick-preview".into(),
        DynModelSession::new(host::Calls {
            calls: [(
                "run_code".into(),
                format!("--! wake_ms=300000\n--! max_output_bytes=32\n{}", script),
            )]
            .into(),
            requests: requests.clone(),
        }),
    )
    .unwrap();
    thread.register_tools(lua_tools([gate])).await.unwrap();
    let mut snapshots = thread.subscribe();
    let runner = tokio::spawn({
        let thread = thread.clone();
        async move { thread.run_turn(host::turn("lua tick preview")).await }
    });
    let observed = tokio::time::timeout(Duration::from_secs(5), async {
        entered.notified().await;
        loop {
            let snapshot = snapshots.next().await.expect("live Thread");
            if let Some((_, receipt)) =
                crate::program_evidence::program_receipts(&snapshot.context).first()
            {
                let id = receipt["id"].as_str().unwrap();
                if let Some(progress) = snapshot.tool_progress.get(id) {
                    assert_eq!(progress.version(), 1, "coalesce the print burst");
                    assert_eq!(snapshot.tasks[id].status, TaskStatus::Running);
                    break id.to_owned();
                }
            }
        }
    })
    .await;
    if observed.is_err() {
        release.notify_one();
        thread.close().await.unwrap();
    }
    let id = observed.expect("live Lua prints must reach the Program's Owner progress");
    assert_eq!(
        requests.lock().unwrap().len(),
        1,
        "progress cannot wake a Step"
    );

    tokio::time::pause();
    tokio::time::advance(Duration::from_secs(120)).await;
    assert_eq!(requests.lock().unwrap().len(), 1, "no Step before the tick");
    tokio::time::advance(Duration::from_secs(180)).await;
    tokio::time::resume();
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let snapshot = snapshots.next().await.expect("live Thread");
            if snapshot.consumed_messages != 0 && requests.lock().unwrap().len() == 2 {
                break;
            }
        }
    })
    .await
    .expect("an explicit 300 second interval must wake one Step");
    assert_eq!(thread.snapshot().tasks[&id].status, TaskStatus::Running);
    {
        let requests = requests.lock().unwrap();
        let tick_context = &requests[1].context;
        let ticks = tick_context
            .records
            .iter()
            .filter_map(|record| match (&record.source, record.content.as_slice()) {
                (
                    ContextSource::AgentMessage {
                        source_id,
                        purpose: AgentMessageKind::Report,
                    },
                    [ContextContent::Text { text }],
                ) if source_id == &id => Some(text),
                _ => None,
            })
            .collect::<Vec<_>>();
        let [text] = ticks.as_slice() else {
            panic!("expected a single running tick for {id}: {ticks:?}");
        };
        assert!(text.len() <= 4096);
        let tick: Value = serde_json::from_str(text).unwrap();
        assert_eq!(tick["event"], "task_tick");
        assert_eq!(tick["id"], id);
        assert_eq!(tick["status"], "running");
        assert_eq!(tick["output"], "界".repeat(7) + "\nready\0\"\n");
        assert_eq!(tick["activeTools"][0]["name"], "gate");
        assert!(crate::program_evidence::program_reports(tick_context).is_empty());
    }

    release.notify_one();
    let completion = tokio::time::timeout(Duration::from_secs(5), runner)
        .await
        .expect("Lua must finish after the gate releases")
        .unwrap()
        .unwrap();
    assert_eq!(completion.model_steps, 3);
    tokio::time::pause();
    tokio::time::advance(Duration::from_secs(600)).await;
    {
        let requests = requests.lock().unwrap();
        assert_eq!(requests.len(), 3, "completion retires the tick clock");
        let reports = crate::program_evidence::program_reports(&requests[2].context);
        let [terminal] = reports.as_slice() else {
            panic!("expected exactly one Program terminal report: {reports:?}");
        };
        assert_eq!(terminal.event["id"], id);
        assert_eq!(terminal.event["status"], "succeeded");
    }
    let effects = thread.effects().await.unwrap();
    let deliveries = effects
        .iter()
        .flat_map(|effect| effect.deliveries.iter())
        .filter(|delivery| delivery.tool_id == "run_code")
        .collect::<Vec<_>>();
    let [delivery] = deliveries.as_slice() else {
        panic!("expected exactly one committed Program result");
    };
    let full_output = format!(
        "discarded head\n{}ready\0\"\nfinished",
        ("界".repeat(30) + "\n").repeat(100)
    );
    assert_eq!(delivery.output.data().unwrap()["output"], full_output);
    assert!(!thread.snapshot().tool_progress.contains_key(&id));
    thread.close().await.unwrap();
}

#[tokio::test]
async fn lua_catches_nested_cancellation_without_delivering_the_child_media() {
    use any_agent::thread::{ToolOutcome, task::TaskStatus};
    use std::time::Duration;

    let entered = Arc::new(tokio::sync::Notify::new());
    let definition =
        ToolDefinition::json("gate", "Cancellable child", json!({"type":"object"})).unwrap();
    let gate = prepare_registration("gate", &definition, ToolCallPolicy::DirectOnly)
        .unwrap()
        .attach(ToolHandle::new(Gate {
            definition,
            entered: entered.clone(),
            release: Default::default(),
            exited: Default::default(),
        }))
        .with_exposure(ToolExposure::Program { parallel: false });
    let code = "local ok, err=pcall(tools.gate, {}); assert(not ok and err.message:find('cancelled',1,true)); assert(err.output.observed); return 'parent continued'";
    let thread = AgentHost::start(
        "lua-cancelled-media".into(),
        DynModelSession::new(host::Calls {
            calls: [("run_code".into(), (code).to_string())].into(),
            requests: Default::default(),
        }),
    )
    .unwrap();
    thread.register_tools(lua_tools([gate])).await.unwrap();
    let mut snapshots = thread.subscribe();
    let runner = tokio::spawn({
        let thread = thread.clone();
        async move { thread.run_turn(host::turn("cancel gate")).await }
    });
    let observed = tokio::time::timeout(Duration::from_secs(5), async {
        entered.notified().await;
        while let Some(snapshot) = snapshots.next().await {
            if let Some(task) = snapshot
                .tasks
                .values()
                .find(|task| task.tool_id == "gate" && task.status == TaskStatus::Running)
            {
                return Some(task.id.clone());
            }
        }
        None
    })
    .await;
    if !matches!(&observed, Ok(Some(_))) {
        thread.close().await.unwrap();
    }
    let task_id = observed.unwrap().unwrap();
    let waiting = thread.snapshot();
    let [(_, receipt)]: [_; 1] = crate::program_evidence::program_receipts(&waiting.context)
        .try_into()
        .unwrap();
    let program_id = receipt["id"].as_str().unwrap();
    assert_eq!(receipt["status"], "running");
    assert!(crate::program_evidence::program_reports(&waiting.context).is_empty());
    assert_eq!(
        waiting.tasks[&task_id].origin_program_id.as_deref(),
        Some(program_id)
    );
    assert_eq!(
        thread.cancel_task(task_id).await.unwrap(),
        any_agent::tool::task::TaskCancellationReceipt::Requested
    );
    let finished = tokio::time::timeout(Duration::from_secs(5), runner).await;
    thread.close().await.unwrap();
    finished.unwrap().unwrap().unwrap();

    let effects = thread.effects().await.unwrap();
    let mut deliveries = effects.iter().flat_map(|effect| effect.deliveries.iter());
    let child = deliveries
        .clone()
        .find(|delivery| delivery.tool_id == "gate")
        .unwrap();
    let parent = deliveries
        .find(|delivery| delivery.tool_id == "run_code")
        .unwrap();
    assert!(matches!(child.outcome, ToolOutcome::Cancelled));
    assert!(
        child
            .output
            .content()
            .contains(&declared_image("CANCELLED_IMAGE"))
    );
    assert!(child.delivered_context.is_empty());
    assert!(matches!(parent.outcome, ToolOutcome::Succeeded));
    assert_eq!(parent.output.data().unwrap()["output"], "parent continued");
    let finished_context = thread.snapshot().context;
    let [report]: [_; 1] = crate::program_evidence::program_reports(&finished_context)
        .try_into()
        .unwrap();
    assert_eq!(report.source_id, program_id);
    assert_eq!(report.event["status"], "succeeded");
    assert!(
        parent
            .output
            .content()
            .iter()
            .all(|part| matches!(part, ContextContent::Text { .. }))
    );
}

#[tokio::test]
async fn revocation_during_a_program_prevents_the_next_frozen_child_and_close_joins_running_children()
 {
    for mode in 0..3 {
        let entered = Arc::new(tokio::sync::Notify::new());
        let release = Arc::new(tokio::sync::Notify::new());
        let exited = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let calls = Arc::new(AtomicUsize::new(0));
        let code = "tools.gate({}); local ok,err=pcall(function() tools.child({n=7}) end); assert(not ok); return 'denied'";
        let model = host::Calls {
            calls: std::collections::VecDeque::from([("run_code".into(), (code).to_string())]),
            requests: Default::default(),
        };
        let thread = AgentHost::start("lua-stop".into(), DynModelSession::new(model)).unwrap();
        let definition = ToolDefinition::json(
            "gate",
            "Controlled in-flight operation",
            json!({"type":"object"}),
        )
        .unwrap();
        let gate = prepare_registration("gate", &definition, ToolCallPolicy::DirectOnly)
            .unwrap()
            .attach(ToolHandle::new(Gate {
                definition,
                entered: entered.clone(),
                release: release.clone(),
                exited: exited.clone(),
            }))
            .with_exposure(ToolExposure::Program { parallel: false });
        let definition =
            ToolDefinition::json("child", "Revocable child", json!({"type":"object"})).unwrap();
        let authority = any_agent::tool::opaque::ToolAuthorization::unique();
        let child = prepare_registration("child", &definition, ToolCallPolicy::DirectOnly)
            .unwrap()
            .attach(ToolHandle::new(Child {
                definition,
                calls: calls.clone(),
                fail: false,
            }))
            .with_authorization(authority.clone())
            .with_exposure(ToolExposure::Program { parallel: true });
        thread
            .register_tools(lua_tools([gate, child]))
            .await
            .unwrap();
        let runner = tokio::spawn({
            let thread = thread.clone();
            async move { thread.run_turn(host::turn("stop")).await }
        });
        tokio::time::timeout(std::time::Duration::from_secs(5), entered.notified())
            .await
            .unwrap();
        if mode == 2 {
            tokio::time::timeout(std::time::Duration::from_secs(5), thread.close())
                .await
                .expect("close must join the VM and child")
                .unwrap();
            assert!(runner.await.unwrap().is_err());
        } else {
            if mode == 0 {
                authority.revoke();
            } else {
                thread.register_tools(lua_tools([])).await.unwrap();
            }
            release.notify_one();
            tokio::time::timeout(std::time::Duration::from_secs(5), runner)
                .await
                .expect("revocation must settle")
                .unwrap()
                .unwrap();
            thread.close().await.unwrap();
        }
        assert!(exited.load(Ordering::SeqCst));
        assert_eq!(calls.load(Ordering::SeqCst), 0);
    }
}
