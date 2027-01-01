//! Target-bound context preparation, ordinary compaction and recovery.

use super::*;
use crate::instruction::load_builtin_catalog;
use crate::mode::SavedThreadModeExt;
use any_agent::{
    context::{ContextContent, ContextSnapshot},
    model::{ModelFactory, ModelRequest, ToolCallMode},
    thread::{
        AgentHost, ContextReplacementReason, ModelStepLimit, ReplaceContext, TurnInput,
        extensions::ExtensionMutation,
    },
};
use anyhow::{Context, Result};
use pl_model::{
    config::{AccountConfig, AccountId, ModelRouteConfig},
    model::{CatalogModel, ModelTransportProfile},
};
use pl_provider_fixture::{FixtureServer, Protocol, Reply, Step, responses_text};
use serde_json::json;

fn turn(id: &str, text: &str) -> TurnInput {
    TurnInput {
        turn_id: id.into(),
        attempt_prefix: id.into(),
        content: vec![ContextContent::Text { text: text.into() }],
        max_model_steps: ModelStepLimit::Limited(2.try_into().unwrap()),
        cancellation: Default::default(),
    }
}

async fn install_native_controls(thread: &AgentHost) -> Result<()> {
    install_controls(thread, false, "resident_fixture").await
}

async fn install_controls(thread: &AgentHost, add_mcp: bool, resident_id: &str) -> Result<()> {
    use any_agent::{
        context::OpaquePayload,
        tool::{
            ToolOutput,
            opaque::{CallContext, Registration, ToolDocumentation, ToolError},
        },
    };
    use pl_agent_tool::{Tool, ToolDefinition, ToolHandle};
    struct Resident(ToolDefinition);
    impl Tool for Resident {
        type Input = OpaquePayload;
        type Context = CallContext;
        type Output = ToolOutput;
        type Error = ToolError;

        fn definition(&self) -> &ToolDefinition {
            &self.0
        }

        async fn execute(
            &self,
            _: Self::Input,
            _: Self::Context,
        ) -> Result<Self::Output, Self::Error> {
            Ok(ToolOutput::json(json!("resident")))
        }
    }
    let definition = ToolDefinition::text(resident_id, "RESIDENT_CURRENT interface.")?;
    let resident = Registration::prepare(resident_id.into(), definition.clone(), false)?
        .attach(ToolHandle::new(Resident(definition)))
        .with_documentation(ToolDocumentation::Resident);
    let mut tools = vec![
        resident,
        pl_tool::lua::LuaTool::new().registration()?,
        crate::agent_host::tools::discovery()?,
        pl_tool::task_control::register()?,
        pl_tool::return_control_now::register()?,
        pl_tool::wait::register()?,
    ];
    if add_mcp {
        let definition = ToolDefinition::json(
            "mcp__fixture__lookup",
            "Read a fixture value.",
            json!({"type": "object"}),
        )?;
        tools.push(
            Registration::prepare("mcp__fixture__lookup".into(), definition.clone(), false)?
                .attach(ToolHandle::new(Resident(definition))),
        );
    }
    thread.register_tools(tools).await?;
    Ok(())
}

#[tokio::test]
async fn shorter_repair_above_automatic_threshold_sends_only_one_compaction() -> Result<()> {
    run_context_repair(false, true).await
}

#[tokio::test]
async fn compaction_preserves_reactivated_skills_without_repeating_inference() -> Result<()> {
    run_context_repair(true, true).await
}

#[tokio::test]
async fn standalone_turn_compacts_without_a_mode_snapshot() -> Result<()> {
    run_context_repair(false, false).await
}

