//! Exercise the Bot's real tool dispatcher with an already-admitted call and a fake ACP peer.

use super::*;
use crate::acp_transport_fixture::AcpTransportFixture as Fixture;
use crate::studio::runtime::acp_business::AcpPlanToolContext;
use any_agent::context::ContextContent;
use any_agent::thread::{ModelStepLimit, TurnInput, TurnOutcome};
use pl_acp::session::PromptActivity;
use pl_provider_fixture::{FixtureServer, Protocol, Reply, Step, responses_text};
use pl_tool_plan::{PlanState, PlanTransitionArgs};
use serde_json::{Value, json};
use std::time::Duration;
use tokio::time::timeout;
use tokio_util::sync::CancellationToken;

const DEADLINE: Duration = Duration::from_secs(15);
const SOURCE: &str = "fixture-connector-thread";
const BOT: &str = "fixture-bot";

fn connector(fixture: &Fixture) -> Arc<ConnectorToolSource> {
    Arc::new(ConnectorToolSource {
        bot_id: BOT.into(),
        resources: FileResourceStore::new(fixture.home.path().join("bot-resources")),
        attachments: HashMap::new(),
    })
}

fn tool(
    fixture: &Fixture,
    source: Arc<ConnectorToolSource>,
    operation: Operation,
) -> Result<SessionTool> {
    Ok(SessionTool {
        definition: ToolDefinition::json(operation.name(), "Fixture", json!({"type": "object"}))?,
        bots: fixture.runtime.bots.clone(),
        host: Arc::downgrade(fixture.runtime.connector_turn_backend.resources_for_test()),
        source_thread_id: SOURCE.into(),
        connector: source,
        operation,
        reads: Default::default(),
    })
}

// This fixture repeatedly drives the dispatcher without the tool registry's normal boxed
// executor boundary. Preserve that boundary instead of inlining every dispatch into one test.
fn call<'a>(
    tool: &'a SessionTool,
    id: &'a str,
    args: Value,
) -> futures::future::BoxFuture<'a, Result<Value>> {
    Box::pin(async move {
        let input = OpaquePayload::new("application/json", 1, args.to_string())?;
        let result = timeout(
            DEADLINE,
            tool.run_admitted(
                BOT,
                input,
                CallContext {
                    thread_id: SOURCE.into(),
                    turn_id: "bot-turn".into(),
                    call_id: id.into(),
                    cancellation: CancellationToken::new(),
                    grant: Default::default(),
                    context: Default::default(),
                    history_fence: 0,
                    model_projection: None,
                    tasks: None,
                    extensions: Default::default(),
                    catalog: Default::default(),
                    extension_sequence: 0,
                },
            ),
        )
        .await??;
        result.data().cloned().context("JSON session tool result")
    })
}

