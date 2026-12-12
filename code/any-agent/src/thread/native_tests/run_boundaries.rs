//! Regression coverage for admission and result settlement at serial Turn boundaries.
use super::*;

#[tokio::test(start_paused = true)]
async fn completed_turn_stays_completed_after_seal_and_late_stop() {
    let (thread, mut steps) = model_thread();
    install_idle_controls(&thread).await;
    let make_input = |id: &str| TurnInput {
        turn_id: id.into(),
        attempt_prefix: id.into(),
        content: vec![],
        max_model_steps: ModelStepLimit::Unlimited,
        cancellation: Default::default(),
    };
    let (completion, ()) = tokio::join!(thread.run_turn(make_input("completed")), async {
        next_step(&mut steps).await.respond.send(vec![]).unwrap();
    });
    assert_eq!(completion.unwrap().outcome, TurnOutcome::Completed);
    let read_terminal_turns = || {
        let cap = std::num::NonZeroUsize::new(32).unwrap();
        thread
            .history_export_page(0, cap)
            .unwrap()
            .into_iter()
            .filter_map(|entry| entry.effect.turn.clone())
            .filter(|turn| turn.state != TurnState::Running)
            .collect::<Vec<_>>()
    };
    let original = read_terminal_turns();
    assert_eq!(original.len(), 1);
    assert_eq!(original[0].turn_id, "completed");
    assert_eq!(
        original[0].state,
        TurnState::Finished(TurnOutcome::Completed)
    );

    thread.seal_execution_admission();
    let late = tokio::time::timeout(Duration::from_secs(1), thread.run_turn(make_input("late")))
        .await
        .expect("a sealed owner rejects without model progress");
    assert!(matches!(late, Err(ThreadError::Closed)), "{late:?}");
    thread.request_shutdown();
    thread.close().await.unwrap();

    assert_eq!(read_terminal_turns(), original);
    assert!(
        steps.try_recv().is_err(),
        "closing must not request another inference"
    );
}

#[tokio::test(start_paused = true)]
async fn an_sdk_step_completes_while_its_caller_holds_turn_admission() {
    let (thread, mut steps) = model_thread();
    install_idle_controls(&thread).await;
    let hold = thread.hold_turn_admission().await.unwrap();
    let step = thread.step(StepInput {
        turn_id: "sdk".into(),
        attempt_id: "sdk-step".into(),
        content: Vec::new(),
        cancellation: Default::default(),
    });
    let (_, result) = tokio::join!(
        async {
            let request = next_step(&mut steps).await;
            assert_eq!(request.request.attempt_id, "sdk-step");
            request.respond.send(vec![]).unwrap();
        },
        step
    );
    assert_eq!(result.unwrap().attempt_id, "sdk-step");
    drop(hold);
    thread.close().await.unwrap();
}