async fn run_context_repair(change_skill: bool, with_mode: bool) -> Result<()> {
    use axum::{
        Json, Router,
        http::{StatusCode, header::CONTENT_TYPE},
        response::IntoResponse,
        routing::post,
    };
    use std::sync::{Arc, Mutex};
    use tokio::{
        sync::Notify,
        time::{Duration, timeout},
    };
    use tokio_util::sync::CancellationToken;

    let release_failure = Arc::new(Notify::new());
    let received_first = Arc::new(Notify::new());
    let release_compaction = Arc::new(Notify::new());
    let received_compaction = Arc::new(Notify::new());
    let requests = Arc::new(Mutex::new(Vec::new()));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let endpoint = format!("http://{}/v1", listener.local_addr()?);
    let app =
        Router::new().route(
            "/v1/responses",
            post({
                let release_failure = release_failure.clone();
                let received_first = received_first.clone();
                let release_compaction = release_compaction.clone();
                let received_compaction = received_compaction.clone();
                let requests = requests.clone();
                move |Json(body): Json<serde_json::Value>| async move {
                    let index = {
                        let mut requests = requests.lock().unwrap();
                        requests.push(body.to_string());
                        requests.len()
                    };
                    if index == 1 {
                        received_first.notify_one();
                        release_failure.notified().await;
                        return (StatusCode::BAD_REQUEST, Json(json!({"error":{
                    "code":"context_length_exceeded","message":"fixture context overflow"
                }}))).into_response();
                    }
                    if index == 2 {
                        received_compaction.notify_one();
                        release_compaction.notified().await;
                    }
                    let output = match index {
                        2 => "shorter compacted ledger still contains several tokens",
                        3 => "recovered original generation",
                        _ => return StatusCode::UNPROCESSABLE_ENTITY.into_response(),
                    };
                    let mut events =
                        responses_text(output, &format!("response-{index}"), "repair-model");
                    if index == 2 {
                        events.last_mut().unwrap()["response"]["usage"] = json!({
                            "input_tokens": 11, "output_tokens": 7, "total_tokens": 18
                        });
                    }
                    let mut sse = events
                        .into_iter()
                        .map(|event| format!("data: {event}\n\n"))
                        .collect::<String>();
                    sse.push_str("data: [DONE]\n\n");
                    ([(CONTENT_TYPE, "text/event-stream")], sse).into_response()
                }
            }),
        );
    let mut config = crate::StudioConfig::default_config()?;
    config.models.accounts.clear();
    let account = AccountId::new("repair-fixture")?;
    let mut model = CatalogModel::compatible("repair-model");
    model
        .spec
        .binding
        .set_transport(ModelTransportProfile::responses_http());
    model.spec.metadata.context_window = Some(128_000);
    model.spec.metadata.auto_compact_token_limit = Some(1);
    config.models.accounts.insert(
        account.clone(),
        AccountConfig::from_explicit_models(
            pl_model_openai::endpoint::endpoint(Some(endpoint)),
            vec![model],
        ),
    );
    let route = config.models.resolve_route(
        crate::config::root_agent_route_id(),
        &ModelRouteConfig {
            account_id: account,
            model_id: "repair-model".into(),
            effort: None,
        },
    )?;
    assert_eq!(route.context.auto_compact_limit, Some(1));
    let model = ThreadModel::new(pl_model::runtime::from_route(&route)?, None);
    let thread = AgentHost::start(
        "single-repair".into(),
        ModelFactory::new(model.clone()).open_session().await?,
    )?;
    install_native_controls(&thread).await?;
    let dynamic_facts = [
        (
            crate::context_preparation::facts::RESIDENT_SOURCE,
            "RESIDENT_OBSOLETE",
        ),
        (
            crate::instruction::PROJECT_INSTRUCTIONS_SOURCE,
            "CURRENT_PROJECT_RULE",
        ),
        (
            crate::agent_host::tools::PLATFORM_SOURCE,
            "CURRENT_PLATFORM",
        ),
        (
            crate::agent_host::tools::SESSION_FILES_SOURCE,
            "CURRENT_SESSION_FILES",
        ),
    ];
    let instructions = Arc::new(load_builtin_catalog());
    let modes = crate::mode::ThreadModeManager::default();
    let mut workflow = None;
    let mut initial_facts = dynamic_facts
        .iter()
        .map(|&(source, text)| crate::agent_host::tools::runtime_text_fact(source, text.to_owned()))
        .collect::<Vec<_>>();
    if with_mode {
        let mode = crate::studio::thread::register_builtins(&modes, &instructions)?
            .mode(&crate::mode::ThreadModeId::auto())
            .context("Auto mode")?;
        if !change_skill {
            let binding = mode.workflow_binding().context("auto workflow")?;
            let mut state = crate::workflow_tool::WorkflowSessionState {
                revision: 1,
                current_run: Some(crate::workflow_tool::new_run(&binding, None, "original", 1)),
                ..Default::default()
            };
            thread
                .mutate_extensions(vec![ExtensionMutation::Put {
                    id: crate::workflow_tool::WORKFLOW_EXTENSION.into(),
                    expected_revision: None,
                    payload: crate::workflow_tool::encode_workflow_state(&state)?,
                }])
                .await?;
            let previous_id = state.current_run.as_ref().unwrap().run_id.clone();
            let section = crate::workflow_tool::workflow_model_context_section(
                &state,
                Some(binding.clone()),
            )?
            .context("initial workflow projection")?;
            initial_facts.push(crate::agent_host::tools::runtime_text_fact(
                crate::workflow_tool::WORKFLOW_EXTENSION,
                section.content,
            ));
            state.revision += 1;
            state.current_run = Some(crate::workflow_tool::new_run(&binding, None, "advanced", 2));
            workflow = Some((previous_id, state));
        }
        thread
            .mutate_extensions(vec![ExtensionMutation::Put {
                id: crate::mode::MODE_EXTENSION.into(),
                expected_revision: None,
                payload: crate::mode::encode_mode_snapshot(
                    &crate::mode::SavedThreadMode::capture(&mode, None),
                )?,
            }])
            .await?;
    }
    let skill =
        |description| any_agent::context::OpaquePayload::new(SKILL_VIEW_FORMAT, 1, description);
    if change_skill {
        thread
            .mutate_extensions(vec![
                ExtensionMutation::Put {
                    id: "skill:fixture".into(),
                    expected_revision: None,
                    payload: skill("frozen Skill")?,
                },
                ExtensionMutation::Put {
                    id: "skill:consumed".into(),
                    expected_revision: None,
                    payload: skill("consumed Skill")?,
                },
            ])
            .await?;
    }
    thread
        .replace_context(ReplaceContext {
            expected_revision: 0,
            reason: ContextReplacementReason::Rebuild,
            records: vec![any_agent::context::ContextRecord {
                tool_data: Default::default(),
                id: "large-ledger".into(),
                turn_id: None,
                source: any_agent::context::ContextSource::User,
                content: vec![ContextContent::Text {
                    text: "ORIGINAL_LEDGER ".repeat(100).into(),
                }],
                tool_calls: vec![],
            }],
        })
        .await?;
    thread.patch_runtime_facts(initial_facts).await?;
    let shutdown = CancellationToken::new();
    let server = tokio::spawn(
        axum::serve(listener, app)
            .with_graceful_shutdown(shutdown.clone().cancelled_owned())
            .into_future(),
    );
    let result = async {
        let input = turn("repaired-turn", "KEEP_ORIGINAL_USER_INPUT");
        let _cancel = input.cancellation.clone().drop_guard();
        let run = thread.run_turn(input);
        tokio::pin!(run);
        tokio::select! {
            result = &mut run => anyhow::bail!("Turn ended before the original request: {result:?}"),
            reached = timeout(Duration::from_secs(5), received_first.notified()) => {
                reached.context("waiting for the original request")?;
            }
        }
        // Install automatic preparation after the original request is in flight so the test
        // reaches the service failure with input already above the automatic threshold.
        thread
            .set_context_preparation(Some(preparer(
                &route,
                model,
                with_mode.then_some(modes),
                instructions.clone(),
            )))
            .await?;
        release_failure.notify_one();
        tokio::select! {
            result = &mut run => anyhow::bail!("Turn ended before the compaction request: {result:?}"),
            reached = timeout(Duration::from_secs(5), received_compaction.notified()) => {
                reached.context("waiting for the compaction request")?;
            }
        }
        if change_skill {
            let revision = thread.snapshot().extensions["skill:fixture"].revision;
            thread
                .mutate_extensions(vec![ExtensionMutation::Put {
                    id: "skill:fixture".into(),
                    expected_revision: Some(revision),
                    payload: skill("updated Skill")?,
                }, ExtensionMutation::Put {
                    id: "skill:new".into(), expected_revision: None, payload: skill("new Skill")?,
                }])
                .await?;
        }
        if !change_skill {
            // An unrelated OnDemand publication occurs while the paid compaction reply is held.
            install_controls(&thread, true, "resident_fixture").await?;
        }
        if let Some((_, state)) = &workflow {
            let id = crate::workflow_tool::WORKFLOW_EXTENSION;
            let revision = thread.snapshot().extensions[id].revision;
            thread.mutate_extensions(vec![ExtensionMutation::Put {
                id: id.into(),
                expected_revision: Some(revision),
                payload: crate::workflow_tool::encode_workflow_state(state)?,
            }]).await?;
        }
        thread.patch_runtime_facts(vec![
            crate::agent_host::tools::runtime_text_fact("fixture.concurrent", "DURING_COMPACTION".to_owned()),
        ]).await?;
        release_compaction.notify_one();
        timeout(Duration::from_secs(5), run)
            .await
            .context("waiting for the repaired Turn")
    }
    .await;
    let snapshot = thread.snapshot();
    release_failure.notify_one();
    release_compaction.notify_one();
    shutdown.cancel();
    let closed = thread.close().await;
    let server = timeout(Duration::from_secs(5), server).await;
    let result = result?;
    closed?;
    server???;
    assert!(snapshot.extensions.contains_key(LATEST_RECEIPT));
    let sent = requests.lock().unwrap().clone();
    assert_eq!(
        sent.len(),
        3,
        "unexpected request after the compaction result: {result:?}"
    );
    assert!(sent[0].contains("ORIGINAL_LEDGER") && sent[0].contains("KEEP_ORIGINAL_USER_INPUT"));
    assert!(sent[1].contains(&policy(&instructions).requirement));
    for (_, text) in dynamic_facts {
        assert!(sent[0].contains(text));
        assert!(!sent[1].contains(text));
        if let Some(next) = sent.get(2) {
            if text == "RESIDENT_OBSOLETE" {
                assert!(!next.contains(text));
                assert_eq!(next.matches("RESIDENT_CURRENT").count(), 1);
            } else {
                assert!(next.contains(text));
            }
        }
    }
    if change_skill {
        assert_eq!(
            snapshot.extensions["skill:fixture"].payload.content(),
            "updated Skill"
        );
        assert!(!snapshot.extensions.contains_key("skill:consumed"));
        assert_eq!(
            snapshot.extensions["skill:new"].payload.content(),
            "new Skill"
        );
        let saved = &snapshot.extensions[LATEST_RECEIPT];
        let receipt = decode_receipt(saved.payload.version(), saved.payload.content())?;
        assert!(receipt.error.is_none());
        assert_eq!(receipt.accounting.usage.total_tokens, Some(18));
    }
    result?;
    assert!(
        sent[2].contains("shorter compacted ledger")
            && sent[2].contains("KEEP_ORIGINAL_USER_INPUT")
    );
    assert!(!sent[2].contains("ORIGINAL_LEDGER"));
    assert_eq!(sent[2].matches("DURING_COMPACTION").count(), 1);
    if let Some((old_id, state)) = workflow {
        assert!(sent[0].contains(&old_id));
        assert!(!sent[1].contains(&old_id));
        let current_id = state.current_run.unwrap().run_id;
        assert!(sent[2].contains(&current_id));
        assert!(!sent[2].contains(&old_id));
        // Inspect the atomic replacement itself. The next preparation can
        // independently refresh facts and must not conceal a stale commit.
        let effects = thread.effects().await?;
        let mut replacements = effects
            .iter()
            .flat_map(|effect| effect.replacements.iter())
            .filter(|replacement| replacement.reason == ContextReplacementReason::Compaction);
        let replaced =
            serde_json::to_string(&replacements.next().context("committed compaction")?.current)?;
        assert!(replacements.next().is_none());
        assert!(replaced.contains(&current_id));
        assert!(!replaced.contains(&old_id));
    }
    Ok(())
}

