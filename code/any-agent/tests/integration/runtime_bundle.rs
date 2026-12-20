use crate::support;
#[allow(dead_code)]
use crate::tool_support::prepare_text;

use any_agent::{
    context::{ContextSource, OpaquePayload},
    model::{
        DynModelSession, Model, ModelError, ModelFactory, ModelFailureKind, ModelRequest,
        ModelSession, ModelToolCall, PreparedModelCall,
    },
    thread::{
        AgentHost, RuntimeBinding, RuntimeBindingReader, RuntimeBundle, RuntimeBundleReceipt,
        RuntimeFact, RuntimeModel, RuntimeTools, ThreadError, ToolOutcome,
        context_preparation::{
            ContextPreparation, ContextPreparationHook, ContextPreparationRequest, ContextPreparer,
        },
    },
    tool::{
        ToolOutput,
        opaque::{
            CallContext, ProcessAdmission, ProcessBootstrap, Registration, RuntimeTool,
            ToolAuthorization, ToolError,
        },
    },
};
use std::{
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::sync::{Notify, mpsc};
use tokio_util::sync::CancellationToken;

#[derive(Debug)]
struct Binding(&'static str);

fn bundle(
    thread: &AgentHost,
    label: &'static str,
    registrations: Vec<Registration>,
) -> RuntimeBundle {
    RuntimeBundle {
        base: thread.runtime_bundle_base(&thread.snapshot()),
        desired: label.into(),
        model: None,
        require_idle: false,
        wait_for_model_before_input: false,
        model_context_revision: None,
        tools: Some(RuntimeTools {
            registrations: crate::native_program::controls(registrations),
            binding: RuntimeBinding::new(Binding(label)),
            facts: vec![RuntimeFact {
                source_id: "fixture".into(),
                content: vec![support::text(label)],
            }],
        }),
        application: None,
        is_current: Arc::new(|| true),
    }
}

fn binding(reader: &RuntimeBindingReader) -> Option<&'static str> {
    reader.with_binding::<Binding, _>(|binding| binding.map(|binding| binding.0))
}

async fn installed(receipt: RuntimeBundleReceipt) {
    tokio::time::timeout(Duration::from_secs(5), receipt.installed())
        .await
        .expect("candidate installation timed out")
        .unwrap();
}

#[derive(Clone)]
struct ProbeModel {
    label: &'static str,
    reader: RuntimeBindingReader,
    requests: Arc<Mutex<Vec<&'static str>>>,
    closed: mpsc::UnboundedSender<&'static str>,
    open: Option<(Arc<Notify>, Arc<Notify>)>,
    fails: bool,
}

impl ProbeModel {
    fn update(&self) -> RuntimeModel {
        RuntimeModel::new(
            self.label.into(),
            ModelFactory::new(self.clone()),
            Some(ContextPreparer::new(ProbeFacts(self.label))),
        )
    }
}

#[derive(Debug)]
struct ProbeFacts(&'static str);

impl ContextPreparationHook for ProbeFacts {
    async fn before_step(&self, request: ContextPreparationRequest) -> ContextPreparation {
        assert_eq!(
            request.current_facts.as_ref(),
            &[RuntimeFact {
                source_id: "fixture".into(),
                content: vec![support::text(self.0)],
            }]
        );
        ContextPreparation::Unchanged
    }
}

impl Model for ProbeModel {
    async fn open_session(&self) -> Result<DynModelSession, ModelError> {
        if let Some((entered, release)) = &self.open {
            entered.notify_one();
            release.notified().await;
        }
        if self.fails {
            return Err(ModelError {
                context_recovery: None,
                kind: ModelFailureKind::Unavailable,
                details: None,
                usage: Default::default(),
                source: None,
            });
        }
        Ok(DynModelSession::new(self.clone()))
    }
}

impl ModelSession for ProbeModel {
    async fn prepare(&mut self, request: ModelRequest) -> Result<PreparedModelCall, ModelError> {
        assert_eq!(binding(&self.reader), Some(self.label));
        assert_eq!(request.tools.len(), 5);
        let run_code = request
            .tools
            .iter()
            .find(|tool| tool.tool_id == "run_code")
            .unwrap();
        assert_eq!(
            run_code.presentation_contract,
            Some(any_agent::model::ToolPresentationContract::new(self.label))
        );
        self.requests.lock().unwrap().push(self.label);
        Ok(PreparedModelCall::new(async move {
            Ok(support::response(&request, Vec::new()))
        }))
    }

    async fn close(&mut self) -> Result<(), ModelError> {
        self.closed.send(self.label).unwrap();
        Ok(())
    }
}

fn probe_bundle(thread: &AgentHost, model: &ProbeModel) -> RuntimeBundle {
    let tool = crate::native_program::program(crate::native_program::CallTool)
        .with_presentation_contract(any_agent::model::ToolPresentationContract::new(model.label));
    let mut candidate = bundle(thread, model.label, vec![tool]);
    candidate.model = Some(model.update());
    candidate
}

#[tokio::test]
async fn committed_selector_supersedes_an_unsent_preview_without_a_catalog_observer() {
    use any_agent::thread::extensions::ExtensionMutation;

    let host = support::start_current("request-target".into(), None)
        .await
        .unwrap();
    let (closed, _closes) = mpsc::unbounded_channel();
    let original = ProbeModel {
        label: "original",
        reader: host.runtime_binding(),
        requests: Default::default(),
        closed,
        open: None,
        fails: false,
    };
    installed(
        host.apply_runtime_update(probe_bundle(&host, &original))
            .await
            .unwrap(),
    )
    .await;
    let target = ProbeModel {
        label: "target",
        ..original.clone()
    };
    let (started, mut preparations) = mpsc::unbounded_channel();
    host.set_model_request_preparation("selector", move || {
        let (reply, result) = tokio::sync::oneshot::channel();
        started.send(reply).unwrap();
        async move { result.await.unwrap() }
    })
    .await
    .unwrap();
    tokio::time::timeout(Duration::from_secs(5), async {
        let route = async {
            let old = preparations.recv().await.unwrap();
            host.mutate_extensions(vec![ExtensionMutation::Put {
                id: "selector".into(),
                expected_revision: None,
                payload: OpaquePayload::text("target"),
            }])
            .await
            .unwrap();
            // No runtime bundle is pending yet. Merely checking the install queue
            // would let this stale preview through.
            old.send(Ok("original".to_owned())).unwrap();
            let new = preparations.recv().await.unwrap();
            let mut next = probe_bundle(&host, &target);
            next.wait_for_model_before_input = true;
            let mut receipt = host.apply_runtime_update(next).await.unwrap();
            receipt.prepared().await.unwrap();
            new.send(Ok("target".to_owned())).unwrap();
            installed(receipt).await;
        };
        let (result, ()) = tokio::join!(host.run_turn(support::turn("route")), route);
        result.unwrap();
    })
    .await
    .unwrap();
    assert_eq!(*original.requests.lock().unwrap(), ["target"]);
    host.close().await.unwrap();
}

#[tokio::test]
async fn requests_see_whole_installed_bundles_and_stale_opening_is_retired() {
    let thread = crate::support::start_current("atomic".into(), None)
        .await
        .unwrap();
    let reader = thread.runtime_binding();
    let (closed, mut closes) = mpsc::unbounded_channel();
    let original = ProbeModel {
        label: "original",
        reader,
        requests: Default::default(),
        closed,
        open: None,
        fails: false,
    };
    installed(
        thread
            .apply_runtime_update(probe_bundle(&thread, &original))
            .await
            .unwrap(),
    )
    .await;
    let entered = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let slow = ProbeModel {
        label: "slow",
        open: Some((entered.clone(), release.clone())),
        ..original.clone()
    };
    let stale = thread
        .apply_runtime_update(probe_bundle(&thread, &slow))
        .await
        .unwrap();
    entered.notified().await;
    thread.run_turn(support::turn("old")).await.unwrap();

    let newest = ProbeModel {
        label: "newest",
        ..original.clone()
    };
    let mut candidate = probe_bundle(&thread, &newest);
    candidate.desired = Arc::from("slow");
    thread
        .mutate_extensions(vec![
            any_agent::thread::extensions::ExtensionMutation::Put {
                id: "title.billing".into(),
                expected_revision: None,
                payload: OpaquePayload::text("saved"),
            },
        ])
        .await
        .unwrap();
    installed(thread.apply_runtime_update(candidate).await.unwrap()).await;
    assert!(matches!(
        &*stale.installed().await.unwrap_err(),
        ThreadError::StaleRuntimeBundle
    ));
    // This request starts immediately after installation, before any host observer runs.
    thread.run_turn(support::turn("new")).await.unwrap();
    release.notify_one();
    for expected in ["original", "slow"] {
        assert_eq!(
            tokio::time::timeout(std::time::Duration::from_secs(5), closes.recv())
                .await
                .unwrap(),
            Some(expected)
        );
    }

    let failure = ProbeModel {
        label: "failed",
        fails: true,
        ..original.clone()
    };
    let failed = thread
        .apply_runtime_update(probe_bundle(&thread, &failure))
        .await
        .unwrap();
    assert!(matches!(
        &*failed.installed().await.unwrap_err(),
        ThreadError::Model(_)
    ));
    thread
        .run_turn(support::turn("after-failure"))
        .await
        .unwrap();
    assert_eq!(thread.snapshot().runtime_bundle.revision, 2);
    assert_eq!(
        *original.requests.lock().unwrap(),
        ["original", "newest", "newest"]
    );
    thread.close().await.unwrap();
}

#[derive(Debug)]
struct CompactRetainingFacts;

impl ContextPreparationHook for CompactRetainingFacts {
    async fn before_step(&self, request: ContextPreparationRequest) -> ContextPreparation {
        if !request.force_compaction {
            return ContextPreparation::Unchanged;
        }
        ContextPreparation::Prepared {
            inputs: Default::default(),
            instruction_binding: None,
            rejected_mutations: Vec::new(),
            replacement: Some(any_agent::thread::ReplaceContext {
                expected_revision: request.committed_context.revision,
                reason: any_agent::thread::ContextReplacementReason::Compaction,
                records: Vec::new(),
            }),
            facts: request.current_facts.to_vec(),
            mutations: Vec::new(),
            excluded_tool_ids: Vec::new(),
        }
    }
}

#[tokio::test]
async fn physical_refresh_preserves_the_prompt_prefix_and_compaction_replays_latest_facts() {
    let (model, requests) = support::ScriptedModel::new(&[]);
    let thread = crate::support::start("runtime-facts".into(), DynModelSession::new(model))
        .await
        .unwrap();
    let reader = thread.runtime_binding();
    let platform = |body| RuntimeFact {
        source_id: "studio.platform".into(),
        content: vec![support::text(body)],
    };
    let session_files = RuntimeFact {
        source_id: "studio.session-files".into(),
        content: vec![support::text("host scratch: /host/temp")],
    };
    let first_facts = vec![platform("workspace ready"), session_files.clone()];
    for generation in ["ssh-1", "ssh-2"] {
        let before = thread.snapshot();
        let mut update = bundle(&thread, generation, Vec::new());
        update.tools.as_mut().unwrap().facts = first_facts.clone();
        installed(thread.apply_runtime_update(update).await.unwrap()).await;
        assert_eq!(binding(&reader), Some(generation));
        let after = thread.snapshot();
        assert_eq!(after.runtime_facts.as_ref(), first_facts);
        if generation == "ssh-2" {
            assert!(after.context.records.ptr_eq(&before.context.records));
            assert_eq!(after.context.revision, before.context.revision);
            assert_eq!(
                after.runtime_bundle.revision,
                before.runtime_bundle.revision + 1
            );
        }
    }
    let mut update = bundle(&thread, "ssh-offline", Vec::new());
    let offline = platform("workspace unavailable");
    update.tools.as_mut().unwrap().facts = vec![offline.clone()];
    installed(thread.apply_runtime_update(update).await.unwrap()).await;
    assert_eq!(binding(&reader), Some("ssh-offline"));
    let current = thread.snapshot();
    assert_eq!(current.runtime_facts.as_ref(), &[offline, session_files]);

    thread
        .set_context_preparation(Some(ContextPreparer::new(CompactRetainingFacts)))
        .await
        .unwrap();
    thread
        .compact_context(current.context.revision, CancellationToken::new())
        .await
        .unwrap();
    thread
        .run_turn(support::turn("after-compaction"))
        .await
        .unwrap();
    let facts = requests.lock().unwrap()[0]
        .records
        .iter()
        .filter_map(|record| match &record.source {
            ContextSource::RuntimeFact { source_id } => {
                Some((source_id.clone(), record.content.clone()))
            }
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(
        facts,
        [
            (
                "studio.platform".to_owned(),
                vec![support::text("workspace unavailable")]
            ),
            (
                "studio.session-files".to_owned(),
                vec![support::text("host scratch: /host/temp")]
            ),
        ]
    );
    thread.close().await.unwrap();
}

#[tokio::test]
async fn replacing_input_waiting_for_model_installation_commits_its_terminal_turn() {
    check_preparing_execution_stop(PreparingStop::InterruptingInput).await;
}

#[tokio::test]
async fn cancelling_preparing_execution_preserves_its_pending_input_and_driver() {
    check_preparing_execution_stop(PreparingStop::ExactExecution).await;
}

enum PreparingStop {
    InterruptingInput,
    ExactExecution,
}

async fn check_preparing_execution_stop(stop: PreparingStop) {
    use any_agent::thread::{
        ExecutionPhase, TurnOutcome, TurnState,
        input::{InputDriverOptions, InputPurpose, InputState, ThreadInput},
    };
    use std::time::Duration;

    let host = crate::support::start_current("starting-turn".into(), None)
        .await
        .unwrap();
    let (closed, _closes) = mpsc::unbounded_channel();
    let entered = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let model = ProbeModel {
        label: "model",
        reader: host.runtime_binding(),
        requests: Default::default(),
        closed,
        open: Some((entered.clone(), release.clone())),
        fails: false,
    };
    let mut candidate = probe_bundle(&host, &model);
    candidate.wait_for_model_before_input = true;
    let receipt = host.apply_runtime_update(candidate).await.unwrap();
    tokio::time::timeout(Duration::from_secs(5), entered.notified())
        .await
        .unwrap();

    let submit = |id: &str, purpose| {
        host.submit_input(
            ThreadInput {
                id: id.into(),
                purpose,
                payload: OpaquePayload::text(id),
                context: vec![support::text(id)],
            },
            Some(InputDriverOptions {
                max_model_steps: support::turn(id).max_model_steps,
            }),
        )
    };
    let (_, mut events) = host.observe();
    let mut snapshots = host.subscribe();
    submit("first", InputPurpose::Message).await.unwrap();
    let execution = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let snapshot = snapshots.next().await.unwrap();
            if let Some(execution) = snapshot.execution {
                assert_eq!(execution.phase, ExecutionPhase::Preparing);
                assert!(snapshot.turns.is_empty());
                break execution;
            }
        }
    })
    .await
    .unwrap();
    let (next_input, hold) = match stop {
        PreparingStop::InterruptingInput => {
            submit("replacement", InputPurpose::Interrupt)
                .await
                .unwrap();
            ("replacement", None)
        }
        PreparingStop::ExactExecution => {
            let hold = host.hold_turn_admission().await.unwrap();
            assert!(host.cancel_execution(execution.id).await.unwrap());
            let settled = tokio::time::timeout(Duration::from_secs(5), async {
                loop {
                    let snapshot = snapshots.next().await.unwrap();
                    if snapshot.execution.is_none() {
                        break snapshot;
                    }
                }
            })
            .await
            .unwrap();
            assert!(settled.continuation.is_none());
            let [input] = settled.inputs.as_ref() else {
                panic!("preparing input did not stay pending: {:?}", settled.inputs);
            };
            assert_eq!(
                (input.input.id.as_str(), &input.state),
                ("first", &InputState::Pending)
            );
            ("first", Some(hold))
        }
    };
    release.notify_one();
    installed(receipt).await;
    drop(hold);

    let turns = tokio::time::timeout(Duration::from_secs(5), async {
        let mut turns = Vec::new();
        while turns.len() < 2 {
            let event = events.next().await.unwrap().unwrap();
            if let Some(turn) = &event.effect.turn
                && turn.state != TurnState::Running
            {
                turns.push(turn.clone());
            }
        }
        turns
    })
    .await
    .unwrap();
    assert_eq!(turns[0].input_id.as_deref(), Some("first"));
    assert!(matches!(
        turns[0].state,
        TurnState::Cancelled | TurnState::Interrupted
    ));
    assert_eq!(turns[0].model_steps, 0);
    assert_eq!(turns[1].input_id.as_deref(), Some(next_input));
    assert_eq!(turns[1].state, TurnState::Finished(TurnOutcome::Completed));
    assert_eq!(*model.requests.lock().unwrap(), ["model"]);
    host.close().await.unwrap();
}

#[tokio::test]
async fn opening_failure_stops_the_waiting_input_without_sending_it_to_the_old_model() {
    use any_agent::thread::{
        TurnState,
        input::{InputDriverOptions, InputExecution, InputInstallation, InputPurpose, ThreadInput},
    };
    use std::time::Duration;

    let host = crate::support::start_current("model-open-failure".into(), None)
        .await
        .unwrap();
    let (closed, _closes) = mpsc::unbounded_channel();
    let original = ProbeModel {
        label: "original",
        reader: host.runtime_binding(),
        requests: Default::default(),
        closed,
        open: None,
        fails: false,
    };
    installed(
        host.apply_runtime_update(probe_bundle(&host, &original))
            .await
            .unwrap(),
    )
    .await;
    let entered = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let failed = ProbeModel {
        label: "failed",
        open: Some((entered.clone(), release.clone())),
        fails: true,
        ..original.clone()
    };
    let mut candidate = probe_bundle(&host, &failed);
    candidate.wait_for_model_before_input = true;
    let receipt = host.apply_runtime_update(candidate).await.unwrap();
    tokio::time::timeout(Duration::from_secs(5), entered.notified())
        .await
        .unwrap();

    let mut snapshots = host.subscribe();
    let (_, mut events) = host.observe();
    host.submit_input(
        ThreadInput {
            id: "waiting".into(),
            purpose: InputPurpose::Message,
            payload: OpaquePayload::text("waiting"),
            context: vec![support::text("waiting")],
        },
        Some(InputDriverOptions {
            max_model_steps: support::turn("waiting").max_model_steps,
        }),
    )
    .await
    .unwrap();
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let snapshot = snapshots.next().await.unwrap();
            if snapshot.execution.is_some() {
                assert!(snapshot.turns.is_empty());
                break;
            }
        }
    })
    .await
    .unwrap();
    release.notify_one();
    let rejected = receipt.installed().await.unwrap_err();
    assert!(matches!(rejected.as_ref(), ThreadError::Model(_)));

    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let snapshot = snapshots.next().await.unwrap();
            if let Some(InputInstallation::Failed(error)) =
                snapshot.input_installations.get("waiting")
            {
                assert!(Arc::ptr_eq(error, &rejected));
                assert!(!matches!(
                    snapshot.input_execution,
                    InputExecution::Failed { .. }
                ));
                assert_eq!(
                    snapshot.runtime_bundle.model_identity.as_deref(),
                    Some("original")
                );
                break;
            }
        }
        loop {
            let event = events.next().await.unwrap().unwrap();
            if let Some(turn) = &event.effect.turn {
                assert_eq!(turn.input_id.as_deref(), Some("waiting"));
                assert_ne!(turn.state, TurnState::Running);
                assert_eq!(turn.model_steps, 0);
                break;
            }
        }
    })
    .await
    .unwrap();
    assert!(original.requests.lock().unwrap().is_empty());
    host.close().await.unwrap();
}

