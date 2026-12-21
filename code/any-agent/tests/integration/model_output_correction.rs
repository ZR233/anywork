//! Batch admission, bounded recovery and historical facts through the public Thread API.
use crate::support;
use crate::tool_support;
use crate::tool_support::prepare_text;

use any_agent::{
    context::{ContextContent, ContextSource, OpaquePayload},
    model::{
        DynModelSession, ModelError, ModelRequest, ModelSession, ModelStepOutput, ModelToolCall,
        ModelToolCallRejection, PreparedModelCall,
    },
    thread::{
        AgentHost, AttemptOutcome, ModelOutputViolation, ModelStepLimit, ThreadError,
        context_preparation::{
            ContextPreparation, ContextPreparationHook, ContextPreparationRequest, ContextPreparer,
        },
    },
};
use pretty_assertions::assert_eq;
use std::{
    collections::VecDeque,
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
};
use tokio_util::sync::CancellationToken;

struct GatedResponse {
    gate_preparation: bool,
    calls: Vec<ModelToolCall>,
    started: Arc<tokio::sync::Notify>,
    release: Arc<tokio::sync::Notify>,
    requests: Arc<AtomicUsize>,
    returned: Arc<Mutex<Option<ModelStepOutput>>>,
}

impl ModelSession for GatedResponse {
    async fn prepare(&mut self, request: ModelRequest) -> Result<PreparedModelCall, ModelError> {
        let first = self.requests.fetch_add(1, Ordering::SeqCst) == 0;
        let calls = if first { self.calls.clone() } else { vec![] };
        let started = self.started.clone();
        let release = self.release.clone();
        let returned = self.returned.clone();
        let gate_preparation = self.gate_preparation;
        if first && gate_preparation {
            started.notify_one();
            release.notified().await;
        }
        Ok(PreparedModelCall::new(async move {
            if first && !gate_preparation {
                started.notify_one();
                release.notified().await;
            }
            let mut output = support::response(&request, calls);
            output.content = vec![support::text(
                "real provider response after authorization change",
            )];
            output.private_context = Some(OpaquePayload::text("uncommitted provider continuation"));
            output.usage.input_tokens = Some(13);
            output.usage.output_tokens = Some(7);
            if first {
                *returned.lock().unwrap() = Some(output.clone());
            }
            Ok(output)
        }))
    }

    async fn close(&mut self) -> Result<(), ModelError> {
        Ok(())
    }
}

async fn authorization_change_during_response(rejected: ModelToolCall, revoke: bool) {
    let started = Arc::new(tokio::sync::Notify::new());
    let release = Arc::new(tokio::sync::Notify::new());
    let requests = Arc::new(AtomicUsize::new(0));
    let returned = Arc::new(Mutex::new(None));
    let calls = vec![rejected, call("valid-sibling", "run_code", None)];
    let log = Arc::new(Mutex::new(Vec::new()));
    let thread = crate::support::start(
        "authorization-change".into(),
        DynModelSession::new(GatedResponse {
            gate_preparation: false,
            calls: calls.clone(),
            started: started.clone(),
            release: release.clone(),
            requests: requests.clone(),
            returned: returned.clone(),
        }),
    )
    .await
    .unwrap();
    let authority = any_agent::tool::opaque::ToolAuthorization::unique();
    thread
        .register_tools(crate::native_program::controls(vec![
            tool_support::recording_program(&log).with_authorization(authority.clone()),
        ]))
        .await
        .unwrap();
    let runner = {
        let thread = thread.clone();
        tokio::spawn(async move { thread.run_turn(support::turn("authorization-change")).await })
    };
    started.notified().await;
    if revoke {
        authority.revoke();
        thread
            .register_tools(crate::native_program::controls(Vec::new()))
            .await
            .unwrap();
    }
    release.notify_one();
    let result = runner.await.unwrap();
    let result = result.unwrap();
    assert_eq!(result.model_steps, requests.load(Ordering::SeqCst) as u32);
    assert!(result.model_steps >= 2);
    assert_eq!(log.lock().unwrap().len(), usize::from(!revoke));
    let effects = thread.effects().await.unwrap();
    let output = effects
        .iter()
        .find_map(|effect| match &effect.attempt.as_ref()?.outcome {
            AttemptOutcome::Committed(output) if !output.tool_calls.is_empty() => Some(output),
            _ => None,
        })
        .unwrap();
    assert_eq!(output.tool_calls, calls);
    assert_eq!(output.usage.input_tokens, Some(13));
    assert_eq!(output.usage.output_tokens, Some(7));
    assert_eq!(
        serde_json::to_value(output).unwrap(),
        serde_json::to_value(returned.lock().unwrap().as_ref().unwrap()).unwrap()
    );
    for call in calls {
        assert_eq!(thread.snapshot().context.records.iter().filter(|r| matches!(&r.source, ContextSource::ToolResult { call_id, .. } if call_id == &call.call_id)).count(), 1);
    }
    thread.close().await.unwrap();
}

