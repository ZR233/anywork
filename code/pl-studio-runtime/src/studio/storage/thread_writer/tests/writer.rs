use super::storage_fault_tests::{Fixture, test_thread, ticket, visible_input_ticket};
use super::*;
use crate::history::{HistoryDemand, HistoryEventsQuery, HistoryLimits};
use std::time::Duration;

#[tokio::test]
#[cfg(feature = "current-migration")]
async fn saved_tool_catalog_v2_prepares_both_catalogs_and_preserves_exact_source() -> Result<()> {
    use crate::agent_host::current_file::current_file;
    use crate::studio::thread_factory::recovery::load_current_for_recovery;
    use any_agent::thread::current::{CURRENT_SCHEMA_VERSION, ThreadCurrent};
    use pl_agent_tool::InputFormat;
    use serde_json::json;

    let original = include_bytes!("../../../../agent_host/current_file/current_v2.json");
    let directory = tempfile::tempdir()?;
    let store = StudioStore::open(directory.path().join("data/studio.sqlite")).await?;
    let thread = test_thread("saved-tool-catalog");
    super::storage_fault_tests::register_test_thread(&store, &thread).await?;
    let session = store.product().registered_session_paths(&thread.id)?;
    std::fs::create_dir_all(session.root())?;
    let path = session.legacy_current_file();
    let backups = session.root().join("migration-backups");
    let backup = backups.join("current-tool-declaration-v2/current.original.json");
    std::fs::write(&path, original)?;
    assert!(store.load_current_read_only(&thread).await.is_err());
    let file = current_file(session.root().to_path_buf(), thread.id.clone());
    let (prepared, exact) = file.prepare_legacy(original.to_vec()).await?;
    assert_eq!(exact, original.as_slice());
    assert_eq!(prepared.schema_version, CURRENT_SCHEMA_VERSION);
    assert_eq!(prepared.snapshot_revision, 23);
    let offered = &prepared.model_call.as_ref().unwrap().tools[0];
    assert_eq!(offered.tool_id, "offered-internal");
    assert_eq!(offered.definition.name(), "lookup");
    assert_eq!(
        offered.definition.input(),
        &InputFormat::JsonSchema(json!({"type":"object","x-input":42}))
    );
    assert_eq!(
        offered.definition.output_schema(),
        Some(&json!({"type":"string","x-output":17}))
    );
    assert!(offered.allow_programmatic);
    assert_eq!(
        offered.presentation_contract.as_ref().unwrap().as_str(),
        "opaque.lookup@17"
    );
    let discovered = &prepared.state.discovered_tools[0];
    assert_eq!(discovered.tool_id, "discovered-internal");
    assert_eq!(discovered.definition.name(), "note");
    assert_eq!(discovered.definition.input(), &InputFormat::Text);
    assert!(!discovered.allow_programmatic);
    assert_eq!(discovered.presentation_contract, None);
    assert_eq!(std::fs::read(&path)?, original.as_slice());
    assert!(!backups.exists());

    let mut invalid: serde_json::Value = serde_json::from_slice(original)?;
    invalid["state"]["discoveredTools"][0]["declaration"]["version"] = 99.into();
    let invalid = serde_json::to_vec(&invalid)?;
    std::fs::write(&path, &invalid)?;
    assert!(load_current_for_recovery(&store, &thread).await.is_err());
    assert_eq!(std::fs::read(&path)?, invalid);
    assert!(!backups.exists());

    std::fs::write(&path, original)?;
    std::fs::create_dir_all(backup.parent().unwrap())?;
    std::fs::write(&backup, b"another original")?;
    assert!(load_current_for_recovery(&store, &thread).await.is_err());
    assert_eq!(std::fs::read(&path)?, original.as_slice());
    assert_eq!(std::fs::read(&backup)?, b"another original");
    std::fs::remove_file(&backup)?;
    load_current_for_recovery(&store, &thread)
        .await?
        .context("upgraded Current")?;
    let published = ThreadCurrent::from_json(&std::fs::read(path)?, &thread.id)?;
    assert_eq!(
        serde_json::to_value(published)?,
        serde_json::to_value(prepared)?
    );
    assert_eq!(std::fs::read(backup)?, original.as_slice());
    assert!(!session.history_database().exists());
    Ok(())
}