#[tokio::test]
async fn same_route_installs_new_preparation_with_new_facts_without_reopening_model() {
    let host = crate::support::start_current("same-route".into(), None)
        .await
        .unwrap();
    let (closed, mut closes) = mpsc::unbounded_channel();
    let original = ProbeModel {
        label: "model",
        reader: host.runtime_binding(),
        requests: Default::default(),
        closed,
        open: None,
        fails: false,
    };
    installed(
        host.apply_runtime_update(probe_bundle(&host, &original))
            .await
            .unwrap(),
    )
    .await;
    let tool = crate::native_program::program(crate::native_program::CallTool)
        .with_presentation_contract(any_agent::model::ToolPresentationContract::new("model"));
    let mut next = bundle(&host, "new-policy", vec![tool]);
    let tools = next.tools.as_mut().unwrap();
    tools.binding = RuntimeBinding::new(Binding("model"));
    next.model = Some(RuntimeModel::new(
        "model".into(),
        ModelFactory::new(ProbeModel {
            fails: true,
            ..original.clone()
        }),
        Some(ContextPreparer::new(ProbeFacts("new-policy"))),
    ));
    installed(host.apply_runtime_update(next).await.unwrap()).await;
    host.run_turn(support::turn("new-policy")).await.unwrap();
    assert!(closes.try_recv().is_err());
    assert_eq!(*original.requests.lock().unwrap(), ["model"]);
    host.close().await.unwrap();
    assert_eq!(closes.try_recv().unwrap(), "model");
}

