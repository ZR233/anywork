use crate::support;
use crate::tool_support::prepare_text;

use std::{
    sync::{
        Arc, LazyLock, Mutex,
        atomic::{AtomicU64, AtomicUsize, Ordering},
    },
    time::Duration,
};

use any_agent::{
    context::OpaquePayload,
    model::{DynModelSession, ModelError, ModelRequest, ModelSession, PreparedModelCall},
    thread::{
        AgentHost, HistoryExport, StepInput, ThreadSnapshot,
        history_sink::{StorageSignal, ThreadPersistenceLink},
        interactions::{
            InteractionRequest, InteractionResolution, InteractionResponse, InteractionState,
        },
        permissions::{PermissionDecision, PermissionResolution, PermissionState},
    },
    tool::{
        ToolOutput,
        opaque::{CallContext, RuntimeTool, ToolError},
    },
};
use tokio_util::sync::CancellationToken;

use support::{ScriptedModel, response, text, turn};

#[derive(Debug, Clone, Default)]
struct Capture {
    transfers: Arc<Mutex<Vec<Arc<HistoryExport>>>>,
    durable: Arc<AtomicU64>,
    signal: Arc<Mutex<Option<tokio::sync::watch::Sender<StorageSignal>>>>,
    provider_calls: Arc<AtomicUsize>,
}

impl Capture {
    fn link(&self) -> ThreadPersistenceLink {
        let (link, mut commits, signal) = ThreadPersistenceLink::channel();
        *self.signal.lock().unwrap() = Some(signal.clone());
        let transfers = Arc::clone(&self.transfers);
        let durable = Arc::clone(&self.durable);
        tokio::spawn(async move {
            while let Some(write) = commits.recv().await {
                transfers.lock().unwrap().push(write);
                let d = durable.load(Ordering::SeqCst);
                signal.send_modify(|s: &mut StorageSignal| {
                    s.durable_sequence = d;
                });
            }
        });
        link
    }

    fn set_durable(&self, seq: u64) {
        self.durable.store(seq, Ordering::SeqCst);
        if let Some(signal) = self.signal.lock().unwrap().as_ref() {
            signal.send_modify(|s| {
                s.durable_sequence = s.durable_sequence.max(seq);
            });
        }
    }

    async fn wait_sequence(&self, sequence: u64) -> Arc<HistoryExport> {
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                if let Some(last) = self.transfers.lock().unwrap().last().cloned()
                    && last.effect.sequence >= sequence
                {
                    return last;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("capture did not receive committed sequence")
    }
}

fn question(id: &str) -> InteractionRequest {
    InteractionRequest {
        id: id.into(),
        turn_id: "question-turn".into(),
        payload: OpaquePayload::text(format!("question {id}")),
    }
}

fn answer(id: &str) -> InteractionResolution {
    InteractionResolution {
        id: id.into(),
        expected_revision: 1,
        continuation: None,
        response: InteractionResponse {
            payload: OpaquePayload::text("answered"),
            context: vec![text("the answer")],
        },
        mutations: vec![],
    }
}

async fn observe(
    thread: &AgentHost,
    predicate: impl Fn(&ThreadSnapshot) -> bool,
) -> ThreadSnapshot {
    tokio::time::timeout(Duration::from_secs(10), async {
        let mut stream = thread.subscribe();
        loop {
            let snapshot = stream.next().await.expect("owner is still available");
            if predicate(&snapshot) {
                return snapshot;
            }
        }
    })
    .await
    .expect("owner reaches the controlled boundary")
}

#[tokio::test]
async fn resolved_transfer_and_resident_are_distinct_cuts_and_restart_keeps_the_resident_version() {
    let thread = crate::support::start_current("collection".into(), None)
        .await
        .unwrap();
    let capture = Capture::default();
    thread.attach_history(capture.link()).await.unwrap();
    assert_eq!(thread.snapshot().interaction_collection_revision, 0);
    thread.request_interaction(question("a")).await.unwrap();
    assert_eq!(thread.snapshot().interaction_collection_revision, 1);
    thread.request_interaction(question("b")).await.unwrap();
    assert_eq!(thread.snapshot().interaction_collection_revision, 2);
    let pending_b = thread.snapshot().interactions["b"].clone();
    thread.request_interaction(question("b")).await.unwrap();
    assert_eq!(thread.snapshot().interaction_collection_revision, 2);

    thread.resolve_interaction(answer("a")).await.unwrap();
    let transfer = capture
        .wait_sequence(thread.snapshot().commit_sequence)
        .await;
    assert_eq!(transfer.state.interaction_collection_revision, 3);
    assert!(matches!(
        transfer.state.interactions["a"].state,
        InteractionState::Resolved(_)
    ));
    let resident = thread.snapshot();
    assert_eq!(resident.interaction_collection_revision, 4);
    assert!(!resident.interactions.contains_key("a"));
    assert_eq!(resident.interactions["b"], pending_b);
    let mut restart_state = transfer.state.clone();
    restart_state.retain_live_facts().unwrap();
    assert_eq!(restart_state.interaction_collection_revision, 4);
    assert_eq!(restart_state.interactions, resident.interactions);
    let mut idempotent_state = restart_state.clone();
    idempotent_state.retain_live_facts().unwrap();
    assert_eq!(
        serde_json::to_value(idempotent_state).unwrap(),
        serde_json::to_value(&restart_state).unwrap()
    );

    thread.resolve_interaction(answer("a")).await.unwrap();
    assert_eq!(thread.snapshot().interaction_collection_revision, 4);
    capture.set_durable(thread.snapshot().commit_sequence);
    assert_eq!(thread.snapshot().interaction_collection_revision, 4);
    let current = thread
        .capture_current(CancellationToken::new())
        .await
        .unwrap();
    thread.close().await.unwrap();
    let reopened = crate::support::restore_current(
        serde_json::from_slice(&serde_json::to_vec(&current).unwrap()).unwrap(),
        None,
    )
    .await
    .unwrap();
    assert_eq!(reopened.snapshot().interactions["b"], pending_b);
    reopened.close().await.unwrap();
}

struct Streaming {
    progress: tokio::sync::mpsc::UnboundedSender<any_agent::model::ModelProgressSender>,
    release: CancellationToken,
}

impl ModelSession for Streaming {
    async fn prepare(&mut self, request: ModelRequest) -> Result<PreparedModelCall, ModelError> {
        let sender = self.progress.clone();
        let release = self.release.clone();
        Ok(PreparedModelCall::new(async move {
            sender.send(request.progress.clone().unwrap()).unwrap();
            release.cancelled().await;
            let mut output = response(&request, vec![]);
            output.usage.output_tokens = Some(17);
            Ok(output)
        }))
    }