#[tokio::test(start_paused = true)]
async fn auxiliary_member_rejection_overrides_success_even_if_the_hook_ignores_it() {
    use context_preparation::{
        ContextPreparation, ContextPreparationHook, ContextPreparationRequest, ContextPreparer,
    };
    use extensions::ExtensionMutation;

    #[derive(Debug, Clone, Copy)]
    enum HookExit {
        Prepared,
        Unchanged,
        Failed,
        ChildCancelled,
        Stop,
    }

    #[derive(Debug)]
    struct RejectingHook {
        exit: HookExit,
        stop_host: Option<AgentHost>,
    }

    impl ContextPreparationHook for RejectingHook {
        async fn before_step(&self, request: ContextPreparationRequest) -> ContextPreparation {
            let (_, members) = request.enter_model_compacting().await.unwrap();
            members
                .submit(0, "member".into(), OpaquePayload::text("kept"), None)
                .await
                .unwrap();
            let rejection = members
                .submit(0, "member".into(), OpaquePayload::text("conflicts"), None)
                .await
                .unwrap_err();
            assert!(!request.model.cancellation.is_cancelled());
            let put = |id: &str| ExtensionMutation::Put {
                id: id.into(),
                expected_revision: None,
                payload: OpaquePayload::text(id),
            };
            match self.exit {
                HookExit::Unchanged => ContextPreparation::Unchanged,
                HookExit::Failed | HookExit::ChildCancelled => ContextPreparation::Failed {
                    error: ModelError {
                        kind: if matches!(self.exit, HookExit::Failed) {
                            crate::model::ModelFailureKind::Unavailable
                        } else {
                            crate::model::ModelFailureKind::Cancelled
                        },
                        context_recovery: None,
                        source: Some(Box::new(rejection)),
                        details: None,
                        usage: Box::new(crate::model::ModelUsage {
                            input_tokens: Some(13),
                            ..Default::default()
                        }),
                    },
                    mutations: vec![put("accounting")],
                },
                HookExit::Prepared | HookExit::Stop => {
                    if let Some(host) = &self.stop_host {
                        assert!(host.cancel_running_turn("turn".into()).await.unwrap());
                        assert!(request.model.cancellation.is_cancelled());
                    }
                    ContextPreparation::Prepared {
                        inputs: Default::default(),
                        instruction_binding: None,
                        rejected_mutations: vec![put("accounting")],
                        replacement: Some(ReplaceContext {
                            expected_revision: request.committed_context.revision,
                            reason: ContextReplacementReason::Compaction,
                            records: Vec::<ContextRecord>::new(),
                        }),
                        facts: vec![RuntimeFact {
                            source_id: "rejected-fact".into(),
                            content: vec![ContextContent::Text {
                                text: "must not commit".into(),
                            }],
                        }],
                        mutations: vec![put("committed-replacement")],
                        excluded_tool_ids: Vec::new(),
                    }
                }
            }
        }
    }

    for exit in [
        HookExit::Prepared,
        HookExit::Unchanged,
        HookExit::Failed,
        HookExit::ChildCancelled,
        HookExit::Stop,
    ] {
        let (thread, mut steps) = model_thread();
        install_idle_controls(&thread).await;
        let seed = run_with_limit(&thread, "seed", ModelStepLimit::Unlimited);
        next_step(&mut steps).await.respond.send(vec![]).unwrap();
        complete(seed).await;
        let before = thread.snapshot().context;
        assert!(!before.records.is_empty());
        thread
            .set_context_preparation(Some(ContextPreparer::new(RejectingHook {
                exit,
                stop_host: matches!(exit, HookExit::Stop).then(|| thread.clone()),
            })))
            .await
            .unwrap();
        let result = tokio::time::timeout(Duration::from_secs(1), run(&thread))
            .await
            .expect("auxiliary rejection must settle without an ordinary request")
            .unwrap();
        match (exit, result) {
            (HookExit::Stop, Err(ThreadError::Cancelled)) => (),
            (HookExit::Failed, Err(ThreadError::Model(error))) => {
                assert_eq!(error.kind, crate::model::ModelFailureKind::Unavailable);
                assert_eq!(error.usage.input_tokens, Some(13));
                assert!(error.source.is_some());
            }
            (HookExit::ChildCancelled, Err(ThreadError::Model(error))) => {
                assert_eq!(error.kind, crate::model::ModelFailureKind::InvalidResponse);
                assert_eq!(error.usage.input_tokens, Some(13));
                assert!(error.source.is_some());
            }
            (HookExit::Prepared | HookExit::Unchanged, Err(ThreadError::Model(error))) => {
                assert_eq!(error.kind, crate::model::ModelFailureKind::InvalidResponse);
                assert!(error.source.is_some());
            }
            (exit, result) => panic!("{exit:?}: {result:?}"),
        }
        let snapshot = thread.snapshot();
        assert_eq!(snapshot.context, before);
        assert!(!snapshot.extensions.contains_key("committed-replacement"));
        assert!(
            snapshot
                .runtime_facts
                .iter()
                .all(|fact| fact.source_id != "rejected-fact")
        );
        let effects = thread.effects().await.unwrap();
        let members: Vec<_> = effects
            .iter()
            .flat_map(|effect| effect.model_members.iter())
            .collect();
        assert_eq!(members.len(), 1);
        assert_eq!(members[0].payload.content(), "kept");
        assert_eq!(
            snapshot
                .extensions
                .get("accounting")
                .map(|entry| entry.revision),
            (!matches!(exit, HookExit::Unchanged)).then_some(1)
        );
        let last_compaction = effects
            .iter()
            .flat_map(|effect| effect.context_compactions.iter())
            .next_back()
            .unwrap();
        assert!(matches!(
            (exit, last_compaction),
            (
                HookExit::Stop,
                ContextCompactionEvent::Finished {
                    outcome: ContextCompactionOutcome::Cancelled,
                    ..
                }
            ) | (
                _,
                ContextCompactionEvent::Finished {
                    outcome: ContextCompactionOutcome::Failed { .. },
                    ..
                }
            )
        ));
        assert_no_step(&mut steps);
        thread.close().await.unwrap();
    }
}

