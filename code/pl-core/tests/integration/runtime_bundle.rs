use crate::support;
use crate::tool_support;
#[allow(dead_code)]
use crate::tool_support::prepare_text;

use pl_core::{
    context::{ContextSource, OpaquePayload},
    model::{
        DynModelSession, Model, ModelError, ModelFactory, ModelFailureKind, ModelRequest,
        ModelSession, ModelToolCall, PreparedModelCall,
    },
    thread::{
        RuntimeBinding, RuntimeBindingReader, RuntimeBundle, RuntimeBundleReceipt, RuntimeFact,
        RuntimeModel, RuntimeTools, ThreadError, ThreadHandle,
        context_preparation::{
            ContextPreparation, ContextPreparationHook, ContextPreparationRequest, ContextPreparer,
        },
    },
    tool::{
        ToolOutput,
        opaque::{CallContext, Registration, RuntimeTool, ToolAuthorization, ToolError},
    },
};
use std::sync::{Arc, Mutex};
use tokio::sync::{Notify, mpsc};

#[derive(Debug)]
struct Binding(&'static str);

fn bundle(
    thread: &ThreadHandle,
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
            registrations,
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
    tokio::time::timeout(std::time::Duration::from_secs(5), receipt.installed())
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
        assert_eq!(request.tools.len(), 1);
        assert_eq!(request.tools[0].tool_id, self.label);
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

fn probe_bundle(thread: &ThreadHandle, model: &ProbeModel) -> RuntimeBundle {
    let tool = tool_support::tool(model.label, &Arc::new(Mutex::new(Vec::new())));
    let mut candidate = bundle(thread, model.label, vec![tool]);
    candidate.model = Some(model.update());
    candidate
}

#[tokio::test]
async fn requests_see_whole_installed_bundles_and_stale_opening_is_retired() {
    let thread = ThreadHandle::start_current("atomic".into(), None).unwrap();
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
            .install_runtime_bundle(probe_bundle(&thread, &original))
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
        .install_runtime_bundle(probe_bundle(&thread, &slow))
        .await
        .unwrap();
    entered.notified().await;
    thread.run_turn(support::turn("old")).await.unwrap();

    let newest = ProbeModel {
        label: "newest",
        ..original.clone()
    };
    let candidate = probe_bundle(&thread, &newest);
    thread
        .mutate_extensions(vec![pl_core::thread::extensions::ExtensionMutation::Put {
            id: "title.billing".into(),
            expected_revision: None,
            payload: OpaquePayload::text("saved"),
        }])
        .await
        .unwrap();
    installed(thread.install_runtime_bundle(candidate).await.unwrap()).await;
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
        .install_runtime_bundle(probe_bundle(&thread, &failure))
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

#[tokio::test]
async fn close_joins_a_late_opened_candidate_without_publishing_it() {
    let thread = ThreadHandle::start_current("join-opening".into(), None).unwrap();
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
        .install_runtime_bundle(probe_bundle(&thread, &model))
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
            "start" => Some("command"),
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
                tool_id: tool.into(),
                arguments: OpaquePayload::text("fixture input"),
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
        match self {
            Self::Wait { input, cancelled } => {
                if let Some(cancelled) = cancelled {
                    context.cancellation.cancelled().await;
                    cancelled.notify_one();
                }
                input.notified().await;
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
    let background = matches!(&tool, CommandTool::Wait { .. });
    let tool = prepare_text(id, id).unwrap().attach(RuntimeTool::new(tool));
    if background {
        tool.with_background_request(|_| true)
    } else {
        tool
    }
}

#[tokio::test(start_paused = true)]
async fn ordinary_incompatible_refresh_waits_for_the_original_command_input() {
    let thread = ThreadHandle::start("stdin".into(), DynModelSession::new(TaskModel)).unwrap();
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
            command("write_stdin", CommandTool::Write(input)),
        ],
    );
    installed(thread.install_runtime_bundle(first).await.unwrap()).await;
    thread.run_turn(support::turn("start")).await.unwrap();
    assert!(
        thread
            .snapshot()
            .tasks
            .values()
            .any(|task| task.tool_id == "command")
    );
    let next = bundle(
        &thread,
        "next",
        vec![command(
            "write_stdin",
            CommandTool::Write(Arc::new(Notify::new())),
        )],
    );
    let receipt = thread.install_runtime_bundle(next).await.unwrap();
    let mut pending = Box::pin(receipt.installed());
    assert!(futures::poll!(&mut pending).is_pending());
    assert_eq!(binding(&reader), Some("first"));

    thread.run_turn(support::turn("send")).await.unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(5), pending)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(binding(&reader), Some("next"));
    thread.close().await.unwrap();
}

#[tokio::test(start_paused = true)]
async fn revoked_authority_cancels_the_old_task_and_waits_for_its_exit() {
    let thread =
        ThreadHandle::start_current("revocation".into(), Some(DynModelSession::new(TaskModel)))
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
    installed(thread.install_runtime_bundle(first).await.unwrap()).await;
    thread.run_turn(support::turn("start")).await.unwrap();

    authority.revoke();
    reader.authorization_changed();
    let receipt = thread
        .install_runtime_bundle(bundle(&thread, "new-policy", Vec::new()))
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
                    && task.status == pl_core::thread::task::TaskStatus::Cancelled
            })
    );
    assert!(snapshot.deliveries.iter().any(|delivery| {
        delivery.tool_id == "command"
            && delivery
                .output
                .content()
                .contains(&support::text("original output"))
    }));
    thread.close().await.unwrap();
}