#[tokio::test]
async fn second_close_retries_the_retired_model_that_failed_during_shutdown() {
    struct FailsOnceOnClose {
        first: bool,
        entered: Arc<Notify>,
        release: Arc<Notify>,
        attempts: Arc<std::sync::atomic::AtomicUsize>,
    }

    impl ModelSession for FailsOnceOnClose {
        async fn prepare(&mut self, _: ModelRequest) -> Result<PreparedModelCall, ModelError> {
            unreachable!("the probe only closes")
        }

        async fn close(&mut self) -> Result<(), ModelError> {
            self.attempts
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            if std::mem::take(&mut self.first) {
                self.entered.notify_one();
                self.release.notified().await;
                Err(ModelError {
                    context_recovery: None,
                    kind: ModelFailureKind::Unavailable,
                    details: None,
                    usage: Box::default(),
                    source: None,
                })
            } else {
                Ok(())
            }
        }
    }

    let entered = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let attempts = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let host = crate::support::start_current(
        "close-retirement".into(),
        Some(DynModelSession::new(FailsOnceOnClose {
            first: true,
            entered: Arc::clone(&entered),
            release: Arc::clone(&release),
            attempts: Arc::clone(&attempts),
        })),
    )
    .await
    .unwrap();
    let (closed, mut close_events) = mpsc::unbounded_channel();
    let next = ProbeModel {
        label: "replacement",
        reader: host.runtime_binding(),
        requests: Default::default(),
        closed,
        open: None,
        fails: false,
    };
    installed(
        host.apply_runtime_update(probe_bundle(&host, &next))
            .await
            .unwrap(),
    )
    .await;

    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        entered.notified().await;
        let closing = host.clone();
        let close = tokio::spawn(async move { closing.close().await });
        let mut snapshots = host.subscribe();
        while snapshots.next().await.unwrap().lifecycle
            != any_agent::thread::ThreadLifecycle::Closing
        {}
        release.notify_one();
        assert!(matches!(close.await.unwrap(), Err(ThreadError::Model(_))));
        host.close().await.unwrap();
        assert_eq!(close_events.try_recv().unwrap(), "replacement");
    })
    .await
    .unwrap();
    assert_eq!(attempts.load(std::sync::atomic::Ordering::SeqCst), 2);
}

