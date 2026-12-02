use crate::binding_host as host;
use any_agent::{
    context::{ContextContent, ContextSource, OpaquePayload},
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
    any_agent::context::ResourceReference::new(
        id.into(),
        format!("sha256:{}", "0".repeat(64)),
        0,
        "image/png".into(),
    )
    .unwrap()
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
                json!({"code":code,"args":{"n":7}}).to_string(),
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
            .with_exposure(ToolExposure::NestedOnly { parallel: true });
        let tool = pl_tool::lua::LuaTool::new();
        let exec = prepare_registration("run_code", tool.definition(), ToolCallPolicy::DirectOnly)
            .unwrap()
            .attach(ToolHandle::new(tool))
            .with_nested_calls()
            .foreground();
        thread.register_tools(vec![child, exec]).await.unwrap();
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
        resumed
            .register_tools(vec![lua_registration()])
            .await
            .unwrap();
        resumed.flush().await.unwrap();
        resumed.close().await.unwrap();
        assert_eq!(
            calls.load(Ordering::SeqCst),
            expected_calls,
            "restoring the owner must not replay child commands"
        );
    }
}

fn lua_registration() -> any_agent::tool::opaque::Registration {
    let tool = pl_tool::lua::LuaTool::new();
    prepare_registration("run_code", tool.definition(), ToolCallPolicy::DirectOnly)
        .unwrap()
        .attach(ToolHandle::new(tool))
        .with_nested_calls()
        .foreground()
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
                json!({"code":code,"args":{"east":{"category":"books"},"west":{"inStock":true}}})
                    .to_string(),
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
            .with_exposure(ToolExposure::NestedOnly { parallel })
    };
    let selected_ids = json!(["shared-item", "west-item", "east-item"]);
    thread
        .register_tools(vec![
            lua_registration(),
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
        ])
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
        panic!("expected one exec followed by a model continuation");
    };
    let results: Vec<_> = continuation
        .context
        .records
        .iter()
        .filter(|record| matches!(record.source, ContextSource::ToolResult { .. }))
        .collect();
    let [result] = results.as_slice() else {
        panic!("only the exec result should reach the model: {results:?}");
    };
    assert!(
        matches!(&result.source, ContextSource::ToolResult { tool_id, .. } if tool_id == "run_code")
    );
    let [ContextContent::Text { text }] = result.content.as_slice() else {
        panic!("expected selected JSON text: {:?}", result.content);
    };
    assert_eq!(
        serde_json::from_str::<Value>(text).unwrap_or_else(|error| panic!("{error}: {text}")),
        json!({"ids":selected_ids,"revision":"catalog-v2"})
    );
    assert_eq!(
        result.tool_data.as_value(),
        Some(&json!({"output":text.as_ref(),"error":null}))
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
            json!({"code":"for i=1,257 do tools.child({n=7}) end; return 'done'"}).to_string(),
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
        .with_exposure(ToolExposure::NestedOnly { parallel: false });
    assert!(child.permits_nesting());
    thread
        .register_tools(vec![lua_registration(), child])
        .await
        .unwrap();
    thread.run_turn(host::turn("many-children")).await.unwrap();
    assert_eq!(calls.load(Ordering::SeqCst), 257);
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

fn discovery_registration() -> any_agent::tool::opaque::Registration {
    let discover = pl_tool::discover_tools::DiscoverTools::prepare().unwrap();
    prepare_registration(
        "discover_tools",
        discover.definition(),
        ToolCallPolicy::DirectOnly,
    )
    .unwrap()
    .attach(ToolHandle::new(
        discover.attach(pl_tool::discover_tools::DiscoverTools),
    ))
    .with_tool_discovery()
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
        .deferred()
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
    let projected_input = json!({
        "type":"object", "required":["n"], "additionalProperties":false,
        "properties":{"n":{"$ref":"#/$defs/Number"},"hint":{"const":literal}},
        "$defs":{"Number":{"type":"integer","minimum":1}},
    });
    let projected_output = json!({"description":"Original JSON text",
        "anyOf":[{"type":"string","minLength":1},{"enum":[literal]}],
    });
    let description = format!("{}\nDetailed author guidance", "读".repeat(135));
    let mut first_requests = Vec::new();
    for family_size in [1, 100] {
        let exercise_discovery = family_size == 100;
        let done = || Reply::Sse(responses_text("checked", "final", FIXTURE_MODEL));
        let first_reply = if exercise_discovery {
            response_call(
                "search",
                "discover_tools",
                json!({"query":"  MCP__FIXTURE__  "}),
            )
        } else {
            done()
        };
        let mut steps = vec![
            Step::prompt(RESPONSES, "Run the registered tool", 0, first_reply),
            Step::tool_output(
                RESPONSES,
                "search",
                "candidates",
                1,
                response_call(
                    "probe",
                    "run_code",
                    json!({"code":r#"
                    local ok, err = pcall(mcp.call, "mcp__fixture__read", args_json)
                    assert(not ok and tostring(err):find("frozen bindings", 1, true))
                    return "hidden before selection"
                "#}),
                ),
            ),
            Step::tool_output(
                RESPONSES,
                "probe",
                "hidden before selection",
                2,
                response_call(
                    "select",
                    "discover_tools",
                    json!({"ids":[
                        "fixture.write", "fixture.read", "fixture.write", "Fixture.read", "fixture.status"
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
                    json!({"code":r#"
                    assert(json.decode(mcp.call("mcp__fixture__write", raw_args.first)) == '{"n":7}')
                    assert(json.decode(mcp.call("mcp__fixture__read", raw_args.second)) == '{"n":8}')
                    assert(not pcall(mcp.call, "mcp__fixture__spare_02", raw_args.first))
                    return "both selected tools ran"
                "#, "args":{"first":{"n":7},"second":{"n":8}}}),
                ),
            ),
            Step::tool_output(RESPONSES, "run", "both selected tools ran", 4, done()),
        ];
        if !exercise_discovery {
            steps.truncate(1);
        }
        let step_count = steps.len();
        let fixture = FixtureServer::start(steps).await.unwrap();
        let thread = discovery_thread(&fixture).await;
        let calls = Arc::new(AtomicUsize::new(0));
        let mut registrations = vec![
            lua_registration(),
            discovery_registration(),
            discovery_probe(
                "fixture.status",
                ToolDefinition::json("fixture_status", "Read the status", input.clone()).unwrap(),
                ToolExposure::TopLevelOnly,
                &calls,
            ),
        ];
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
                ToolExposure::NestedOnly {
                    parallel: index == 0,
                },
                &calls,
            ));
        }
        thread.register_tools(registrations).await.unwrap();
        let mut turn = host::turn("discover");
        turn.max_model_steps = any_agent::thread::ModelStepLimit::Limited(5.try_into().unwrap());
        thread.run_turn(turn).await.unwrap();
        let snapshot = thread.snapshot();
        let effects = thread.effects().await.unwrap();
        thread.close().await.unwrap();
        let requests = fixture.finish().await.unwrap();
        assert_eq!(requests.len(), step_count);
        let tools = &requests[0].body["tools"];
        let count = tools.as_array().unwrap().len();
        let bytes = serde_json::to_vec(tools).unwrap();
        assert_eq!(count, 2);
        eprintln!(
            "MCP family size {family_size}: first request tools = {count}, compact JSON = {} B",
            bytes.len()
        );
        first_requests.push(bytes);
        if !exercise_discovery {
            assert_eq!(calls.load(Ordering::SeqCst), 0);
            continue;
        }
        assert_eq!(calls.load(Ordering::SeqCst), 2);
        let receipts: Vec<_> = effects
            .iter()
            .flat_map(|effect| effect.deliveries.iter())
            .filter(|delivery| delivery.tool_id == "discover_tools")
            .map(|delivery| delivery.output.data().unwrap().clone())
            .collect();
        let [search, selection] = receipts.as_slice() else {
            panic!("unexpected discovery receipts")
        };
        assert_eq!(search["truncated"], true);
        let candidates = search["candidates"].as_array().unwrap();
        assert_eq!(candidates.len(), 20);
        assert_eq!(
            candidates[0],
            json!({"id":"fixture.read","summary":format!("{}…", "读".repeat(120))})
        );
        assert_eq!(selection["unavailableIds"], json!(["Fixture.read"]));
        let tools = selection["tools"].as_array().unwrap();
        assert_eq!(
            tools
                .iter()
                .map(|tool| tool["id"].as_str().unwrap())
                .collect::<Vec<_>>(),
            ["fixture.write", "fixture.read", "fixture.status"]
        );
        assert_eq!(
            tools[0]["lua"],
            json!({"call":"mcp.call(\"mcp__fixture__write\", json_text)",
            "parallel":false,"input":{"kind":"json","schema":projected_input},
            "outputSchema":projected_output})
        );
        assert_eq!(tools[1]["lua"]["parallel"], true);
        assert_eq!(
            tools[2],
            json!({"id":"fixture.status","name":"fixture_status",
            "description":"Read the status","topLevel":true})
        );
        let authored = &snapshot
            .discovered_tools
            .iter()
            .find(|tool| tool.tool_id == "fixture.write")
            .unwrap()
            .definition;
        assert_eq!(
            authored.input(),
            &pl_agent_tool::InputFormat::JsonSchema(input.clone())
        );
        assert_eq!(authored.output_schema(), Some(&output));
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
        for (step, request) in requests.iter().enumerate() {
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
            let status = tools.iter().find(|tool| tool["name"] == "fixture_status");
            assert_eq!(status.is_some(), step >= 3);
            if let Some(status) = status {
                assert_eq!(
                    status["parameters"]["properties"]["n"],
                    input["properties"]["n"]
                );
            }
        }
    }
    assert_eq!(first_requests[0], first_requests[1]);
}

#[tokio::test]
async fn discovery_can_repeat_after_compaction_and_revocation_removes_both_entry_points() {
    use any_agent::thread::{ContextReplacementReason, ReplaceContext};
    use any_agent::tool::opaque::ToolAuthorization;

    let select = |id| response_call(id, "discover_tools", json!({"ids":["edit"]}));
    let done = |id| Reply::Sse(responses_text("checked", id, FIXTURE_MODEL));
    let fixture = FixtureServer::start(vec![
        Step::prompt(RESPONSES, "Run the registered tool", 0, select("first")),
        Step::tool_output(RESPONSES, "first", "Edit authored text", 1, done("selected")),
        Step::prompt(RESPONSES, "Run the registered tool", 2, select("repeat")),
        Step::tool_output(RESPONSES, "repeat", "Edit authored text", 3, done("repeated")),
        Step::prompt(RESPONSES, "Run the registered tool", 4, select("revoked")),
        Step::tool_output(RESPONSES, "revoked", "unavailableIds", 5, response_call("stale", "run_code", json!({
            "code": r#"local ok, err = pcall(function() return tools["edit_text"]("edit") end)
                assert(not ok and tostring(err):find("frozen bindings", 1, true))
                return "stale guidance denied""#,
        }))),
        Step::tool_output(RESPONSES, "stale", "stale guidance denied", 6, done("denied")),
    ]).await.unwrap();
    let thread = discovery_thread(&fixture).await;
    let authorization = ToolAuthorization::unique();
    let calls = Arc::new(AtomicUsize::new(0));
    let editor = discovery_probe(
        "edit",
        ToolDefinition::grammar("edit_text", "Edit authored text", "lark", "start: \"edit\"")
            .unwrap(),
        ToolExposure::Dual { parallel: false },
        &calls,
    )
    .with_authorization(authorization.clone());
    thread
        .register_tools(vec![lua_registration(), discovery_registration(), editor])
        .await
        .unwrap();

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
        .filter(|delivery| delivery.tool_id == "discover_tools")
        .map(|delivery| delivery.output.data().unwrap().clone())
        .collect();
    let [first, repeat, revoked] = receipts.as_slice() else {
        panic!("unexpected discovery receipts")
    };
    assert_eq!(first, repeat);
    assert_eq!(
        first["tools"][0],
        json!({
            "id":"edit", "name":"edit_text", "description":"Edit authored text", "topLevel":true,
            "lua":{"call":"tools[\"edit_text\"](text)","parallel":false,
                "input":{"kind":"grammar","syntax":"lark","definition":"start: \"edit\""}},
        })
    );
    assert_eq!(revoked, &json!({"tools":[],"unavailableIds":["edit"]}));
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    thread.close().await.unwrap();
    let requests = fixture.finish().await.unwrap();
    let has_editor = |step: usize| {
        requests[step].body["tools"]
            .as_array()
            .unwrap()
            .iter()
            .any(|tool| tool["name"] == "edit_text")
    };
    assert!(has_editor(1));
    assert!(has_editor(2));
    assert!(!has_editor(4));
    assert!(!has_editor(5));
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
                excluded_tool_ids: vec!["scope_direct".into(), "scope_deferred".into()],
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
                        "discover_tools".into(),
                        json!({"query":"scope_"}).to_string(),
                    ),
                    (
                        "discover_tools".into(),
                        json!({"ids":["scope_direct","scope_deferred","scope_revoked","scope_visible"]})
                            .to_string(),
                    ),
                    (
                        "run_code".into(),
                        json!({"code": r#"
                    for _, name in ipairs({"scope_direct", "scope_deferred"}) do
                        assert(not pcall(function() return tools[name]({}) end))
                    end
                    assert(tools.scope_visible({}) == '{}')
                    return 'only visible tool ran'
                "#})
                        .to_string(),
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
            ToolExposure::Dual { parallel: false },
            calls,
        )
    };
    let registrations = || {
        vec![
            discovery_registration(),
            lua_registration(),
            make_tool("scope_direct", "Excluded direct guidance", &excluded_calls),
            make_tool(
                "scope_deferred",
                "Excluded deferred guidance",
                &excluded_calls,
            ),
            make_tool("scope_revoked", "Revoked guidance", &excluded_calls)
                .with_authorization(authorization.clone()),
            make_tool("scope_visible", "Visible guidance", &visible_calls),
        ]
    };
    thread.register_tools(registrations()).await.unwrap();
    thread
        .reveal_tools(vec!["scope_direct".into()])
        .await
        .unwrap();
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
        .filter(|delivery| delivery.tool_id == "discover_tools")
        .map(|delivery| delivery.output.data().unwrap())
        .collect();
    let [search, selection] = receipts.as_slice() else {
        panic!("unexpected discovery receipts")
    };
    assert_eq!(
        **search,
        json!({"candidates":[{"id":"scope_visible","summary":"Visible guidance"}],"truncated":false})
    );
    assert_eq!(
        selection["unavailableIds"],
        json!(["scope_direct", "scope_deferred", "scope_revoked"])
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
    assert!(
        thread
            .snapshot()
            .discovered_tools
            .iter()
            .all(|tool| tool.tool_id != "scope_deferred")
    );
    assert!(requests.lock().unwrap().iter().all(|request| {
        request
            .tools
            .iter()
            .all(|tool| !matches!(tool.tool_id.as_str(), "scope_direct" | "scope_deferred"))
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
        .with_exposure(ToolExposure::NestedOnly { parallel: false });
    let code = "local ok, err=pcall(tools.gate, {}); assert(not ok and err.message:find('cancelled',1,true)); assert(err.output.observed); return 'parent continued'";
    let thread = AgentHost::start(
        "lua-cancelled-media".into(),
        DynModelSession::new(host::Calls {
            calls: [("run_code".into(), json!({"code":code}).to_string())].into(),
            requests: Default::default(),
        }),
    )
    .unwrap();
    thread
        .register_tools(vec![lua_registration(), gate])
        .await
        .unwrap();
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
            calls: std::collections::VecDeque::from([(
                "run_code".into(),
                json!({"code":code}).to_string(),
            )]),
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
            .with_exposure(ToolExposure::NestedOnly { parallel: false });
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
            .with_exposure(ToolExposure::NestedOnly { parallel: true });
        thread
            .register_tools(vec![lua_registration(), gate, child])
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
                thread
                    .register_tools(vec![lua_registration()])
                    .await
                    .unwrap();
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