#[tokio::test]
#[cfg(feature = "current-migration")]
async fn tool_result_current_production_recovery_upgrades_legacy_bytes_once() -> Result<()> {
    use crate::studio::thread_factory::recovery::load_current_for_recovery;
    use any_agent::thread::current::{CURRENT_SCHEMA_VERSION, RuntimeEpoch, ThreadCurrent};

    let directory = tempfile::tempdir()?;
    let store = StudioStore::open(directory.path().join("data/studio.sqlite")).await?;
    let thread = test_thread("legacy-current-recovery");
    super::storage_fault_tests::register_test_thread(&store, &thread).await?;
    let session = store.product().registered_session_paths(&thread.id)?;
    let before = ThreadCurrent::new(thread.id.clone(), RuntimeEpoch::new());
    let mut legacy = serde_json::to_value(&before)?;
    legacy["schemaVersion"] = 1.into();
    legacy["snapshotRevision"] = 19.into();
    legacy["state"]["discoveredTools"] = serde_json::json!([{
        "toolId": "v1-tool", "declaration": {"format": "pl.model.tool-spec", "version": 1,
            "content": r#"{"kind":"custom","name":"old","description":"Original","format":{"type":"text"}}"#}
    }]);
    let original = serde_json::to_vec_pretty(&legacy)?;
    let backup = session
        .root()
        .join("migration-backups/current-tool-result-v1/current.original.json");
    std::fs::create_dir_all(session.root())?;
    std::fs::write(session.legacy_current_file(), &original)?;
    assert!(store.load_current_read_only(&thread).await.is_err());
    assert_eq!(std::fs::read(session.legacy_current_file())?, original);
    assert!(!backup.exists());

    let recovered = load_current_for_recovery(&store, &thread)
        .await?
        .context("missing legacy Current")?;
    assert_eq!(recovered.schema_version, CURRENT_SCHEMA_VERSION);
    assert_eq!(recovered.snapshot_revision, 19);
    assert_eq!(recovered.saved_runtime_epoch, before.saved_runtime_epoch);
    assert_eq!(recovered.state.context, before.state.context);
    assert_eq!(recovered.state.discovered_tools[0].definition.name(), "old");
    let published = std::fs::read(session.legacy_current_file())?;
    assert_eq!(std::fs::read(&backup)?, original);
    assert!(load_current_for_recovery(&store, &thread).await?.is_some());
    assert_eq!(std::fs::read(session.legacy_current_file())?, published);
    assert_eq!(std::fs::read(backup)?, original);
    assert!(!session.history_database().exists());
    assert!(
        store
            .observed_conversation_store_for_test(&thread.id)
            .is_none()
    );
    Ok(())
}

#[tokio::test]
async fn resume_feedback_uses_operation_sources_and_immutable_original_receipts() -> Result<()> {
    use any_agent::thread::{ContinuationDisposition, ContinuationOperation, ResumeRequest};
    let id = "resume-history";
    let mut fixture = Fixture::new(id).await?;
    let mut operation = ContinuationOperation {
        request: ResumeRequest {
            operation_id: "resume-once".into(),
            expected_continuation_token: "original-token".into(),
            request_digest: Some("original-route".into()),
        },
        acceptance_epoch: any_agent::thread::current::RuntimeEpoch::new(),
        execution_id: "reserved-execution".into(),
        turn_id: "reserved-turn".into(),
        accepted_revision: 1,
        disposition: ContinuationDisposition::Scheduled,
    };
    for (sequence, disposition) in [
        (1, ContinuationDisposition::Scheduled),
        (2, ContinuationDisposition::Effective),
    ] {
        operation.disposition = disposition;
        let mut export = (*ticket(id, sequence)).clone();
        export
            .state
            .continuation_operations
            .push_back(operation.clone());
        Arc::make_mut(&mut export.effect).continuations = Arc::from([operation.clone()]);
        Arc::make_mut(&mut export.effect).committed_at = sequence as i64;
        fixture.handoff(&Arc::new(export)).await?;
    }
    fixture.finish(2).await?;
    let reader = fixture.store.history(id).await?.reader();
    let page = reader
        .events_page(
            HistoryEventsQuery::AllEvents,
            None,
            None,
            HistoryDemand {
                max_rows: 32,
                max_bytes: 64 * 1024,
            },
        )
        .await?;
    let mut events: Vec<_> = page
        .entries
        .into_iter()
        .filter(|event| matches!(&event.source, Some(crate::HistorySource::Operation { operation_id }) if operation_id == "resume-once"))
        .collect();
    events.sort_by_key(|event| event.seq);
    assert_eq!(events.len(), 2);
    assert_eq!(events[0].kind, crate::HistoryEventKind::SourceStarted);
    assert_eq!(events[1].kind, crate::HistoryEventKind::SourceEnded);
    for (event, expected) in events.iter().zip([
        ContinuationDisposition::Scheduled,
        ContinuationDisposition::Effective,
    ]) {
        assert_eq!(event.entity_id.as_deref(), Some("resume-once"));
        assert_eq!(event.turn_id.as_deref(), Some("reserved-turn"));
        let detail = reader
            .read_event(
                event.event_id.clone(),
                HistoryDemand {
                    max_rows: 1,
                    max_bytes: 64 * 1024,
                },
            )
            .await?;
        let document: serde_json::Value = serde_json::from_str(&detail.payload_json)?;
        let bytes = pl_studio_storage::thread_writer::resources::read_material(
            &fixture.store.product().session_resources(id)?,
            &document["content"]["payload"],
            Some(64 * 1024),
        )
        .await?
        .context("immutable resume payload")?;
        let payload: any_agent::context::OpaquePayload = serde_json::from_slice(&bytes)?;
        assert_eq!(payload.format(), "pl.core.resume-operation");
        let saved: ContinuationOperation = serde_json::from_str(payload.content())?;
        assert_eq!(saved.request, operation.request);
        assert_eq!(saved.acceptance_epoch, operation.acceptance_epoch);
        assert_eq!(saved.execution_id, operation.execution_id);
        assert_eq!(saved.accepted_revision, 1);
        assert_eq!(saved.disposition, expected);
    }
    reader.close().await;
    Ok(())
}

fn normalized_event_body(bytes: &[u8]) -> Option<serde_json::Value> {
    fn strip_admission_ids(value: &mut serde_json::Value) {
        match value {
            serde_json::Value::Array(values) => {
                for value in values {
                    strip_admission_ids(value);
                }
            }
            serde_json::Value::Object(values) => {
                values.remove("bodyId");
                for value in values.values_mut() {
                    strip_admission_ids(value);
                }
            }
            serde_json::Value::Null
            | serde_json::Value::Bool(_)
            | serde_json::Value::Number(_)
            | serde_json::Value::String(_) => {}
        }
    }

    let mut value = serde_json::from_slice(bytes).ok()?;
    strip_admission_ids(&mut value);
    Some(value)
}

#[tokio::test]
async fn reprojecting_an_unchanged_effect_keeps_semantics_before_admission() -> Result<()> {
    let mut fixture = Fixture::new("stable-payload").await?;
    let write = visible_input_ticket("stable-payload", 9, "stable-input")?;
    let first = fixture.projection.prepare_committed(
        (&fixture.thread).into(),
        &write.effect,
        &write.state,
    )?;
    let second = fixture.projection.prepare_committed(
        (&fixture.thread).into(),
        &write.effect,
        &write.state,
    )?;
    assert_eq!(first.history_events.len(), second.history_events.len());
    for (first, second) in first
        .history_events
        .iter()
        .zip(second.history_events.iter())
    {
        // Fresh projection passes must retain the same event semantics. The SQL retry
        // regression below also protects the exact immutable event and resource identities.
        assert_eq!(first.event_id, second.event_id);
        assert_eq!(first.kind, second.kind);
        assert_eq!(first.timeline_role, second.timeline_role);
        assert_eq!(first.entity_id, second.entity_id);
        assert_eq!(first.payload_schema, second.payload_schema);
        match (
            normalized_event_body(first.payload_json.as_bytes()),
            normalized_event_body(second.payload_json.as_bytes()),
        ) {
            (Some(first_json), Some(second_json)) => assert_eq!(first_json, second_json),
            _ => assert_eq!(first.payload_json, second.payload_json),
        }
    }
    fixture.sink.channel().stop_and_join_for_deletion().await?;
    Ok(())
}

#[tokio::test]
async fn cold_current_upgrades_assistant_pairing_before_the_next_loopback_request() -> Result<()> {
    use any_agent::{
        context::{ContextContent, ContextRecord, ContextSnapshot, ContextSource, OpaquePayload},
        model::{ModelFactory, ModelRequest, ModelToolDeclaration, ToolCallMode},
        thread::current::{RuntimeEpoch, ThreadCurrent},
    };
    use pl_model::{
        model::{CatalogModel, ModelTransportProfile},
        runtime::ThreadModel,
    };
    use pl_provider_fixture::{
        FixtureServer, Protocol, RealtimeToolCall, Reply, Step, responses_text,
        responses_tool_calls,
    };
    use serde_json::{Value, json};

    let provider = FixtureServer::start(vec![
        Step::prompt(
            Protocol::ResponsesHttp,
            "First request",
            0,
            Reply::Sse(responses_tool_calls(
                "original-response",
                "model",
                &[RealtimeToolCall {
                    item_id: "fc_fixture",
                    call_id: "call_legacy",
                    name: "lookup",
                    arguments: r#"{"q":1}"#.into(),
                }],
            )),
        ),
        Step::prompt(
            Protocol::ResponsesHttp,
            "Continue v5",
            1,
            Reply::Sse(responses_text("done v5", "next-5", "model")),
        ),
        Step::prompt(
            Protocol::ResponsesHttp,
            "Continue v6",
            2,
            Reply::Sse(responses_text("done v6", "next-6", "model")),
        ),
    ])
    .await?;
    let mut model = CatalogModel::compatible("model");
    model
        .spec
        .binding
        .set_transport(ModelTransportProfile::responses_http());
    let runtime = pl_model::runtime::new_with_account_id(
        "migration-fixture",
        pl_model_openai::endpoint::endpoint(Some(provider.base_url())),
        model,
    )?;
    let model = ModelFactory::new(ThreadModel::new(runtime, None));
    let tools = Arc::from([ModelToolDeclaration {
        tool_id: "lookup".into(),
        definition: pl_agent_tool::ToolDefinition::json(
            "lookup",
            "Look up a fixture",
            json!({"type":"object","properties":{"q":{"type":"integer"}},"required":["q"]}),
        )?,
        allow_programmatic: false,
        presentation_contract: None,
    }]);
    let user = |id: &str, turn: &str, text: &str| ContextRecord {
        id: id.into(),
        turn_id: Some(turn.into()),
        source: ContextSource::User,
        content: vec![ContextContent::Text { text: text.into() }],
        tool_calls: Vec::new(),
        tool_data: Default::default(),
    };
    let request = |attempt: &str, turn: &str, context: ContextSnapshot| ModelRequest {
        cache_scope_id: pl_model::runtime::CacheScopeId::for_thread("migration-fixture"),
        thread_id: "migration-fixture".into(),
        turn_id: turn.into(),
        attempt_id: attempt.into(),
        context,
        tools: Arc::clone(&tools),
        tool_call_mode: ToolCallMode::Sequential,
        solo_tool_ids: Default::default(),
        committed_private_context: None,
        resources: None,
        cancellation: Default::default(),
        stream: None,
    };
    let mut session = model.open_session().await?;
    let source = session
        .prepare(request(
            "source",
            "original-turn",
            ContextSnapshot {
                revision: 1,
                records: [user("original-input", "original-turn", "First request")].into(),
            },
        ))
        .await?
        .execute()
        .await?;
    assert_eq!(source.tool_calls.len(), 1);
    let canonical = source.tool_calls[0].call_id.clone();
    assert_ne!(canonical, "call_legacy");
    session.close().await?;

    let directory = tempfile::tempdir()?;
    let store = StudioStore::open(directory.path().join("data/studio.sqlite")).await?;
    for version in [5, 6] {
        let thread = test_thread(&format!("assistant-source-v{version}"));
        super::storage_fault_tests::register_test_thread(&store, &thread).await?;
        let paths = store.product().session_paths("project-test", &thread.id)?;
        tokio::fs::create_dir_all(paths.root()).await?;
        let mut calls = source.tool_calls.clone();
        let mut content = source.content.clone();
        for item in &mut content {
            if let ContextContent::Opaque { payload } = item {
                let mut frame: Value = serde_json::from_str(payload.content())?;
                frame["settlementRelayed"] = json!(true);
                if version == 5 {
                    frame.as_object_mut().unwrap().remove("sourceAttemptId");
                    frame.as_object_mut().unwrap().remove("callBindings");
                    frame["bindings"][0]["callId"] = json!("call_legacy");
                    calls[0].call_id = "call_legacy".into();
                }
                *payload = OpaquePayload::new(payload.format(), version, frame.to_string())?;
            }
        }
        let mut saved = ThreadCurrent::new(thread.id.clone(), RuntimeEpoch::new());
        saved.state.context = ContextSnapshot {
            revision: 3,
            records: [
                user("original-input", "original-turn", "First request"),
                ContextRecord {
                    id: "source:output".into(),
                    turn_id: Some("original-turn".into()),
                    source: ContextSource::Assistant,
                    content,
                    tool_calls: calls.clone(),
                    tool_data: Default::default(),
                },
                ContextRecord {
                    id: "original-result".into(),
                    turn_id: Some("original-turn".into()),
                    source: ContextSource::ToolResult {
                        call_id: calls[0].call_id.clone(),
                        tool_id: "lookup".into(),
                    },
                    content: vec![ContextContent::Text {
                        text: "original tool result".into(),
                    }],
                    tool_calls: Vec::new(),
                    tool_data: Default::default(),
                },
            ]
            .into(),
        };
        saved.state.usage_summary.totals.inference_count = 4;
        saved
            .state
            .usage_summary
            .pricing
            .add_costs(&crate::test_support::estimated_usd("0.25"));
        let bytes = serde_json::to_vec(&saved)?;
        tokio::fs::write(paths.legacy_current_file(), &bytes).await?;
        let loaded =
            crate::studio::thread_factory::recovery::load_current_for_recovery(&store, &thread)
                .await?
                .context("saved current")?;
        assert!(!paths.history_database().try_exists()?);
        assert_eq!(tokio::fs::read(paths.legacy_current_file()).await?, bytes);
        assert_eq!(loaded.state.usage_summary.totals.inference_count, 4);
        assert_eq!(
            loaded.state.usage_summary.pricing.standard.estimated_costs[0]
                .amount
                .to_string(),
            "0.25"
        );
        let mut records = loaded.state.context.records.to_vec();
        assert_eq!(records[1].tool_calls[0].call_id, canonical);
        assert!(
            matches!(&records[2].source, ContextSource::ToolResult { call_id, .. } if call_id == &canonical)
        );
        records.push(user(
            "next-input",
            "next-turn",
            &format!("Continue v{version}"),
        ));
        let mut session = model.open_session().await?;
        session
            .prepare(request(
                "next",
                "next-turn",
                ContextSnapshot {
                    revision: 4,
                    records: records.into(),
                },
            ))
            .await?
            .execute()
            .await?;
        session.close().await?;

        let before = provider.recorded().len();
        let mut records = saved.state.context.records.to_vec();
        records[1].id = "missing-provenance".into();
        saved.state.context.records = records.into();
        let unknown = serde_json::to_vec(&saved)?;
        tokio::fs::write(paths.legacy_current_file(), &unknown).await?;
        assert!(
            crate::studio::thread_factory::recovery::load_current_for_recovery(&store, &thread)
                .await
                .is_err()
        );
        assert_eq!(tokio::fs::read(paths.legacy_current_file()).await?, unknown);
        let mut records = saved.state.context.records.to_vec();
        records[1].id = "source:output".into();
        records[1].tool_calls[0].arguments =
            OpaquePayload::new("application/json", 1, r#"{"q":2}"#)?;
        saved.state.context.records = records.into();
        let conflict = serde_json::to_vec(&saved)?;
        tokio::fs::write(paths.legacy_current_file(), &conflict).await?;
        assert!(
            crate::studio::thread_factory::recovery::load_current_for_recovery(&store, &thread)
                .await
                .is_err()
        );
        assert_eq!(
            tokio::fs::read(paths.legacy_current_file()).await?,
            conflict
        );
        assert_eq!(provider.recorded().len(), before);
    }
    let sent = provider.finish().await?;
    assert_eq!(sent.len(), 3);
    for request in &sent[1..] {
        let input = request.body["input"]
            .as_array()
            .context("Responses input")?;
        assert!(
            input
                .iter()
                .any(|item| item["type"] == "function_call" && item["call_id"] == "call_legacy")
        );
        assert!(
            input
                .iter()
                .any(|item| item["type"] == "function_call_output"
                    && item["call_id"] == "call_legacy"
                    && item["output"]
                        == serde_json::json!([
                            {"type":"input_text", "text":"original tool result"}
                        ]))
        );
    }
    store.product().close().await?;
    Ok(())
}

#[tokio::test]
async fn manual_compaction_records_a_call_without_a_turn() -> Result<()> {
    use any_agent::{
        context::{ContextContent, ContextRecord, ContextSource},
        model::ModelFactory,
        thread::{
            AgentHost, ContextReplacementReason, ReplaceContext,
            context_preparation::{
                ContextPreparation, ContextPreparationHook, ContextPreparationRequest,
                ContextPreparer,
            },
        },
    };
    use pl_model::{
        model::{CatalogModel, ModelTransportProfile},
        runtime::{ThreadCompactionOptions, ThreadCompactionStrategy, ThreadModel},
    };
    use pl_provider_fixture::{FixtureServer, Protocol, Reply, Step, responses_text};

    const INSTRUCTIONS: &str = "Compress the conversation";
    const REQUIREMENT: &str = "Summarize the committed history";
    #[derive(Debug)]
    struct ManualCompactor(ThreadModel);
    impl ContextPreparationHook for ManualCompactor {
        async fn before_step(&self, request: ContextPreparationRequest) -> ContextPreparation {
            let (attempt, stream) = request.enter_model_compacting().await.unwrap();
            let mut model = request.model;
            model.attempt_id = attempt;
            model.stream = Some(stream);
            let result = self
                .0
                .compact(
                    model,
                    ThreadCompactionOptions {
                        strategy: ThreadCompactionStrategy::TextSummary,
                        instructions: INSTRUCTIONS.into(),
                        requirement: REQUIREMENT.into(),
                        summary_prefix: "Summary".into(),
                        max_output_tokens: Some(64),
                    },
                )
                .await;
            match result {
                Ok(result) => ContextPreparation::Prepared {
                    excluded_tool_ids: Vec::new(),
                    inputs: Default::default(),
                    instruction_binding: None,
                    rejected_mutations: Vec::new(),
                    replacement: Some(result.replacement),
                    facts: request.current_facts.to_vec(),
                    mutations: Vec::new(),
                },
                Err(error) => ContextPreparation::Failed {
                    error,
                    mutations: Vec::new(),
                },
            }
        }
    }

    let mut events = responses_text("Compressed history", "manual-result", "manual-model");
    events.last_mut().unwrap()["response"]["usage"] = serde_json::json!({
        "input_tokens": 11, "output_tokens": 7, "total_tokens": 18,
        "input_tokens_details": {"cached_tokens": 0},
    });
    let provider = FixtureServer::start(vec![Step::prompt(
        Protocol::ResponsesHttp,
        format!("{INSTRUCTIONS}\n\n{REQUIREMENT}"),
        0,
        Reply::Sse(events),
    )])
    .await?;
    let mut model = CatalogModel::compatible("manual-model");
    model
        .spec
        .binding
        .set_transport(ModelTransportProfile::responses_http());
    let runtime = pl_model::runtime::new_with_account_id(
        "manual",
        pl_model_openai::endpoint::endpoint(Some(provider.base_url())),
        model,
    )?
    .with_billing_context(crate::test_support::loopback_billing_context(
        "manual",
        "manual-model",
    )?);
    let model = ThreadModel::new(runtime, None);
    let id = "manual-compaction-without-turn";
    let fixture = Fixture::new(id).await?;
    let session = ModelFactory::new(model.clone()).open_session().await?;
    let owner = AgentHost::start_current(id.into(), Some(session))?;
    let calls = pl_studio_statistics::ledger::calls::CallsStore::open(
        &fixture.store.product().paths().calls_database(),
    )
    .await?;
    let run_id = "manual-compaction-run";
    owner.install_api_call_sink(Arc::new(calls.native_call_sink_for_agent(
        id,
        id,
        Some(run_id.into()),
        None,
    )));
    owner
        .attach_history(fixture.sink.clone().into_storage().persistence_link())
        .await?;
    owner
        .set_context_preparation(Some(ContextPreparer::new(ManualCompactor(model))))
        .await?;
    let base = owner
        .replace_context(ReplaceContext {
            expected_revision: 0,
            reason: ContextReplacementReason::Rebuild,
            records: vec![ContextRecord {
                id: "history".into(),
                turn_id: None,
                source: ContextSource::Runtime {
                    source_id: "seed".into(),
                },
                content: vec![ContextContent::Text {
                    text: "Committed history for manual compaction".into(),
                }],
                tool_calls: Vec::new(),
                tool_data: Default::default(),
            }],
        })
        .await?;
    let projector =
        super::storage_fault_tests::spawn_live_projection_for_thread(fixture.store.clone(), id);
    let compacted = tokio::time::timeout(
        Duration::from_secs(10),
        owner.compact_context(base.revision, Default::default()),
    )
    .await?
    .with_context(|| format!("manual compaction fixture: {:?}", provider.recorded()))?;
    assert!(compacted.revision > base.revision);
    assert!(owner.snapshot().turns.is_empty());
    assert_eq!(provider.finish().await?.len(), 1);
    owner.close().await?;
    fixture.finish(owner.snapshot().commit_sequence).await?;
    projector.await?;
    calls.stop_best_effort();
    calls.join_stopped_writer_for_test().await?;
    let ledger = calls
        .read_capture_page(id, run_id, None, &mut Default::default())
        .await?;
    assert_eq!(ledger.len(), 1);
    let receipt = &ledger[0];
    assert_eq!(receipt.turn_id, None);
    assert_eq!(receipt.billing.purpose.as_deref(), Some("compaction"));
    assert_eq!(calls.thread_usage(id).await?.totals.total_tokens, 18);
    calls.close().await?;
    fixture.store.product().close().await?;
    Ok(())
}

#[tokio::test]
async fn history_writer_persists_a_projected_input_without_a_desktop_catalog() -> Result<()> {
    use crate::agent_host::{
        current_file::current_file,
        current_writer::{CurrentSource, CurrentWriter},
    };
    use crate::history::{HistoryLimits, HistoryStore};
    use crate::session::ClosePurpose;
    use any_agent::thread::AgentHost;

    let directory = tempfile::tempdir()?;
    let id = "standalone-history";
    let path = directory.path().join("history.sqlite");
    let history = HistoryStore::open(&path, id, HistoryLimits::default()).await?;
    let thread = AgentHost::start_current(id.to_owned(), None)?;
    let channel = pl_studio_session::native_delivery::attach_isolated_projection(
        history.clone(),
        pl_studio_storage::resource_store::FileResourceStore::new(
            directory.path().join("resources"),
        ),
        &thread,
        Arc::new(pl_studio_storage::thread_writer::HistoryChannel::new(
            Arc::new(AtomicU64::new(0)),
        )),
        None,
        false,
        None,
    )
    .await?;
    let file = current_file(directory.path().to_owned(), id.to_owned());
    let current = CurrentWriter::with_saved_hook(file.clone(), || {}, |_| {});
    let epoch = thread.runtime_epoch();
    current
        .activate(None, epoch, CurrentSource::from_thread(thread.clone()))
        .await?;
    let export = visible_input_ticket(id, 1, "standalone-input")?;
    let accepted = thread
        .submit_input(export.state.inputs[0].input.clone(), None)
        .await?;
    tokio::time::timeout(
        Duration::from_secs(5),
        channel.await_admitted_durable(id, accepted.accepted_sequence),
    )
    .await??;
    current.close(epoch, ClosePurpose::Preserve).await?;
    let checkpoint = file
        .read(crate::agent_host::current_file::CurrentRead::Strict)
        .await?
        .context("isolated Current missing after close")?;
    assert!(
        checkpoint
            .state
            .inputs
            .iter()
            .any(|input| input.input.id == "standalone-input")
    );
    tokio::time::timeout(
        Duration::from_secs(5),
        channel.await_admitted_durable(id, thread.snapshot().commit_sequence),
    )
    .await??;
    channel.stop_and_join().await?;
    history.close().await?;

    let restored = AgentHost::restore_current(checkpoint, None)?;
    assert!(
        restored
            .snapshot()
            .inputs
            .iter()
            .any(|input| input.input.id == "standalone-input")
    );
    let history = HistoryStore::open(&path, id, HistoryLimits::default()).await?;
    let channel = pl_studio_session::native_delivery::attach_isolated_projection(
        history.clone(),
        pl_studio_storage::resource_store::FileResourceStore::new(
            directory.path().join("resources"),
        ),
        &restored,
        Arc::new(pl_studio_storage::thread_writer::HistoryChannel::new(
            Arc::new(AtomicU64::new(0)),
        )),
        None,
        false,
        None,
    )
    .await?;
    let export = visible_input_ticket(id, 1, "after-cold-restore")?;
    let accepted = restored
        .submit_input(export.state.inputs[0].input.clone(), None)
        .await?;
    tokio::time::timeout(
        Duration::from_secs(5),
        channel.await_admitted_durable(id, accepted.accepted_sequence),
    )
    .await??;
    restored.close().await?;
    tokio::time::timeout(
        Duration::from_secs(5),
        channel.await_admitted_durable(id, restored.snapshot().commit_sequence),
    )
    .await??;
    channel.stop_and_join().await?;
    history.close().await?;

    let reader = HistoryStore::open_reader(&path, id, HistoryLimits::default()).await?;
    let page = reader
        .events_page(
            HistoryEventsQuery::AllEvents,
            None,
            None,
            HistoryDemand {
                max_rows: 32,
                max_bytes: 64 * 1024,
            },
        )
        .await?;
    assert!(
        page.entries
            .iter()
            .any(|event| event.entity_id.as_deref() == Some("standalone-input")),
        "reopened history lost the accepted input"
    );
    assert!(
        page.entries
            .iter()
            .any(|event| event.entity_id.as_deref() == Some("after-cold-restore")),
        "cold-restored owner did not persist the next input"
    );
    reader.close().await;
    assert!(!directory.path().join("studio.sqlite").exists());
    Ok(())
}

#[tokio::test]
async fn external_inbox_original_survives_ack_and_cold_window_release() -> Result<()> {
    use any_agent::{
        context::{AgentMessageKind, ContextContent, OpaquePayload, ResourceReference},
        control::task_control::utf8_page,
        thread::{AgentHost, ThreadError, inbox::ThreadMessage},
    };
    use tokio::time::{Duration, Instant};
    use tokio_util::sync::CancellationToken;

    let directory = tempfile::tempdir()?;
    let thread = "external-inbox-original";
    let history = HistoryStore::open(
        &directory.path().join("history.sqlite"),
        thread,
        HistoryLimits::default(),
    )
    .await?;
    let owner = AgentHost::start_external(thread.into())?;
    let channel = ThreadStorageSink::attach_external(
        history.clone(),
        pl_studio_storage::resource_store::FileResourceStore::new(
            directory.path().join("resources"),
        ),
        &owner,
        None,
    )
    .await?;
    let report = ThreadMessage {
        id: "child-report".into(),
        source_id: "child-agent".into(),
        kind: AgentMessageKind::Report,
        payload: OpaquePayload::new("pl.studio.turn-report", 1, "子任务完成".repeat(8_000))?,
        context: vec![
            ContextContent::Text {
                text: "开始".into(),
            },
            ContextContent::Text {
                text: "正文".repeat(400).into(),
            },
            ContextContent::Resource {
                reference: ResourceReference::new(
                    "archive-original".into(),
                    3,
                    "text/plain".into(),
                )?,
            },
            ContextContent::Text {
                text: "末尾".into(),
            },
        ],
    };
    let small = ThreadMessage {
        id: "later-report".into(),
        payload: OpaquePayload::text("后续事件".repeat(160)),
        ..report.clone()
    };
    owner.send_message(report.clone()).await?;
    owner.send_message(small.clone()).await?;

    let deadline = || Instant::now() + Duration::from_secs(5);
    let first = owner
        .observe_next_event(None, deadline(), CancellationToken::new())
        .await?;
    assert_eq!(first.events.len(), 2);
    let big = &first.events[0];
    assert_eq!(big["truncated"], true);
    assert_eq!(big["contentBlocks"], 4);
    assert!(!big["content"].to_string().contains("archive-original"));
    let message_ref = big["messageRef"]
        .as_str()
        .context("truncated message reference")?;
    let inline = &first.events[1];
    assert!(inline.get("truncated").is_none());
    assert_eq!(inline["payload"], serde_json::to_value(&small.payload)?);
    assert_eq!(inline["content"], serde_json::to_value(&small.context)?);
    let repeated = owner
        .observe_next_event(None, deadline(), CancellationToken::new())
        .await?;
    assert_eq!(repeated.events, first.events);
    assert_eq!(repeated.cursor, first.cursor);
    let ack = owner
        .observe_next_event(
            Some(first.cursor.clone()),
            Instant::now() + Duration::from_millis(50),
            CancellationToken::new(),
        )
        .await?;
    assert!(ack.timed_out);
    assert_eq!(ack.cursor, first.cursor);

    let through = owner.snapshot().commit_sequence;
    channel.await_admitted_durable(thread, through).await?;
    owner.release_history_through(through)?;
    assert!(
        !owner
            .snapshot()
            .inbox
            .iter()
            .any(|record| record.message.id == report.id)
    );
    let original = owner
        .read_external_event(message_ref, CancellationToken::new())
        .await?;
    let expected = serde_json::to_string(&report)?;
    let wire = serde_json::to_string(&original)?;
    let mut cursor = 0;
    let mut reconstructed = String::new();
    loop {
        let page = utf8_page(message_ref, &wire, cursor, 997)?;
        reconstructed.push_str(page["content"].as_str().context("UTF-8 content")?);
        let Some(next) = page["nextCursor"].as_u64() else {
            break;
        };
        let next = usize::try_from(next)?;
        assert!(next > cursor);
        cursor = next;
    }
    assert_eq!(reconstructed.as_bytes(), expected.as_bytes());
    let other = AgentHost::start_external(thread.into())?;
    assert!(matches!(
        other
            .read_external_event(message_ref, CancellationToken::new())
            .await,
        Err(ThreadError::InvalidEventReference)
    ));
    other.close().await?;
    owner.close().await?;
    channel.stop_and_join_for_deletion().await?;
    history.close().await?;
    Ok(())
}