#[tokio::test]
async fn cold_history_explains_unavailability_without_rpc_and_search_keeps_scanning() -> Result<()>
{
    const QUERY: &str = "跨项目文本";
    const PROMPT: &str = "Native search fixture";
    let fixture = Fixture::new("replay").await?;
    let runtime = &fixture.runtime;
    let provider = FixtureServer::start(vec![Step::prompt(
        Protocol::ResponsesHttp,
        PROMPT,
        0,
        Reply::Sse(responses_text(QUERY, "native-reply", "standalone-model")),
    )])
    .await?;
    let result = async {
        let config = crate::studio::runtime::discovery_fixture::configuration(&provider)?;
        let revision = runtime.config_runtime.read()?.revision;
        runtime.config_runtime.update(revision, |settings| {
            let mut settings = settings.clone();
            settings.models = config.models;
            settings.mode_model_routes = config.mode_model_routes;
            Ok(settings)
        })?;
        let project_dir = fixture.home.path().join("other-project");
        tokio::fs::create_dir(&project_dir).await?;
        let project = runtime.open_project(&project_dir).await?;
        let native = runtime.create_thread(&project.id, "Native fixture").await?;
        let owner = runtime.ensure_thread_owner(&native.id).await?;
        let completion = timeout(
            DEADLINE,
            owner.run_turn(TurnInput {
                turn_id: "native-history".into(),
                attempt_prefix: "native-history".into(),
                content: vec![ContextContent::Text {
                    text: PROMPT.into(),
                }],
                max_model_steps: ModelStepLimit::Unlimited,
                cancellation: CancellationToken::new(),
            }),
        )
        .await??;
        assert_eq!(completion.outcome, TurnOutcome::Completed);
        owner.flush().await?;
        let mut opened = fixture.open().await?;
        Fixture::ready(&mut opened).await?;
        let target = opened.target.clone();
        let id = target.thread_id.clone();
        // Test the ACP row before the Native row, even within the same clock tick.
        runtime
            .workspaces
            .directory_state
            .record_user_message(&id, native.created_at + 1);
        let source = connector(&fixture);
        let get = tool(&fixture, source.clone(), Operation::Get)?;
        let read = tool(&fixture, source.clone(), Operation::Read)?;
        let search = tool(&fixture, source.clone(), Operation::Search)?;
        let list_tool = tool(&fixture, source, Operation::List)?;
        let list = call(&list_tool, "list", json!({"limit": 100})).await?;
        assert!(
            list["state"]["data"]["value"].get("nextCursor").is_none(),
            "final list_sessions page must omit nextCursor: {list}"
        );
        let null_list_err = call(&list_tool, "list-null", json!({"cursor": null}))
            .await
            .unwrap_err()
            .downcast::<ToolError>()?;
        assert_eq!(null_list_err.diagnostic().code, "invalid_argument");
        assert_eq!(null_list_err.diagnostic().path.as_deref(), Some("cursor"));
        let null_search_err = call(
            &search,
            "search-null",
            json!({"query": "x", "cursor": null}),
        )
        .await
        .unwrap_err()
        .downcast::<ToolError>()?;
        assert_eq!(null_search_err.diagnostic().code, "invalid_argument");
        assert_eq!(null_search_err.diagnostic().path.as_deref(), Some("cursor"));
        let rows = list["state"]["data"]["value"]["rows"]
            .as_array()
            .context("directory rows")?;
        assert_eq!(rows[0]["threadId"], id);
        let native_row = rows
            .iter()
            .find(|row| row["threadId"] == native.id)
            .context("Native row")?;
        assert_eq!(native_row["status"], "idle");
        let acp_row = rows
            .iter()
            .find(|row| row["threadId"] == id)
            .context("ACP row")?;
        assert!(
            acp_row
                .get("status")
                .context("uniform status field")?
                .is_null()
        );
        let hot = call(&get, "hot", json!({"sessionId": id})).await?;
        assert_eq!(hot["current"]["status"], "idle");
        assert_eq!(hot["current"]["executionPresent"], true);
        runtime.acp().close_session(target).await?;
        drop(opened);

        tokio::fs::write(fixture.home.path().join("mode"), "session-tools-history").await?;
        let mut hot_peer = fixture
            .open_intent(crate::AcpOpenIntent::Load {
                session_id: "hot-search-peer".into(),
            })
            .await?;
        Fixture::ready(&mut hot_peer).await?;
        let hot_id = &hot_peer.target.thread_id;
        let spawns = tokio::fs::read(fixture.home.path().join("spawns")).await?;
        let rpc = tokio::fs::read(fixture.home.path().join("calls")).await?;
        let cold = call(&get, "cold", json!({"sessionId": id})).await?;
        assert_eq!(cold["directory"]["threadId"], id);
        assert_eq!(cold["current"]["executionPresent"], false);
        assert!(cold["current"]["status"].is_null());
        assert_eq!(cold["availability"]["code"], "sessionNotOpen");
        let scope = json!({"queryClass": {"kind":"all"}});
        let page = call(
            &read,
            "cold-history",
            json!({"sessionId": id, "scope": scope}),
        )
        .await?;
        assert_eq!(page["availability"]["code"], "sessionNotOpen");
        assert!(page["historyPage"].is_null());
        let page = call(&search, "search", json!({"query": QUERY})).await?;
        assert_eq!(page["unscannedSessions"][0]["sessionId"], id);
        assert_eq!(page["complete"], true);
        assert_eq!(page["coverageComplete"], false);
        let hits = page["matches"].as_array().context("search matches")?;
        for expected in [&native.id, hot_id] {
            assert!(hits.iter().any(|hit| {
                hit["sessionId"] == *expected
                    && hit["snippet"]
                        .as_str()
                        .is_some_and(|snippet| snippet.contains(QUERY))
            }));
        }
        let native_page = call(
            &read,
            "native-history",
            json!({
                "sessionId": native.id, "scope": scope
            }),
        )
        .await?;
        assert!(
            !native_page["historyPage"]["entries"]
                .as_array()
                .context("Native history entries")?
                .is_empty()
        );
        read.close().await?;
        assert_eq!(
            tokio::fs::read(fixture.home.path().join("spawns")).await?,
            spawns
        );
        assert_eq!(
            tokio::fs::read(fixture.home.path().join("calls")).await?,
            rpc
        );
        Ok::<_, anyhow::Error>(())
    }
    .await;
    let shutdown = runtime.shutdown_runtime().await;
    let provider_result = provider.finish().await;
    result?;
    shutdown?;
    provider_result?;
    // The Runtime still holds its backend. A retained host must reject a late read
    // once the actual shutdown latch is committed.
    assert!(
        runtime
            .connector_turn_backend
            .resources_for_test()
            .ensure_open()
            .is_err()
    );
    let list = tool(&fixture, connector(&fixture), Operation::List)?;
    let closed = call(&list, "after-shutdown", json!({"limit": 100}))
        .await
        .unwrap_err();
    assert!(format!("{closed:#}").contains("closed"), "{closed:#}");
    Ok(())
}