#[derive(Debug, Clone)]
struct PreparationBarrier {
    entered: mpsc::UnboundedSender<String>,
    release: CancellationToken,
}

impl PreparationBarrier {
    async fn enter(&self, attempt_id: &str) {
        self.entered.send(attempt_id.into()).unwrap();
        self.release.cancelled().await;
    }
}

impl context_preparation::ContextPreparationHook for PreparationBarrier {
    async fn before_step(
        &self,
        request: context_preparation::ContextPreparationRequest,
    ) -> context_preparation::ContextPreparation {
        self.enter(&request.model.attempt_id).await;
        request.enter_compacting().await.unwrap();
        context_preparation::ContextPreparation::Unchanged
    }
}

struct HeldProvider {
    barrier: Option<PreparationBarrier>,
    model: ScriptedModel,
}

impl ModelSession for HeldProvider {
    async fn prepare(&mut self, request: ModelRequest) -> Result<PreparedModelCall, ModelError> {
        if let Some(barrier) = &self.barrier {
            barrier.enter(&request.attempt_id).await;
        }
        self.model.prepare(request).await
    }

    async fn close(&mut self) -> Result<(), ModelError> {
        Ok(())
    }
}

#[tokio::test(start_paused = true)]
async fn a_hold_at_either_preparation_boundary_preserves_the_frozen_step() {
    for hold_during_provider in [false, true] {
        let (sent, mut steps) = mpsc::unbounded_channel();
        let (entered, mut preparations) = mpsc::unbounded_channel();
        let barrier = PreparationBarrier {
            entered,
            release: CancellationToken::new(),
        };
        let thread = AgentHost::start(
            "hold-preparation".into(),
            DynModelSession::new(HeldProvider {
                barrier: hold_during_provider.then(|| barrier.clone()),
                model: ScriptedModel(sent),
            }),
        )
        .unwrap();
        install_idle_controls(&thread).await;
        if !hold_during_provider {
            thread
                .set_context_preparation(Some(context_preparation::ContextPreparer::new(
                    barrier.clone(),
                )))
                .await
                .unwrap();
        }
        let running = run(&thread);
        let attempt = preparations.recv().await.unwrap();
        let hold = thread.hold_turn_admission().await.unwrap();
        let late = thread
            .submit_input(
                input::ThreadInput {
                    id: "held-input".into(),
                    purpose: input::InputPurpose::Message,
                    payload: OpaquePayload::text("held input"),
                    context: vec![ContextContent::Text {
                        text: "held input".into(),
                    }],
                },
                None,
            )
            .await
            .unwrap();
        let sequence = thread
            .send_message_and_resume(
                inbox::ThreadMessage {
                    id: "held-inbox".into(),
                    source_id: "peer".into(),
                    kind: crate::context::AgentMessageKind::Report,
                    payload: OpaquePayload::text("held inbox"),
                    context: vec![ContextContent::Text {
                        text: r#"{"event":"held inbox"}"#.into(),
                    }],
                },
                input::InputDriverOptions {
                    max_model_steps: ModelStepLimit::Unlimited,
                },
            )
            .await
            .unwrap();

        barrier.release.cancel();
        let step = next_step(&mut steps).await;
        assert_eq!(step.request.attempt_id, attempt);
        assert!(reports(&step.request.context).is_empty());
        assert!(!step.request.context.records.iter().flat_map(|record| &record.content)
            .any(|content| matches!(content, ContextContent::Text { text } if text.as_ref() == "held input")));
        step.respond.send(vec![]).unwrap();
        assert_eq!(complete(running).await.model_steps, 1);
        assert!(
            preparations.try_recv().is_err(),
            "the same candidate stays frozen"
        );
        let snapshot = thread.snapshot();
        assert_eq!(snapshot.inputs.as_ref(), &[late]);
        assert!(snapshot.consumed_messages < sequence);
        assert_no_step(&mut steps);

        drop(hold);
        let resumed = next_step(&mut steps).await;
        assert_eq!(
            reports(&resumed.request.context),
            [json!({"event":"held inbox"})]
        );
        assert!(resumed.request.context.records.iter().flat_map(|record| &record.content)
            .any(|content| matches!(content, ContextContent::Text { text } if text.as_ref() == "held input")));
        resumed.respond.send(vec![]).unwrap();
        thread.close().await.unwrap();
    }
}