#[tokio::test]
async fn reconfiguration_binds_instructions_to_the_version_assigned_after_concurrent_billing() {
    use pl_core::{
        context::ContextRecord,
        thread::{
            ContextReplacementReason, ReplaceContext, RuntimeApplication,
            extensions::{
                ApplicationUpdate, ExtensionInputs, ExtensionMutation, InstructionRevisionBinding,
            },
        },
    };
    let thread = ThreadHandle::start_current("mode-change".into(), None).unwrap();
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
                    content_hash: pl_core::context::content_hash(b"instructions"),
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
    installed(thread.install_runtime_bundle(candidate).await.unwrap()).await;
    let state = thread.snapshot();
    let assigned = state.extensions["instructions"].revision;
    assert!(assigned > state.extensions["billing"].revision);
    assert!(
        matches!(state.context.records[0].source, ContextSource::InstructionSnapshot { revision, .. } if revision == assigned)
    );
    thread.close().await.unwrap();
}

#[derive(Clone, Copy)]
enum HoldPoint {
    Preparing,
    Dispatched,
}

struct HoldProbe {
    requests: mpsc::UnboundedSender<(Vec<String>, Vec<String>)>,
    first: Option<(HoldPoint, Arc<Notify>, Arc<Notify>)>,
}

impl ModelSession for HoldProbe {
    async fn prepare(&mut self, request: ModelRequest) -> Result<PreparedModelCall, ModelError> {
        let first = self.first.take();
        if let Some((HoldPoint::Preparing, entered, proceed)) = &first {
            entered.notify_one();
            // Return a usable prepared call even after cancellation. The owner must discard it.
            proceed.notified().await;
        }
        let requests = self.requests.clone();
        Ok(PreparedModelCall::new(async move {
            requests
                .send((
                    request
                        .context
                        .records
                        .iter()
                        .map(|record| record.id.clone())
                        .collect(),
                    request
                        .tools
                        .iter()
                        .map(|tool| tool.tool_id.to_string())
                        .collect(),
                ))
                .unwrap();
            let mut output = support::response(&request, Vec::new());
            if let Some((HoldPoint::Dispatched, entered, proceed)) = first {
                entered.notify_one();
                proceed.notified().await;
                output.turn_action = pl_core::model::ModelTurnAction::Continue;
            }
            Ok(output)
        }))
    }

    async fn close(&mut self) -> Result<(), ModelError> {
        Ok(())
    }
}

fn queued_input(id: &str) -> pl_core::thread::input::ThreadInput {
    pl_core::thread::input::ThreadInput {
        id: id.into(),
        purpose: pl_core::thread::input::InputPurpose::Message,
        payload: OpaquePayload::text(id),
        context: vec![support::text(id)],
    }
}

fn input_driver() -> pl_core::thread::input::InputDriverOptions {
    pl_core::thread::input::InputDriverOptions {
        max_model_steps: pl_core::thread::ModelStepLimit::Limited(3.try_into().unwrap()),
    }
}

async fn quiescent(thread: &ThreadHandle) {
    let mut live = thread.subscribe();
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        while let Some(state) = live.next().await {
            if state.execution_hold == Some(pl_core::thread::ExecutionHoldState::Quiescent) {
                return;
            }
        }
        panic!("owner closed while the hold was draining");
    })
    .await
    .expect("execution did not quiesce under the hold");
}