#[tokio::test]
async fn close_joins_a_late_opened_candidate_without_publishing_it() {
    let thread = crate::support::start_current("join-opening".into(), None)
        .await
        .unwrap();
    let reader = thread.runtime_binding();
    let (closed, mut closes) = mpsc::unbounded_channel();
    let entered = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let model = ProbeModel {
        label: "late",
        reader: reader.clone(),
        requests: Default::default(),
        closed,
        open: Some((entered.clone(), release.clone())),
        fails: false,
    };
    let receipt = thread
        .apply_runtime_update(probe_bundle(&thread, &model))
        .await
        .unwrap();
    entered.notified().await;
    let closing = thread.clone();
    let closer = tokio::spawn(async move { closing.close().await });
    assert!(matches!(
        &*receipt.installed().await.unwrap_err(),
        ThreadError::Closed
    ));
    assert!(!closer.is_finished());
    assert_eq!(binding(&reader), None);
    release.notify_one();
    tokio::time::timeout(std::time::Duration::from_secs(5), closer)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert_eq!(closes.try_recv().unwrap(), "late");
    assert_eq!(binding(&reader), None);
}

struct TaskModel;

impl ModelSession for TaskModel {
    async fn prepare(&mut self, request: ModelRequest) -> Result<PreparedModelCall, ModelError> {
        let tool = match request.turn_id.as_str() {
            "start" | "start-host" | "start-workspace" => Some("command"),
            "send" => Some("write_stdin"),
            _ => None,
        };
        let calls = tool
            .into_iter()
            .filter(|_| {
                !request.context.records.iter().any(|record| {
                    record.turn_id.as_deref() == Some(request.turn_id.as_str())
                        && matches!(record.source, ContextSource::ToolResult { .. })
                })
            })
            .map(|tool| ModelToolCall {
                call_id: format!("{}:{tool}", request.turn_id),
                tool_id: "run_code".into(),
                arguments: OpaquePayload::new(
                    "application/json",
                    1,
                    serde_json::json!({
                        "tool": tool,
                        "arguments": request.turn_id,
                        "spawn": tool == "command",
                    })
                    .to_string(),
                )
                .unwrap(),
                rejection: None,
                presentation_contract: None,
            })
            .collect();
        Ok(PreparedModelCall::new(async move {
            Ok(support::response(&request, calls))
        }))
    }