#[tokio::test(start_paused = true)]
async fn join_cannot_start_another_step_while_held_and_stop_still_settles() {
    for stop in [false, true] {
        let (thread, mut steps) = model_thread();
        install_idle_controls(&thread).await;
        let running = run(&thread);
        let first = next_step(&mut steps).await;
        let hold = thread.hold_turn_admission().await.unwrap();
        first
            .respond
            .send(vec![call("list", "task", json!({"op":"list"}))])
            .unwrap();
        waiting(&thread).await;
        assert_no_step(&mut steps);
        if stop {
            assert!(thread.cancel_running_turn("turn".into()).await.unwrap());
            assert!(matches!(
                tokio::time::timeout(Duration::from_secs(1), running)
                    .await
                    .unwrap()
                    .unwrap(),
                Err(ThreadError::Cancelled)
            ));
            assert_no_step(&mut steps);
            drop(hold);
        } else {
            drop(hold);
            next_step(&mut steps).await.respond.send(vec![]).unwrap();
            assert_eq!(complete(running).await.model_steps, 2);
        }
        thread.close().await.unwrap();
    }
}

#[derive(Debug, Clone, Copy)]
enum StopOrder {
    WithPreparedCandidate,
    WithModelCompletion,
    BeforeModelCompletion,
}

struct ModelAcrossStop {
    host: Option<oneshot::Receiver<AgentHost>>,
    executing: Option<oneshot::Sender<()>>,
    release: Option<oneshot::Receiver<()>>,
    order: StopOrder,
}

/// Queues the command on the same poll that returns the candidate or actual output.
async fn queue_stop(host: &AgentHost) {
    let mut command = std::pin::pin!(host.cancel_running_turn("turn".into()));
    assert!(futures::poll!(&mut command).is_pending());
}

impl ModelSession for ModelAcrossStop {
    async fn prepare(&mut self, request: ModelRequest) -> Result<PreparedModelCall, ModelError> {
        let host = self.host.take().unwrap().await.unwrap();
        let executing = self.executing.take().unwrap();
        let release = self.release.take().unwrap();
        let order = self.order;
        if matches!(order, StopOrder::WithPreparedCandidate) {
            queue_stop(&host).await;
        }
        Ok(PreparedModelCall::new(async move {
            executing.send(()).unwrap();
            release.await.unwrap();
            if matches!(order, StopOrder::WithModelCompletion) {
                queue_stop(&host).await;
            }
            Ok(ModelStepOutput {
                attempt_id: request.attempt_id,
                base_context_revision: request.context.revision,
                content: vec![ContextContent::Text {
                    text: "real output".into(),
                }],
                private_context: None,
                tool_calls: vec![call("after-model", "task", json!({"op": "list"}))],
                usage: crate::model::ModelUsage {
                    output_tokens: Some(23),
                    ..Default::default()
                },
                turn_action: Default::default(),
            })
        }))
    }

    async fn close(&mut self) -> Result<(), ModelError> {
        Ok(())
    }
}