#[tokio::test]
async fn parent_and_guard_revocation_deliver_call_failure_and_continue() {
    use any_agent::tool::opaque::ToolAuthorization;
    for revoke_guard in [false, true] {
        let parent = ToolAuthorization::unique();
        let guard = ToolAuthorization::unique();
        let authorization = parent.scoped(7).guarded_by(&guard);
        let same_identity = authorization.clone();
        let started = Arc::new(tokio::sync::Notify::new());
        let release = Arc::new(tokio::sync::Notify::new());
        let log = Arc::new(Mutex::new(Vec::new()));
        let thread = crate::support::start(
            "revoked-frozen".into(),
            DynModelSession::new(GatedResponse {
                gate_preparation: false,
                calls: vec![call("never-executed", "record", None)],
                started: started.clone(),
                release: release.clone(),
                requests: Arc::new(AtomicUsize::new(0)),
                returned: Arc::new(Mutex::new(None)),
            }),
        )
        .await
        .unwrap();
        thread
            .register_tools(crate::native_program::controls(vec![
                tool_support::tool("record", &log).with_authorization(authorization.clone()),
            ]))
            .await
            .unwrap();
        let runner = {
            let thread = thread.clone();
            tokio::spawn(async move { thread.run_turn(support::turn("revoked-frozen")).await })
        };
        started.notified().await;
        if revoke_guard {
            guard.revoke();
        } else {
            parent.revoke();
        }
        assert_eq!(authorization, same_identity);
        assert!(!authorization.is_active());
        release.notify_one();
        assert_eq!(runner.await.unwrap().unwrap().model_steps, 2);
        assert!(log.lock().unwrap().is_empty());
        let snapshot = thread.snapshot();
        let effects = thread.effects().await.unwrap();
        let delivery = effects
            .iter()
            .flat_map(|e| e.deliveries.iter())
            .find(|d| d.call_id == "never-executed")
            .unwrap();
        assert!(
            matches!(&delivery.outcome, any_agent::thread::ToolOutcome::Failed(error)
            if matches!(error.source.downcast_ref::<ThreadError>(), Some(ThreadError::ToolPermissionRevoked)))
        );
        assert!(snapshot.context.records.iter().any(|r| matches!(&r.source,
            ContextSource::ToolResult { call_id, .. } if call_id == "never-executed")));
        thread.close().await.unwrap();
    }
}

#[tokio::test]
async fn revoked_program_and_unknown_name_get_paired_without_execution() {
    authorization_change_during_response(unknown("unknown"), true).await;
}

#[tokio::test]
async fn catalog_removal_only_denies_the_affected_call() {
    for (call_removed_tool, gate_preparation) in
        [(false, false), (true, false), (false, true), (true, true)]
    {
        let started = Arc::new(tokio::sync::Notify::new());
        let release = Arc::new(tokio::sync::Notify::new());
        let requests = Arc::new(AtomicUsize::new(0));
        let log = Arc::new(Mutex::new(Vec::new()));
        let mut calls = vec![support::program_call(call("healthy-call", "record", None))];
        if call_removed_tool {
            calls.insert(
                0,
                support::program_call(call("removed-call", "query", None)),
            );
        }
        let thread = crate::support::start(
            "catalog-removal".into(),
            DynModelSession::new(GatedResponse {
                gate_preparation,
                calls,
                started: started.clone(),
                release: release.clone(),
                requests: requests.clone(),
                returned: Arc::new(Mutex::new(None)),
            }),
        )
        .await
        .unwrap();
        thread
            .register_tools(crate::native_program::controls(vec![
                tool_support::tool("record", &log),
                tool_support::tool("query", &log),
            ]))
            .await
            .unwrap();
        let runner = {
            let thread = thread.clone();
            tokio::spawn(async move { thread.run_turn(support::turn("catalog-removal")).await })
        };
        started.notified().await;
        thread
            .register_tools(crate::native_program::controls(vec![tool_support::tool(
                "record", &log,
            )]))
            .await
            .unwrap();
        release.notify_one();
        assert!(runner.await.unwrap().unwrap().model_steps >= 2);
        assert_eq!(log.lock().unwrap().len(), 1);
        let effects = thread.effects().await.unwrap();
        let deliveries = effects
            .iter()
            .flat_map(|effect| effect.deliveries.iter())
            .collect::<Vec<_>>();
        if call_removed_tool {
            assert!(deliveries.iter().any(|d| d.call_id == "removed-call"
                && matches!(&d.outcome, any_agent::thread::ToolOutcome::Failed(error)
                    if matches!(error.source.downcast_ref::<ThreadError>(), Some(ThreadError::ToolPermissionRevoked)))));
        }
        thread.close().await.unwrap();
    }
}