#[tokio::test]
async fn running_send_preserves_origin_and_delivers_retained_attachment_once() -> Result<()> {
    let fixture = Fixture::new("composer-submit").await?;
    let runtime = &fixture.runtime;
    let root = fixture.home.path();
    let result = async {
        let mut opened = fixture.open().await?;
        Fixture::ready(&mut opened).await?;
        let target = opened.target.clone();
        let id = target.thread_id.clone();
        let row = acp::directory_row(runtime.session_reads(), &id)?.context("ACP directory row")?;
        let resident = acp::resident(runtime.session_reads(), &row)?.context("ACP owner")?;
        let mut activity = resident.resources.session()?.activity_changes();
        tokio::fs::write(root.join("mode"), "prompt-hold").await?;
        let first = runtime.acp().submit_composer(
            target.clone(), "original".into(), "previous turn".into(), Vec::new()
        ).await?;
        timeout(DEADLINE, async {
            while !root.join("prompting").try_exists()? {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
            Ok::<_, anyhow::Error>(())
        }).await??;
        let mut source = connector(&fixture);
        let source_mut = Arc::get_mut(&mut source).unwrap();
        let mut png = std::io::Cursor::new(Vec::new());
        image::DynamicImage::new_rgb8(1, 1).write_to(&mut png, image::ImageFormat::Png)?;
        let attachment = source_mut.resources.retain_bytes(png.into_inner().into(), "image/png").await?;
        source_mut.attachments.insert("retained".into(), ("picture.png".into(), attachment));
        let send = tool(&fixture, source, Operation::Send)?;
        let args = json!({"sessionId": id, "text": "接替上一轮", "attachmentIds": ["retained"]});
        let replace = call(&send, "replacement", args.clone());
        tokio::pin!(replace);
        let until_cancel = timeout(DEADLINE, activity.wait_for(|state| *state == Some(PromptActivity::Cancelling)));
        tokio::select! {
            result = &mut replace => anyhow::bail!("replacement settled before old Prompt: {result:?}"),
            result = until_cancel => { result??; },
        }
        assert_eq!(runtime.acp().session_snapshot(target.clone()).await?.active_run, Some(first.run));
        tokio::fs::write(root.join("mode"), "composer-submit").await?;
        tokio::fs::write(root.join("release"), b"").await?;
        let receipt = replace.await?;
        assert_eq!(receipt["accepted"], true);
        assert_eq!(receipt["duplicate"], false);
        let replay = call(&send, "replacement", args).await?;
        assert_eq!(replay["inputId"], receipt["inputId"]);
        assert_eq!(replay["duplicate"], true);
        let observation = opened.observation.as_mut().context("ACP observation")?;
        timeout(DEADLINE, async {
            loop {
                match observation.recv().await.context("ACP observation ended")? {
                    crate::AcpSessionEvent::Completed { completed }
                        if completed.run.sequence == first.run.sequence + 1 =>
                    {
                        ensure!(completed.result.is_ok(), "replacement failed");
                        return Ok::<_, anyhow::Error>(());
                    },
                    _ => {}
                }
            }
        }).await??;
        let prompts = tokio::fs::read_to_string(root.join("composer-prompts")).await?;
        assert_eq!(prompts.lines().count(), 1);
        let wire: Vec<Value> = serde_json::from_str(prompts.trim())?;
        assert!(wire.iter().any(|block| block["type"] == "image" && block["mimeType"] == "image/png"));
        assert!(wire.iter().any(|block| block["text"].as_str().is_some_and(|text| {
            text.contains(SOURCE) && text.contains(BOT) && text.contains("接替上一轮")
        })));
        Ok::<_, anyhow::Error>(())
    }.await;
    tokio::fs::write(root.join("release"), b"").await?;
    let shutdown = runtime.shutdown_runtime().await;
    result?;
    shutdown?;
    Ok(())
}

#[tokio::test]
async fn host_questions_and_plans_use_shared_detail_and_terminal_receipts() -> Result<()> {
    let fixture = Fixture::new("prompt-hold").await?;
    let runtime = &fixture.runtime;
    let result = async {
        let mut opened = fixture.open().await?;
        Fixture::ready(&mut opened).await?;
        let target = opened.target.clone();
        let id = target.thread_id.clone();
        runtime
            .acp().submit_composer(target.clone(), "input".into(), "start".into(), vec![])
            .await?;
        let row = acp::directory_row(runtime.session_reads(), &id)?.context("ACP directory row")?;
        let resident = acp::resident(runtime.session_reads(), &row)?.context("ACP owner")?;
        let host = resident
            .resources
            .workflow_plan
            .get()
            .context("Host Plan owner")?;
        let current = host.workflow_current_json()?;
        let transition = host.workflow_transition(
            serde_json::from_value(json!({
                "revision": current["revision"],
                "targetStateId": "planning",
                "force": true,
                "completion": {"reason": "prepare interactions", "summary": "plan", "evidence": ["fixture"]}
            }))?,
            crate::workflow_tool::machine::WorkflowOperation {
                turn_id: "prompt".into(),
                call_id: "enter-planning".into(),
            },
            "enter-planning".into(),
        ).await?;
        assert_eq!(transition["snapshot"]["currentStateId"], "planning");
        let caller = CancellationToken::new();
        host.ask_user(
            "question".into(),
            vec![crate::UserQuestion {
                id: "city".into(),
                header: "City".into(),
                question: "请选择城市".into(),
                options: None,
            }],
            "ask".into(),
            "question-hash".into(),
            &caller,
        )
        .await?;

        let source = connector(&fixture);
        let get = tool(&fixture, source.clone(), Operation::Get)?;
        let read = tool(&fixture, source.clone(), Operation::ReadInteraction)?;
        let answer = tool(&fixture, source.clone(), Operation::Answer)?;
        let approve = tool(&fixture, source.clone(), Operation::ApprovePlan)?;
        let revise = tool(&fixture, source, Operation::RevisePlan)?;
        let pending = call(&get, "get-question", json!({"sessionId": id})).await?;
        assert_eq!(pending["pending"][0]["summary"][0]["id"], "city");
        assert!(!pending.to_string().contains("请选择城市"));
        let interaction = pending["pending"][0]["interactionId"].clone();
        let read_args = json!({"sessionId": id, "interactionId": interaction});
        let full = call(&read, "read-question", read_args.clone()).await?;
        assert_eq!(full["detail"]["questions"][0]["question"], "请选择城市");
        assert!(
            call(&approve, "wrong-kind", read_args)
                .await
                .is_err()
        );
        let answer_args = json!({
            "sessionId": id, "interactionId": interaction, "answers": {"city": ["上海"]}
        });
        for call_id in ["answer", "answer-retry"] {
            let receipt = call(&answer, call_id, answer_args.clone()).await?;
            assert_eq!(receipt["status"], "resolved");
            assert_eq!(receipt["interactionId"], interaction);
        }
        let mut changed = answer_args;
        changed["answers"]["city"] = json!(["北京"]);
        assert!(
            format!(
                "{:#}",
                call(&answer, "changed", changed)
                    .await
                    .unwrap_err()
            )
            .contains("conflict")
        );
        let wrong_kind = call(
            &approve, "resolved-wrong-kind",
            json!({"sessionId": id, "interactionId": interaction}),
        )
        .await
        .unwrap_err();
        assert!(format!("{wrong_kind:#}").contains("conflict"));

        for (plan_id, decision) in [("first-plan", &revise), ("second-plan", &approve)] {
            let (reply, _) = host
                .transition_from_tool(
                    PlanTransitionArgs {
                        target_state: PlanState::AwaitingConfirmation,
                        content: Some("# ACP 计划\n\n验证工具确认。".into()),
                        feedback: None,
                        reason: None,
                        expected_revision: None,
                        force: false,
                        idempotency_key: None,
                    },
                    AcpPlanToolContext {
                        call_id: plan_id.into(),
                        turn_id: "prompt".into(),
                        now_ms: 1_700_000_000_000,
                    },
                    &caller,
                    true,
                    "plan".into(),
                    plan_id.into(),
                )
                .await?
                .into_parts()?;
            assert_eq!(reply["status"], "pending");
            let summary = call(&get, plan_id, json!({"sessionId": id})).await?;
            assert_eq!(
                summary["pending"][0]["purpose"]["kind"],
                "agentSessionPlanConfirmation"
            );
            assert!(!summary.to_string().contains("验证工具确认"));
            let mut args =
                json!({"sessionId": id, "interactionId": summary["pending"][0]["interactionId"]});
            let detail = call(&read, plan_id, args.clone()).await?;
            assert_eq!(
                detail["detail"]["plan"]["markdown"],
                "# ACP 计划\n\n验证工具确认。"
            );
            if matches!(decision.operation, Operation::RevisePlan) {
                args["feedback"] = json!("请拆分验证范围。");
            }
            let receipt = call(decision, plan_id, args.clone()).await?;
            assert_eq!(receipt["status"], "resolved");
            let mut retry = args.clone();
            if matches!(decision.operation, Operation::RevisePlan) {
                retry["feedback"] = json!("  请拆分验证范围。  ");
                let mut different_feedback = args.clone();
                different_feedback["feedback"] = json!("请替换验证范围。");
                let conflict = call(&revise, "different-feedback", different_feedback)
                    .await
                    .unwrap_err();
                assert!(format!("{conflict:#}").contains("conflict"));
            }
            let receipt = call(decision, "retry-plan-decision", retry).await?;
            assert_eq!(receipt["status"], "resolved");
            let other = if matches!(decision.operation, Operation::RevisePlan) {
                &approve
            } else {
                &revise
            };
            args.as_object_mut().unwrap().remove("feedback");
            if matches!(other.operation, Operation::RevisePlan) {
                args["feedback"] = json!("请拆分验证范围。");
            }
            let conflict = call(other, "opposite-plan-decision", args)
                .await
                .unwrap_err();
            assert!(format!("{conflict:#}").contains("conflict"));
        }
        let snapshot = runtime.acp().session_snapshot(target).await?;
        assert_eq!(
            snapshot
                .workflow_state
                .context("workflow state")?
                .plan
                .context("plan")?
                .state,
            crate::plan_tool::AgentSessionPlanPhase::Approved
        );
        Ok::<_, anyhow::Error>(())
    }
    .await;
    tokio::fs::write(fixture.home.path().join("release"), b"").await?;
    let shutdown = runtime.shutdown_runtime().await;
    result?;
    shutdown?;
    Ok(())
}

#[tokio::test]
async fn hot_history_pages_full_text_and_chunked_search_leave_desktop_stream_live() -> Result<()> {
    let fixture = Fixture::new("session-tools-history").await?;
    let runtime = &fixture.runtime;
    let result = async {
        let mut opened = fixture
            .open_intent(crate::AcpOpenIntent::Load {
                session_id: "hot-history-peer".into(),
            })
            .await?;
        Fixture::ready(&mut opened).await?;
        let thread = opened.target.thread_id.clone();
        let source = connector(&fixture);
        let read = tool(&fixture, source.clone(), Operation::Read)?;
        let get = tool(&fixture, source.clone(), Operation::Get)?;
        let search = tool(&fixture, source.clone(), Operation::Search)?;
        let send = tool(&fixture, source, Operation::Send)?;
        let scope = json!({"queryClass":{"kind":"all"}});
        let page = call(
            &read,
            "first",
            json!({
                "sessionId": thread, "scope": scope, "demand": {"maxItems": 1, "maxBytes": 2048}
            }),
        )
        .await?;
        let first = &page["historyPage"]["entries"][0];
        let cursor = &page["historyPage"]["next"];
        assert_eq!(first["kind"], "assistant");
        assert!(cursor.is_string());
        let get = call(&get, "get", json!({"sessionId": thread})).await?;
        assert_eq!(get["recentMessages"][0]["eventId"], first["eventId"]);
        let search = call(
            &search,
            "search",
            json!({
                "sessionId": thread, "query": "跨项目文本"
            }),
        )
        .await?;
        assert_eq!(search["matches"][0]["eventId"], first["eventId"]);
        assert!(
            search["matches"][0]["snippet"]
                .as_str()
                .unwrap()
                .contains("跨项目文本")
        );
        assert_eq!(search["coverageComplete"], true);

        let body = call(
            &read,
            "body",
            json!({
                "sessionId": thread, "readScope": page["readScope"], "itemId": first["eventId"],
                "range": {"offset": 0, "maxBytes": 65536}
            }),
        )
        .await?;
        let expected = format!("{}跨项目文本", "a".repeat(32 * 1024 - 3));
        assert_eq!(body["window"]["text"], expected);
        assert_eq!(body["window"]["eof"], true);

        call(
            &send,
            "live",
            json!({"sessionId": thread, "text": "new turn"}),
        )
        .await?;
        wait_for_acp_event(&mut opened, |event| match event {
            crate::AcpSessionEvent::Completed { completed } => completed.result.is_ok(),
            _ => false,
        })
        .await?;
        assert!(
            runtime
                .acp()
                .session_snapshot(opened.target.clone())
                .await?
                .observation_gap
                .is_none()
        );

        let second = call(
            &read,
            "next",
            json!({
                "sessionId": thread, "readScope": page["readScope"], "before": cursor
            }),
        )
        .await?;
        assert_eq!(second["historyPage"]["cut"], page["historyPage"]["cut"]);
        assert_eq!(
            second["historyPage"]["entries"][0]["preview"],
            "older input"
        );
        assert!(second["historyPage"]["next"].is_null());
        call(
            &read,
            "close-scope",
            json!({
                "sessionId": thread, "readScope": page["readScope"], "closeReadScope": true,
            }),
        )
        .await?;
        Ok::<_, anyhow::Error>(())
    }
    .await;
    let shutdown = runtime.shutdown_runtime().await;
    result?;
    shutdown?;
    Ok(())
}

async fn wait_for_acp_event(
    opened: &mut crate::AcpSessionOpen,
    mut predicate: impl FnMut(&crate::AcpSessionEvent) -> bool,
) -> Result<()> {
    let observation = opened
        .observation
        .as_mut()
        .context("desktop observation was not available")?;
    timeout(DEADLINE, async {
        loop {
            let event = observation.recv().await.context("ACP observation ended")?;
            ensure!(
                !matches!(event, crate::AcpSessionEvent::Gap { .. }),
                "ACP observation lost its stream: {event:?}"
            );
            if predicate(&event) {
                return Ok(());
            }
        }
    })
    .await?
}

async fn prepare_permission(
    fixture: &Fixture,
    options: &[(&str, &str)],
    raw_input: Option<&Value>,
) -> Result<()> {
    tokio::fs::write(fixture.home.path().join("mode"), "mcp-permission").await?;
    let mut request = json!({
        "toolCall": {"toolCallId": "peer-tool", "name": "fixture_tool", "title": "Fixture tool"},
        "options": options.iter().map(|(id, kind)| json!({"optionId": id, "name": id, "kind": kind})).collect::<Vec<_>>()
    });
    if let Some(raw_input) = raw_input {
        request["toolCall"]["rawInput"] = raw_input.clone();
    }
    tokio::fs::write(
        fixture.home.path().join("permission-request.json"),
        serde_json::to_vec(&request)?,
    )
    .await?;
    Ok(())
}

async fn wait_for_pending_permission(fixture: &Fixture, thread: &str) -> Result<()> {
    let row = acp::directory_row(fixture.runtime.session_reads(), thread)?
        .context("ACP directory row")?;
    let resident =
        acp::resident(fixture.runtime.session_reads(), &row)?.context("resident ACP owner")?;
    timeout(
        DEADLINE,
        resident
            .resources
            .session()?
            .activity_changes()
            .wait_for(|state| *state == Some(PromptActivity::WaitingInteraction)),
    )
    .await??;
    Ok(())
}

fn recover_request(
    fixture: &Fixture,
    row: &crate::SessionDirectoryRow,
) -> Result<crate::OpenAcpSessionRequest> {
    let crate::AgentBackend::Acp { reference } = &row.backend else {
        anyhow::bail!("expected ACP directory row");
    };
    Ok(crate::OpenAcpSessionRequest {
        account_id: reference.account_id.clone(),
        expected_connection_revision: fixture.revision,
        workspace_id: row.workspace_id.clone(),
        thread_id: Some(row.thread_id.clone()),
        intent: crate::AcpOpenIntent::Recover {
            session_id: reference.acp_session_id.clone(),
        },
    })
}

fn assert_tool_approval_detail(detail: &Value, expected: Value) {
    assert_eq!(detail["kind"], "toolApproval");
    assert_eq!(detail["detail"], json!({"request": expected}));
}

#[tokio::test]
async fn native_read_and_shutdown_of_queued_approval() -> Result<()> {
    use any_agent::thread::{
        current::{RuntimeEpoch, ThreadCurrent},
        permissions::{PermissionRecord, PermissionState},
    };
    use pl_studio_storage::studio_store::directory::{DirectoryDelta, SessionDirectoryUpsert};

    let fixture = Fixture::new("session-tools-native-approval").await?;
    let runtime = &fixture.runtime;
    let result = async {
        let (delta, _, agent) = DirectoryDelta::register_session(SessionDirectoryUpsert {
            session_id: "native-approval".into(),
            workspace_id: &fixture.workspace.id,
            title: "Native approval",
            mode: crate::mode::ThreadModeId::auto(),
            workspace_mode: crate::ThreadWorkspaceMode::Local,
            workspace_path: fixture.workspace.path.clone(),
            role: crate::config::ROOT_AGENT_ROUTE_KEY,
        });
        runtime
            .workspaces
            .directory_state
            .commit_directory(delta)
            .await?;
        let thread_id = agent.thread_id;
        // Native's effective mode is FullAccess; model a saved, pending approval
        // without changing that policy or replacing the production reader.
        let mut current = ThreadCurrent::new(thread_id.clone(), RuntimeEpoch::new());
        let arguments = r#"{"path":"fixture.txt"}"#;
        current.state.permissions.insert(
            "approval".into(),
            PermissionRecord {
                id: "approval".into(),
                task_id: "task".into(),
                call_id: "call".into(),
                turn_id: "turn".into(),
                tool_id: "fixture_tool".into(),
                payload: OpaquePayload::new(
                    "pl.studio.tool-approval",
                    1,
                    serde_json::to_string(&json!({
                        "name": "fixture_tool",
                        "arguments": OpaquePayload::new("pl.tool.input", 1, arguments)?,
                        "workingDirectory": null
                    }))?,
                )?,
                state: PermissionState::Pending,
                response: None,
                revision: 1,
                created_at: 1,
                updated_at: 1,
            },
        );
        let paths = runtime
            .store
            .product()
            .registered_session_paths(&thread_id)?;
        tokio::fs::create_dir_all(paths.root()).await?;
        crate::agent_host::current_file::current_file(paths.root().into(), thread_id.clone())
            .save(current)
            .await?;
        let read = tool(&fixture, connector(&fixture), Operation::ReadInteraction)?;
        let snapshot = runtime.thread_snapshot(&thread_id).await?;
        let id = &snapshot
            .interactions
            .first()
            .context("Native approval identity")?
            .interaction_id;
        let detail = call(
            &read,
            "read-native",
            json!({"sessionId": thread_id, "interactionId": id}),
        )
        .await?;
        assert_tool_approval_detail(
            &detail,
            json!({
                "name": "fixture_tool", "arguments": arguments,
                "workingDirectory": null, "parentAgentId": null
            }),
        );
        let decide = tool(&fixture, connector(&fixture), Operation::DecideApproval)?;
        let guard = runtime.sessions().wait_for_lifecycle().await;
        let mut decision = call(
            &decide,
            "queued-native",
            json!({
                "sessionId": thread_id, "interactionId": id, "approve": true
            }),
        );
        if let std::task::Poll::Ready(result) = futures::poll!(&mut decision) {
            anyhow::bail!("unexpected decision: {result:?}");
        }
        let mut restore = Box::pin(runtime.sessions().restore_thread(&thread_id));
        assert!(futures::poll!(&mut restore).is_pending());
        runtime.sessions().seal_admission();
        // Both operations must leave the queue before shutdown can join the Bot.
        for error in [
            timeout(Duration::from_secs(3), decision)
                .await?
                .unwrap_err(),
            timeout(Duration::from_secs(3), restore).await?.unwrap_err(),
        ] {
            ensure!(
                format!("{error:#}").contains("runtime is closing"),
                "{error:#}"
            );
        }
        drop(guard);
        Ok::<_, anyhow::Error>(())
    }
    .await;
    let shutdown = runtime.shutdown_runtime().await;
    result?;
    shutdown?;
    Ok(())
}

#[tokio::test]
async fn protocol_approval_is_pending_in_both_reads_and_only_uses_once_options() -> Result<()> {
    let fixture = Fixture::new("mcp-permission").await?;
    let runtime = &fixture.runtime;
    runtime
        .acp()
        .set_permission_policy(pl_acp::session::AutomaticPermissionPolicy::Manual);
    let result = async {
        let mut opened = fixture.open().await?;
        Fixture::ready(&mut opened).await?;
        let thread = opened.target.thread_id.clone();
        let source = connector(&fixture);
        let get = tool(&fixture, source.clone(), Operation::Get)?;
        let read = tool(&fixture, source.clone(), Operation::ReadInteraction)?;
        let decide = tool(&fixture, source, Operation::DecideApproval)?;
        let mut first = None;
        for (attempt, options, approve, selected) in [
            ("allow", &[("persist", "allow_always"), ("once", "allow_once")][..], true, Some("once")),
            ("no-allow-once", &[("persist", "allow_always"), ("deny", "reject_once")][..], true, Some("deny")),
            ("reject", &[("persist", "reject_always"), ("deny", "reject_once")][..], false, Some("deny")),
            ("cancel", &[("persist", "reject_always")][..], false, None),
        ] {
            let raw_input = (attempt == "allow").then(|| json!({"path": "fixture.txt", "nested": [true, 7]}));
            prepare_permission(&fixture, options, raw_input.as_ref()).await?;
            runtime.acp().submit_composer(opened.target.clone(), attempt.into(), attempt.into(), Vec::new()).await?;
            wait_for_pending_permission(&fixture, &thread).await?;
            let card = call(&get, "get", json!({"sessionId": thread})).await?;
            assert_eq!(card["current"]["status"], "waitingInteraction");
            assert_eq!(card["pending"][0]["kind"], "toolApproval");
            assert_eq!(card["pending"][0]["summary"]["tool"], "fixture_tool");
            let id = card["pending"][0]["interactionId"].clone();
            let detail = call(&read, "read", json!({"sessionId": thread, "interactionId": id})).await?;
            assert_tool_approval_detail(&detail, json!({
                "name": "fixture_tool", "arguments": raw_input,
                "workingDirectory": null, "parentAgentId": null
            }));
            wait_for_acp_event(&mut opened, |event| matches!(event, crate::AcpSessionEvent::Permission { .. })).await?;
            let invalid = call(&decide, "invalid-new-denial", json!({
                "sessionId": thread, "interactionId": id, "approve": false, "reason": " "
            })).await.unwrap_err();
            assert!(format!("{invalid:#}").contains("denials require a reason"));

            let mut args = json!({"sessionId": thread, "interactionId": id, "approve": approve, "reason": "fixture"});
            if attempt == "no-allow-once" {
                let error = call(&decide, attempt, args.clone()).await.unwrap_err();
                assert!(format!("{error:#}").contains("AllowOnce"));
                let pending = call(&get, "still-pending", json!({"sessionId": thread})).await?;
                assert_eq!(pending["pending"][0]["interactionId"], id);
                args["approve"] = json!(false);
            }
            let (first_call, concurrent) = tokio::join!(
                call(&decide, attempt, args.clone()),
                call(&decide, "concurrent", args.clone())
            );
            assert_eq!(first_call?["status"], "resolved");
            assert_eq!(concurrent?["status"], "resolved");
            wait_for_acp_event(&mut opened, |event| matches!(event, crate::AcpSessionEvent::Completed { .. })).await?;
            let wire: Value = serde_json::from_slice(&tokio::fs::read(fixture.home.path().join("permission-outcome.json")).await?)?;
            match selected {
                Some(id) => assert_eq!(wire, json!({"outcome": "selected", "optionId": id})),
                None => assert_eq!(wire, json!({"outcome": "cancelled"})),
            }
            let mut retry = args.clone();
            retry["reason"] = json!("  fixture  ");
            let duplicate = call(&decide, "duplicate", retry).await?;
            assert_eq!(duplicate["status"], "resolved");
            for (key, value) in [("approve", json!(!args["approve"].as_bool().unwrap())), ("reason", json!("changed"))] {
                let mut changed = args.clone();
                changed[key] = value;
                let conflict = call(&decide, "changed", changed).await.unwrap_err();
                assert!(format!("{conflict:#}").contains("conflict"), "{key}: {conflict:#}");
            }
            let wrong_kind = tool(&fixture, connector(&fixture), Operation::ApprovePlan)?;
            let conflict = call(&wrong_kind, "wrong-kind", json!({"sessionId": thread, "interactionId": id}))
                .await.unwrap_err();
            assert!(format!("{conflict:#}").contains("conflict"));
            first.get_or_insert(args);
        }

        let row = acp::directory_row(runtime.session_reads(), &thread)?.context("ACP member")?;
        runtime.acp().close_session(opened.target.clone()).await?;
        drop(opened);
        let mut reopened = runtime.acp().open_session(recover_request(&fixture, &row)?).await?;
        Fixture::ready(&mut reopened).await?;
        prepare_permission(&fixture, &[("persist", "allow_always")], None).await?;
        runtime.acp().submit_composer(reopened.target.clone(), "fresh".into(), "fresh".into(), Vec::new()).await?;
        wait_for_pending_permission(&fixture, &thread).await?;
        let stale = call(&decide, "stale", first.context("first permission")?).await.unwrap_err();
        assert!(format!("{stale:#}").contains("no longer pending in this instance"));
        let pending = call(&get, "fresh-pending", json!({"sessionId": thread})).await?;
        assert_eq!(pending["pending"].as_array().unwrap().len(), 1);
        let permission = runtime.session_reads().acp_pending_permissions(&reopened.target)?[0].id;
        runtime.acp().answer_permission(reopened.target.clone(), crate::AcpPermissionId {
            instance: permission.instance, sequence: permission.sequence,
        }, Some("persist".into()), false).await?;
        let desktop_replay = call(&decide, "desktop-replay", json!({
            "sessionId": thread, "interactionId": pending["pending"][0]["interactionId"], "approve": true
        })).await?;
        assert_eq!(desktop_replay["status"], "resolved");
        wait_for_acp_event(&mut reopened, |event| matches!(event, crate::AcpSessionEvent::Completed { .. })).await?;

        prepare_permission(&fixture, &[("once", "allow_once")], None).await?;
        let running = runtime.acp().submit_composer(reopened.target.clone(), "interrupt".into(), "interrupt".into(), Vec::new()).await?;
        wait_for_pending_permission(&fixture, &thread).await?;
        let pending = call(&get, "before-interrupt", json!({"sessionId": thread})).await?;
        runtime.acp().interrupt_session(reopened.target.clone(), running.run).await?;
        let cancelled = call(&decide, "cancelled", json!({
            "sessionId": thread, "interactionId": pending["pending"][0]["interactionId"], "approve": false, "reason": "interrupt"
        })).await.unwrap_err();
        assert!(format!("{cancelled:#}").contains("conflict: already cancelled"));
        wait_for_acp_event(&mut reopened, |event| matches!(event, crate::AcpSessionEvent::Completed { .. })).await?;
        Ok::<_, anyhow::Error>(())
    }.await;
    let shutdown = runtime.shutdown_runtime().await;
    result?;
    shutdown?;
    Ok(())
}

#[tokio::test]
async fn desktop_cancellation_and_wire_fallback_have_distinct_permission_receipts() -> Result<()> {
    let fixture = Fixture::new("mcp-permission").await?;
    let runtime = &fixture.runtime;
    runtime
        .acp()
        .set_permission_policy(pl_acp::session::AutomaticPermissionPolicy::Manual);
    let result = async {
        let mut opened = fixture.open().await?;
        Fixture::ready(&mut opened).await?;
        let target = &opened.target;
        let thread = target.thread_id.clone();
        let source = connector(&fixture);
        let get = tool(&fixture, source.clone(), Operation::Get)?;
        let decide = tool(&fixture, source, Operation::DecideApproval)?;
        for (attempt, options) in [
            ("desktop-cancel", &[("once", "allow_once")][..]),
            ("desktop-reject", &[("deny", "reject_once")][..]),
            ("bot-fallback", &[("once", "allow_once")][..]),
            ("race-cancel-first", &[("once", "allow_once")][..]),
            ("race-approve-first", &[("once", "allow_once")][..]),
        ] {
            prepare_permission(&fixture, options, None).await?;
            runtime.acp().submit_composer(opened.target.clone(), attempt.into(), attempt.into(), vec![]).await?;
            wait_for_pending_permission(&fixture, &thread).await?;
            let key = call(&get, attempt, json!({"sessionId": thread})).await?["pending"][0]["interactionId"].clone();
            let permission = runtime.session_reads().acp_pending_permissions(&opened.target)?[0].id;
            let permission = crate::AcpPermissionId { instance: permission.instance, sequence: permission.sequence };
            let args = |approve: bool, reason: Option<&str>| {
                json!({"sessionId": thread, "interactionId": key, "approve": approve, "reason": reason})
            };
            let (cancelled, approved, reason, wire) = match attempt {
                "desktop-cancel" => {
                    runtime.acp().answer_permission(opened.target.clone(), permission, None, false).await?;
                    (true, false, None, json!({"outcome": "cancelled"}))
                }
                "desktop-reject" => {
                    runtime.acp().answer_permission(opened.target.clone(), permission, Some("deny".into()), false).await?;
                    (false, false, None, json!({"outcome": "selected", "optionId": "deny"}))
                }
                "bot-fallback" => {
                    let receipt = call(&decide, attempt, args(false, Some("deny once"))).await?;
                    assert_eq!(receipt["status"], "resolved");
                    (false, false, Some("deny once"), json!({"outcome": "cancelled"}))
                }
                _ => {
                    let desktop = runtime.acp().answer_permission(opened.target.clone(), permission, None, false);
                    let bot = call(&decide, attempt, args(true, None));
                    let (desktop, bot) = if attempt == "race-cancel-first" {
                        tokio::join!(biased; desktop, bot)
                    } else {
                        let (bot, desktop) = tokio::join!(biased; bot, desktop);
                        (desktop, bot)
                    };
                    match desktop {
                        Ok(()) => {
                            let conflict = bot.unwrap_err();
                            assert!(format!("{conflict:#}").contains("conflict: already cancelled"));
                            (true, false, None, json!({"outcome": "cancelled"}))
                        }
                        Err(error) => {
                            assert_eq!(error.kind, crate::AcpBusinessFailureKind::Stale);
                            assert_eq!(bot?["status"], "resolved");
                            (false, true, None, json!({"outcome": "selected", "optionId": "once"}))
                        }
                    }
                }
            };
            for approve in [false, true] {
                let replay = call(&decide, "retry", args(approve, reason)).await;
                if !cancelled && approve == approved {
                    assert_eq!(replay?["status"], "resolved", "{attempt}");
                } else {
                    let text = format!("{:#}", replay.unwrap_err());
                    let expected = if cancelled { "conflict: already cancelled" } else { "conflict: already resolved with a different decision" };
                    assert!(text.contains(expected), "{attempt}, approve={approve}: {text}");
                }
            }
            wait_for_acp_event(&mut opened, |event| matches!(event, crate::AcpSessionEvent::Completed { .. })).await?;
            let actual: Value = serde_json::from_slice(&tokio::fs::read(fixture.home.path().join("permission-outcome.json")).await?)?;
            assert_eq!(actual, wire, "{attempt}");
        }
        Ok::<_, anyhow::Error>(())
    }.await;
    let shutdown = runtime.shutdown_runtime().await;
    result?;
    shutdown?;
    Ok(())
}

#[tokio::test]
async fn cold_send_loads_original_member_and_hands_parked_permission_to_desktop() -> Result<()> {
    let fixture = Fixture::new("replay").await?;
    let runtime = &fixture.runtime;
    runtime
        .acp()
        .set_permission_policy(pl_acp::session::AutomaticPermissionPolicy::Manual);
    let result = async {
        let mut opened = fixture.open().await?;
        Fixture::ready(&mut opened).await?;
        let old = opened.target.clone();
        let row = acp::directory_row(runtime.session_reads(), &old.thread_id)?.context("ACP member")?;
        let request = recover_request(&fixture, &row)?;
        runtime.acp().close_session(old.clone()).await?;
        drop(opened);
        prepare_permission(&fixture, &[("once", "allow_once")], None).await?;
        let source = connector(&fixture);
        let send = tool(&fixture, source.clone(), Operation::Send)?;
        let get = tool(&fixture, source.clone(), Operation::Get)?;
        let decide = tool(&fixture, source, Operation::DecideApproval)?;
        let receipt = call(&send, "cold-send", json!({
            "sessionId": old.thread_id, "text": "cold Bot input"
        })).await?;
        assert_eq!(receipt["accepted"], true);
        wait_for_pending_permission(&fixture, &old.thread_id).await?;
        let opened_row = acp::directory_row(runtime.session_reads(), &old.thread_id)?.context("parked member")?;
        let resident = acp::resident(runtime.session_reads(), &opened_row)?.context("parked owner")?;
        let session = resident.resources.session()?.clone();
        assert!(!session.has_observation());
        let pending_run = session.snapshot().await?.active_run.context("parked active run")?;
        assert!(!fixture.home.path().join("permission-outcome.json").exists());
        let sessions = fixture.business_sessions()?;
        assert_eq!(sessions.len(), 2);
        assert_eq!(sessions[0], sessions[1], "load must reuse the same remote identity and cwd");
        let calls = tokio::fs::read_to_string(fixture.home.path().join("business-calls")).await?;
        assert_eq!(calls.lines().collect::<Vec<_>>(), ["session/new", "session/close", "session/load", "session/prompt"]);
        let prompts = tokio::fs::read_to_string(fixture.home.path().join("business-prompts.jsonl")).await?;
        assert!(prompts.contains("cold Bot input"));
        assert_eq!(prompts.lines().count(), 1);

        let mut desktop = runtime.acp().open_session(request).await?;
        assert_eq!(desktop.target.thread_id, old.thread_id);
        assert_ne!(desktop.target.instance, old.instance);
        assert!(desktop.active_run.is_some());
        assert_eq!(desktop.active_run.as_ref().unwrap().sequence, pending_run.sequence);
        assert!(session.has_observation());
        Fixture::ready(&mut desktop).await?;
        wait_for_acp_event(&mut desktop, |event| matches!(event, crate::AcpSessionEvent::Permission { .. })).await?;
        let pending = call(&get, "pending", json!({"sessionId": old.thread_id})).await?;
        call(&decide, "allow", json!({
            "sessionId": old.thread_id, "interactionId": pending["pending"][0]["interactionId"], "approve": true
        })).await?;
        wait_for_acp_event(&mut desktop, |event| matches!(event, crate::AcpSessionEvent::Completed { .. })).await?;
        tokio::fs::write(fixture.home.path().join("mode"), "replay").await?;
        for _ in 0..2 {
            let live = session.submit_host_prompt(vec![pl_acp::session::schema::ContentBlock::Text(
                pl_acp::session::schema::TextContent::new("later host prompt"),
            )], &CancellationToken::new()).await?;
            wait_for_acp_event(&mut desktop, |event| matches!(event, crate::AcpSessionEvent::HostPromptStarted { run } if run.sequence == live.sequence)).await?;
            wait_for_acp_event(&mut desktop, |event| matches!(event, crate::AcpSessionEvent::Completed { completed } if completed.run.sequence == live.sequence)).await?;
        }

        // Stop a later cold send without attaching a desktop.
        let closed = runtime.acp().close_session(desktop.target.clone()).await?;
        assert!(closed.local_complete && !closed.cleanup_timed_out, "{closed:?}");
        drop(desktop);
        prepare_permission(&fixture, &[("once", "allow_once")], None).await?;
        call(&send, "cold-close", json!({
            "sessionId": old.thread_id, "text": "pending when closed"
        })).await?;
        wait_for_pending_permission(&fixture, &old.thread_id).await?;
        let current_row = acp::directory_row(runtime.session_reads(), &old.thread_id)?.context("ACP member")?;
        let resident = acp::resident(runtime.session_reads(), &current_row)?.context("retained ACP owner")?;
        let closed = runtime.acp().close_session(resident.target.clone()).await?;
        assert!(closed.local_complete && !closed.cleanup_timed_out && closed.owner_failures.is_empty(), "{closed:?}");
        let outcome: Value = serde_json::from_slice(
            &tokio::fs::read(fixture.home.path().join("permission-outcome.json")).await?
        )?;
        assert_eq!(outcome, json!({"outcome": "cancelled"}));
        Ok::<_, anyhow::Error>(())
    }.await;
    let shutdown = runtime.shutdown_runtime().await;
    result?;
    shutdown?;
    Ok(())
}

#[tokio::test]
async fn cold_send_reports_load_rejection_without_creating_or_prompting() -> Result<()> {
    let fixture = Fixture::new("replay").await?;
    let runtime = &fixture.runtime;
    let result = async {
        let mut opened = fixture.open().await?;
        Fixture::ready(&mut opened).await?;
        let target = opened.target.clone();
        runtime.acp().close_session(target.clone()).await?;
        drop(opened);
        tokio::fs::write(
            fixture.home.path().join("mode"),
            "session-tools-recovery-rejected",
        )
        .await?;
        let send = tool(&fixture, connector(&fixture), Operation::Send)?;
        let error = call(
            &send,
            "rejected",
            json!({
                "sessionId": target.thread_id, "text": "must never reach the peer"
            }),
        )
        .await
        .unwrap_err();
        let message = format!("{error:#}");
        assert!(message.contains("could not recover"), "{message}");
        assert!(message.contains("ACP RPC -32602"), "{message}");
        let original = error
            .downcast_ref::<crate::AcpBusinessFailure>()
            .context("original ACP recovery failure was lost")?;
        assert_eq!(original.message, "existing remote session missing");
        let calls = tokio::fs::read_to_string(fixture.home.path().join("business-calls")).await?;
        assert_eq!(
            calls.lines().collect::<Vec<_>>(),
            ["session/new", "session/close", "session/load"]
        );
        assert!(!fixture.home.path().join("business-prompts.jsonl").exists());
        Ok::<_, anyhow::Error>(())
    }
    .await;
    let shutdown = runtime.shutdown_runtime().await;
    result?;
    shutdown?;
    Ok(())
}