#[tokio::test]
async fn held_wake_reconciles_a_restored_queue_and_retains_an_explicit_pause() {
    let old = ThreadHandle::start_current("restore-held".into(), None).unwrap();
    old.submit_input(queued_input("saved"), None).await.unwrap();
    let current = old
        .capture_current(tokio_util::sync::CancellationToken::new())
        .await
        .unwrap();
    old.close().await.unwrap();

    let (requests, mut seen) = mpsc::unbounded_channel();
    let thread = ThreadHandle::restore_current(
        current,
        Some(DynModelSession::new(HoldProbe {
            requests,
            first: None,
        })),
    )
    .unwrap();
    let hold = thread.hold_execution().await.unwrap();
    thread.pause_execution().await.unwrap();
    thread
        .wake_execution_held(&hold, input_driver())
        .await
        .unwrap();
    thread.release_execution_hold(&hold).await.unwrap();
    assert!(matches!(
        thread.snapshot().input_execution,
        pl_core::thread::input::InputExecution::Paused
    ));

    // 再次从停服前的 Current 装配，复用原输入身份与下一代运行包。
    let current = thread
        .capture_current(tokio_util::sync::CancellationToken::new())
        .await
        .unwrap();
    thread.close().await.unwrap();
    let (requests, mut resumed) = mpsc::unbounded_channel();
    let thread = ThreadHandle::restore_current(
        current,
        Some(DynModelSession::new(HoldProbe {
            requests,
            first: None,
        })),
    )
    .unwrap();
    let hold = thread.hold_execution().await.unwrap();
    thread
        .wake_execution_held(&hold, input_driver())
        .await
        .unwrap();
    quiescent(&thread).await;
    assert!(seen.try_recv().is_err());
    assert!(resumed.try_recv().is_err());
    thread.release_execution_hold(&hold).await.unwrap();
    let (records, _) = tokio::time::timeout(std::time::Duration::from_secs(5), resumed.recv())
        .await
        .unwrap()
        .unwrap();
    assert!(records.iter().any(|id| id == "input:saved"));
    thread.close().await.unwrap();
}