#[tokio::test]
async fn larger_model_replays_history_directly_even_after_target_failure() -> Result<()> {
    let ledger = "prior ledger marker";
    let mut reported = responses_text("source answer", "source-turn", "source");
    reported.last_mut().unwrap()["response"]["usage"]["input_tokens"] = json!(37);
    let instructions = Arc::new(load_builtin_catalog());
    let source = FixtureServer::start(vec![Step::prompt(
        Protocol::ResponsesHttp,
        ledger,
        0,
        Reply::Sse(reported),
    )])
    .await?;
    let target = FixtureServer::start(vec![
        Step::prompt(
            Protocol::ResponsesHttp,
            "TARGET_PENDING_INPUT_ONLY",
            0,
            Reply::HttpError {
                status: 400,
                code: "invalid_request_error".into(),
                message: "fixture target error".into(),
            },
        ),
        Step::prompt(
            Protocol::ResponsesHttp,
            "TARGET_RETRY",
            1,
            Reply::Sse(responses_text("target continued", "target-turn", "target")),
        ),
    ])
    .await?;
    let mut config = crate::StudioConfig::default_config()?;
    config.models.accounts.clear();
    for (id, endpoint, window, threshold, base) in [
        ("source", source.base_url(), 272_000, 244_800, "SOURCE_BASE"),
        (
            "target",
            target.base_url(),
            1_000_000,
            900_000,
            "TARGET_BASE",
        ),
    ] {
        let mut model = CatalogModel::compatible(id);
        model
            .spec
            .binding
            .set_transport(ModelTransportProfile::responses_http());
        model.spec.metadata.context_window = Some(window);
        model.spec.metadata.max_context_window = Some(window);
        model.spec.max_output_tokens = Some(1024);
        model.spec.metadata.auto_compact_token_limit = Some(threshold);
        model.spec.metadata.instructions = base.into();
        config.models.accounts.insert(
            AccountId::new(id)?,
            AccountConfig::from_explicit_models(
                pl_model::protocol::providers::openai::compatible_endpoint(id, endpoint),
                vec![model],
            ),
        );
    }
    let resolve = |id: &str| {
        config.models.resolve_route(
            crate::config::root_agent_route_id(),
            &ModelRouteConfig {
                account_id: AccountId::new(id).unwrap(),
                model_id: id.into(),
                effort: None,
            },
        )
    };
    let source_route = resolve("source")?;
    let target_route = resolve("target")?;
    let source_model = ThreadModel::new(pl_model::runtime::from_route(&source_route)?, None);
    let modes = crate::mode::ThreadModeManager::default();
    let registry = crate::studio::thread::register_builtins(&modes, &instructions)?;
    let mode = registry
        .mode(&crate::mode::ThreadModeId::auto())
        .context("Auto mode")?;
    let snapshot: crate::instruction::InstructionSnapshot = serde_json::from_value(json!({
        "agent": {"id":"root:main", "scope":"root", "usageBinding":{"kind":"rootEntry","entry":"studio"},
            "revision":"1", "origin":"builtin"},
        "agentShape":{"state":"present","contentHash":any_agent::context::content_hash(b"fixture root instruction")},
        "base":{"source":{"kind":"modelBase","label":"model base"},"content":"SOURCE_BASE"},
        "baseMeta":{"delegationAvailable":false,"backend":"native"},
        "developer":[
            {"source":{"kind":"agentDefinition","label":"fixture root"},"content":"fixture root instruction"},
            {"source":{"kind":"modeDefinition","label":mode.descriptor().display_name},"content":mode.prompt()}
        ], "user":[]
    }))?;
    let thread = AgentHost::start(
        "usage-handoff".into(),
        ModelFactory::new(source_model.clone())
            .open_session()
            .await?,
    )?;
    install_native_controls(&thread).await?;
    thread
        .replace_context(ReplaceContext {
            expected_revision: 0,
            reason: ContextReplacementReason::Rebuild,
            records: snapshot.context_records("usage-handoff"),
        })
        .await?;
    thread
        .mutate_extensions(vec![
            ExtensionMutation::Put {
                id: crate::mode::MODE_EXTENSION.into(),
                expected_revision: None,
                payload: crate::mode::encode_mode_snapshot(
                    &crate::mode::SavedThreadMode::capture(&mode, None),
                )?,
            },
            ExtensionMutation::Put {
                id: crate::instruction::INSTRUCTIONS_EXTENSION.into(),
                expected_revision: None,
                payload: crate::instruction::encode_snapshot(&snapshot)?,
            },
            ExtensionMutation::Put {
                id: "studio.instructions.binding".into(),
                expected_revision: None,
                payload: any_agent::context::OpaquePayload::new(
                    "pl.studio.instruction-binding",
                    1,
                    serde_json::to_string(&instruction_binding(&source_route, &source_model))?,
                )?,
            },
        ])
        .await?;
    thread.run_turn(turn("source-turn", ledger)).await?;
    let before = thread.snapshot();
    let origin = before
        .last_attempt_usage_origin
        .as_ref()
        .context("source observation")?;
    assert_eq!(origin.context_revision, before.context.revision);
    assert_eq!(
        before.last_attempt_usage.as_ref().unwrap().input_tokens,
        Some(37)
    );
    let target_model = ThreadModel::new(pl_model::runtime::from_route(&target_route)?, None);
    let mut preview = before.context.records.to_vec();
    preview.push(any_agent::context::ContextRecord {
        tool_data: Default::default(),
        id: "target-input".into(),
        turn_id: Some("target-turn".into()),
        source: any_agent::context::ContextSource::User,
        content: vec![ContextContent::Text {
            text: "TARGET_PENDING_INPUT_ONLY".into(),
        }],
        tool_calls: vec![],
    });
    let request = ModelRequest {
        cache_scope_id: pl_model::runtime::CacheScopeId::for_thread("usage-handoff"),
        thread_id: "usage-handoff".into(),
        turn_id: "target-turn".into(),
        attempt_id: "target-turn:0".into(),
        context: ContextSnapshot {
            revision: before.context.revision,
            records: preview.into(),
        },
        tools: Default::default(),
        tool_call_mode: ToolCallMode::Parallel,
        solo_tool_ids: Default::default(),
        committed_private_context: None,
        resources: None,
        cancellation: Default::default(),
        stream: None,
    };
    let estimate = target_model
        .estimate_input(&request, None)
        .await?
        .context("rough text estimate")?;
    assert!(estimate.tokens < target_route.context.auto_compact_limit.unwrap());
    assert_eq!(
        target_model
            .compaction_decision(&request, None, false)
            .await?,
        pl_model::runtime::ThreadCompactionDecision::Keep
    );
    let model = crate::agent_host::configured_model(
        &target_route,
        Some(modes),
        None,
        instructions,
        None,
        Default::default(),
        None,
    )?;
    let update = any_agent::thread::RuntimeBundle::model_only(&thread, &thread.snapshot(), model);
    thread
        .apply_runtime_update(update)
        .await?
        .installed()
        .await?;
    let failed = thread
        .run_turn(turn("target-turn", "TARGET_PENDING_INPUT_ONLY"))
        .await
        .expect_err("the target rejects its first request");
    assert!(matches!(failed, any_agent::thread::ThreadError::Model(_)));
    assert!(failed.to_string().contains("fixture target error"));
    thread.run_turn(turn("retry-turn", "TARGET_RETRY")).await?;
    let after = thread.snapshot();
    assert!(!after.extensions.contains_key(LATEST_RECEIPT));
    assert_eq!(
        after.last_attempt_usage.as_ref().unwrap().input_tokens,
        Some(11),
        "source usage is not target usage"
    );
    thread.close().await?;
    let source_requests = source.finish().await?;
    assert_eq!(source_requests.len(), 1);
    let target_requests = target.finish().await?;
    assert_eq!(target_requests.len(), 2);
    for request in target_requests {
        let continuation = request.body.to_string();
        assert!(continuation.contains("source answer"));
        assert!(continuation.contains("TARGET_BASE"));
        assert!(continuation.contains(ledger));
        assert!(!continuation.contains("SOURCE_BASE"));
    }
    Ok(())
}