    async fn close(&mut self) -> Result<(), ModelError> {
        Ok(())
    }
}

#[derive(Debug)]
enum CommandTool {
    Wait {
        input: Arc<Notify>,
        cancelled: Option<Arc<Notify>>,
    },
    MultiDomain {
        workspace: CancellationToken,
        host_eof: Arc<Notify>,
        generation: &'static str,
    },
    Write(Arc<Notify>),
}

impl pl_agent_tool::Tool for CommandTool {
    type Input = OpaquePayload;
    type Context = CallContext;
    type Output = ToolOutput;
    type Error = ToolError;

    fn definition(&self) -> &pl_agent_tool::ToolDefinition {
        static DEFINITION: std::sync::LazyLock<pl_agent_tool::ToolDefinition> =
            std::sync::LazyLock::new(|| {
                pl_agent_tool::ToolDefinition::text("CommandTool", "Command input fixture").unwrap()
            });
        &DEFINITION
    }

    async fn execute(
        &self,
        input: OpaquePayload,
        context: CallContext,
    ) -> Result<ToolOutput, ToolError> {
        if !matches!(self, Self::Write(_)) {
            context
                .tasks
                .as_ref()
                .unwrap()
                .take_process_bootstrap()
                .expect("admitted bootstrap")
                .into_reservation::<()>()
                .map_err(ToolError::new)?;
        }
        match self {
            Self::Wait { input, cancelled } => {
                if let Some(cancelled) = cancelled {
                    context.cancellation.cancelled().await;
                    cancelled.notify_one();
                }
                input.notified().await;
            }
            Self::MultiDomain { workspace, .. } if input.content() == "start-workspace" => {
                workspace.cancelled().await;
                return Err(ToolError::new(std::io::Error::other(
                    "workspace disconnected",
                )));
            }
            Self::MultiDomain {
                host_eof,
                generation,
                ..
            } => {
                host_eof.notified().await;
                context
                    .tasks
                    .as_ref()
                    .unwrap()
                    .report_output(any_agent::model::ToolProgressUpdate::append(
                        "stdout",
                        *generation,
                    ))
                    .await
                    .map_err(ToolError::new)?;
                return Ok(ToolOutput::from_data(
                    serde_json::json!({ "archivedFrom": generation }),
                    vec![support::text(generation)],
                ));
            }
            Self::Write(target) => target.notify_one(),
        }
        Ok(ToolOutput::from_data(
            serde_json::Value::String(input.content().to_owned()),
            vec![support::text("original output")],
        ))
    }
}