#[tokio::test]
async fn execution_hold_keeps_both_queues_out_of_the_old_bundle() {
    use pl_core::thread::{ExecutionHoldState, RuntimeApplication, extensions::ApplicationUpdate};

    let (requests, mut seen) = mpsc::unbounded_channel();
    let entered = Arc::new(Notify::new());
    let proceed = Arc::new(Notify::new());
    let model = HoldProbe {
        requests,
        first: Some((HoldPoint::Dispatched, entered.clone(), proceed.clone())),
    };
    let thread = ThreadHandle::start("held-queues".into(), DynModelSession::new(model)).unwrap();
    let authority = ToolAuthorization::unique();
    let calls = Arc::new(Mutex::new(Vec::new()));
    let old = tool_support::tool("old", &calls).guard_authorization(&authority);
    installed(
        thread
            .install_runtime_bundle(bundle(&thread, "old", vec![old]))
            .await
            .unwrap(),
    )
    .await;
    let running = tokio::spawn({
        let thread = thread.clone();
        async move { thread.run_turn(support::turn("old-turn")).await.unwrap() }
    });
    tokio::time::timeout(std::time::Duration::from_secs(5), entered.notified())
        .await
        .unwrap();
    let message = pl_core::thread::inbox::ThreadMessage {
        id: "message".into(),
        source_id: "parent".into(),
        kind: Default::default(),
        payload: OpaquePayload::text("message"),
        context: vec![support::text("message")],
    };
    let sequence = thread
        .send_message_with_extensions(message.clone(), Vec::new())
        .await
        .unwrap();
    let hold = thread.hold_execution().await.unwrap();
    assert_eq!(
        thread.snapshot().execution_hold,
        Some(ExecutionHoldState::Draining)
    );
    assert!(matches!(
        thread.drive_pending(input_driver()).await,
        Err(ThreadError::ExecutionHeld)
    ));
    assert_eq!(
        thread
            .send_message_and_continue(message.clone(), input_driver())
            .await
            .unwrap(),
        sequence
    );
    let late_sequence = thread
        .send_message_and_continue(
            pl_core::thread::inbox::ThreadMessage {
                id: "during-hold".into(),
                ..message
            },
            input_driver(),
        )
        .await
        .unwrap();
    assert!(late_sequence > sequence);
    assert!(matches!(
        thread
            .install_runtime_bundle_held(&hold, bundle(&thread, "too-early", Vec::new()))
            .await,
        Err(ThreadError::InputRequiresIdle)
    ));
    let queued = thread
        .submit_input(queued_input("queued"), Some(input_driver()))
        .await
        .unwrap();
    proceed.notify_one();
    tokio::time::timeout(std::time::Duration::from_secs(5), running)
        .await
        .unwrap()
        .unwrap();
    quiescent(&thread).await;
    let paused = thread.snapshot();
    assert_eq!(paused.inputs.as_ref(), std::slice::from_ref(&queued));
    assert_eq!(paused.consumed_messages, 0);
    for _ in 0..2 {
        let (records, tools) = seen.try_recv().unwrap();
        assert_eq!(tools, ["old"]);
        assert!(
            !records
                .iter()
                .any(|id| id.starts_with("inbox:") || id == "input:queued")
        );
    }
    assert!(seen.try_recv().is_err());

    authority.revoke();
    thread.runtime_binding().authorization_changed();
    let mut new = bundle(&thread, "new", vec![tool_support::tool("new", &calls)]);
    new.require_idle = true;
    new.application = Some(RuntimeApplication {
        instruction_binding: None,
        update: ApplicationUpdate {
            mutations: Vec::new(),
            facts: Vec::new(),
        },
        context: None,
    });
    let state = thread
        .install_runtime_bundle_held(&hold, new)
        .await
        .unwrap()
        .installed()
        .await
        .unwrap();
    assert_eq!(state.execution_hold, Some(ExecutionHoldState::Quiescent));
    assert_eq!(state.inputs.as_ref(), &[queued]);
    assert_eq!(state.consumed_messages, 0);
    assert_eq!(binding(&thread.runtime_binding()), Some("new"));
    thread.release_execution_hold(&hold).await.unwrap();
    let (records, tools) = tokio::time::timeout(std::time::Duration::from_secs(5), seen.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(tools, ["new"]);
    assert!(records.iter().any(|id| id == "input:queued"));
    assert!(records.iter().any(|id| id == &format!("inbox:{sequence}")));
    assert!(
        records
            .iter()
            .any(|id| id == &format!("inbox:{late_sequence}"))
    );
    thread.close().await.unwrap();
}

#[tokio::test]
async fn execution_hold_defers_the_queue_item_selected_before_model_admission() {
    let (requests, mut seen) = mpsc::unbounded_channel();
    let entered = Arc::new(Notify::new());
    let proceed = Arc::new(Notify::new());
    let model = HoldProbe {
        requests,
        first: Some((HoldPoint::Preparing, entered.clone(), proceed.clone())),
    };
    let thread =
        ThreadHandle::start("held-preparation".into(), DynModelSession::new(model)).unwrap();
    let queued = thread
        .submit_input(queued_input("selected"), Some(input_driver()))
        .await
        .unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(5), entered.notified())
        .await
        .unwrap();
    let hold = thread.hold_execution().await.unwrap();
    proceed.notify_one();
    quiescent(&thread).await;
    assert!(
        seen.try_recv().is_err(),
        "the old prepared call must never be dispatched"
    );
    assert_eq!(thread.snapshot().inputs.as_ref(), &[queued]);
    assert!(thread.snapshot().continuation.is_none());
    let new = bundle(
        &thread,
        "new",
        vec![tool_support::tool("new", &Arc::new(Mutex::new(Vec::new())))],
    );
    installed(
        thread
            .install_runtime_bundle_held(&hold, new)
            .await
            .unwrap(),
    )
    .await;
    thread.release_execution_hold(&hold).await.unwrap();
    let (records, tools) = tokio::time::timeout(std::time::Duration::from_secs(5), seen.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(tools, ["new"]);
    assert_eq!(
        records.iter().filter(|id| *id == "input:selected").count(),
        1
    );
    thread.close().await.unwrap();
}

#[tokio::test]
async fn execution_hold_retake_fences_opening_candidate_and_stale_release() {
    let thread = ThreadHandle::start_current("held-retake".into(), None).unwrap();
    let auxiliary = thread.begin_auxiliary_model_call(None).await.unwrap();
    let hold = thread.hold_execution().await.unwrap();
    assert_eq!(
        thread.snapshot().execution_hold,
        Some(pl_core::thread::ExecutionHoldState::Draining)
    );
    assert!(matches!(thread.begin_auxiliary_model_call(None).await,
        Err(pl_core::model::ModelMemberError::Rejected(error)) if matches!(*error, ThreadError::ExecutionHeld)));
    drop(auxiliary);
    quiescent(&thread).await;
    assert!(!thread.close_if_idle().await.unwrap());
    let entered = Arc::new(Notify::new());
    let proceed = Arc::new(Notify::new());
    let (closed, mut closes) = mpsc::unbounded_channel();
    let model = ProbeModel {
        label: "opening",
        reader: thread.runtime_binding(),
        requests: Default::default(),
        closed,
        open: Some((entered.clone(), proceed.clone())),
        fails: false,
    };
    let receipt = thread
        .install_runtime_bundle_held(&hold, probe_bundle(&thread, &model))
        .await
        .unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(5), entered.notified())
        .await
        .unwrap();
    let current = thread.hold_execution().await.unwrap();
    assert!(matches!(
        thread.release_execution_hold(&hold).await,
        Err(ThreadError::StaleExecutionHold)
    ));
    assert!(matches!(
        thread
            .install_runtime_bundle_held(&hold, bundle(&thread, "stale", Vec::new()))
            .await,
        Err(ThreadError::StaleExecutionHold)
    ));
    assert!(
        matches!(receipt.installed().await, Err(error) if matches!(*error, ThreadError::StaleExecutionHold))
    );
    proceed.notify_one();
    assert_eq!(
        tokio::time::timeout(std::time::Duration::from_secs(5), closes.recv())
            .await
            .unwrap(),
        Some("opening")
    );
    assert_eq!(binding(&thread.runtime_binding()), None);
    assert!(thread.snapshot().execution_hold.is_some());
    thread.release_execution_hold(&current).await.unwrap();
    thread.close().await.unwrap();
}