#[tokio::test]
async fn studio_projects_one_sdk_snapshot_across_twenty_turns_on_both_wire_protocols() -> Result<()>
{
    for protocol in [Protocol::Chat, Protocol::ResponsesHttp] {
        let steps = (0..22)
            .map(|index| {
                let id = format!("reply-{index}");
                let reply = if protocol == Protocol::Chat {
                    vec![
                        json!({"id":id,"model":"sdk-fixture","choices":[{"index":0,"delta":{"role":"assistant","content":"received"},"finish_reason":"stop"}]}),
                        json!({"id":id,"model":"sdk-fixture","choices":[],"usage":{"prompt_tokens":11,"completion_tokens":1,"total_tokens":12}}),
                    ]
                } else {
                    responses_text("received", &id, "sdk-fixture")
                };
                Step::prompt(protocol, format!("user turn {index}"), index, Reply::Sse(reply))
            })
            .collect();
        let fixture = FixtureServer::start(steps).await?;
        let mut config = crate::StudioConfig::default_config()?;
        config.models.accounts.clear();
        let account = AccountId::new("sdk-fixture")?;
        let mut definition = CatalogModel::compatible("sdk-fixture");
        definition
            .spec
            .binding
            .set_transport(if protocol == Protocol::Chat {
                ModelTransportProfile::chat_completions_http()
            } else {
                ModelTransportProfile::responses_http()
            });
        config.models.accounts.insert(
            account.clone(),
            AccountConfig::from_explicit_models(
                pl_model_openai::endpoint::endpoint(Some(fixture.base_url())),
                vec![definition],
            ),
        );
        let route = config.models.resolve_route(
            crate::config::root_agent_route_id(),
            &ModelRouteConfig {
                account_id: account,
                model_id: "sdk-fixture".into(),
                effort: None,
            },
        )?;
        let model = ThreadModel::new(pl_model::runtime::from_route(&route)?, None);
        let thread = AgentHost::start(
            "sdk-stability".into(),
            ModelFactory::new(model.clone()).open_session().await?,
        )?;
        install_native_controls(&thread).await?;
        thread
            .set_context_preparation(Some(preparer(
                &route,
                model,
                None,
                Arc::new(load_builtin_catalog()),
            )))
            .await?;
        for index in 0..20 {
            thread
                .run_turn(turn(
                    &format!("sdk-turn-{index}"),
                    &format!("user turn {index}"),
                ))
                .await?;
        }
        let snapshot = thread.snapshot();
        assert_eq!(
            snapshot.context.records.iter().filter(|record| {
                matches!(&record.source, any_agent::context::ContextSource::RuntimeFact { source_id }
                    if source_id == crate::context_preparation::facts::RESIDENT_SOURCE)
            }).count(),
            1,
        );
        install_controls(&thread, false, "new_resident").await?;
        thread
            .run_turn(turn("sdk-replaced", "user turn 20"))
            .await?;
        let snapshot = thread.snapshot();
        let references = snapshot.context.records.iter().filter(|record| {
            matches!(&record.source, any_agent::context::ContextSource::RuntimeFact { source_id }
                if source_id == crate::context_preparation::facts::RESIDENT_SOURCE)
        }).collect::<Vec<_>>();
        let [old, new] = references.as_slice() else {
            anyhow::bail!("expected one replacement for the original resident fact");
        };
        let [ContextContent::Text { text: old }] = old.content.as_slice() else {
            anyhow::bail!("expected original reference text");
        };
        let [ContextContent::Text { text: new }] = new.content.as_slice() else {
            anyhow::bail!("expected replacement reference text");
        };
        assert!(old.contains("id: resident_fixture"));
        assert!(new.contains("This reference supersedes earlier resident references."));
        assert!(new.contains("id: new_resident"));
        assert!(!new.contains("id: resident_fixture"));
        thread
            .register_tools(vec![
                pl_tool::lua::LuaTool::new().registration()?,
                crate::agent_host::tools::discovery()?,
                pl_tool::task_control::register()?,
                pl_tool::return_control_now::register()?,
                pl_tool::wait::register()?,
            ])
            .await?;
        thread.run_turn(turn("sdk-cleared", "user turn 21")).await?;
        assert!(
            thread.snapshot().runtime_facts.iter().any(|fact| {
                fact.source_id == crate::context_preparation::facts::RESIDENT_SOURCE
                    && fact.content.is_empty()
            }),
            "the latest SDK fact must clear the old snapshot"
        );
        thread.close().await?;
        let mut requests = fixture.finish().await?;
        assert_eq!(requests.len(), 22);
        let cleared = requests
            .pop()
            .context("request after removing resident tools")?;
        assert!(
            cleared
                .body
                .to_string()
                .contains("This source has no active facts")
        );
        let updated = requests
            .pop()
            .context("request after replacing resident tools")?;
        let updated_wire = updated.body.to_string();
        assert!(updated_wire.contains("This reference supersedes earlier resident references."));
        assert!(
            updated_wire.rfind("id: new_resident") > updated_wire.rfind("id: resident_fixture")
        );
        let mut prior_fact = None;
        for request in requests {
            let messages = request.body[if protocol == Protocol::Chat {
                "messages"
            } else {
                "input"
            }]
            .as_array()
            .context("model request messages")?;
            let matching = messages
                .iter()
                .filter(|item| item.to_string().contains("RESIDENT_CURRENT"))
                .collect::<Vec<_>>();
            let [fact] = matching.as_slice() else {
                anyhow::bail!("expected one resident fact in {protocol:?}");
            };
            assert!(
                fact.to_string()
                    .contains(crate::context_preparation::facts::RESIDENT_SOURCE)
            );
            if let Some(prior) = &prior_fact {
                assert_eq!(prior, *fact);
            }
            prior_fact = Some((*fact).clone());
            let tools = request.body["tools"]
                .as_array()
                .context("model request tools")?;
            assert_eq!(tools.len(), 5);
            assert!(
                !tools
                    .iter()
                    .any(|tool| tool.to_string().contains("resident_fixture"))
            );
        }
    }
    Ok(())
}