fn command(id: &str, tool: CommandTool) -> Registration {
    let registration = prepare_text(id, id).unwrap().attach(RuntimeTool::new(tool));
    if id == "command" {
        registration.with_process_spawn(ProcessAdmission::new(
            |input| {
                Ok(if input.content() == "start-host" {
                    "host"
                } else {
                    "workspace"
                }
                .into())
            },
            |_, domain| Ok(ProcessBootstrap::new(domain.to_owned(), ())),
        ))
    } else {
        registration
    }
}

#[tokio::test(start_paused = true)]
async fn workspace_endpoint_revocation_and_refresh_preserve_an_in_flight_host_call() {
    let thread = crate::support::start("endpoint-leases".into(), DynModelSession::new(TaskModel))
        .await
        .unwrap();
    let reader = thread.runtime_binding();
    let workspace = CancellationToken::new();
    let host_eof = Arc::new(Notify::new());
    let authority = ToolAuthorization::unique();
    let registration = |workspace, generation| {
        vec![
            command(
                "command",
                CommandTool::MultiDomain {
                    workspace,
                    generation,
                    host_eof: host_eof.clone(),
                },
            )
            .guard_authorization(&authority),
            command("write_stdin", CommandTool::Write(host_eof.clone()))
                .guard_authorization(&authority),
        ]
    };
    let first = bundle(
        &thread,
        "first",
        registration(workspace.clone(), "original-host"),
    );
    installed(thread.apply_runtime_update(first).await.unwrap()).await;
    for turn_id in ["start-host", "start-workspace"] {
        thread.run_turn(support::turn(turn_id)).await.unwrap();
    }
    let task_id = |turn_id: &str| {
        thread
            .snapshot()
            .tasks
            .values()
            .find(|task| task.tool_id == "command" && task.turn_id == turn_id)
            .unwrap()
            .id
            .clone()
    };
    let host = task_id("start-host");
    let remote = task_id("start-workspace");

    // The endpoint lease belongs to the tool. The registration continues to authorize both
    // the old host call and new invocations through the replacement registration.
    workspace.cancel();
    let next = bundle(
        &thread,
        "next",
        registration(CancellationToken::new(), "new-host"),
    );
    installed(thread.apply_runtime_update(next).await.unwrap()).await;
    assert_eq!(binding(&reader), Some("next"));
    assert_eq!(
        thread.snapshot().tasks[&host].status,
        any_agent::thread::task::TaskStatus::Running
    );

    let wait = |task_id| {
        tokio::time::timeout(
            Duration::from_secs(5),
            thread.wait_task(task_id, CancellationToken::new()),
        )
    };
    let disconnected = wait(&remote).await.unwrap().unwrap();
    assert!(
        matches!(disconnected.outcome, ToolOutcome::Failed(ref error)
        if error.to_string().contains("workspace disconnected"))
    );
    thread.run_turn(support::turn("send")).await.unwrap();
    let host = wait(&host).await.unwrap().unwrap();
    assert!(matches!(host.outcome, ToolOutcome::Succeeded));
    assert_eq!(host.output.content(), &[support::text("original-host")]);
    assert_eq!(host.output.data().unwrap()["archivedFrom"], "original-host");
    thread.close().await.unwrap();
}

