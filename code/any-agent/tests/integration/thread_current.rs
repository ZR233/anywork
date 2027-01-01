use crate::tool_support::prepare_text;
use std::sync::Arc;

use any_agent::context::{
    ContextContent, ContextRecord, ContextSnapshot, ContextSource, OpaquePayload,
};
use any_agent::model::{
    CancellationToken, DynModelSession, ModelCallExit, ModelContextRecovery, ModelDraft,
    ModelError, ModelFailureKind, ModelRequest, ModelSession, ModelStepOutput, ModelToolCall,
    ModelToolDeclaration, ModelUsage, PreparedModelCall, ToolCallMode, ToolProgress,
    ToolProgressUpdate,
};
use any_agent::thread::current::{
    CurrentError, CurrentModelCall, PendingStepInput, RuntimeEpoch, SavedModelPhase,
    SavedToolProgress, ThreadCurrent, ThreadCurrentState,
};
use any_agent::thread::{
    AgentHost, ModelExecutionPhase, ModelStepLimit, StepInput, ThreadSnapshot, ToolDelivery,
    ToolDeliveryTarget, ToolOutcome, TurnInput, input, task,
};
use any_agent::tool::opaque::ToolExposure;
use tokio::sync::Notify;

fn text(value: &str) -> ContextContent {
    ContextContent::Text {
        text: Arc::from(value),
    }
}