#[cfg(unix)]
#[tokio::test]
async fn studio_exec_and_patch_programs_reuse_the_reference_on_both_protocols() -> Result<()> {
    use crate::session::tools::{StudioCommandBinding, StudioThreadTools, StudioWorkspaceTools};
    use pl_provider_fixture::{RealtimeToolCall, responses_tool_calls};
    use pl_studio_storage::resource_store::FileResourceStore;
    use pl_tool::{
        command::{CommandProcessManager, WorkspaceExecutionBinding},
        execution_domain::{ExecutionDomainLease, ThreadExecutionDomains},
        workspace::{AgentWorkspace, ToolCapabilityConfig, ToolWorkspace, WorkspaceMutability},
    };

    for protocol in [Protocol::Chat, Protocol::ResponsesHttp] {
        let root = tempfile::tempdir()?;
        std::fs::write(root.path().join("item-0"), "seed-0\n")?;
        let mut steps = Vec::new();
        for index in 0..=20 {
            let call_id = format!("call-{index}");
            let reply = if index == 20 {
                if protocol == Protocol::Chat {
                    Reply::Sse(vec![json!({
                        "id": "end", "model": "program-fixture",
                        "choices": [{"index":0,"delta":{"role":"assistant","content":"done"},"finish_reason":"stop"}]
                    })])
                } else {
                    Reply::Sse(responses_text("done", "end", "program-fixture"))
                }
            } else {
                let item = index / 2;
                let code = if index % 2 == 0 {
                    format!(
                        "local p = proc.wait(tools.exec{{purpose='验证命令执行与输出', command='cat item-{item}'}}); assert(p.code == 0); return p.stdout"
                    )
                } else {
                    let next = item + 1;
                    format!(
                        "tools.apply_patch([=[*** Begin Patch\n*** Add File: item-{next}\n+seed-{next}\n*** End Patch]=]); return 'wrote-{next}'"
                    )
                };
                let arguments = json!({"input": format!("--! wake_ms=-1\n{code}")}).to_string();
                if protocol == Protocol::Chat {
                    Reply::Sse(vec![json!({
                        "id":call_id,"model":"program-fixture",
                        "choices":[{"index":0,"delta":{"role":"assistant","tool_calls":[{
                            "index":0,"id":call_id,"type":"function",
                            "function":{"name":"run_code","arguments":arguments}
                        }]},"finish_reason":"tool_calls"}]
                    })])
                } else {
                    Reply::Sse(responses_tool_calls(
                        &call_id,
                        "program-fixture",
                        &[RealtimeToolCall {
                            item_id: &call_id,
                            call_id: &call_id,
                            name: "run_code",
                            arguments,
                        }],
                    ))
                }
            };
            if index == 0 {
                steps.push(Step::prompt(protocol, "execute fixture chain", 0, reply));
            } else {
                let marker = if index % 2 == 0 {
                    format!("wrote-{}", index / 2)
                } else {
                    format!("seed-{}", index / 2)
                };
                steps.push(Step::tool_output(
                    protocol,
                    format!("call-{}", index - 1),
                    marker,
                    index,
                    reply,
                ));
            }
        }
        let fixture = FixtureServer::start(steps).await?;
        let mut config = crate::StudioConfig::default_config()?;
        let account = AccountId::new("program-fixture")?;
        let mut definition = CatalogModel::compatible("program-fixture");
        definition
            .spec
            .binding
            .set_transport(if protocol == Protocol::Chat {
                ModelTransportProfile::chat_completions_http()
            } else {
                ModelTransportProfile::responses_http()
            });
        config.models.accounts.insert(
            account.clone(),
            AccountConfig::from_explicit_models(
                pl_model_openai::endpoint::endpoint(Some(fixture.base_url())),
                vec![definition],
            ),
        );
        let route = config.models.resolve_route(
            crate::config::root_agent_route_id(),
            &ModelRouteConfig {
                account_id: account,
                model_id: "program-fixture".into(),
                effort: None,
            },
        )?;
        let model = ThreadModel::new(pl_model::runtime::from_route(&route)?, None);
        let thread = AgentHost::start(
            "sdk-program-fixture".into(),
            ModelFactory::new(model.clone()).open_session().await?,
        )?;
        let manager = Arc::new(CommandProcessManager::unbound());
        let exercise = async {
            let execution = WorkspaceExecutionBinding::new(
                pl_remote_helper::Executor::local()?,
                root.path().to_str().context("UTF-8 workspace")?,
            )?;
            let store = FileResourceStore::new(root.path().join("resources"));
            let lease = ExecutionDomainLease::new(execution.clone(), "local", None)
                .with_patch_capability(Some(WorkspaceMutability::ReadWrite))
                .with_executor_commands(
                    pl_tool::environment::ExecutionEnvironment::detect_local(),
                    Default::default(),
                    Arc::new(store.command_archive(
                        Arc::new(execution.files()),
                        root.path().join("captures"),
                    )),
                );
            let domains = ThreadExecutionDomains::single(
                ToolWorkspace::new(AgentWorkspace::local(root.path())),
                lease,
                "fixture",
                Some("local".into()),
            );
            let tools = StudioThreadTools::with_command_processes(
                StudioWorkspaceTools {
                    binding: StudioCommandBinding {
                        execution,
                        domains: Arc::new(domains),
                    },
                    store,
                    capabilities: ToolCapabilityConfig {
                        exec: true,
                        workspace_files: true,
                        ..Default::default()
                    },
                },
                manager.clone(),
            )
            .await?;
            thread.register_tools(tools.into_registrations()).await?;
            thread
                .set_context_preparation(Some(preparer(
                    &route,
                    model,
                    None,
                    Arc::new(load_builtin_catalog()),
                )))
                .await?;
            let mut input = turn("sdk-chain", "execute fixture chain");
            input.max_model_steps = ModelStepLimit::Limited(22.try_into()?);
            thread.run_turn(input).await?;
            assert_eq!(
                std::fs::read_to_string(root.path().join("item-10"))?,
                "seed-10\n"
            );
            anyhow::Ok(())
        }
        .await;
        let closed = thread.close().await;
        manager.close().await;
        exercise?;
        closed?;
        let requests = fixture.finish().await?;
        assert_eq!(requests.len(), 21);
        for request in requests {
            let wire = request.body.to_string();
            assert_eq!(
                wire.matches("Current resident Lua interfaces (compact)")
                    .count(),
                1
            );
            assert!(wire.contains("id: exec") && wire.contains("id: apply_patch"));
            assert_eq!(wire.matches("id: exec\\n").count(), 1, "{wire}");
            let exec = wire
                .split_once("id: exec\\n")
                .with_context(|| format!("resident exec declaration missing from request: {wire}"))?
                .1
                .split("\\nid: ")
                .next()
                .context("resident exec entry")?;
            let signature = exec
                .split_once("args: ")
                .with_context(|| {
                    format!("resident exec argument signature missing; actual exec entry: {exec}")
                })?
                .1
                .split("\\n")
                .next()
                .context("resident exec signature line")?;
            assert!(signature.starts_with('{'), "{signature}");
            for required in ["command: string", "purpose: string"] {
                assert_eq!(signature.matches(required).count(), 1, "{signature}");
            }
            assert!(signature.contains("timeoutMs?: integer"), "{signature}");
            for optional in [
                "cwd?: string",
                "domain?: string",
                "interactive?: boolean",
                "maxOutputBytes?: integer",
            ] {
                assert!(signature.contains(optional), "{signature}");
            }
            assert!(signature.contains("minLength=1"), "{signature}");
            assert!(
                signature.contains("One-line action and goal."),
                "{signature}"
            );
            assert!(signature.ends_with("(closed)"), "{signature}");
            assert!(!signature.contains("pattern="), "{signature}");
            let tools = request.body["tools"]
                .as_array()
                .context("top-level tools")?;
            assert_eq!(tools.len(), 5);
        }
    }
    Ok(())
}