#[tokio::test(start_paused = true)]
async fn ordinary_incompatible_refresh_installs_new_catalog_while_old_task_settles() {
    let thread = crate::support::start("stdin".into(), DynModelSession::new(TaskModel))
        .await
        .unwrap();
    let input = Arc::new(Notify::new());
    let reader = thread.runtime_binding();
    let first = bundle(
        &thread,
        "first",
        vec![
            command(
                "command",
                CommandTool::Wait {
                    input: input.clone(),
                    cancelled: None,
                },
            ),
            command("write_stdin", CommandTool::Write(input.clone())),
        ],
    );
    installed(thread.apply_runtime_update(first).await.unwrap()).await;
    thread.run_turn(support::turn("start")).await.unwrap();
    let task_id = thread
        .snapshot()
        .tasks
        .values()
        .find(|task| task.tool_id == "command")
        .unwrap()
        .id
        .clone();

    // Ordinary catalog refresh removes `command` from future calls without revoking its lease.
    let next_input = Arc::new(Notify::new());
    let next = bundle(
        &thread,
        "next",
        vec![command("write_stdin", CommandTool::Write(next_input))],
    );
    installed(thread.apply_runtime_update(next).await.unwrap()).await;
    assert_eq!(binding(&reader), Some("next"));
    // The already-started task stays running under its frozen executor lease and settles cleanly.
    assert_eq!(
        thread.snapshot().tasks[&task_id].status,
        any_agent::thread::task::TaskStatus::Running
    );
    input.notify_one();
    let completed = tokio::time::timeout(
        std::time::Duration::from_secs(5),
        thread.wait_task(&task_id, CancellationToken::new()),
    )
    .await
    .unwrap()
    .unwrap();
    assert!(matches!(completed.outcome, ToolOutcome::Succeeded));
    assert_eq!(
        completed.output.content(),
        &[support::text("original output")]
    );
    thread.close().await.unwrap();
}

#[tokio::test(start_paused = true)]
async fn model_switch_installs_new_model_while_detached_process_stays_alive_and_settles() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    let old_model_calls = Arc::new(AtomicUsize::new(0));
    let new_model_calls = Arc::new(AtomicUsize::new(0));
    struct CountingTaskModel(Arc<AtomicUsize>);
    impl ModelSession for CountingTaskModel {
        async fn prepare(
            &mut self,
            request: ModelRequest,
        ) -> Result<PreparedModelCall, ModelError> {
            self.0.fetch_add(1, Ordering::SeqCst);
            TaskModel.prepare(request).await
        }
        async fn close(&mut self) -> Result<(), ModelError> {
            Ok(())
        }
    }
    struct CountingTaskModelFactory(Arc<AtomicUsize>);
    impl Model for CountingTaskModelFactory {
        async fn open_session(&self) -> Result<DynModelSession, ModelError> {
            Ok(DynModelSession::new(CountingTaskModel(self.0.clone())))
        }
    }

    let thread = crate::support::start(
        "stdin-model-switch".into(),
        DynModelSession::new(CountingTaskModel(old_model_calls.clone())),
    )
    .await
    .unwrap();
    let input = Arc::new(Notify::new());
    let reader = thread.runtime_binding();
    let first = bundle(
        &thread,
        "first",
        vec![
            command(
                "command",
                CommandTool::Wait {
                    input: input.clone(),
                    cancelled: None,
                },
            ),
            command("write_stdin", CommandTool::Write(input.clone())),
        ],
    );
    installed(thread.apply_runtime_update(first).await.unwrap()).await;
    thread.run_turn(support::turn("start")).await.unwrap();
    let old_calls_after_start = old_model_calls.load(Ordering::SeqCst);
    let task_id = thread
        .snapshot()
        .tasks
        .values()
        .find(|task| task.tool_id == "command")
        .unwrap()
        .id
        .clone();

    let mut next = bundle(
        &thread,
        "next-model",
        vec![command("write_stdin", CommandTool::Write(input.clone()))],
    );
    next.wait_for_model_before_input = true;
    next.model = Some(RuntimeModel::new(
        "next-model".into(),
        ModelFactory::new(CountingTaskModelFactory(new_model_calls.clone())),
        None,
    ));
    installed(thread.apply_runtime_update(next).await.unwrap()).await;
    assert_eq!(binding(&reader), Some("next-model"));
    assert_eq!(
        thread.snapshot().runtime_bundle.model_identity.as_deref(),
        Some("next-model")
    );

    // New user input runs on the NEW model (never silently routed back to the old model),
    // and drives `write_stdin` so the detached process completes and settles on the owner.
    tokio::time::timeout(
        std::time::Duration::from_secs(5),
        thread.run_turn(support::turn("send")),
    )
    .await
    .expect("turn on new model must not deadlock against detached process")
    .unwrap();
    assert_eq!(
        old_model_calls.load(Ordering::SeqCst),
        old_calls_after_start,
        "old model must not receive new input after model switch"
    );
    assert!(
        new_model_calls.load(Ordering::SeqCst) > 0,
        "new model must handle new input after model switch"
    );
    let completed = tokio::time::timeout(
        std::time::Duration::from_secs(5),
        thread.wait_task(&task_id, CancellationToken::new()),
    )
    .await
    .unwrap()
    .unwrap();
    assert!(matches!(completed.outcome, ToolOutcome::Succeeded));
    thread.close().await.unwrap();
}