#[tokio::test(start_paused = true)]
async fn owner_settles_model_completion_in_observation_order_and_rechecks_unsent_candidates() {
    for order in [
        StopOrder::WithPreparedCandidate,
        StopOrder::WithModelCompletion,
        StopOrder::BeforeModelCompletion,
    ] {
        let (host, handle) = oneshot::channel();
        let (executing, mut executed) = oneshot::channel();
        let (release, released) = oneshot::channel();
        let thread = AgentHost::start(
            "completion-order".into(),
            DynModelSession::new(ModelAcrossStop {
                host: Some(handle),
                executing: Some(executing),
                release: Some(released),
                order,
            }),
        )
        .unwrap();
        host.send(thread.clone()).ok().unwrap();
        install_idle_controls(&thread).await;
        let running = run(&thread);
        if !matches!(order, StopOrder::WithPreparedCandidate) {
            (&mut executed).await.unwrap();
            if matches!(order, StopOrder::BeforeModelCompletion) {
                assert!(thread.cancel_running_turn("turn".into()).await.unwrap());
            }
            release.send(()).unwrap();
        }
        let result = tokio::time::timeout(Duration::from_secs(1), running)
            .await
            .unwrap()
            .unwrap();
        assert!(
            matches!(result, Err(ThreadError::Cancelled)),
            "{order:?}: {result:?}"
        );

        let effects = thread.effects().await.unwrap();
        let mut settled = effects
            .iter()
            .filter_map(|effect| effect.attempt.as_ref())
            .filter(|attempt| !matches!(attempt.outcome, AttemptOutcome::Running));
        let snapshot = thread.snapshot();
        let receipts: Vec<_> = snapshot
            .context
            .records
            .iter()
            .filter(|record| {
                matches!(&record.source, ContextSource::ToolResult { call_id, .. } if call_id == "after-model")
            })
            .collect();
        let committed_output = snapshot.context.records.iter().flat_map(|record| &record.content)
            .any(|content| matches!(content, ContextContent::Text { text } if text.as_ref() == "real output"));
        match (order, settled.next().map(|attempt| &attempt.outcome)) {
            (StopOrder::WithPreparedCandidate, None) => {
                assert!(matches!(
                    executed.try_recv(),
                    Err(oneshot::error::TryRecvError::Closed)
                ));
                assert!(!committed_output);
                assert!(receipts.is_empty());
            }
            (StopOrder::WithModelCompletion, Some(AttemptOutcome::Committed(output))) => {
                assert_eq!(output.usage.output_tokens, Some(23));
                assert!(committed_output);
                let [receipt] = receipts.as_slice() else {
                    panic!("the admitted tool call must have exactly one receipt");
                };
                let [ContextContent::Text { text }] = receipt.content.as_slice() else {
                    panic!("expected a JSON tool receipt");
                };
                let payload: Value = serde_json::from_str(text).unwrap();
                assert_eq!(payload["notStarted"], true);
            }
            (
                StopOrder::BeforeModelCompletion,
                Some(AttemptOutcome::Cancelled { result: Ok(output) }),
            ) => {
                assert_eq!(output.usage.output_tokens, Some(23));
                assert!(!committed_output);
                assert!(receipts.is_empty());
            }
            _ => panic!("unexpected attempt settlement"),
        }
        assert!(settled.next().is_none());
        assert!(snapshot.execution.is_none());
        assert!(snapshot.model_execution.is_none());
        thread.close().await.unwrap();
    }
}

struct InteractionAtProviderReady {
    model: ScriptedModel,
    host: Option<oneshot::Receiver<AgentHost>>,
}

impl ModelSession for InteractionAtProviderReady {
    async fn prepare(&mut self, request: ModelRequest) -> Result<PreparedModelCall, ModelError> {
        let turn_id = request.turn_id.clone();
        let prepared = self.model.prepare(request).await?;
        if let Some(host) = self.host.take() {
            let host = host.await.unwrap();
            let mut ask =
                std::pin::pin!(host.request_interaction(interactions::InteractionRequest {
                    id: "new-question".into(),
                    turn_id,
                    payload: OpaquePayload::text("question"),
                }));
            assert!(futures::poll!(&mut ask).is_pending());
        }
        Ok(prepared)
    }

    async fn close(&mut self) -> Result<(), ModelError> {
        Ok(())
    }
}

#[tokio::test(start_paused = true)]
async fn an_interaction_queued_with_provider_readiness_defers_the_unsent_candidate() {
    let (send_host, host) = oneshot::channel();
    let (requests, mut steps) = mpsc::unbounded_channel();
    let thread = AgentHost::start(
        "interaction-at-provider-ready".into(),
        DynModelSession::new(InteractionAtProviderReady {
            model: ScriptedModel(requests),
            host: Some(host),
        }),
    )
    .unwrap();
    send_host.send(thread.clone()).unwrap();
    install_idle_controls(&thread).await;
    let running = run(&thread);
    let waiting = observe(&thread, |snapshot| {
        snapshot.interactions.contains_key("new-question") && snapshot.model_execution.is_none()
    })
    .await;
    assert!(waiting.attempts.is_empty());
    assert_no_step(&mut steps);

    thread
        .resolve_interaction(interactions::InteractionResolution {
            continuation: None,
            id: "new-question".into(),
            expected_revision: waiting.interactions["new-question"].revision,
            response: interactions::InteractionResponse {
                payload: OpaquePayload::text("answer"),
                context: vec![ContextContent::Text {
                    text: "answer after deferral".into(),
                }],
            },
            mutations: Vec::new(),
        })
        .await
        .unwrap();
    let resumed = next_step(&mut steps).await;
    assert!(resumed.request.context.records.iter().flat_map(|record| &record.content)
        .any(|content| matches!(content, ContextContent::Text { text } if text.as_ref() == "answer after deferral")));
    resumed.respond.send(vec![]).unwrap();
    assert_eq!(complete(running).await.model_steps, 1);
    assert_no_step(&mut steps);
    thread.close().await.unwrap();
}