#[tokio::test]
async fn siwc_turn_with_checkpoint_but_no_retained_pair_stops_before_request() -> Result<()> {
    use any_agent::{
        context::{ContextRecord, ContextSource, OpaquePayload},
        model::ModelFailureKind,
        thread::ThreadError,
    };
    use pl_model::protocol::{
        EndpointAuthorization,
        chatgpt::{ChatGptAvailability, ChatGptSubscription},
    };
    use pl_model_auth::chatgpt::{
        CHATGPT_ISSUER, CHATGPT_RESOURCE, ChatGptAccountInfo, ChatGptAuthError,
        ChatGptCredentialRecord, ChatGptCredentialState, ChatGptCredentialStorage, ChatGptSession,
    };
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };

    // The route must have a real SIWC owner, but no successful credential IO or
    // provider dispatch is allowed in a test that stops during context preparation.
    struct RejectCredentialIo(Arc<AtomicUsize>);
    impl ChatGptCredentialStorage for RejectCredentialIo {
        fn load(&self) -> std::result::Result<ChatGptCredentialRecord, ChatGptAuthError> {
            self.0.fetch_add(1, Ordering::Relaxed);
            Err(ChatGptAuthError::Storage)
        }

        fn persist(
            &self,
            _: &str,
            _: &ChatGptCredentialRecord,
        ) -> std::result::Result<(), ChatGptAuthError> {
            self.0.fetch_add(1, Ordering::Relaxed);
            Err(ChatGptAuthError::Storage)
        }
    }

    let mut config = crate::StudioConfig::default_config()?;
    let account = AccountId::new("checkpoint-recovery")?;
    let model_id = "siwc-recovery-fixture";
    let mut definition = CatalogModel::compatible(model_id);
    definition
        .spec
        .binding
        .set_transport(ModelTransportProfile::responses_http());
    let mut fixture_account = AccountConfig::from_explicit_models(
        pl_model_openai::endpoint::endpoint(Some(CHATGPT_RESOURCE.into())),
        vec![definition],
    );
    fixture_account.bearer_token = None;
    fixture_account.bearer_token_env = None;
    config
        .models
        .accounts
        .insert(account.clone(), fixture_account);
    let mut route = config.models.resolve_route(
        crate::config::root_agent_route_id(),
        &ModelRouteConfig {
            account_id: account,
            model_id: model_id.into(),
            effort: None,
        },
    )?;
    route.endpoint.service_capabilities = Default::default();
    let credential = ChatGptCredentialRecord {
        schema_version: 2,
        credential_generation: "recovery-fixture-generation".into(),
        issued_client_id: "recovery-fixture-client".into(),
        account: Some(ChatGptAccountInfo {
            issuer: CHATGPT_ISSUER.into(),
            subject: "recovery-fixture-subject".into(),
            issued_client_id: "recovery-fixture-client".into(),
            email: None,
            granted_scopes: vec!["chatgpt.tokens.use.direct".into()],
        }),
        state: ChatGptCredentialState::Connected,
        ext_agent_host_id: "urn:uuid:00000000-0000-4000-8000-000000000001".into(),
        access_token: Some("synthetic-recovery-access".into()),
        refresh_token: None,
        id_token: Some("synthetic-recovery-identity".into()),
        expires_at: Some(i64::MAX),
        earliest_refresh_at: None,
        refresh_in_flight: false,
    };
    let scratch = tempfile::tempdir()?;
    let unexpected_dispatch = Arc::new(AtomicUsize::new(0));
    route.endpoint.authorization = Some(EndpointAuthorization::new(ChatGptSession::new(
        &credential,
        Arc::new(RejectCredentialIo(unexpected_dispatch.clone())),
        scratch.path().join("credentials.lock"),
    )?));
    let availability = ChatGptAvailability::default();
    availability.publish_catalog(
        credential.issued_client_id.clone(),
        credential.credential_generation.clone(),
        [(model_id.into(), false)].into(),
    )?;
    route.endpoint.service_capabilities.chatgpt_subscription = Some(ChatGptSubscription::new(
        credential.issued_client_id,
        credential.credential_generation,
        availability,
        false,
    ));
    let runtime = pl_model::runtime::from_route(&route)?.with_request_admission(Arc::new({
        let unexpected_dispatch = unexpected_dispatch.clone();
        move || {
            unexpected_dispatch.fetch_add(1, Ordering::Relaxed);
            Err(crate::PureError::ConfigError(
                "checkpoint recovery fixture forbids provider dispatch".into(),
            ))
        }
    }));
    let model = ThreadModel::new(runtime, None);
    let thread = AgentHost::start(
        "checkpoint-recovery".into(),
        ModelFactory::new(model.clone()).open_session().await?,
    )?;
    let context = thread.snapshot().context;
    let checkpoint = ContextRecord {
        id: "retained-opaque".into(),
        turn_id: None,
        source: ContextSource::Runtime {
            source_id: "model.compaction".into(),
        },
        content: vec![ContextContent::Opaque {
            payload: OpaquePayload::new(
                "pl.model.compaction",
                1,
                r#"{"encrypted_content":"offline-fixture"}"#,
            )?,
        }],
        tool_calls: Vec::new(),
        tool_data: Default::default(),
    };
    thread
        .replace_context(ReplaceContext {
            expected_revision: context.revision,
            reason: ContextReplacementReason::Rebuild,
            records: vec![checkpoint.clone()],
        })
        .await?;
    thread
        .set_context_preparation(Some(preparer(
            &route,
            model,
            None,
            load_builtin_catalog().into(),
        )))
        .await?;
    let error = thread
        .run_turn(turn("recover", "try the original session"))
        .await
        .expect_err("missing evidence must block the round");
    let ThreadError::Model(error) = error else {
        anyhow::bail!("wrong failure: {error}");
    };
    assert_eq!(error.kind, ModelFailureKind::IncompatibleContext);
    assert!(error.to_string().contains("Original context preserved"));
    assert!(
        error
            .to_string()
            .contains("start a new session or restore context manually")
    );
    assert_eq!(unexpected_dispatch.load(Ordering::Relaxed), 0);
    assert!(
        thread
            .snapshot()
            .context
            .records
            .iter()
            .any(|record| record == &checkpoint)
    );
    thread.close().await?;
    Ok(())
}