    async fn close(&mut self) -> Result<(), ModelError> {
        Ok(())
    }
}

#[tokio::test]
async fn token_observations_terminal_usage_and_durable_ack_keep_the_resource_version() {
    let (sender, mut receiver) = tokio::sync::mpsc::unbounded_channel();
    let release = CancellationToken::new();
    let thread = crate::support::start(
        "tokens".into(),
        DynModelSession::new(Streaming {
            progress: sender,
            release: release.clone(),
        }),
    )
    .await
    .unwrap();
    let capture = Capture::default();
    thread.attach_history(capture.link()).await.unwrap();
    thread.request_interaction(question("a")).await.unwrap();
    thread.resolve_interaction(answer("a")).await.unwrap();
    capture
        .wait_sequence(thread.snapshot().commit_sequence)
        .await;
    let first_model_transfer = capture.transfers.lock().unwrap().len();
    let step = {
        let thread = thread.clone();
        tokio::spawn(async move { thread.run_turn(turn("token-turn")).await })
    };
    let progress = tokio::time::timeout(Duration::from_secs(10), receiver.recv())
        .await
        .unwrap()
        .unwrap();
    let before = thread.snapshot();
    progress.observe_usage(Some(11), Some(23));
    let live = observe(&thread, |snapshot| {
        snapshot.model_progress.as_ref().is_some_and(|active| {
            active
                .progress
                .usage_observation()
                .is_some_and(|usage| usage.completion_tokens == Some(11))
        })
    })
    .await;
    assert!(live.observation_revision > before.observation_revision);
    assert_eq!(live.interaction_collection_revision, 3);
    release.cancel();
    step.await.unwrap().unwrap();
    assert_eq!(thread.snapshot().interaction_collection_revision, 3);
    capture.set_durable(thread.snapshot().commit_sequence);
    thread.flush().await.unwrap();
    assert!(thread.snapshot().persistence.durable_sequence >= live.commit_sequence);
    assert_eq!(thread.snapshot().interaction_collection_revision, 3);
    assert!(
        capture
            .transfers
            .lock()
            .unwrap()
            .iter()
            .skip(first_model_transfer)
            .all(|export| export.state.interaction_collection_revision == 3)
    );
    thread.close().await.unwrap();
}

#[derive(Debug)]
struct ControlledTool {
    permission: bool,
    release: CancellationToken,
    executions: Arc<AtomicUsize>,
}

impl pl_agent_tool::Tool for ControlledTool {
    type Input = OpaquePayload;
    type Context = CallContext;
    type Output = ToolOutput;
    type Error = ToolError;