#[tokio::test]
async fn execution_hold_rebuilds_unadmitted_step_of_an_existing_turn() {
    let (requests, mut seen) = mpsc::unbounded_channel();
    let entered = Arc::new(Notify::new());
    let proceed = Arc::new(Notify::new());
    let model = HoldProbe {
        requests,
        first: Some((HoldPoint::Preparing, entered.clone(), proceed.clone())),
    };
    let thread =
        ThreadHandle::start("held-existing-turn".into(), DynModelSession::new(model)).unwrap();
    let queued = thread
        .submit_input(queued_input("frozen"), None)
        .await
        .unwrap();
    let running = tokio::spawn({
        let thread = thread.clone();
        async move { thread.run_turn(support::turn("existing")).await.unwrap() }
    });
    tokio::time::timeout(std::time::Duration::from_secs(5), entered.notified())
        .await
        .unwrap();
    let hold = thread.hold_execution().await.unwrap();
    proceed.notify_one();
    tokio::time::timeout(std::time::Duration::from_secs(5), running)
        .await
        .unwrap()
        .unwrap();
    quiescent(&thread).await;
    let (old_records, _) = seen.try_recv().unwrap();
    assert!(!old_records.is_empty());
    assert!(!old_records.iter().any(|id| id == "input:frozen"));
    assert!(seen.try_recv().is_err());
    assert_eq!(thread.snapshot().inputs.as_ref(), &[queued]);
    assert!(matches!(
        thread
            .install_runtime_bundle(bundle(&thread, "unscoped", Vec::new()))
            .await,
        Err(ThreadError::ExecutionHeld)
    ));

    let mut stale = bundle(&thread, "outdated", Vec::new());
    stale.is_current = Arc::new(|| false);
    assert!(matches!(
        thread.install_runtime_bundle_held(&hold, stale).await,
        Err(ThreadError::StaleRuntimeBundle)
    ));
    assert!(thread.snapshot().execution_hold.is_some());
    thread.pause_execution().await.unwrap();
    thread.release_execution_hold(&hold).await.unwrap();
    assert!(matches!(
        thread.snapshot().input_execution,
        pl_core::thread::input::InputExecution::Paused
    ));
    thread.drive_pending(input_driver()).await.unwrap();
    let (records, _) = tokio::time::timeout(std::time::Duration::from_secs(5), seen.recv())
        .await
        .unwrap()
        .unwrap();
    assert!(records.iter().any(|id| id == "input:frozen"));
    thread.close().await.unwrap();
}