#[tokio::test(start_paused = true)]
async fn current_between_steered_attempts_restores_original_context_and_consumes_new_input_once() {
    use crate::context_preparation::user_ids;
    let saved = crate::cancelled_live_usage::capture_between_steered_attempts().await;
    // Exercise the persisted bytes, not only a live clone of the preparing owner.
    let bytes = serde_json::to_vec(&saved).unwrap();
    let saved = ThreadCurrent::from_json(&bytes, &saved.thread_id).unwrap();
    let previous_pricing = saved.state.usage_summary.pricing.actual.clone();
    let (model, requests) = crate::support::ScriptedModel::new(&[]);
    let restored = crate::support::restore_current(saved, Some(DynModelSession::new(model)))
        .await
        .unwrap();
    assert_eq!(user_ids(&restored.snapshot().context), ["input:original"]);
    assert!(
        requests.lock().unwrap().is_empty(),
        "capture/restore cannot admit pending work"
    );
    restored
        .resume_current(
            "restored-steer".into(),
            ModelStepLimit::Limited(3.try_into().unwrap()),
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert_eq!(requests.lock().unwrap().len(), 1);
    assert_eq!(
        user_ids(&requests.lock().unwrap()[0]),
        ["input:original", "input:inserted"]
    );
    assert_eq!(
        user_ids(&restored.snapshot().context),
        ["input:original", "input:inserted"]
    );
    let effects = restored.effects().await.unwrap();
    let consumed: Vec<_> = effects
        .iter()
        .flat_map(|effect| effect.inputs.iter())
        .filter_map(|change| match change {
            input::InputChange::Transition {
                id,
                state: input::InputState::Consumed { .. },
                ..
            } => Some(id.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(
        consumed,
        ["inserted"],
        "an already-admitted original is not a new consumption"
    );
    let snapshot = restored.snapshot();
    assert!(snapshot.inputs.is_empty());
    assert_eq!(snapshot.usage_summary.totals.inference_count, 2);
    assert_eq!(snapshot.usage_summary.totals.prompt_tokens, 4);
    assert_eq!(snapshot.usage_summary.totals.completion_tokens, 2);
    assert_eq!(snapshot.usage_summary.pricing.actual.known_calls, 1);
    assert_eq!(
        snapshot.usage_summary.pricing.actual.confirmed_costs,
        previous_pricing.confirmed_costs
    );
    assert_eq!(snapshot.usage_summary.throughput.completion_tokens, 0);
    assert_eq!(snapshot.usage_summary.throughput.response_millis, 0);
    assert!(snapshot.continuation.is_none());
    restored.close().await.unwrap();
}

fn call(id: &str) -> ModelToolCall {
    ModelToolCall {
        call_id: id.into(),
        tool_id: "tool".into(),
        arguments: OpaquePayload::text("{}"),
        presentation_contract: None,
        rejection: None,
    }
}

fn saved_call(epoch: RuntimeEpoch, phase: SavedModelPhase) -> CurrentModelCall {
    CurrentModelCall {
        source_run_id: epoch,
        source_execution_id: uuid::Uuid::new_v4().to_string(),
        source_turn_id: "turn".into(),
        source_attempt_id: "old-attempt".into(),
        tools: Arc::from([]),
        tool_call_mode: ToolCallMode::Parallel,
        solo_tool_ids: Arc::from([]),
        prepared_parameters: Some(
            OpaquePayload::new("pl.model.prepared-request", 1, "full options").unwrap(),
        ),
        phase,
    }
}

fn output(attempt: &str, revision: u64) -> ModelStepOutput {
    ModelStepOutput {
        turn_action: Default::default(),
        attempt_id: attempt.into(),
        base_context_revision: revision,
        content: vec![text("complete assistant")],
        tool_calls: Vec::new(),
        private_context: Some(OpaquePayload::text("signed native replay")),
        usage: ModelUsage {
            input_tokens: Some(7),
            output_tokens: Some(3),
            cache_read_tokens: Some(0),
            ..Default::default()
        },
    }
}

fn delivery(id: &str, target: ToolDeliveryTarget) -> ToolDelivery {
    ToolDelivery {
        target,
        call_id: id.into(),
        tool_id: "tool".into(),
        output: any_agent::tool::ToolOutput::from_data(
            serde_json::Value::String(format!("full payload:{id}")),
            vec![text(&format!("known:{id}"))],
        ),
        delivered_context: vec![text(&format!("known:{id}"))],
        outcome: ToolOutcome::Succeeded,
        cancellation_cause: None,
    }
}

fn task_record(id: &str, order: u64) -> task::TaskRecord {
    task::TaskRecord {
        kind: task::TaskKind::Tool,
        lifetime_owner: task::LifetimeOwner::Thread,
        origin_program_id: None,
        process_domain: None,
        wake_interval: None,
        started_at_ms: None,
        finished_at_ms: None,
        id: format!("task:{id}"),
        parent_call_id: None,
        invocation: None,
        call_id: id.into(),
        tool_id: "tool".into(),
        turn_id: "turn".into(),
        revision: 1,
        status: task::TaskStatus::Running,
        cancel_requested: false,
        external_epoch: None,
        acknowledgement: None,
        started_sequence: Some(order),
    }
}

#[test]
fn current_schema_is_complete_inline_and_excludes_legacy_fences() {
    let epoch = RuntimeEpoch::new();
    let full = "长正文".repeat(30_000);
    let progress = ToolProgress::default()
        .applied(&ToolProgressUpdate::append("stdout", "x".repeat(64 * 1024)));
    let mut state = ThreadSnapshot {
        commit_sequence: 999,
        ..Default::default()
    };
    state.usage_summary.applied_sequence = 999;
    state.context = ContextSnapshot {
        revision: 4,
        records: vec![ContextRecord {
            id: "user".into(),
            turn_id: None,
            source: ContextSource::User,
            content: vec![text(&full)],
            tool_data: Default::default(),
            tool_calls: vec![],
        }]
        .into(),
    };
    state
        .tasks
        .insert("task:call".into(), task_record("call", 700));
    state
        .tool_progress
        .insert("task:call".into(), progress.clone());
    state.tool_progress.insert("task:pruned".into(), progress);
    let mut current = ThreadCurrent::new("thread".into(), epoch);
    current.state = ThreadCurrentState::from_snapshot(&state, epoch).unwrap();
    assert_eq!(
        current
            .state
            .tool_previews
            .keys()
            .map(String::as_str)
            .collect::<Vec<_>>(),
        ["call"]
    );
    let mut model_call = saved_call(
        epoch,
        SavedModelPhase::Streaming {
            stream: OpaquePayload::new(
                "pl.model.stream-current",
                1,
                "{\"partial\":\"{\\\"path\\\":\\\"src/ma\"}",
            )
            .unwrap(),
        },
    );
    let declaration = ModelToolDeclaration {
        tool_id: "catalog.lookup".into(),
        definition: pl_agent_tool::ToolDefinition::text("lookup", "Look up a record")
            .unwrap()
            .with_output_schema(serde_json::json!({"type":"string"}))
            .unwrap(),
        allow_programmatic: true,
        presentation_contract: None,
    };
    model_call.tools = Arc::from([declaration.clone()]);
    current.model_call = Some(model_call);
    let encoded = serde_json::to_vec(&current).unwrap();
    let json: serde_json::Value = serde_json::from_slice(&encoded).unwrap();
    assert_eq!(json["schemaVersion"], 4);
    assert_eq!(
        json["modelCall"]["tools"][0],
        serde_json::json!({
            "toolId": "catalog.lookup",
            "definition": {"name": "lookup", "description": "Look up a record", "input": "Text", "output_schema": {"type": "string"}},
            "allowProgrammatic": true
        })
    );
    let fields = json["state"].as_object().unwrap();
    let expected = [
        "lifecycle",
        "execution",
        "continuation",
        "continuationOperations",
        "inputs",
        "inputOrdinal",
        "terminalInputs",
        "context",
        "privateContext",
        "tasks",
        "taskStartOrdinal",
        "toolPreviews",
        "deliveries",
        "discoveredTools",
        "runtimeFacts",
        "extensions",
        "extensionSequence",
        "inbox",
        "inboxSequence",
        "consumedMessages",
        "wakeMessagesThrough",
        "consumedMessageIdentities",
        "interactions",
        "permissions",
        "lastAttemptUsage",
        "lastAttemptUsageOrigin",
        "usageSummary",
    ]
    .into_iter()
    .collect::<std::collections::BTreeSet<_>>();
    assert_eq!(
        fields
            .keys()
            .map(String::as_str)
            .collect::<std::collections::BTreeSet<_>>(),
        expected
    );
    for excluded in [
        "commitSequence",
        "persistence",
        "requiredDurableSequence",
        "attempts",
        "turns",
        "liveCalls",
        "attemptIds",
        "terminalTasks",
        "toolProgress",
        "observationRevision",
    ] {
        assert!(!fields.contains_key(excluded), "unexpected {excluded}");
    }
    assert!(
        json["state"]["usageSummary"]
            .get("appliedSequence")
            .is_none()
    );
    assert_eq!(json["state"]["tasks"]["task:call"]["startedOrder"], 1);
    assert!(
        json["state"]["tasks"]["task:call"]
            .get("startedSequence")
            .is_none()
    );
    assert_eq!(state.tasks["task:call"].started_sequence, Some(700));
    let mut local = current.state.clone();
    local.start_task(task_record("next", 9999)).unwrap();
    local.tasks.remove("task:call");
    local.start_task(task_record("latest", 9999)).unwrap();
    assert_eq!(local.task_start_ordinal, 3);
    assert_eq!(local.tasks["task:next"].started_sequence, Some(2));
    assert_eq!(local.tasks["task:latest"].started_sequence, Some(3));
    assert!(json["state"]["toolPreviews"].get("task:call").is_none());
    assert_eq!(
        json["state"]["toolPreviews"]["call"]["parts"][0]["text"]
            .as_str()
            .unwrap()
            .len(),
        64 * 1024
    );
    let decoded = ThreadCurrent::from_json(&encoded, "thread").unwrap();
    assert_eq!(decoded.model_call.unwrap().tools.as_ref(), &[declaration]);
    assert_eq!(decoded.state.context.records[0].content, vec![text(&full)]);
    assert_eq!(decoded.state.tool_previews["call"].source_run_id, epoch);
    assert!(matches!(
        ThreadCurrent::from_json(&encoded, "other"),
        Err(CurrentError::ThreadIdentity(_))
    ));
    for version in [2, 5] {
        let mut unknown = json.clone();
        unknown["schemaVersion"] = version.into();
        assert!(matches!(
            ThreadCurrent::from_json(&serde_json::to_vec(&unknown).unwrap(), "thread"),
            Err(CurrentError::Schema(actual)) if actual == version
        ));
    }
    let mut legacy = json.clone();
    legacy["modelCall"]["tools"][0] = serde_json::json!({
        "toolId": "catalog.lookup",
        "declaration": {"format": "pl.model.tool-spec", "version": 1, "content": "{}"}
    });
    assert!(ThreadCurrent::from_json(&serde_json::to_vec(&legacy).unwrap(), "thread").is_err());
    let mut bad = json;
    bad["state"]["historyFence"] = 10.into();
    assert!(ThreadCurrent::from_json(&serde_json::to_vec(&bad).unwrap(), "thread").is_err());
}

#[test]
fn full_tool_baseline_preserves_identity_version_text_without_old_lineage() {
    let progress = ToolProgress::default().applied(&ToolProgressUpdate::append("stdout", "old"));
    let old_baseline = progress.part("stdout").unwrap().baseline();
    let progress = progress
        .applied(&ToolProgressUpdate::append("stdout", " tail"))
        .applied(&ToolProgressUpdate::replace("stderr", "err"));
    let saved = SavedToolProgress::capture(RuntimeEpoch::new(), &progress);
    let restored = saved.restore().unwrap();
    assert_eq!(restored.version(), progress.version());
    assert_eq!(restored.part("stdout").unwrap().version(), 2);
    assert_eq!(restored.part("stdout").unwrap().text(), "old tail");
    assert_eq!(restored.part("stderr").unwrap().text(), "err");
    assert!(matches!(
        restored
            .part("stdout")
            .unwrap()
            .increment_since(&old_baseline),
        any_agent::model::ContentIncrement::Replace { .. }
    ));
    let mut invalid = saved;
    invalid.parts[0].text = "x".repeat(64 * 1024 + 1);
    assert!(matches!(
        invalid.restore(),
        Err(CurrentError::InvalidToolPreview)
    ));
}

#[test]
fn execution_phase_deserializes_legacy_awaiting_admission_as_preparing() {
    use any_agent::thread::ExecutionPhase;
    let legacy: ExecutionPhase = serde_json::from_str("\"awaitingAdmission\"").unwrap();
    assert_eq!(legacy, ExecutionPhase::Preparing);
    assert_eq!(
        serde_json::to_string(&ExecutionPhase::Preparing).unwrap(),
        "\"preparing\""
    );
}

#[test]
fn conversation_fork_rejects_partial_tools_and_invalid_saved_scope() {
    use any_agent::ForkCachePolicy;
    let mut current = ThreadCurrent::new("root".into(), RuntimeEpoch::new());
    let mut saved = serde_json::to_value(&current).unwrap();
    assert!(saved.get("inheritedCacheScope").is_none());
    let local = ThreadCurrent::from_json(&serde_json::to_vec(&saved).unwrap(), "root").unwrap();
    assert_eq!(local.cache_scope_id().as_str(), "root");
    for bad in [" ", "root"] {
        saved["inheritedCacheScope"] = bad.into();
        assert!(matches!(
            ThreadCurrent::from_json(&serde_json::to_vec(&saved).unwrap(), "root"),
            Err(CurrentError::InvalidIdentity)
        ));
    }
    current.state.context.records = vec![ContextRecord {
        id: "pending".into(),
        turn_id: Some("turn".into()),
        source: ContextSource::Assistant,
        content: vec![],
        tool_data: Default::default(),
        tool_calls: vec![call("pending")],
    }]
    .into();
    assert!(matches!(
        current.fork_conversation("branch".into(), ForkCachePolicy::Inherit),
        Err(CurrentError::Context(
            any_agent::context::ContextError::PendingCalls
        ))
    ));
}

#[test]
fn plan_tail_restores_originals_atomically_and_only_once() {
    use any_agent::thread::cold::DurableToolTask;

    let mut current = ThreadCurrent::new("thread".into(), RuntimeEpoch::new());
    current.state.context = ContextSnapshot {
        revision: 1,
        records: vec![ContextRecord {
            id: "assistant".into(),
            turn_id: Some("turn".into()),
            source: ContextSource::Assistant,
            content: vec![],
            tool_data: Default::default(),
            tool_calls: vec![call("wait"), call("first"), call("second")],
        }]
        .into(),
    };
    current.state.plan_tail = Some(
        serde_json::from_value(serde_json::json!({
            "waitCallId": "wait",
            "callIds": ["first", "second"]
        }))
        .unwrap(),
    );
    let original = |id: &str| {
        let mut task = task_record(id, 1);
        task.status = task::TaskStatus::Succeeded;
        task.invocation = Some(call(id));
        DurableToolTask {
            task,
            delivery: Some(delivery(id, ToolDeliveryTarget::CallResult)),
        }
    };
    let mut forged = original("second");
    forged.task.turn_id = "different".into();
    assert!(matches!(
        current.add_plan_tail_results(vec![original("first"), forged]),
        Err(CurrentError::InvalidIdentity),
    ));
    assert!(current.state.deliveries.is_empty());
    assert_eq!(
        current.pending_plan_tail_results().unwrap(),
        ["first", "second"]
    );
    current
        .add_plan_tail_results(vec![
            original("wait"),
            original("second"),
            original("first"),
            original("second"),
        ])
        .unwrap();
    current
        .add_plan_tail_results(vec![original("first")])
        .unwrap();
    assert!(current.pending_plan_tail_results().unwrap().is_empty());
    assert_eq!(
        current
            .state
            .deliveries
            .iter()
            .map(|delivery| delivery.call_id.as_str())
            .collect::<Vec<_>>(),
        ["second", "first"]
    );
}

#[test]
fn known_deliveries_win_unknown_pairs_and_nested_results_are_not_redispatched() {
    let epoch = RuntimeEpoch::new();
    let mut current = ThreadCurrent::new("thread".into(), epoch);
    current.state.context = ContextSnapshot {
        revision: 1,
        records: vec![ContextRecord {
            id: "assistant".into(),
            turn_id: Some("turn".into()),
            source: ContextSource::Assistant,
            content: vec![],
            tool_data: Default::default(),
            tool_calls: vec![call("unknown-z"), call("known"), call("unknown-a")],
        }]
        .into(),
    };
    let known = delivery("known", ToolDeliveryTarget::CallResult);
    let mut nested = delivery(
        "nested",
        ToolDeliveryTarget::Nested {
            parent_call_id: "unknown-a".into(),
        },
    );
    nested.delivered_context.clear();
    nested.outcome = ToolOutcome::Cancelled;
    nested.output = any_agent::tool::ToolOutput::from_data(
        serde_json::json!("full payload:nested"),
        vec![
            text("unselected nested text"),
            ContextContent::Media {
                payload: OpaquePayload::text("unselected nested media"),
            },
        ],
    );
    current.state.deliveries = vec![known, nested].into();
    let saved = serde_json::to_value(&current).unwrap();
    assert!(
        saved["state"]["deliveries"][0]
            .get("deliveredContext")
            .is_none()
    );
    assert_eq!(
        saved["state"]["deliveries"][1]["deliveredContext"],
        serde_json::json!([])
    );
    let mut current: ThreadCurrent = serde_json::from_value(saved).unwrap();
    assert!(current.state.deliveries[1].delivered_context.is_empty());
    current.apply_saved_local_deliveries_once().unwrap();
    current.apply_saved_local_deliveries_once().unwrap();
    current.normalize_unpaired_old_calls_as_unknown().unwrap();
    current.normalize_unpaired_old_calls_as_unknown().unwrap();
    current.state.context.validate_complete().unwrap();
    let results = current
        .state
        .context
        .records
        .iter()
        .filter(|record| matches!(record.source, ContextSource::ToolResult { .. }))
        .collect::<Vec<_>>();
    assert_eq!(
        results
            .iter()
            .map(|record| record.id.as_str())
            .collect::<Vec<_>>(),
        [
            "current:unknown:unknown-z",
            "current:result:known",
            "current:unknown:unknown-a"
        ]
    );
    assert_eq!(results[1].content, vec![text("known:known")]);
    assert_eq!(
        results[1].tool_data.as_value(),
        Some(&serde_json::json!("full payload:known"))
    );
    for unknown in [results[0], results[2]] {
        assert!(unknown.tool_data.is_absent());
        assert!(
            matches!(&unknown.content[0], ContextContent::Text { text } if text.contains("结果未知"))
        );
    }
    assert!(current.state.deliveries.is_empty());
    assert!(
        current.state.inbox.is_empty(),
        "nested results belong to their original Program"
    );
    let json = serde_json::to_value(&current).unwrap();
    assert!(json["state"].get("attempts").is_none());
    assert!(json["state"].get("turns").is_none());
}

#[test]
fn clean_close_does_not_treat_an_applied_model_call_as_interrupted_work() {
    use any_agent::thread::{ContinuationReason, ThreadLifecycle};

    let epoch = RuntimeEpoch::new();
    let mut current = ThreadCurrent::new("thread".into(), epoch);
    current.state.lifecycle = ThreadLifecycle::Closed;
    current.model_call = Some(saved_call(epoch, SavedModelPhase::Applied));
    let restored: ThreadCurrent =
        serde_json::from_slice(&serde_json::to_vec(&current).unwrap()).unwrap();
    assert!(
        restored.recovery_continuation().is_none(),
        "an applied call alone is not unfinished work in a cleanly closed checkpoint"
    );

    // A real unfinished call without a live executor must still offer explicit continuation.
    current.model_call = Some(saved_call(
        epoch,
        SavedModelPhase::Preparing {
            pending_step_input: None,
        },
    ));
    assert_eq!(
        current
            .recovery_continuation()
            .and_then(|point| point.reason),
        Some(ContinuationReason::ProcessInterrupted)
    );
}

#[test]
fn background_ack_keeps_original_message_identity_and_never_gets_second_tool_result() {
    let epoch = RuntimeEpoch::new();
    let mut current = ThreadCurrent::new("thread".into(), epoch);
    current.model_call = Some(saved_call(epoch, SavedModelPhase::Applied));
    current.state.context = ContextSnapshot {
        revision: 2,
        records: vec![
            ContextRecord {
                id: "assistant".into(),
                turn_id: None,
                source: ContextSource::Assistant,
                content: vec![],
                tool_data: Default::default(),
                tool_calls: vec![call("background")],
            },
            ContextRecord {
                id: "ack".into(),
                turn_id: None,
                source: ContextSource::ToolResult {
                    call_id: "background".into(),
                    tool_id: "tool".into(),
                },
                content: vec![text("running in background")],
                tool_data: Default::default(),
                tool_calls: vec![],
            },
        ]
        .into(),
    };
    let mut result = delivery(
        "background",
        ToolDeliveryTarget::Inbox {
            message_id: "original-result-message".into(),
        },
    );
    result.delivered_context.clear();
    current.state.deliveries = vec![result.clone()].into();
    current.apply_saved_local_deliveries_once().unwrap();
    let sequence = current
        .state
        .inbox
        .first()
        .expect("the resident inbox keeps its record")
        .sequence;
    current.state.deliveries = vec![result].into();
    current.apply_saved_local_deliveries_once().unwrap();
    current.normalize_unpaired_old_calls_as_unknown().unwrap();
    assert_eq!(current.state.inbox.len(), 1);
    assert_eq!(
        current
            .state
            .inbox
            .first()
            .expect("the resident inbox keeps its record")
            .message
            .id,
        "original-result-message"
    );
    assert!(
        current
            .state
            .inbox
            .first()
            .expect("the resident inbox keeps its record")
            .message
            .context
            .is_empty()
    );
    assert_eq!(
        current
            .state
            .inbox
            .first()
            .expect("the resident inbox keeps its record")
            .sequence,
        sequence
    );
    assert_eq!(current.state.context.records.len(), 2);
    current.state.context.validate_complete().unwrap();
    assert_eq!(
        current
            .state
            .inbox
            .first()
            .expect("the resident inbox keeps its record")
            .sequence,
        sequence
    );
}

#[derive(Debug, Clone)]
struct ProducerSession {
    prepare_entered: Arc<Notify>,
    prepare_release: Arc<Notify>,
    finish: Arc<Notify>,
    change: Arc<Notify>,
}

impl ProducerSession {
    fn new() -> Self {
        Self {
            prepare_entered: Arc::new(Notify::new()),
            prepare_release: Arc::new(Notify::new()),
            finish: Arc::new(Notify::new()),
            change: Arc::new(Notify::new()),
        }
    }
}

impl ModelSession for ProducerSession {
    async fn prepare(&mut self, request: ModelRequest) -> Result<PreparedModelCall, ModelError> {
        self.prepare_entered.notify_one();
        tokio::select! {
            () = self.prepare_release.notified() => {},
            () = request.cancellation.cancelled() => return Err(ModelError { context_recovery: None, details: None, kind: ModelFailureKind::Cancelled, usage: Box::default(), source: None }),
        }
        let (capture, receiver) = ModelDraft::channel(
            &request.attempt_id,
            OpaquePayload::text("full current while network is pending"),
        );
        let finish = self.finish.clone();
        let change = self.change.clone();
        let prepared = PreparedModelCall::new_with_current(async move {
            let final_stream = OpaquePayload::text("last complete accepted stream");

            loop {
                tokio::select! {
                    () = request.cancellation.cancelled() => return ModelCallExit {
                        result: Err(ModelError { context_recovery: None, details: None, kind: ModelFailureKind::Cancelled, usage: Box::default(), source: None }),
                        current: Some(final_stream),
                    },
                    () = finish.notified() => return ModelCallExit {
                        result: Ok(output(&request.attempt_id, request.context.revision)), current: Some(final_stream),
                    },
                    () = change.notified() => {
                        receiver.publish(OpaquePayload::text("changed opaque-only state"));
                    }
                }
            }
        }).with_draft(capture).with_request_metadata(OpaquePayload::text("frozen options"));
        Ok(prepared)
    }

    async fn close(&mut self) -> Result<(), ModelError> {
        Ok(())
    }
}

async fn wait_running(thread: &AgentHost) {
    let mut snapshots = thread.subscribe();
    loop {
        if thread.snapshot().model_execution == Some(ModelExecutionPhase::Running) {
            return;
        }
        snapshots.next().await.unwrap();
    }
}

#[tokio::test]
async fn direct_step_input_survives_preparation_and_admits_once_then_stream_capture_does_not_deadlock()
 {
    let session = ProducerSession::new();
    let thread = crate::support::start("thread".into(), DynModelSession::new(session.clone()))
        .await
        .unwrap();
    let epoch = thread.runtime_epoch();
    let run = tokio::spawn({
        let thread = thread.clone();
        async move {
            thread
                .step(StepInput {
                    turn_id: "turn".into(),
                    attempt_id: "direct-attempt".into(),
                    content: vec![text("direct only")],
                    cancellation: CancellationToken::new(),
                })
                .await
        }
    });
    session.prepare_entered.notified().await;
    let preparing = thread
        .capture_current(CancellationToken::new())
        .await
        .unwrap();
    assert!(preparing.state.context.records.is_empty());
    assert!(matches!(&preparing.model_call.as_ref().unwrap().phase,
        SavedModelPhase::Preparing { pending_step_input: Some(PendingStepInput { content }) } if *content == vec![text("direct only")]));
    session.prepare_release.notify_one();
    wait_running(&thread).await;
    let streaming = tokio::time::timeout(
        std::time::Duration::from_secs(2),
        thread.capture_current(CancellationToken::new()),
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(streaming.saved_runtime_epoch, epoch);
    assert_eq!(streaming.state.context.records.len(), 1);
    assert_eq!(
        streaming.state.context.records[0].content,
        vec![text("direct only")]
    );
    assert!(
        matches!(&streaming.model_call.as_ref().unwrap().phase, SavedModelPhase::Streaming { stream } if stream.content() == "full current while network is pending")
    );
    session.finish.notify_one();
    run.await.unwrap().unwrap();
    let applied = thread
        .capture_current(CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(applied.state.context.records.len(), 2);
    assert!(
        applied.model_call.is_none(),
        "finished work must not become an attempt ledger"
    );
    assert_eq!(applied.state.usage_summary.totals.inference_count, 1);
    thread.close().await.unwrap();
}

#[tokio::test]
async fn opaque_only_changes_stay_in_memory_without_advancing_the_checkpoint() {
    let session = ProducerSession::new();
    session.prepare_release.notify_one();
    let thread = crate::support::start("thread".into(), DynModelSession::new(session.clone()))
        .await
        .unwrap();
    let run = tokio::spawn({
        let thread = thread.clone();
        async move {
            thread
                .step(StepInput {
                    turn_id: "turn".into(),
                    attempt_id: "attempt".into(),
                    content: vec![],
                    cancellation: CancellationToken::new(),
                })
                .await
        }
    });
    wait_running(&thread).await;
    let before = thread.snapshot().observation_revision;
    let mut dirty = thread.subscribe_current_dirty();
    dirty.borrow_and_update();
    session.change.notify_one();
    tokio::time::timeout(std::time::Duration::from_secs(1), async {
        loop {
            let live = thread.capture_current(CancellationToken::new()).await.unwrap();
            if matches!(live.model_call.unwrap().phase, SavedModelPhase::Streaming { stream } if stream.content() == "changed opaque-only state") { break; }
            tokio::task::yield_now().await;
        }
    }).await.unwrap();
    assert!(!dirty.has_changed().unwrap());
    let checkpoint = thread
        .execution_checkpoint(CancellationToken::new())
        .unwrap();
    assert!(matches!(
        checkpoint.model_call.unwrap().phase,
        SavedModelPhase::Preparing {
            pending_step_input: None
        }
    ));
    assert_eq!(
        thread.snapshot().observation_revision,
        before,
        "opaque dirty notification must not publish a UI snapshot"
    );
    thread.close().await.unwrap();
    assert!(run.await.unwrap().is_err());
}

#[derive(Debug, Clone, Default)]
struct GatedCaptureSession {
    finish: Arc<Notify>,
}

impl ModelSession for GatedCaptureSession {
    async fn prepare(&mut self, request: ModelRequest) -> Result<PreparedModelCall, ModelError> {
        let (draft, _publisher) =
            ModelDraft::channel(&request.attempt_id, OpaquePayload::text("complete stream"));
        let session = self.clone();
        Ok(PreparedModelCall::new_with_current(async move {
            session.finish.notified().await;
            ModelCallExit {
                result: Ok(output(&request.attempt_id, request.context.revision)),
                current: Some(OpaquePayload::text("final stream")),
            }
        })
        .with_draft(draft))
    }

    async fn close(&mut self) -> Result<(), ModelError> {
        Ok(())
    }
}

#[tokio::test]
async fn current_capture_accepts_inbox_changes_without_recapturing_stream() {
    let session = GatedCaptureSession::default();
    let thread = crate::support::start_current(
        "capture-inbox".into(),
        Some(DynModelSession::new(session.clone())),
    )
    .await
    .unwrap();
    let run = tokio::spawn({
        let thread = thread.clone();
        async move {
            thread
                .run_turn(TurnInput {
                    turn_id: "turn".into(),
                    attempt_prefix: "turn".into(),
                    content: vec![text("input")],
                    max_model_steps: ModelStepLimit::Limited(1.try_into().unwrap()),
                    cancellation: CancellationToken::new(),
                })
                .await
        }
    });
    wait_running(&thread).await;
    thread
        .send_message(any_agent::thread::inbox::ThreadMessage {
            id: "arrived".into(),
            source_id: "host".into(),
            kind: Default::default(),
            payload: OpaquePayload::text("new message"),
            context: vec![text("new message")],
        })
        .await
        .unwrap();
    let current = thread
        .capture_current(CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(current.state.inbox.len(), 1);
    assert!(
        matches!(current.model_call.unwrap().phase, SavedModelPhase::Streaming { stream } if stream.content() == "complete stream")
    );
    session.finish.notify_one();
    run.await.unwrap().unwrap();
    thread.close().await.unwrap();
}

struct SwitchingCaptureSession {
    first_capture: Option<tokio::sync::oneshot::Sender<(String, any_agent::model::DraftPublisher)>>,
    transition: Arc<Notify>,
    second_ready: Arc<Notify>,
    finish: Arc<Notify>,
}

impl ModelSession for SwitchingCaptureSession {
    async fn prepare(&mut self, request: ModelRequest) -> Result<PreparedModelCall, ModelError> {
        let first_capture = self.first_capture.take();
        let transition = self.transition.clone();
        let second_ready = self.second_ready.clone();
        let finish = self.finish.clone();
        let (capture, receiver) =
            ModelDraft::channel(&request.attempt_id, OpaquePayload::text("second stream"));
        Ok(PreparedModelCall::new_with_current(async move {
            if let Some(first_capture) = first_capture {
                let captured = request.attempt_id.clone();
                let _ = first_capture.send((captured, receiver));
                transition.notified().await;
                let mut result = output(&request.attempt_id, request.context.revision);
                result.tool_calls = vec![ModelToolCall {
                    call_id: "first-discovery".into(),
                    tool_id: "api".into(),
                    arguments: OpaquePayload::text("{}"),
                    presentation_contract: None,
                    rejection: None,
                }];
                return ModelCallExit {
                    result: Ok(result),
                    current: Some(OpaquePayload::text("first final")),
                };
            }
            second_ready.notify_one();
            finish.notified().await;
            ModelCallExit {
                result: Ok(output(&request.attempt_id, request.context.revision)),
                current: Some(OpaquePayload::text("second final")),
            }
        })
        .with_draft(capture))
    }
    async fn close(&mut self) -> Result<(), ModelError> {
        Ok(())
    }
}

#[tokio::test]
async fn stale_draft_cannot_replace_the_new_attempt() {
    let (first_capture, captured) = tokio::sync::oneshot::channel();
    let transition = Arc::new(Notify::new());
    let second_ready = Arc::new(Notify::new());
    let finish = Arc::new(Notify::new());
    let thread = crate::support::start_current(
        "switch-capture".into(),
        Some(DynModelSession::new(SwitchingCaptureSession {
            first_capture: Some(first_capture),
            transition: transition.clone(),
            second_ready: second_ready.clone(),
            finish: finish.clone(),
        })),
    )
    .await
    .unwrap();
    let run = tokio::spawn({
        let thread = thread.clone();
        async move {
            thread
                .run_turn(TurnInput {
                    turn_id: "turn".into(),
                    attempt_prefix: "turn".into(),
                    content: vec![text("input")],
                    max_model_steps: ModelStepLimit::Limited(2.try_into().unwrap()),
                    cancellation: CancellationToken::new(),
                })
                .await
        }
    });
    wait_running(&thread).await;
    let (old_attempt, old_receiver) = captured.await.unwrap();
    transition.notify_one();
    tokio::time::timeout(std::time::Duration::from_secs(5), second_ready.notified())
        .await
        .unwrap();
    old_receiver.publish(OpaquePayload::text("stale stream"));
    let current = thread
        .capture_current(CancellationToken::new())
        .await
        .unwrap();
    let call = current.model_call.unwrap();
    assert_ne!(call.source_attempt_id, old_attempt);
    assert!(
        matches!(call.phase, SavedModelPhase::Streaming { stream } if stream.content() == "second stream")
    );
    drop(old_receiver);
    finish.notify_one();
    run.await.unwrap().unwrap();
    thread.close().await.unwrap();
}

#[tokio::test]
async fn run_turn_saves_direct_input_while_preparing_the_request() {
    let session = ProducerSession::new();
    let thread =
        crate::support::start_current("thread".into(), Some(DynModelSession::new(session.clone())))
            .await
            .unwrap();
    let cancellation = CancellationToken::new();
    let run = tokio::spawn({
        let thread = thread.clone();
        let cancellation = cancellation.clone();
        async move {
            thread
                .run_turn(TurnInput {
                    turn_id: "turn".into(),
                    attempt_prefix: "prefix".into(),
                    content: vec![text("before turn admission")],
                    max_model_steps: ModelStepLimit::Limited(std::num::NonZeroU32::new(1).unwrap()),
                    cancellation,
                })
                .await
        }
    });
    session.prepare_entered.notified().await;
    let saved = thread
        .capture_current(CancellationToken::new())
        .await
        .unwrap();
    assert!(saved.state.context.records.is_empty());
    assert!(matches!(
        saved.model_call.unwrap().phase,
        SavedModelPhase::Preparing {
            pending_step_input: Some(_)
        }
    ));
    cancellation.cancel();
    assert!(run.await.unwrap().is_err());
    thread.close().await.unwrap();
}

#[tokio::test]
async fn close_uses_terminal_handoff_without_asking_destroyed_producer_for_capture() {
    let session = ProducerSession::new();
    session.prepare_release.notify_one();
    let thread = crate::support::start("thread".into(), DynModelSession::new(session))
        .await
        .unwrap();
    let run = tokio::spawn({
        let thread = thread.clone();
        async move {
            thread
                .step(StepInput {
                    turn_id: "turn".into(),
                    attempt_id: "attempt".into(),
                    content: vec![text("input")],
                    cancellation: CancellationToken::new(),
                })
                .await
        }
    });
    wait_running(&thread).await;
    tokio::time::timeout(std::time::Duration::from_secs(2), thread.close())
        .await
        .unwrap()
        .unwrap();
    assert!(run.await.unwrap().is_err());
    let current = thread
        .capture_current(CancellationToken::new())
        .await
        .unwrap();
    assert!(
        matches!(current.model_call.unwrap().phase, SavedModelPhase::Streaming { stream } if stream.content() == "last complete accepted stream")
    );
}

struct CallSession;

impl ModelSession for CallSession {
    async fn prepare(&mut self, request: ModelRequest) -> Result<PreparedModelCall, ModelError> {
        let mut result = output(&request.attempt_id, request.context.revision);
        let mut call = call("known-before-commit");
        call.tool_id = "run_code".into();
        result.tool_calls = vec![call];
        Ok(PreparedModelCall::new(async move { Ok(result) }))
    }

    async fn close(&mut self) -> Result<(), ModelError> {
        Ok(())
    }
}

#[derive(Debug)]
struct KnownBeforeCommitTool(Arc<std::sync::atomic::AtomicUsize>);

impl pl_agent_tool::Tool for KnownBeforeCommitTool {
    type Input = OpaquePayload;
    type Context = any_agent::tool::opaque::CallContext;
    type Output = any_agent::tool::ToolOutput;
    type Error = any_agent::tool::opaque::ToolError;

    fn definition(&self) -> &pl_agent_tool::ToolDefinition {
        static DEFINITION: std::sync::LazyLock<pl_agent_tool::ToolDefinition> =
            std::sync::LazyLock::new(|| {
                pl_agent_tool::ToolDefinition::text("KnownBeforeCommit", "Known completion fixture")
                    .unwrap()
            });
        &DEFINITION
    }

    async fn execute(
        &self,
        _: OpaquePayload,
        _: Self::Context,
    ) -> Result<Self::Output, Self::Error> {
        self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Ok(any_agent::tool::ToolOutput::from_data(
            serde_json::Value::String("full result before local commit".into()),
            vec![text("known external result")],
        )
        .with_interaction(OpaquePayload::text("complete proposed question")))
    }
}

#[tokio::test]
async fn freshly_created_current_turn_uses_uuid_attempt_not_the_legacy_prefix_allocator() {
    let session = ProducerSession::new();
    session.prepare_release.notify_one();
    let thread =
        crate::support::start_current("fresh".into(), Some(DynModelSession::new(session.clone())))
            .await
            .unwrap();
    let epoch = thread.runtime_epoch();
    let run = tokio::spawn({
        let thread = thread.clone();
        async move {
            thread
                .run_turn(TurnInput {
                    turn_id: "new-turn".into(),
                    attempt_prefix: "legacy-prefix".into(),
                    content: vec![text("fresh user input")],
                    max_model_steps: ModelStepLimit::Limited(1.try_into().unwrap()),
                    cancellation: CancellationToken::new(),
                })
                .await
        }
    });
    wait_running(&thread).await;
    let current = thread
        .capture_current(CancellationToken::new())
        .await
        .unwrap();
    let call = current.model_call.as_ref().unwrap();
    assert_eq!(call.source_run_id, epoch);
    assert_eq!(
        uuid::Uuid::parse_str(&call.source_execution_id)
            .unwrap()
            .get_version_num(),
        4
    );
    assert_eq!(
        uuid::Uuid::parse_str(&call.source_attempt_id)
            .unwrap()
            .get_version_num(),
        4
    );
    assert_ne!(call.source_attempt_id, "legacy-prefix:0");
    session.finish.notify_one();
    run.await.unwrap().unwrap();
    assert_eq!(thread.runtime_epoch(), epoch);
    thread.close().await.unwrap();
}

#[tokio::test]
async fn a_pending_permission_cannot_be_granted_after_its_task_is_interrupted_by_recovery() {
    use any_agent::thread::permissions::{
        PermissionDecision, PermissionRecord, PermissionResolution, PermissionState,
    };
    let epoch = RuntimeEpoch::new();
    let mut saved = ThreadCurrent::new("permission".into(), epoch);
    saved.model_call = Some(saved_call(
        epoch,
        SavedModelPhase::Streaming {
            stream: OpaquePayload::text("old stream"),
        },
    ));
    saved
        .state
        .tasks
        .insert("task:old".into(), task_record("old", 1));
    saved.state.task_start_ordinal = 1;
    saved.state.permissions.insert(
        "permission:old".into(),
        PermissionRecord {
            created_at: 1,
            updated_at: 1,
            response: None,
            id: "permission:old".into(),
            task_id: "task:old".into(),
            call_id: "old".into(),
            turn_id: "turn".into(),
            tool_id: "tool".into(),
            revision: 1,
            payload: OpaquePayload::text("full permission prompt"),
            state: PermissionState::Pending,
        },
    );
    let branch = saved
        .fork_conversation("branch".into(), any_agent::ForkCachePolicy::Inherit)
        .unwrap();
    assert!(branch.state.tasks.is_empty());
    assert!(branch.state.permissions.is_empty());
    assert!(branch.model_call.is_none());
    assert_ne!(branch.saved_runtime_epoch, saved.saved_runtime_epoch);
    let thread = crate::support::restore_current(saved, None).await.unwrap();
    let snapshot = thread.snapshot();
    assert!(
        snapshot
            .permissions
            .values()
            .all(|permission| permission.state != PermissionState::Pending)
    );
    assert!(
        thread
            .resolve_execution_permission(PermissionResolution {
                id: "permission:old".into(),
                expected_revision: 1,
                decision: PermissionDecision::Allow,
                payload: Some(OpaquePayload::text("old prompt answered")),
            })
            .await
            .is_err()
    );
    assert_eq!(
        thread.cancel_task("task:old".into()).await.unwrap(),
        task::TaskCancellationReceipt::AlreadyFinished,
    );
    assert!(matches!(
        thread
            .resume_current(
                "new-turn".into(),
                ModelStepLimit::Unlimited,
                CancellationToken::new()
            )
            .await,
        Err(CurrentError::Owner(_))
    ));
    thread.close().await.unwrap();
}

#[tokio::test]
async fn current_task_start_ordinal_outlives_completed_tasks_and_is_not_an_effect_fence() {
    let thread =
        crate::support::start_current("task-order".into(), Some(DynModelSession::new(CallSession)))
            .await
            .unwrap();
    thread
        .register_tools(crate::native_program::controls(vec![
            crate::native_program::program(KnownBeforeCommitTool(Arc::new(
                std::sync::atomic::AtomicUsize::new(0),
            )))
            .with_interactions(),
        ]))
        .await
        .unwrap();
    thread
        .step(StepInput {
            turn_id: "turn".into(),
            attempt_id: uuid::Uuid::new_v4().to_string(),
            content: vec![],
            cancellation: CancellationToken::new(),
        })
        .await
        .unwrap();
    thread
        .wait_task("task:known-before-commit", CancellationToken::new())
        .await
        .unwrap();
    let current = thread
        .capture_current(CancellationToken::new())
        .await
        .unwrap();
    assert!(
        current
            .state
            .tasks
            .values()
            .all(|task| task.status.is_terminal())
    );
    assert_eq!(current.state.task_start_ordinal, 1);
    assert!(thread.snapshot().commit_sequence > 1);
    thread.close().await.unwrap();
    let restored = crate::support::restore_current(current, None)
        .await
        .unwrap();
    assert_eq!(
        restored
            .capture_current(CancellationToken::new())
            .await
            .unwrap()
            .state
            .task_start_ordinal,
        1
    );
    restored.close().await.unwrap();
}

#[derive(Debug)]
enum PreviewTool {
    Parent {
        child_finished: Arc<Notify>,
        finish_parent: Arc<Notify>,
    },
    Child,
    Background(Arc<Notify>),
}

impl pl_agent_tool::Tool for PreviewTool {
    type Input = OpaquePayload;
    type Context = any_agent::tool::opaque::CallContext;
    type Output = any_agent::tool::ToolOutput;
    type Error = any_agent::tool::opaque::ToolError;

    fn definition(&self) -> &pl_agent_tool::ToolDefinition {
        static DEFINITION: std::sync::LazyLock<pl_agent_tool::ToolDefinition> =
            std::sync::LazyLock::new(|| {
                pl_agent_tool::ToolDefinition::text("Preview", "Report tool progress").unwrap()
            });
        &DEFINITION
    }

    async fn execute(
        &self,
        _: OpaquePayload,
        context: Self::Context,
    ) -> Result<Self::Output, Self::Error> {
        let tasks = context.tasks.unwrap();
        let preview = match self {
            Self::Parent { .. } => "parent progress",
            Self::Child => "child progress",
            Self::Background(_) => "background progress",
        };
        tasks
            .report_output(ToolProgressUpdate::append("stdout", preview))
            .await
            .map_err(Self::Error::new)?;
        if let Self::Parent {
            child_finished,
            finish_parent,
        } = self
        {
            let child = tasks
                .call_nested(
                    "child".into(),
                    OpaquePayload::text("child arguments"),
                    CancellationToken::new(),
                )
                .await
                .map_err(Self::Error::new)?;
            assert!(matches!(child.outcome(), ToolOutcome::Succeeded));
            child_finished.notify_one();
            finish_parent.notified().await;
        }
        if let Self::Background(finish) = self
            && context.turn_id == "turn"
        {
            finish.notified().await;
        }
        Ok(Self::Output::from_data(
            serde_json::Value::String("complete result".into()),
            vec![],
        ))
    }
}

#[tokio::test]
async fn current_releases_completed_tool_previews_with_their_tasks() {
    use any_agent::tool::opaque::RuntimeTool;

    let parent_call = "known-before-commit";
    let child_finished = Arc::new(Notify::new());
    let finish_parent = Arc::new(Notify::new());
    let thread = crate::support::start_current(
        "tool-previews".into(),
        Some(DynModelSession::new(CallSession)),
    )
    .await
    .unwrap();
    thread
        .register_tools(crate::native_program::controls(vec![
            crate::native_program::program(PreviewTool::Parent {
                child_finished: child_finished.clone(),
                finish_parent: finish_parent.clone(),
            }),
            prepare_text("child", "child")
                .unwrap()
                .attach(RuntimeTool::new(PreviewTool::Child))
                .with_exposure(ToolExposure::Program { parallel: false }),
        ]))
        .await
        .unwrap();
    thread
        .step(StepInput {
            turn_id: "turn".into(),
            attempt_id: uuid::Uuid::new_v4().to_string(),
            content: vec![],
            cancellation: CancellationToken::new(),
        })
        .await
        .unwrap();
    tokio::time::timeout(
        std::time::Duration::from_secs(10),
        child_finished.notified(),
    )
    .await
    .expect("the parent observed the committed child result");
    let current = thread
        .capture_current(CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(current.state.tasks.len(), 1);
    assert_eq!(
        current.state.tasks["task:known-before-commit"].status,
        task::TaskStatus::Running
    );
    assert_eq!(
        current
            .state
            .tool_previews
            .keys()
            .map(String::as_str)
            .collect::<Vec<_>>(),
        [parent_call],
        "the completed child preview must leave Current with its task"
    );
    assert_eq!(
        current.state.tool_previews[parent_call].parts[0].text,
        "parent progress"
    );
    let exports = thread
        .history_export_page(0, 32.try_into().unwrap())
        .unwrap();
    let (export, result) = exports
        .iter()
        .find_map(|export| {
            let result = export.effect.deliveries.iter().find(|delivery| {
                matches!(&delivery.target, ToolDeliveryTarget::Nested { parent_call_id } if parent_call_id == parent_call)
            })?;
            Some((export, result))
        })
        .expect("the owner's History export contains the completed child");
    assert_eq!(
        result.output.data().and_then(serde_json::Value::as_str),
        Some("complete result")
    );
    assert_eq!(
        export.state.tool_progress[&format!("task:{}", result.call_id)].parts()[0].text(),
        "child progress"
    );

    finish_parent.notify_one();
    thread
        .wait_task("task:known-before-commit", CancellationToken::new())
        .await
        .unwrap();
    let current = thread
        .capture_current(CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(current.state.tasks.len(), 1);
    assert_eq!(
        current.state.tasks["task:known-before-commit"].status,
        task::TaskStatus::Succeeded
    );
    assert_eq!(
        current
            .state
            .tool_previews
            .keys()
            .map(String::as_str)
            .collect::<Vec<_>>(),
        [parent_call]
    );
    thread.close().await.unwrap();
}

#[tokio::test(start_paused = true)]
async fn current_keeps_preview_until_background_inbox_delivery_is_consumed() {
    let finish = Arc::new(Notify::new());
    let (model, _) = crate::support::ScriptedModel::program("tool");
    let thread =
        crate::support::start_current("inbox-preview".into(), Some(DynModelSession::new(model)))
            .await
            .unwrap();
    thread
        .register_tools(crate::native_program::controls(vec![
            crate::native_program::program(PreviewTool::Background(finish.clone())),
        ]))
        .await
        .unwrap();
    thread
        .step(StepInput {
            turn_id: "turn".into(),
            attempt_id: uuid::Uuid::new_v4().to_string(),
            content: vec![],
            cancellation: CancellationToken::new(),
        })
        .await
        .unwrap();
    let task = thread.snapshot().tasks["task:turn-tool"].clone();
    finish.notify_one();
    let delivery = thread
        .wait_task(&task.id, CancellationToken::new())
        .await
        .unwrap();
    assert!(matches!(delivery.target, ToolDeliveryTarget::Inbox { .. }));
    let current = thread
        .capture_current(CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(
        current.state.tasks[&task.id].status,
        task::TaskStatus::Succeeded
    );
    assert_eq!(
        current.state.tool_previews[&task.call_id].parts[0].text,
        "background progress"
    );

    thread
        .step(StepInput {
            turn_id: "consume".into(),
            attempt_id: uuid::Uuid::new_v4().to_string(),
            content: vec![],
            cancellation: CancellationToken::new(),
        })
        .await
        .unwrap();
    let current = thread
        .capture_current(CancellationToken::new())
        .await
        .unwrap();
    assert!(!current.state.tasks.contains_key(&task.id));
    assert!(
        !current.state.tool_previews.contains_key(&task.call_id),
        "consuming the inbox delivery retires its preview"
    );
    thread.close().await.unwrap();
}

#[derive(Debug, Clone, Copy)]
enum FirstReply {
    Succeed,
    FailPreparation,
    ContextLimit,
    UnknownTool,
}

#[derive(Debug, Clone)]
struct RecordingSession {
    first: FirstReply,
    requests: Arc<std::sync::Mutex<Vec<ModelRequest>>>,
    executions: Arc<std::sync::atomic::AtomicUsize>,
}

impl RecordingSession {
    fn new(first: FirstReply) -> Self {
        Self {
            first,
            requests: Default::default(),
            executions: Default::default(),
        }
    }

    fn counts(&self) -> (usize, usize) {
        (
            self.requests.lock().unwrap().len(),
            self.executions.load(std::sync::atomic::Ordering::SeqCst),
        )
    }
}

impl ModelSession for RecordingSession {
    async fn prepare(&mut self, request: ModelRequest) -> Result<PreparedModelCall, ModelError> {
        let first = {
            let mut requests = self.requests.lock().unwrap();
            let first = requests.is_empty();
            requests.push(request.clone());
            first
        };
        let reply = if first {
            self.first
        } else {
            FirstReply::Succeed
        };
        if matches!(reply, FirstReply::FailPreparation) {
            return Err(ModelError {
                context_recovery: None,
                kind: ModelFailureKind::Unavailable,
                details: None,
                usage: Default::default(),
                source: None,
            });
        }
        let executions = self.executions.clone();
        let input_bytes = serde_json::to_vec(&request.context.records).unwrap().len();
        if let Some(grant) = request
            .stream
            .as_ref()
            .and_then(|members| members.context_recovery())
        {
            let (_, retry, _) = grant
                .consume(&request.thread_id, &request.turn_id, input_bytes, 1)
                .unwrap();
            assert_eq!(retry.retry, 1);
        }
        let prepared = PreparedModelCall::new(async move {
            executions.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            if matches!(reply, FirstReply::ContextLimit) {
                return Err(ModelError {
                    context_recovery: Some(Box::new(ModelContextRecovery::new(
                        request.thread_id.clone(),
                        request.turn_id.clone(),
                        request.attempt_id.clone(),
                        any_agent::model::ModelRecoveryRetryState {
                            retry: 1,
                            ..Default::default()
                        },
                        input_bytes,
                        1,
                        None,
                    ))),
                    kind: ModelFailureKind::ContextLimit,
                    details: None,
                    usage: Default::default(),
                    source: None,
                });
            }
            let mut result = output(&request.attempt_id, request.context.revision);
            if matches!(reply, FirstReply::UnknownTool) {
                result.tool_calls.push(call("unknown"));
            }
            Ok(result)
        });
        Ok(prepared)
    }

    async fn close(&mut self) -> Result<(), ModelError> {
        Ok(())
    }
}

#[tokio::test]
async fn restored_current_waits_for_continue_and_uses_current_services() {
    let epoch = RuntimeEpoch::new();
    let mut saved = ThreadCurrent::new("restored".into(), epoch);
    saved.model_call = Some(saved_call(
        epoch,
        SavedModelPhase::Streaming {
            stream: OpaquePayload::text("unconfirmed old partial"),
        },
    ));
    saved.state.execution = Some(any_agent::thread::ActiveExecution {
        id: saved
            .model_call
            .as_ref()
            .unwrap()
            .source_execution_id
            .clone(),
        phase: any_agent::thread::ExecutionPhase::Running,
        turn_id: Some("turn".into()),
    });
    saved.state.context.records = vec![
        ContextRecord {
            id: "confirmed".into(),
            turn_id: None,
            source: ContextSource::User,
            content: vec![text("confirmed input")],
            tool_data: Default::default(),
            tool_calls: Vec::new(),
        },
        ContextRecord {
            id: "committed-tool-calls".into(),
            turn_id: Some("turn".into()),
            source: ContextSource::Assistant,
            content: vec![],
            tool_data: Default::default(),
            tool_calls: ["not-started", "cancelled", "partial", "unknown"]
                .into_iter()
                .map(call)
                .collect(),
        },
    ]
    .into();
    // The saved owner knows these three local results. The fourth call has no
    // recoverable outcome: preparation must never re-run it to fill the gap.
    let mut not_started = delivery("not-started", ToolDeliveryTarget::CallResult);
    not_started.outcome = ToolOutcome::Failed(Arc::new(any_agent::tool::opaque::ToolError::new(
        std::io::Error::other("preflight refused"),
    )));
    not_started.output = any_agent::tool::ToolOutput::json(
        serde_json::json!({"error": "preflight refused", "notStarted": true}),
    );
    not_started.delivered_context = not_started.output.content().to_vec();
    let mut cancelled = delivery("cancelled", ToolDeliveryTarget::CallResult);
    cancelled.outcome = ToolOutcome::Cancelled;
    cancelled.output = any_agent::tool::ToolOutput::from_data(serde_json::Value::Null, vec![]);
    cancelled.delivered_context = vec![text("Task was cancelled.")];
    let mut partial = delivery("partial", ToolDeliveryTarget::CallResult);
    partial.outcome = ToolOutcome::Cancelled;
    partial.output = any_agent::tool::ToolOutput::from_data(
        serde_json::json!("confirmed partial tool output"),
        vec![text("confirmed partial tool output")],
    );
    partial.delivered_context = vec![
        text("confirmed partial tool output"),
        text("Task was cancelled."),
    ];
    saved.state.deliveries = vec![not_started, cancelled, partial].into();
    saved
        .state
        .tasks
        .insert("task:cancelled".into(), task_record("cancelled", 1));
    saved
        .state
        .tasks
        .insert("task:partial".into(), task_record("partial", 2));
    let session = RecordingSession::new(FirstReply::Succeed);
    let tool_calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let thread =
        crate::support::restore_current(saved, Some(DynModelSession::new(session.clone())))
            .await
            .unwrap();
    assert_ne!(thread.runtime_epoch(), epoch);
    thread
        .register_tools(crate::native_program::controls(vec![
            prepare_text("tool", "current catalog").unwrap().attach(
                any_agent::tool::opaque::RuntimeTool::new(KnownBeforeCommitTool(
                    tool_calls.clone(),
                )),
            ),
        ]))
        .await
        .unwrap();
    assert_eq!(session.counts(), (0, 0));
    assert_eq!(tool_calls.load(std::sync::atomic::Ordering::SeqCst), 0);
    assert!(matches!(
        thread.snapshot().input_execution,
        input::InputExecution::Paused
    ));

    thread
        .resume_current(
            "continued".into(),
            ModelStepLimit::Limited(1.try_into().unwrap()),
            CancellationToken::new(),
        )
        .await
        .unwrap();
    let requests = session.requests.lock().unwrap().clone();
    assert_eq!(requests.len(), 1);
    assert_eq!(
        requests[0].tools.len(),
        5,
        "the current catalog replaces the saved empty catalog"
    );
    assert_eq!(
        uuid::Uuid::parse_str(&requests[0].attempt_id)
            .unwrap()
            .get_version_num(),
        4
    );
    assert_ne!(requests[0].attempt_id, "old-attempt");
    assert_eq!(
        requests[0].context.records[0].content,
        vec![text("confirmed input")]
    );
    let records = &requests[0].context.records;
    assert!(!format!("{:?}", requests[0].context).contains("unconfirmed old partial"));
    let results = records
        .iter()
        .filter_map(|record| match &record.source {
            ContextSource::ToolResult { call_id, .. } => Some((call_id.as_str(), record)),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(
        results.iter().map(|(id, _)| *id).collect::<Vec<_>>(),
        ["not-started", "cancelled", "partial", "unknown"],
        "each original tool call is paired once, in the original order",
    );
    assert_eq!(
        results[0].1.tool_data.as_value(),
        Some(&serde_json::json!({"error": "preflight refused", "notStarted": true})),
    );
    assert_eq!(results[1].1.content, vec![text("Task was cancelled.")]);
    assert_eq!(
        results[2].1.content,
        vec![
            text("confirmed partial tool output"),
            text("Task was cancelled.")
        ],
        "confirmed partial output must be qualified by cancellation",
    );
    assert!(results[3].1.tool_data.is_absent());
    assert!(matches!(&results[3].1.content[..],
        [ContextContent::Text { text }] if text.contains("结果未知") && text.contains("未重新执行")));
    let facts = records
        .iter()
        .filter(|record| {
            matches!(&record.source,
                ContextSource::RuntimeFact { source_id } if source_id == "execution-continuation"
            )
        })
        .collect::<Vec<_>>();
    assert_eq!(facts.len(), 1);
    assert!(
        matches!(&facts[0].content[..], [ContextContent::Text { text }]
        if text.contains("previous process ended before execution settled")
            && text.contains("Some tool outcomes are unknown")
            && text.contains("Cancellation does not undo effects already produced")
            && text.contains("verify actual side effects"))
    );

    assert_eq!(tool_calls.load(std::sync::atomic::Ordering::SeqCst), 0);
    assert_eq!(
        thread
            .capture_current(CancellationToken::new())
            .await
            .unwrap()
            .state
            .usage_summary
            .totals
            .inference_count,
        1
    );
    assert!(matches!(
        thread
            .resume_current(
                "again".into(),
                ModelStepLimit::Unlimited,
                CancellationToken::new()
            )
            .await,
        Err(CurrentError::NotPaused)
    ));
    thread.close().await.unwrap();
}

#[tokio::test]
async fn failed_preparation_keeps_direct_and_queued_input_for_a_new_attempt() {
    let epoch = RuntimeEpoch::new();
    let mut saved = ThreadCurrent::new("pending".into(), epoch);
    saved.model_call = Some(saved_call(
        epoch,
        SavedModelPhase::Preparing {
            pending_step_input: Some(PendingStepInput {
                content: vec![text("direct")],
            }),
        },
    ));
    saved.state.inputs = vec![input::InputRecord {
        accepted_sequence: 0,
        input: input::ThreadInput {
            id: "queued".into(),
            purpose: input::InputPurpose::Message,
            payload: OpaquePayload::text("queued body"),
            context: vec![text("queued")],
        },
        ordinal: 1,
        revision: 1,
        state: input::InputState::Pending,
    }]
    .into();
    saved.state.input_ordinal = 1;
    let session = RecordingSession::new(FirstReply::FailPreparation);
    let thread =
        crate::support::restore_current(saved, Some(DynModelSession::new(session.clone())))
            .await
            .unwrap();
    assert!(matches!(
        thread
            .resume_current(
                "first".into(),
                ModelStepLimit::Unlimited,
                CancellationToken::new()
            )
            .await,
        Err(CurrentError::Owner(_))
    ));
    let current = thread
        .capture_current(CancellationToken::new())
        .await
        .unwrap();
    assert!(current.state.context.records.is_empty());
    assert_eq!(current.state.inputs.len(), 1);
    assert!(
        matches!(&current.model_call.unwrap().phase, SavedModelPhase::Preparing { pending_step_input: Some(input) } if input.content == vec![text("direct")])
    );
    assert_eq!(session.counts(), (1, 0));

    thread
        .resume_current(
            "second".into(),
            ModelStepLimit::Limited(1.try_into().unwrap()),
            CancellationToken::new(),
        )
        .await
        .unwrap();
    let requests = session.requests.lock().unwrap().clone();
    assert_eq!(requests.len(), 2);
    assert_ne!(requests[0].attempt_id, requests[1].attempt_id);
    let user_records: Vec<_> = requests[1]
        .context
        .records
        .iter()
        .filter(|record| matches!(record.source, ContextSource::User))
        .collect();
    assert_eq!(user_records.len(), 2);
    assert_eq!(user_records[0].content, vec![text("direct")]);
    assert_eq!(user_records[1].content, vec![text("queued")]);
    assert!(
        thread
            .capture_current(CancellationToken::new())
            .await
            .unwrap()
            .state
            .inputs
            .is_empty()
    );
    assert_eq!(session.counts(), (2, 1));
    thread.close().await.unwrap();
}

#[tokio::test]
async fn cancelling_continue_during_preparation_keeps_unadmitted_input_paused() {
    let epoch = RuntimeEpoch::new();
    let mut saved = ThreadCurrent::new("cancelled-resume".into(), epoch);
    saved.model_call = Some(saved_call(
        epoch,
        SavedModelPhase::Preparing {
            pending_step_input: Some(PendingStepInput {
                content: vec![text("unadmitted input")],
            }),
        },
    ));
    let session = ProducerSession::new();
    let thread =
        crate::support::restore_current(saved, Some(DynModelSession::new(session.clone())))
            .await
            .unwrap();
    let cancellation = CancellationToken::new();
    let run = tokio::spawn({
        let thread = thread.clone();
        let cancellation = cancellation.clone();
        async move {
            thread
                .resume_current("cancelled".into(), ModelStepLimit::Unlimited, cancellation)
                .await
        }
    });
    session.prepare_entered.notified().await;
    cancellation.cancel();
    assert!(
        matches!(run.await.unwrap(), Err(CurrentError::Owner(ref error)) if matches!(error.as_ref(), any_agent::thread::ThreadError::Cancelled))
    );
    let current = thread
        .capture_current(CancellationToken::new())
        .await
        .unwrap();
    assert!(current.state.context.records.is_empty());
    assert!(
        matches!(current.model_call.unwrap().phase, SavedModelPhase::Preparing { pending_step_input: Some(input) } if input.content == vec![text("unadmitted input")])
    );
    assert!(matches!(
        thread.snapshot().input_execution,
        input::InputExecution::Paused
    ));
    thread.close().await.unwrap();
}

async fn current_business_json(thread: &AgentHost) -> serde_json::Value {
    let current = thread
        .capture_current(CancellationToken::new())
        .await
        .unwrap();
    current.validate(&current.thread_id).unwrap();
    serde_json::to_value((&current.state, &current.model_call)).unwrap()
}

#[tokio::test]
async fn invalid_current_step_identity_never_overwrites_the_capturable_current() {
    let session = RecordingSession::new(FirstReply::Succeed);
    let thread = crate::support::start_current(
        "valid-current".into(),
        Some(DynModelSession::new(session.clone())),
    )
    .await
    .unwrap();
    let before = current_business_json(&thread).await;
    for (turn_id, attempt_id) in [
        ("".into(), uuid::Uuid::new_v4().to_string()),
        ("turn".into(), String::new()),
    ] {
        assert!(matches!(
            thread
                .step(StepInput {
                    turn_id,
                    attempt_id,
                    content: vec![text("invalid must not survive")],
                    cancellation: CancellationToken::new(),
                })
                .await,
            Err(any_agent::thread::ThreadError::InvalidIdentity)
        ));
        assert_eq!(current_business_json(&thread).await, before);
    }
    assert_eq!(session.counts(), (0, 0));
    let attempt_id = uuid::Uuid::new_v4().to_string();
    thread
        .step(StepInput {
            turn_id: "turn".into(),
            attempt_id: attempt_id.clone(),
            content: vec![text("valid")],
            cancellation: CancellationToken::new(),
        })
        .await
        .unwrap();
    let before = current_business_json(&thread).await;
    assert!(matches!(
        thread
            .step(StepInput {
                turn_id: "turn".into(),
                attempt_id,
                content: vec![text("duplicate")],
                cancellation: CancellationToken::new()
            })
            .await,
        Err(any_agent::thread::ThreadError::InvalidIdentity)
    ));
    assert_eq!(session.counts(), (1, 1));
    assert_eq!(current_business_json(&thread).await, before);
    let saved = thread
        .capture_current(CancellationToken::new())
        .await
        .unwrap();
    let restored = crate::support::restore_current(saved, None).await.unwrap();
    restored.close().await.unwrap();
    thread.close().await.unwrap();
}

#[derive(Debug, Default, Clone)]
struct RecoveryAttempts(Arc<std::sync::Mutex<Vec<(bool, String)>>>);

impl any_agent::thread::context_preparation::ContextPreparationHook for RecoveryAttempts {
    async fn before_step(
        &self,
        request: any_agent::thread::context_preparation::ContextPreparationRequest,
    ) -> any_agent::thread::context_preparation::ContextPreparation {
        use any_agent::thread::context_preparation::ContextPreparation;
        self.0
            .lock()
            .unwrap()
            .push((request.force_compaction, request.model.attempt_id.clone()));
        if !request.force_compaction {
            return ContextPreparation::Unchanged;
        }
        request.enter_compacting().await.unwrap();
        let mut records = request.committed_context.records.to_vec();
        records.retain(|record| record.id != "oversized-history");
        records.insert(
            0,
            ContextRecord {
                id: "compacted-summary".into(),
                turn_id: None,
                source: ContextSource::Runtime {
                    source_id: "summary".into(),
                },
                content: vec![text("summary")],
                tool_data: Default::default(),
                tool_calls: vec![],
            },
        );
        ContextPreparation::Prepared {
            inputs: Default::default(),
            instruction_binding: None,
            rejected_mutations: vec![],
            excluded_tool_ids: vec![],
            replacement: Some(any_agent::thread::ReplaceContext {
                expected_revision: request.committed_context.revision,
                reason: any_agent::thread::ContextReplacementReason::Compaction,
                records,
            }),
            facts: request.current_facts.to_vec(),
            mutations: vec![],
        }
    }
}

#[tokio::test]
async fn current_capacity_recovery_preserves_failed_and_preselected_next_attempt_ids() {
    for current in [false, true] {
        let session = RecordingSession::new(FirstReply::ContextLimit);
        let model = DynModelSession::new(session.clone());
        let thread = if current {
            crate::support::start_current("capacity".into(), Some(model))
                .await
                .unwrap()
        } else {
            crate::support::start("capacity".into(), model)
                .await
                .unwrap()
        };
        let hook = RecoveryAttempts::default();
        thread
            .replace_context(any_agent::thread::ReplaceContext {
                expected_revision: 0,
                reason: any_agent::thread::ContextReplacementReason::Rebuild,
                records: vec![ContextRecord {
                    id: "oversized-history".into(),
                    turn_id: None,
                    source: ContextSource::Runtime {
                        source_id: "history".into(),
                    },
                    content: vec![text(&"older history ".repeat(50))],
                    tool_data: Default::default(),
                    tool_calls: vec![],
                }],
            })
            .await
            .unwrap();
        thread
            .set_context_preparation(Some(
                any_agent::thread::context_preparation::ContextPreparer::new(hook.clone()),
            ))
            .await
            .unwrap();
        let input = TurnInput {
            turn_id: "capacity-turn".into(),
            attempt_prefix: "prefix".into(),
            content: vec![text("input once")],
            max_model_steps: ModelStepLimit::Limited(2.try_into().unwrap()),
            cancellation: CancellationToken::new(),
        };
        assert_eq!(thread.run_turn(input).await.unwrap().model_steps, 2);
        assert_eq!(session.counts(), (2, 2));
        let requests = session.requests.lock().unwrap().clone();
        if current {
            for request in &requests {
                assert_eq!(
                    uuid::Uuid::parse_str(&request.attempt_id)
                        .unwrap()
                        .get_version_num(),
                    4
                );
            }
        } else {
            assert_eq!(
                requests
                    .iter()
                    .map(|r| r.attempt_id.as_str())
                    .collect::<Vec<_>>(),
                ["prefix:0", "prefix:1"]
            );
        }
        let forced = hook
            .0
            .lock()
            .unwrap()
            .iter()
            .filter(|(force, _)| *force)
            .map(|(_, attempt)| attempt.clone())
            .collect::<Vec<_>>();
        assert_eq!(forced, [requests[1].attempt_id.clone()]);
        let events = thread
            .effects()
            .await
            .unwrap()
            .iter()
            .flat_map(|effect| effect.context_compactions.iter().cloned())
            .collect::<Vec<_>>();
        assert!(
            matches!(&events[0], any_agent::thread::ContextCompactionEvent::Started { attempt_id: Some(source), .. } if source.as_str() == requests[0].attempt_id.as_str())
        );
        assert_eq!(
            requests[1]
                .context
                .records
                .iter()
                .filter(|record| record.content == vec![text("input once")])
                .count(),
            1
        );
        thread.close().await.unwrap();
    }
}

#[tokio::test]
async fn current_keeps_rejected_call_paired_without_an_attempt_retry() {
    for current in [false, true] {
        let session = RecordingSession::new(FirstReply::UnknownTool);
        let model = DynModelSession::new(session.clone());
        let thread = if current {
            crate::support::start_current("correction".into(), Some(model))
                .await
                .unwrap()
        } else {
            crate::support::start("correction".into(), model)
                .await
                .unwrap()
        };
        thread
            .run_turn(TurnInput {
                turn_id: "correction-turn".into(),
                attempt_prefix: "prefix".into(),
                content: vec![],
                max_model_steps: ModelStepLimit::Limited(2.try_into().unwrap()),
                cancellation: CancellationToken::new(),
            })
            .await
            .unwrap();
        assert_eq!(session.counts(), (2, 2));
        let requests = session.requests.lock().unwrap().clone();
        let call = thread
            .snapshot()
            .context
            .records
            .iter()
            .flat_map(|record| record.tool_calls.iter())
            .next()
            .unwrap()
            .clone();
        assert_eq!(requests[1].context.records.iter().filter(|record| matches!(&record.source, ContextSource::ToolResult { call_id, .. } if call_id == &call.call_id)).count(), 1);
        let attempts = thread
            .effects()
            .await
            .unwrap()
            .iter()
            .filter_map(|effect| effect.attempt.clone())
            .collect::<Vec<_>>();
        assert_eq!(attempts.last().unwrap().retry_of, None);
        thread.close().await.unwrap();
    }
}

#[derive(Debug, Clone, Default)]
struct DirectResources(Arc<std::sync::Mutex<Vec<String>>>);
impl any_agent::context::ResourceReader for DirectResources {
    async fn read(
        &self,
        reference: any_agent::context::ResourceReference,
        _: CancellationToken,
    ) -> Result<Arc<[u8]>, any_agent::context::ResourceReadError> {
        self.0.lock().unwrap().push(reference.id().to_owned());
        Ok(Arc::from(&b"x"[..]))
    }
}

#[tokio::test]
async fn recovery_contents_cover_all_locations_and_core_validates_only_direct_resources() {
    fn contents(id: &str) -> Vec<ContextContent> {
        vec![
            ContextContent::Resource {
                reference: any_agent::context::ResourceReference::new(
                    id.into(),
                    1,
                    "text/plain".into(),
                )
                .unwrap(),
            },
            ContextContent::Opaque {
                payload: OpaquePayload::new("pl.model.attachment", 1, "not Core-decodable JSON")
                    .unwrap(),
            },
        ]
    }
    {
        let epoch = RuntimeEpoch::new();
        let mut current = ThreadCurrent::new("resources".into(), epoch);
        current.state.context = ContextSnapshot {
            revision: 1,
            records: vec![ContextRecord {
                id: "context".into(),
                turn_id: None,
                source: ContextSource::User,
                content: contents("context"),
                tool_data: Default::default(),
                tool_calls: vec![],
            }]
            .into(),
        };
        current.state.inputs = vec![input::InputRecord {
            accepted_sequence: 0,
            input: input::ThreadInput {
                id: "input".into(),
                purpose: input::InputPurpose::Message,
                payload: OpaquePayload::text("input"),
                context: contents("input"),
            },
            ordinal: 1,
            revision: 1,
            state: input::InputState::Pending,
        }]
        .into();
        let mut inbox = any_agent::thread::inbox::InboxRecords::default();
        assert!(inbox.insert(any_agent::thread::inbox::InboxRecord {
            sequence: 1,
            message: any_agent::thread::inbox::ThreadMessage {
                id: "inbox".into(),
                source_id: "host".into(),
                kind: any_agent::context::AgentMessageKind::Report,
                payload: OpaquePayload::text("inbox"),
                context: contents("inbox"),
            },
        }));
        current.state.inbox = inbox;
        let mut result = delivery("delivery", ToolDeliveryTarget::CallResult);
        result.output = any_agent::tool::ToolOutput::from_data(
            serde_json::Value::String("result".into()),
            contents("output"),
        );
        result.delivered_context = contents("delivered");
        current.state.deliveries = vec![result].into();
        current.state.runtime_facts = vec![any_agent::thread::RuntimeFact {
            source_id: "fact".into(),
            content: contents("facts"),
        }]
        .into();
        current.model_call = Some(saved_call(
            epoch,
            SavedModelPhase::Preparing {
                pending_step_input: Some(PendingStepInput {
                    content: contents("pending"),
                }),
            },
        ));
        let all = current.recovery_contents();
        assert_eq!(all.len(), 14);
        assert_eq!(
            all.iter()
                .filter(|item| matches!(item, ContextContent::Opaque { .. }))
                .count(),
            7
        );
        let reader = DirectResources::default();
        current
            .validate_resources(
                &any_agent::context::ResourceAccess::new(reader.clone()),
                CancellationToken::new(),
            )
            .await
            .unwrap();
        let mut actual = reader.0.lock().unwrap().clone();
        actual.sort();
        let mut expected = vec![
            "context",
            "input",
            "inbox",
            "output",
            "delivered",
            "facts",
            "pending",
        ];
        expected.sort();
        assert_eq!(actual, expected);
    }
}

#[tokio::test]
async fn explicit_input_resumes_saved_current_through_the_existing_queue_driver() {
    for continue_existing in [false, true] {
        let epoch = RuntimeEpoch::new();
        let mut saved = ThreadCurrent::new("queue-resume".into(), epoch);
        saved.model_call = Some(saved_call(
            epoch,
            SavedModelPhase::Preparing {
                pending_step_input: Some(PendingStepInput {
                    content: vec![text("unsent direct input")],
                }),
            },
        ));
        let session = RecordingSession::new(FirstReply::Succeed);
        let thread =
            crate::support::restore_current(saved, Some(DynModelSession::new(session.clone())))
                .await
                .unwrap();
        // A normal read after restore does not authorize work or discard the saved direct input.
        thread
            .capture_current(CancellationToken::new())
            .await
            .unwrap();
        assert_eq!(session.counts(), (0, 0));
        let input = input::ThreadInput {
            id: "new-user-input".into(),
            purpose: input::InputPurpose::Message,
            payload: OpaquePayload::text("new user input"),
            context: vec![text("new user input")],
        };
        let options = input::InputDriverOptions {
            max_model_steps: ModelStepLimit::Limited(1.try_into().unwrap()),
        };
        let mut updates = thread.subscribe();
        let _ = continue_existing;
        thread.submit_input(input, Some(options)).await.unwrap();
        tokio::time::timeout(std::time::Duration::from_secs(2), async {
            while let Some(snapshot) = updates.next().await {
                if session.counts() == (1, 1)
                    && snapshot.execution.is_none()
                    && snapshot.inputs.is_empty()
                {
                    return;
                }
            }
            panic!("Current owner closed before its authorized input completed");
        })
        .await
        .expect("authorized input must use Current resume, not fail CurrentPaused");
        let requests = session.requests.lock().unwrap().clone();
        assert_eq!(requests.len(), 1);
        let user_records: Vec<_> = requests[0]
            .context
            .records
            .iter()
            .filter(|record| matches!(record.source, ContextSource::User))
            .collect();
        assert_eq!(user_records.len(), 2);
        assert_eq!(user_records[0].content, vec![text("unsent direct input")]);
        assert_eq!(user_records[1].content, vec![text("new user input")]);
        assert_ne!(requests[0].attempt_id, "old-attempt");
        thread.close().await.unwrap();
    }
}

#[tokio::test]
async fn stopping_a_resumed_current_queue_preserves_a_paused_continuation() {
    let saved = ThreadCurrent::new("stop-current-queue".into(), RuntimeEpoch::new());
    let session = ProducerSession::new();
    let thread =
        crate::support::restore_current(saved, Some(DynModelSession::new(session.clone())))
            .await
            .unwrap();
    thread
        .submit_input(
            input::ThreadInput {
                id: "explicit-resume".into(),
                purpose: input::InputPurpose::Message,
                payload: OpaquePayload::text("resume then stop"),
                context: vec![text("resume then stop")],
            },
            Some(input::InputDriverOptions {
                max_model_steps: ModelStepLimit::Unlimited,
            }),
        )
        .await
        .unwrap();
    session.prepare_entered.notified().await;
    session.prepare_release.notify_one();
    wait_running(&thread).await;
    let execution = thread.snapshot().execution.unwrap().id;
    let mut updates = thread.subscribe();
    thread.interrupt_execution(execution).await.unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(2), async {
        while let Some(snapshot) = updates.next().await {
            if snapshot.execution.is_none() && snapshot.continuation.is_some() {
                assert!(matches!(
                    snapshot.input_execution,
                    input::InputExecution::Paused
                ));
                return;
            }
        }
        panic!("Current owner closed before stop settled");
    })
    .await
    .unwrap();
    thread.close().await.unwrap();
}