#[derive(Debug)]
struct FailingDuringStop {
    entered: Arc<tokio::sync::Notify>,
    wait_for_stop: bool,
}

impl pl_agent_tool::Tool for FailingDuringStop {
    type Input = OpaquePayload;
    type Context = any_agent::tool::opaque::CallContext;
    type Output = any_agent::tool::ToolOutput;
    type Error = any_agent::tool::opaque::ToolError;

    fn definition(&self) -> &pl_agent_tool::ToolDefinition {
        crate::native_program::definition()
    }

    async fn execute(
        &self,
        _: OpaquePayload,
        context: Self::Context,
    ) -> Result<Self::Output, Self::Error> {
        self.entered.notify_one();
        if self.wait_for_stop {
            context.cancellation.cancelled().await;
        }
        Err(Self::Error::new(std::io::Error::other(
            "language server disconnected",
        )))
    }
}

#[tokio::test]
async fn tool_error_during_interrupt_does_not_poison_input_driver() {
    let entered = Arc::new(tokio::sync::Notify::new());
    let (thread, _, _) = start(vec![vec![call("failing", "run_code", None)], vec![]], None).await;
    thread
        .register_tools(crate::native_program::controls(vec![
            crate::native_program::program(FailingDuringStop {
                entered: entered.clone(),
                wait_for_stop: true,
            }),
        ]))
        .await
        .unwrap();
    thread
        .drive_pending(any_agent::thread::input::InputDriverOptions {
            max_model_steps: ModelStepLimit::Unlimited,
        })
        .await
        .unwrap();
    let runner = {
        let thread = thread.clone();
        tokio::spawn(async move { thread.run_turn(support::turn("stop-error")).await })
    };
    tokio::time::timeout(std::time::Duration::from_secs(5), entered.notified())
        .await
        .unwrap();
    assert!(
        thread
            .cancel_running_turn("stop-error".into())
            .await
            .unwrap()
    );
    assert!(matches!(
        tokio::time::timeout(std::time::Duration::from_secs(5), runner)
            .await
            .unwrap()
            .unwrap(),
        Err(ThreadError::Cancelled)
    ));
    assert!(matches!(
        thread.snapshot().input_execution,
        any_agent::thread::input::InputExecution::Ready
    ));
    assert_eq!(
        thread
            .run_turn(support::turn("after-stop"))
            .await
            .unwrap()
            .model_steps,
        1
    );
    thread.close().await.unwrap();
}

#[tokio::test]
async fn tool_internal_error_is_delivered_before_next_model_request() {
    let (model, requests) = support::ScriptedModel::new(&["query"]);
    let thread = crate::support::start("internal-error".into(), DynModelSession::new(model))
        .await
        .unwrap();
    thread
        .register_tools(crate::native_program::controls(vec![
            prepare_text("query", "query").unwrap().attach(
                any_agent::tool::opaque::RuntimeTool::new(FailingDuringStop {
                    entered: Default::default(),
                    wait_for_stop: false,
                }),
            ),
        ]))
        .await
        .unwrap();
    assert_eq!(
        thread
            .run_turn(support::turn("internal-error"))
            .await
            .unwrap()
            .model_steps,
        2
    );
    assert!(requests.lock().unwrap()[1].records.iter().any(|record| {
        matches!(&record.source, ContextSource::AgentMessage { source_id, .. } if source_id == "task:internal-error-query")
            && record.content.iter().any(|content| matches!(content, ContextContent::Text { text } if text.contains("language server disconnected")))
    }));
    thread.close().await.unwrap();
}

#[tokio::test]
async fn revoked_program_and_invalid_arguments_get_paired_without_execution() {
    authorization_change_during_response(invalid("invalid"), true).await;
}

#[tokio::test]
async fn unknown_call_does_not_discard_an_authorized_program() {
    authorization_change_during_response(unknown("unknown"), false).await;
}