#[tokio::test]
async fn execution_hold_does_not_report_quiescent_or_deadlock_on_suspended_tool_batch() {
    use pl_core::thread::ExecutionHoldState;

    struct TwoStepToolModel(std::sync::atomic::AtomicBool);
    impl ModelSession for TwoStepToolModel {
        async fn prepare(
            &mut self,
            request: ModelRequest,
        ) -> Result<PreparedModelCall, ModelError> {
            let calls = if self.0.swap(false, std::sync::atomic::Ordering::AcqRel) {
                vec![
                    ModelToolCall {
                        call_id: "call-1".into(),
                        tool_id: "first".into(),
                        arguments: OpaquePayload::text("one"),
                        rejection: None,
                        presentation_contract: None,
                    },
                    ModelToolCall {
                        call_id: "call-2".into(),
                        tool_id: "second".into(),
                        arguments: OpaquePayload::text("two"),
                        rejection: None,
                        presentation_contract: None,
                    },
                ]
            } else {
                Vec::new()
            };
            Ok(PreparedModelCall::new(async move {
                Ok(support::response(&request, calls))
            }))
        }

        async fn close(&mut self) -> Result<(), ModelError> {
            Ok(())
        }
    }

    #[derive(Debug)]
    struct GateTool {
        started: Arc<Notify>,
        release: Arc<Notify>,
    }
    impl pl_agent_tool::Tool for GateTool {
        type Input = OpaquePayload;
        type Context = CallContext;
        type Output = ToolOutput;
        type Error = ToolError;

        fn definition(&self) -> &pl_agent_tool::ToolDefinition {
            static DEFINITION: std::sync::LazyLock<pl_agent_tool::ToolDefinition> =
                std::sync::LazyLock::new(|| {
                    pl_agent_tool::ToolDefinition::text("GateTool", "Gate fixture").unwrap()
                });
            &DEFINITION
        }

        async fn execute(
            &self,
            _input: OpaquePayload,
            _context: CallContext,
        ) -> Result<ToolOutput, ToolError> {
            self.started.notify_one();
            self.release.notified().await;
            Ok(ToolOutput::from_data(
                serde_json::Value::Null,
                vec![support::text("done")],
            ))
        }
    }

    let thread = ThreadHandle::start(
        "held-suspended-batch".into(),
        DynModelSession::new(TwoStepToolModel(std::sync::atomic::AtomicBool::new(true))),
    )
    .unwrap();
    let authority = ToolAuthorization::unique();
    let started = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let second_calls = Arc::new(Mutex::new(Vec::new()));
    let old_bundle = bundle(
        &thread,
        "old",
        vec![
            prepare_text("first", "first")
                .unwrap()
                .attach(RuntimeTool::new(GateTool {
                    started: started.clone(),
                    release: release.clone(),
                }))
                .guard_authorization(&authority),
            tool_support::tool("second", &second_calls)
                .foreground_coexisting()
                .guard_authorization(&authority),
        ],
    );
    installed(thread.install_runtime_bundle(old_bundle).await.unwrap()).await;
    let running = tokio::spawn({
        let thread = thread.clone();
        async move { thread.run_turn(support::turn("batch-turn")).await }
    });
    tokio::time::timeout(std::time::Duration::from_secs(5), started.notified())
        .await
        .unwrap();
    let exec_id = thread.snapshot().execution.expect("active execution").id;
    assert!(thread.interrupt_execution(exec_id).await.unwrap());
    let _ = tokio::time::timeout(std::time::Duration::from_secs(5), running)
        .await
        .unwrap();
    // Let the already-running parallel tool finish while the parked foreground call stays pending.
    release.notify_one();
    let mut updates = thread.subscribe();
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        while let Some(snapshot) = updates.next().await {
            if snapshot.execution.is_none()
                && !snapshot
                    .tasks
                    .values()
                    .any(|task| task.status == pl_core::thread::task::TaskStatus::Running)
            {
                return;
            }
        }
    })
    .await
    .unwrap();

    let hold = thread.hold_execution().await.unwrap();
    assert_eq!(
        thread.snapshot().execution_hold,
        Some(ExecutionHoldState::Draining),
        "suspended tool batch still retains old frozen tool calls and must not report Quiescent"
    );
    assert!(matches!(
        thread
            .install_runtime_bundle_held(&hold, bundle(&thread, "too-early", Vec::new()))
            .await,
        Err(ThreadError::InputRequiresIdle)
    ));

    // Draining cancels the suspended batch and releases old pending calls.
    thread.drain_execution().await.unwrap();
    quiescent(&thread).await;
    authority.revoke();
    thread.runtime_binding().authorization_changed();
    let new_calls = Arc::new(Mutex::new(Vec::new()));
    let state = tokio::time::timeout(
        std::time::Duration::from_secs(5),
        thread
            .install_runtime_bundle_held(
                &hold,
                bundle(&thread, "new", vec![tool_support::tool("new", &new_calls)]),
            )
            .await
            .unwrap()
            .installed(),
    )
    .await
    .expect("held bundle installation must not deadlock after draining suspended batch")
    .unwrap();
    assert_eq!(state.execution_hold, Some(ExecutionHoldState::Quiescent));
    assert_eq!(binding(&thread.runtime_binding()), Some("new"));
    assert!(second_calls.lock().unwrap().is_empty());
    thread.release_execution_hold(&hold).await.unwrap();
    thread.close().await.unwrap();
}

#[tokio::test]
async fn execution_hold_reaches_quiescent_and_installs_bundle_with_pending_interaction() {
    use pl_core::thread::{
        ExecutionHoldState,
        interactions::{InteractionRequest, InteractionState},
    };

    let thread = ThreadHandle::start_current("held-interaction".into(), None).unwrap();
    thread
        .request_interaction(InteractionRequest {
            id: "ask-1".into(),
            turn_id: "turn-1".into(),
            payload: OpaquePayload::text("need user answer"),
        })
        .await
        .unwrap();
    let hold = thread.hold_execution().await.unwrap();
    assert_eq!(
        thread.snapshot().execution_hold,
        Some(ExecutionHoldState::Quiescent),
        "durable pending interaction holds no runtime execution resource"
    );
    let calls = Arc::new(Mutex::new(Vec::new()));
    let state = thread
        .install_runtime_bundle_held(
            &hold,
            bundle(&thread, "new", vec![tool_support::tool("new", &calls)]),
        )
        .await
        .unwrap()
        .installed()
        .await
        .unwrap();
    assert_eq!(binding(&thread.runtime_binding()), Some("new"));
    assert_eq!(
        state.interactions.get("ask-1").map(|record| &record.state),
        Some(&InteractionState::Pending)
    );
    thread.release_execution_hold(&hold).await.unwrap();
    thread.close().await.unwrap();
}