#[tokio::test]
async fn switched_model_preserves_the_path_on_failure_then_reuses_the_accepted_summary()
-> Result<()> {
    switched_model_restores_history(true).await
}

#[tokio::test]
async fn short_restored_history_goes_directly_to_the_new_model_without_summarization() -> Result<()>
{
    switched_model_restores_history(false).await
}

async fn switched_model_restores_history(over_limit: bool) -> Result<()> {
    use crate::history::{HistoryLimits, HistoryStore};
    use crate::studio::storage::coordinator::new_storage_coordinator;
    use any_agent::context::{ContextRecord, ContextSource, OpaquePayload};
    use pl_studio_session::conversation_store::ConversationRegistry;

    let summary = policy(&load_builtin_catalog()).requirement;
    let offset = if over_limit { 4 } else { 0 };
    let mut steps = if over_limit {
        vec![
            Step::prompt(
                Protocol::ResponsesHttp,
                &summary,
                0,
                Reply::Sse(responses_text("intermediate", "partial", "target")),
            ),
            Step::prompt(
                Protocol::ResponsesHttp,
                &summary,
                1,
                Reply::HttpError {
                    status: 400,
                    code: "invalid_request_error".into(),
                    message: "summary rejected".into(),
                },
            ),
            Step::prompt(
                Protocol::ResponsesHttp,
                &summary,
                2,
                Reply::Sse(responses_text("intermediate", "partial-retry", "target")),
            ),
            Step::prompt(
                Protocol::ResponsesHttp,
                summary,
                3,
                Reply::Sse(responses_text("portable-summary", "summary", "target")),
            ),
        ]
    } else {
        Vec::new()
    };
    steps.extend([
        Step::prompt(
            Protocol::ResponsesHttp,
            "continue",
            offset,
            Reply::Sse(responses_text("continued", "turn", "target")),
        ),
        Step::prompt(
            Protocol::ResponsesHttp,
            "next",
            offset + 1,
            Reply::Sse(responses_text("continued again", "next-turn", "target")),
        ),
    ]);
    let target = FixtureServer::start(steps).await?;
    let mut config = crate::StudioConfig::default_config()?;
    let account = AccountId::new("target")?;
    let mut definition = CatalogModel::compatible("target");
    definition
        .spec
        .binding
        .set_transport(ModelTransportProfile::responses_http());
    definition.spec.metadata.context_window = Some(48_000);
    definition.spec.metadata.auto_compact_token_limit = Some(32_000);
    config.models.accounts.insert(
        account.clone(),
        AccountConfig::from_explicit_models(
            pl_model::protocol::providers::openai::compatible_endpoint("target", target.base_url()),
            vec![definition],
        ),
    );
    let route = config.models.resolve_route(
        crate::config::root_agent_route_id(),
        &ModelRouteConfig {
            account_id: account,
            model_id: "target".into(),
            effort: None,
        },
    )?;
    let model = ThreadModel::new(pl_model::runtime::from_route(&route)?, None);
    let id = "cross-model";
    let thread = AgentHost::start(
        id.into(),
        ModelFactory::new(model.clone()).open_session().await?,
    )?;
    install_native_controls(&thread).await?;
    let directory = tempfile::tempdir()?;
    let owner = new_storage_coordinator();
    let registry = ConversationRegistry::default();
    let store = HistoryStore::open(
        directory.path().join("history.sqlite"),
        id,
        HistoryLimits::default(),
    )
    .await?;
    let conversation = registry
        .open(
            id,
            &owner,
            || {
                Ok(crate::studio::storage::state::state_store(
                    directory.path().into(),
                    id,
                ))
            },
            async { Ok(store.clone()) },
        )
        .await?;
    let epoch = thread.runtime_epoch();
    conversation.attach_current(thread.clone()).await?;
    conversation.flush_current(epoch).await?;
    let history = CheckpointHistory::new(&registry, id);
    let message = |text: &str| ContextRecord {
        id: text.into(),
        turn_id: None,
        source: ContextSource::User,
        content: vec![ContextContent::Text { text: text.into() }],
        tool_calls: Vec::new(),
        tool_data: Default::default(),
    };
    // Include an overlapping record and a rejected candidate that is also in the journal.
    // Only the active path may reach the new provider.
    for (index, text) in ["first-fact", "second-fact"].into_iter().enumerate() {
        let active = thread.snapshot().context;
        let mut records = active.records.to_vec();
        if over_limit {
            let mut padding = message(&format!("large-old-input-{index}"));
            padding.content = vec![ContextContent::Text {
                text: " old".repeat(28_000).into(),
            }];
            records.push(padding);
        }
        records.push(message(text));
        thread
            .replace_context(ReplaceContext {
                expected_revision: active.revision,
                reason: ContextReplacementReason::Rebuild,
                records,
            })
            .await?;
        let snapshot = thread.snapshot();
        let before = &snapshot.context;
        let source = snapshot.extensions.get(CHECKPOINT_SOURCE);
        let replacement = ReplaceContext {
            expected_revision: before.revision,
            reason: ContextReplacementReason::Compaction,
            records: vec![
                ContextRecord {
                    id: format!("compaction:{index}"),
                    source: ContextSource::Runtime {
                        source_id: "model.compaction".into(),
                    },
                    content: vec![ContextContent::Opaque {
                        payload: OpaquePayload::new(
                            "pl.model.compaction",
                            1,
                            format!(r#"{{"encrypted_content":"private-{index}"}}"#),
                        )?,
                    }],
                    ..message("unused")
                },
                message(text),
            ],
        };
        let mut detached = before.clone();
        detached.records = vec![message("rejected-branch")].into();
        let _rejected = history
            .stage(epoch, source, &detached, &replacement)
            .await?;
        let accepted = history
            .stage(epoch, source, before, &replacement)
            .await?
            .context("path pointer")?;
        thread.replace_context(replacement).await?;
        thread.mutate_extensions(vec![accepted]).await?;
    }
    thread
        .set_context_preparation(Some(preparer_with_history(
            &route,
            model,
            None,
            load_builtin_catalog().into(),
            CheckpointHistory::new(&registry, id),
        )))
        .await?;
    let exercise = async {
        if over_limit {
            let original = thread.snapshot();
            let rejected = thread.run_turn(turn("declined", "not delivered")).await;
            assert!(matches!(
                rejected,
                Err(any_agent::thread::ThreadError::Model(_))
            ));
            let preserved = thread.snapshot();
            assert_eq!(
                preserved.extensions[CHECKPOINT_SOURCE],
                original.extensions[CHECKPOINT_SOURCE]
            );
            assert!(contains_checkpoint(&preserved.context));
        }
        thread.run_turn(turn("switch", "continue")).await?;
        let snapshot = thread.snapshot();
        assert!(!contains_checkpoint(&snapshot.context));
        assert!(!snapshot.extensions.contains_key(CHECKPOINT_SOURCE));
        thread.run_turn(turn("again", "next")).await?;
        anyhow::Ok(())
    }
    .await;
    thread.close().await?;
    conversation
        .close_current(&thread, crate::session::ClosePurpose::Preserve)
        .await?;
    store.close().await?;
    exercise?;
    let sent = target.finish().await?;
    assert_eq!(sent.len(), offset + 2);
    for (index, request) in sent.iter().enumerate() {
        let wire = request.body.to_string();
        assert!(!wire.contains("private-") && !wire.contains("rejected-branch"));
        assert_eq!(
            wire.contains("intermediate"),
            index < offset && index % 2 == 1
        );
        for (position, fact) in ["first-fact", "second-fact"].iter().enumerate() {
            assert_eq!(
                wire.matches(fact).count(),
                usize::from(!over_limit || (index < offset && index % 2 == position))
            );
        }
        assert_eq!(
            wire.contains("portable-summary"),
            over_limit && index >= offset
        );
    }
    Ok(())
}