struct Sequence {
    batches: VecDeque<Vec<ModelToolCall>>,
    requests: Arc<Mutex<Vec<ModelRequest>>>,
    cancel: Option<CancellationToken>,
}
impl ModelSession for Sequence {
    async fn prepare(&mut self, request: ModelRequest) -> Result<PreparedModelCall, ModelError> {
        self.requests.lock().unwrap().push(request.clone());
        let calls = self
            .batches
            .pop_front()
            .expect("unexpected extra model request");
        let cancel = self.cancel.clone();
        Ok(PreparedModelCall::new(async move {
            if let Some(token) = cancel {
                token.cancel();
            }
            let mut output = support::response(&request, calls);
            output.private_context = Some(OpaquePayload::text(request.attempt_id.as_str()));
            output.usage.output_tokens = Some(7);
            Ok(output)
        }))
    }
    async fn close(&mut self) -> Result<(), ModelError> {
        Ok(())
    }
}

fn call(id: &str, tool: &str, rejection: Option<ModelToolCallRejection>) -> ModelToolCall {
    ModelToolCall {
        presentation_contract: None,
        call_id: id.into(),
        tool_id: tool.into(),
        arguments: OpaquePayload::text(" raw arguments\n"),
        rejection,
    }
}
fn unknown(id: &str) -> ModelToolCall {
    // A rejected name can equal a registered stable ID, but it still cannot execute.
    call(
        id,
        "wire-unknown",
        Some(ModelToolCallRejection::UnknownTool {
            name: "record".into(),
        }),
    )
}
fn invalid(id: &str) -> ModelToolCall {
    call(
        id,
        "run_code",
        Some(ModelToolCallRejection::InvalidArguments {
            name: "wire-record".into(),
            reason: "missing field `input`".into(),
        }),
    )
}
async fn start(
    batches: Vec<Vec<ModelToolCall>>,
    cancel: Option<CancellationToken>,
) -> (
    AgentHost,
    Arc<Mutex<Vec<ModelRequest>>>,
    Arc<Mutex<Vec<String>>>,
) {
    let requests = Arc::new(Mutex::new(Vec::new()));
    let log = Arc::new(Mutex::new(Vec::new()));
    let thread = crate::support::start(
        "correction".into(),
        DynModelSession::new(Sequence {
            batches: batches.into(),
            requests: requests.clone(),
            cancel,
        }),
    )
    .await
    .unwrap();
    thread
        .register_tools(crate::native_program::controls(vec![
            tool_support::tool("record", &log),
            tool_support::tool("hidden", &log),
        ]))
        .await
        .unwrap();
    (thread, requests, log)
}

#[derive(Debug)]
struct RestrictCorrections {
    cancel: bool,
}
impl ContextPreparationHook for RestrictCorrections {
    async fn before_step(&self, request: ContextPreparationRequest) -> ContextPreparation {
        let correcting = request.model.context.records.iter().any(|record| {
            matches!(&record.source, ContextSource::ToolResult { call_id, .. } if call_id == "bad")
        });
        if correcting && self.cancel {
            request.model.cancellation.cancel();
        }
        ContextPreparation::Prepared {
            inputs: Default::default(),
            instruction_binding: None,
            rejected_mutations: vec![],
            replacement: None,
            facts: vec![],
            mutations: vec![],
            excluded_tool_ids: if correcting {
                vec!["hidden".into()]
            } else {
                vec![]
            },
        }
    }
}

#[tokio::test]
async fn rejected_calls_preserve_response_facts_and_pair_before_the_next_step() {
    let first = vec![unknown("unknown"), call("not-executed", "record", None)];
    let second = vec![invalid("invalid")];
    let (thread, requests, log) = start(vec![first.clone(), second.clone(), vec![]], None).await;
    assert_eq!(
        thread
            .run_turn(support::turn("paired-rejections"))
            .await
            .unwrap()
            .model_steps,
        3
    );
    assert!(log.lock().unwrap().is_empty());
    let effects = thread.effects().await.unwrap();
    let outputs: Vec<_> = effects
        .iter()
        .filter_map(|effect| match &effect.attempt.as_ref()?.outcome {
            AttemptOutcome::Committed(output) => Some(output),
            _ => None,
        })
        .collect();
    for (output, expected) in outputs.iter().zip([first, second]) {
        assert_eq!(output.tool_calls, expected);
        assert_eq!(output.usage.output_tokens, Some(7));
        let decoded: ModelStepOutput =
            serde_json::from_value(serde_json::to_value(output).unwrap()).unwrap();
        assert_eq!(decoded.tool_calls, output.tool_calls);
    }
    {
        let requests = requests.lock().unwrap();
        assert_eq!(requests.len(), 3);
        for (request, previous) in requests[1..].iter().zip(outputs) {
            assert_eq!(
                request.committed_private_context,
                Some(OpaquePayload::text(previous.attempt_id.clone()))
            );
            for call in &previous.tool_calls {
                let result = request.context.records.iter().find(|record| matches!(&record.source, ContextSource::ToolResult { call_id, .. } if call_id == &call.call_id)).unwrap();
                let value = result.tool_data.as_value().unwrap();
                assert_eq!(value["notStarted"], true);
                if matches!(
                    &call.rejection,
                    Some(ModelToolCallRejection::InvalidArguments { .. })
                ) {
                    assert_eq!(value["error"]["code"], "invalid_argument");
                    assert!(
                        value["error"]["message"]
                            .as_str()
                            .unwrap()
                            .contains("missing field `input`")
                    );
                }
            }
        }
    }
    thread.close().await.unwrap();
}