#[tokio::test]
async fn execution_hold_defers_cold_restored_driver_selection_and_preserves_context_limit_recovery()
{
    // Part A: cold-restored thread picking up a queued input via driver must defer back to queue
    // instead of dispatching an empty Turn to the old bundle.
    let initial = ThreadHandle::start_current("held-restored".into(), None).unwrap();
    let saved = initial
        .capture_current(tokio_util::sync::CancellationToken::new())
        .await
        .unwrap();
    initial.close().await.unwrap();

    let (requests, mut seen) = mpsc::unbounded_channel();
    let entered = Arc::new(Notify::new());
    let proceed = Arc::new(Notify::new());
    let model = HoldProbe {
        requests,
        first: Some((HoldPoint::Preparing, entered.clone(), proceed.clone())),
    };
    let thread = ThreadHandle::restore_current(saved, Some(DynModelSession::new(model))).unwrap();
    let old_calls = Arc::new(Mutex::new(Vec::new()));
    installed(
        thread
            .install_runtime_bundle(bundle(
                &thread,
                "old",
                vec![tool_support::tool("old", &old_calls)],
            ))
            .await
            .unwrap(),
    )
    .await;
    let queued = thread
        .submit_input(queued_input("restored-selected"), Some(input_driver()))
        .await
        .unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(5), entered.notified())
        .await
        .unwrap();
    let hold = thread.hold_execution().await.unwrap();
    proceed.notify_one();
    quiescent(&thread).await;
    assert!(
        seen.try_recv().is_err(),
        "cold-restored queue-driven run must not dispatch an empty Turn to the old bundle"
    );
    assert_eq!(thread.snapshot().inputs.as_ref(), &[queued]);
    let new_calls = Arc::new(Mutex::new(Vec::new()));
    installed(
        thread
            .install_runtime_bundle_held(
                &hold,
                bundle(&thread, "new", vec![tool_support::tool("new", &new_calls)]),
            )
            .await
            .unwrap(),
    )
    .await;
    thread.release_execution_hold(&hold).await.unwrap();
    let (records, tools) = tokio::time::timeout(std::time::Duration::from_secs(5), seen.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(tools, ["new"]);
    assert!(records.iter().any(|id| id == "input:restored-selected"));
    thread.close().await.unwrap();

    // Part B: RestartStep during ContextLimit forced compaction must preserve forced recovery.
    struct CompactOnceModel {
        seen: mpsc::UnboundedSender<Vec<String>>,
    }
    impl ModelSession for CompactOnceModel {
        async fn prepare(
            &mut self,
            request: ModelRequest,
        ) -> Result<PreparedModelCall, ModelError> {
            let has_compacted = request
                .context
                .records
                .iter()
                .any(|record| record.id == "compacted");
            if !has_compacted {
                return Err(ModelError {
                    context_recovery: None,
                    kind: ModelFailureKind::ContextLimit,
                    details: None,
                    usage: Default::default(),
                    source: None,
                });
            }
            let seen = self.seen.clone();
            Ok(PreparedModelCall::new(async move {
                seen.send(
                    request
                        .context
                        .records
                        .iter()
                        .map(|record| record.id.clone())
                        .collect(),
                )
                .unwrap();
                Ok(support::response(&request, Vec::new()))
            }))
        }

        async fn close(&mut self) -> Result<(), ModelError> {
            Ok(())
        }
    }

    #[derive(Debug)]
    struct PausingCompactor {
        entered: Arc<Notify>,
        proceed: Arc<Notify>,
        first_forced: std::sync::atomic::AtomicBool,
    }
    impl ContextPreparationHook for PausingCompactor {
        async fn before_step(&self, request: ContextPreparationRequest) -> ContextPreparation {
            if !request.force_compaction {
                return ContextPreparation::Unchanged;
            }
            if self
                .first_forced
                .swap(false, std::sync::atomic::Ordering::AcqRel)
            {
                self.entered.notify_one();
                self.proceed.notified().await;
                return ContextPreparation::Unchanged;
            }
            ContextPreparation::Prepared {
                excluded_tool_ids: Vec::new(),
                inputs: Default::default(),
                instruction_binding: None,
                mutations: Vec::new(),
                rejected_mutations: Vec::new(),
                replacement: Some(pl_core::thread::ReplaceContext {
                    expected_revision: request.committed_context.revision,
                    reason: pl_core::thread::ContextReplacementReason::Compaction,
                    records: vec![pl_core::context::ContextRecord {
                        id: "compacted".into(),
                        turn_id: None,
                        source: ContextSource::Runtime {
                            source_id: "summary".into(),
                        },
                        content: vec![support::text("compacted")],
                        tool_data: Default::default(),
                        tool_calls: Vec::new(),
                    }],
                }),
                facts: request.current_facts.to_vec(),
            }
        }
    }

    let (seen_tx, mut seen_rx) = mpsc::unbounded_channel();
    let entered = Arc::new(Notify::new());
    let proceed = Arc::new(Notify::new());
    let seed_records = vec![pl_core::context::ContextRecord {
        id: "seed-long".into(),
        turn_id: None,
        source: ContextSource::User,
        content: vec![support::text(&"a".repeat(512))],
        tool_data: Default::default(),
        tool_calls: Vec::new(),
    }];
    let thread = ThreadHandle::start(
        "held-recovery".into(),
        DynModelSession::new(CompactOnceModel { seen: seen_tx }),
    )
    .unwrap();
    thread
        .replace_context(pl_core::thread::ReplaceContext {
            expected_revision: thread.snapshot().context.revision,
            reason: pl_core::thread::ContextReplacementReason::Rebuild,
            records: seed_records,
        })
        .await
        .unwrap();
    thread
        .set_context_preparation(Some(ContextPreparer::new(PausingCompactor {
            entered: entered.clone(),
            proceed: proceed.clone(),
            first_forced: std::sync::atomic::AtomicBool::new(true),
        })))
        .await
        .unwrap();
    let queued = thread
        .submit_input(queued_input("frozen-recovery"), None)
        .await
        .unwrap();
    let running = tokio::spawn({
        let thread = thread.clone();
        async move { thread.run_turn(support::turn("recover-turn")).await }
    });
    tokio::time::timeout(std::time::Duration::from_secs(5), entered.notified())
        .await
        .unwrap();
    let hold = thread.hold_execution().await.unwrap();
    proceed.notify_one();
    tokio::time::timeout(std::time::Duration::from_secs(5), running)
        .await
        .unwrap()
        .unwrap()
        .expect("RestartStep must preserve forced compaction recovery instead of burning recovery budget");
    quiescent(&thread).await;
    let records = seen_rx.try_recv().unwrap();
    assert!(records.iter().any(|id| id == "compacted"));
    assert!(!records.iter().any(|id| id == "input:frozen-recovery"));
    assert_eq!(thread.snapshot().inputs.as_ref(), &[queued]);
    thread.release_execution_hold(&hold).await.unwrap();
    thread.close().await.unwrap();
}