#[tokio::test(start_paused = true)]
async fn revoking_retired_executor_authority_after_ordinary_refresh_cancels_running_task() {
    let thread = crate::support::start_current(
        "late-revocation".into(),
        Some(DynModelSession::new(TaskModel)),
    )
    .await
    .unwrap();
    let input = Arc::new(Notify::new());
    let cancelled = Arc::new(Notify::new());
    let reader = thread.runtime_binding();
    let old_authority = ToolAuthorization::unique();
    let first = bundle(
        &thread,
        "first",
        vec![
            command(
                "command",
                CommandTool::Wait {
                    input: input.clone(),
                    cancelled: Some(cancelled.clone()),
                },
            )
            .guard_authorization(&old_authority),
        ],
    );
    installed(thread.apply_runtime_update(first).await.unwrap()).await;
    thread.run_turn(support::turn("start")).await.unwrap();

    // Ordinary catalog refresh replaces the catalog immediately without revoking old_authority.
    installed(
        thread
            .apply_runtime_update(bundle(&thread, "ordinary-refresh", Vec::new()))
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(binding(&reader), Some("ordinary-refresh"));

    // Later explicit revocation of old_authority must still cancel the running task and hold
    // the next replacement until the revoked task exits.
    old_authority.revoke();
    reader.authorization_changed();
    let receipt = thread
        .apply_runtime_update(bundle(&thread, "post-revoke", Vec::new()))
        .await
        .unwrap();
    cancelled.notified().await;
    let mut pending = Box::pin(receipt.installed());
    assert!(futures::poll!(&mut pending).is_pending());
    input.notify_one();
    tokio::time::timeout(std::time::Duration::from_secs(5), pending)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(binding(&reader), Some("post-revoke"));
    thread.close().await.unwrap();
}

#[tokio::test(start_paused = true)]
async fn revoked_authority_cancels_the_old_task_and_waits_for_its_exit() {
    let thread =
        crate::support::start_current("revocation".into(), Some(DynModelSession::new(TaskModel)))
            .await
            .unwrap();
    let input = Arc::new(Notify::new());
    let cancelled = Arc::new(Notify::new());
    let reader = thread.runtime_binding();
    let authority = ToolAuthorization::unique();
    let first = bundle(
        &thread,
        "first",
        vec![
            command(
                "command",
                CommandTool::Wait {
                    input: input.clone(),
                    cancelled: Some(cancelled.clone()),
                },
            )
            .guard_authorization(&authority),
        ],
    );
    installed(thread.apply_runtime_update(first).await.unwrap()).await;
    thread.run_turn(support::turn("start")).await.unwrap();

    authority.revoke();
    reader.authorization_changed();
    let receipt = thread
        .apply_runtime_update(bundle(&thread, "new-policy", Vec::new()))
        .await
        .unwrap();
    cancelled.notified().await;
    let mut pending = Box::pin(receipt.installed());
    assert!(futures::poll!(&mut pending).is_pending());
    assert_eq!(binding(&reader), Some("first"));
    input.notify_one();
    tokio::time::timeout(std::time::Duration::from_secs(5), pending)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(binding(&reader), Some("new-policy"));
    let snapshot = thread.snapshot();
    assert!(
        snapshot
            .tasks
            .values()
            .chain(snapshot.terminal_tasks.iter())
            .any(|task| {
                task.tool_id == "command"
                    && task.status == any_agent::thread::task::TaskStatus::Cancelled
            })
    );
    assert!(
        thread
            .effects()
            .await
            .unwrap()
            .iter()
            .flat_map(|effect| effect.deliveries.iter())
            .any(|delivery| {
                delivery.tool_id == "command"
                    && delivery
                        .output
                        .content()
                        .contains(&support::text("original output"))
            })
    );
    thread.close().await.unwrap();
}

#[tokio::test]
async fn reconfiguration_binds_instructions_to_the_version_assigned_after_concurrent_billing() {
    use any_agent::{
        context::ContextRecord,
        thread::{
            ContextReplacementReason, ReplaceContext, RuntimeApplication,
            extensions::{
                ApplicationUpdate, ExtensionInputs, ExtensionMutation, InstructionRevisionBinding,
            },
        },
    };
    let thread = crate::support::start_current("mode-change".into(), None)
        .await
        .unwrap();
    let snapshot = thread.snapshot();
    let mut candidate = bundle(&thread, "tools", Vec::new());
    candidate.base.extension_inputs =
        ExtensionInputs::capture(&snapshot.extensions, &["instructions"]);
    candidate.application = Some(RuntimeApplication {
        instruction_binding: Some(InstructionRevisionBinding {
            record_id: "projected".into(),
            extension_id: "instructions".into(),
        }),
        update: ApplicationUpdate {
            facts: Vec::new(),
            mutations: vec![ExtensionMutation::Put {
                id: "instructions".into(),
                expected_revision: None,
                payload: OpaquePayload::text("instructions"),
            }],
        },
        context: Some(ReplaceContext {
            expected_revision: snapshot.context.revision,
            reason: ContextReplacementReason::Rebuild,
            records: vec![ContextRecord {
                id: "projected".into(),
                turn_id: None,
                tool_data: Default::default(),
                tool_calls: Vec::new(),
                source: ContextSource::InstructionSnapshot {
                    revision: 0,
                    content_hash: any_agent::context::content_hash(b"instructions"),
                    replaces: None,
                },
                content: vec![support::text("instructions")],
            }],
        }),
    });
    thread
        .mutate_extensions(vec![ExtensionMutation::Put {
            id: "billing".into(),
            expected_revision: None,
            payload: OpaquePayload::text("saved"),
        }])
        .await
        .unwrap();
    installed(thread.apply_runtime_update(candidate).await.unwrap()).await;
    let state = thread.snapshot();
    let assigned = state.extensions["instructions"].revision;
    assert!(assigned > state.extensions["billing"].revision);
    assert!(
        matches!(state.context.records[0].source, ContextSource::InstructionSnapshot { revision, .. } if revision == assigned)
    );
    thread.close().await.unwrap();
}