#[tokio::test]
async fn cancellation_during_correction_preparation_prevents_model_dispatch() {
    let (thread, requests, log) = start(vec![vec![unknown("bad")]], None).await;
    thread
        .set_context_preparation(Some(ContextPreparer::new(RestrictCorrections {
            cancel: true,
        })))
        .await
        .unwrap();
    assert!(matches!(
        thread.run_turn(support::turn("cancel-correction")).await,
        Err(ThreadError::Cancelled)
    ));
    assert_eq!(requests.lock().unwrap().len(), 1);
    assert!(log.lock().unwrap().is_empty());
    thread.close().await.unwrap();
}

#[tokio::test]
async fn identity_errors_cannot_be_hidden_by_recoverable_calls() {
    for (batch, expected) in [
        (
            vec![unknown("bad"), call("", "record", None)],
            ModelOutputViolation::EmptyCallIdentity,
        ),
        (
            vec![unknown("same"), call("same", "record", None)],
            ModelOutputViolation::DuplicateCallIdentity {
                call_id: "same".into(),
            },
        ),
    ] {
        let (thread, requests, log) = start(vec![batch], None).await;
        assert!(matches!(thread.run_turn(support::turn("hard-error")).await,
            Err(ThreadError::ModelOutput(reason)) if reason == expected));
        assert_eq!(requests.lock().unwrap().len(), 1);
        assert!(log.lock().unwrap().is_empty());
        thread.close().await.unwrap();
    }
}

#[tokio::test]
async fn legacy_rejection_decodes_and_missing_registration_still_gets_a_result() {
    let legacy_call = serde_json::json!({
        "callId": "old-call", "toolId": "",
        "arguments": OpaquePayload::new("pl.model.invalid-call", 1, " original ").unwrap(),
    });
    let decoded: ModelToolCall = serde_json::from_value(legacy_call.clone()).unwrap();
    assert_eq!(decoded.rejection, None);
    assert_eq!(serde_json::to_value(&decoded).unwrap(), legacy_call);
    let (thread, requests, log) = start(
        vec![
            vec![call("unregistered-call", "unregistered", None)],
            vec![],
        ],
        None,
    )
    .await;
    assert_eq!(
        thread
            .run_turn(support::turn("legacy"))
            .await
            .unwrap()
            .model_steps,
        2
    );
    assert_eq!(requests.lock().unwrap().len(), 2);
    assert!(log.lock().unwrap().is_empty());
    assert!(
        thread
            .effects()
            .await
            .unwrap()
            .iter()
            .flat_map(|effect| effect.deliveries.iter())
            .any(|delivery| delivery.call_id == "unregistered-call"
                && delivery.output.data().unwrap()["notStarted"] == true)
    );
    thread.close().await.unwrap();
}

#[tokio::test]
async fn step_budget_and_cancellation_stop_correction_before_another_request() {
    for cancel in [false, true] {
        let token = CancellationToken::new();
        let (thread, requests, log) =
            start(vec![vec![unknown("bad")]], cancel.then(|| token.clone())).await;
        let mut input = support::turn("bounded");
        input.cancellation = token;
        if !cancel {
            input.max_model_steps = ModelStepLimit::Limited(1.try_into().unwrap());
        }
        let result = thread.run_turn(input).await;
        if cancel {
            assert!(matches!(result, Err(ThreadError::Cancelled)));
        } else {
            assert_eq!(result.unwrap().outcome, any_agent::TurnOutcome::StepLimit);
        }
        assert_eq!(requests.lock().unwrap().len(), 1);
        assert!(log.lock().unwrap().is_empty());
        thread.close().await.unwrap();
    }
}