    fn definition(&self) -> &pl_agent_tool::ToolDefinition {
        static DEFINITION: LazyLock<pl_agent_tool::ToolDefinition> = LazyLock::new(|| {
            pl_agent_tool::ToolDefinition::text("controlled", "Controlled collection test tool")
                .unwrap()
        });
        &DEFINITION
    }

    async fn execute(
        &self,
        _: OpaquePayload,
        context: CallContext,
    ) -> Result<ToolOutput, ToolError> {
        self.executions.fetch_add(1, Ordering::SeqCst);
        if self.permission {
            context
                .tasks
                .as_ref()
                .unwrap()
                .request_execution_permission(
                    OpaquePayload::text("allow?"),
                    context.cancellation.clone(),
                )
                .await
                .map_err(ToolError::new)?;
        }
        self.release.cancelled().await;
        let output = ToolOutput::from_data(
            serde_json::Value::String("original result".into()),
            vec![text("done")],
        );
        let output = if self.permission {
            output
        } else {
            output.with_interaction(OpaquePayload::text("original question"))
        };
        Ok(output)
    }
}

struct CountingModel {
    inner: ScriptedModel,
    executed: Arc<AtomicUsize>,
}

impl ModelSession for CountingModel {
    async fn prepare(&mut self, request: ModelRequest) -> Result<PreparedModelCall, ModelError> {
        let prepared = self.inner.prepare(request).await?;
        let executed = self.executed.clone();
        Ok(PreparedModelCall::new(async move {
            executed.fetch_add(1, Ordering::SeqCst);
            prepared.execute().await
        }))
    }

    async fn close(&mut self) -> Result<(), ModelError> {
        self.inner.close().await
    }
}

async fn tool_thread() -> (AgentHost, CancellationToken, Arc<AtomicUsize>, Capture) {
    let (model, _) = ScriptedModel::new(&["controlled"]);
    let capture = Capture::default();
    let model = CountingModel {
        inner: model,
        executed: capture.provider_calls.clone(),
    };
    let thread = crate::support::start("tool".into(), DynModelSession::new(model))
        .await
        .unwrap();
    let release = CancellationToken::new();
    let executions = Arc::new(AtomicUsize::new(0));
    thread.attach_history(capture.link()).await.unwrap();
    thread
        .register_tools(crate::native_program::controls(vec![
            prepare_text("controlled", "controlled")
                .unwrap()
                .attach(RuntimeTool::new(ControlledTool {
                    permission: true,
                    release: release.clone(),
                    executions: executions.clone(),
                })),
        ]))
        .await
        .unwrap();
    thread
        .step(StepInput {
            turn_id: "tool-turn".into(),
            attempt_id: "tool-attempt".into(),
            content: vec![text("run")],
            cancellation: CancellationToken::new(),
        })
        .await
        .unwrap();
    (thread, release, executions, capture)
}

#[tokio::test]
async fn permission_record_changes_and_actual_task_pruning_advance_the_joint_collection() {
    let (thread, release, _, capture) = tool_thread().await;
    let pending = observe(&thread, |snapshot| !snapshot.permissions.is_empty()).await;
    assert_eq!(pending.interaction_collection_revision, 1);
    let resolution = PermissionResolution {
        id: pending.permissions.keys().next().unwrap().clone(),
        expected_revision: 1,
        decision: PermissionDecision::Allow,
        payload: Some(OpaquePayload::text("approved")),
    };
    thread
        .resolve_execution_permission(resolution.clone())
        .await
        .unwrap();
    let allowed = thread.snapshot();
    assert_eq!(allowed.interaction_collection_revision, 2);
    assert_eq!(
        allowed.permissions[&resolution.id].state,
        PermissionState::Allowed
    );
    thread
        .resolve_execution_permission(resolution)
        .await
        .unwrap();
    assert_eq!(thread.snapshot().interaction_collection_revision, 2);
    release.cancel();
    thread
        .wait_task("task:tool-turn-controlled", CancellationToken::new())
        .await
        .unwrap();
    let transfer = capture
        .wait_sequence(thread.snapshot().commit_sequence)
        .await;
    assert_eq!(transfer.state.interaction_collection_revision, 3);
    assert_eq!(thread.snapshot().interaction_collection_revision, 3);
    assert!(thread.snapshot().permissions.is_empty());
    let mut current_state = transfer.state.clone();
    current_state.retain_live_facts().unwrap();
    assert_eq!(current_state.interaction_collection_revision, 3);
    let mut again = current_state.clone();
    again.retain_live_facts().unwrap();
    assert_eq!(again.interaction_collection_revision, 3);
    thread.close().await.unwrap();
}