#[tokio::test]
async fn execution_hold_preserves_driver_visibility_blocks_low_level_mutations_and_clears_on_close()
{
    use pl_core::thread::input::InputExecution;

    #[derive(Debug)]
    struct NoopResources;
    impl pl_core::context::ResourceReader for NoopResources {
        async fn read(
            &self,
            _reference: pl_core::context::ResourceReference,
            _cancellation: tokio_util::sync::CancellationToken,
        ) -> Result<Arc<[u8]>, pl_core::context::ResourceReadError> {
            Err(pl_core::context::ResourceReadError::Cancelled)
        }
    }

    let thread = ThreadHandle::start_current("held-guards".into(), None).unwrap();
    thread.drive_pending(input_driver()).await.unwrap();
    let hold = thread.hold_execution().await.unwrap();
    assert!(
        matches!(thread.snapshot().input_execution, InputExecution::Ready),
        "host execution hold must not alias an active driver as user-paused"
    );
    thread.pause_execution().await.unwrap();
    assert!(matches!(
        thread.snapshot().input_execution,
        InputExecution::Paused
    ));

    assert!(matches!(
        thread.set_context_preparation(None).await,
        Err(ThreadError::ExecutionHeld)
    ));
    assert!(matches!(
        thread
            .set_resources(pl_core::context::ResourceAccess::new(NoopResources))
            .await,
        Err(ThreadError::ExecutionHeld)
    ));
    assert!(matches!(
        thread
            .execute_tool("missing".into(), tokio_util::sync::CancellationToken::new())
            .await,
        Err(ThreadError::ExecutionHeld)
    ));

    let mut ephemeral = thread.snapshot();
    ephemeral.clear_ephemeral();
    assert_eq!(ephemeral.execution_hold, None);

    thread.close().await.unwrap();
    assert_eq!(thread.snapshot().execution_hold, None);
    assert!(matches!(
        thread.release_execution_hold(&hold).await,
        Err(ThreadError::Closed)
    ));
}
