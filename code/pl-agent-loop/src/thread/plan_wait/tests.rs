use super::*;
use crate::{
    model::{
        DynModelSession, ModelError, ModelRequest, ModelSession, ModelStepOutput, ModelToolCall,
        PreparedModelCall,
    },
    thread::{
        ModelStepLimit, ThreadHandle, TurnInput,
        inbox::ThreadMessage,
        input::{InputPurpose, ThreadInput},
    },
};
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

struct OnePlan(Vec<ModelToolCall>);

impl ModelSession for OnePlan {
    async fn prepare(&mut self, request: ModelRequest) -> Result<PreparedModelCall, ModelError> {
        let calls = std::mem::take(&mut self.0);
        Ok(PreparedModelCall::new(async move {
            Ok(ModelStepOutput {
                attempt_id: request.attempt_id,
                base_context_revision: request.context.revision,
                tool_calls: calls,
                content: vec![],
                turn_action: Default::default(),
                private_context: None,
                usage: Default::default(),
            })
        }))
    }

    async fn close(&mut self) -> Result<(), ModelError> {
        Ok(())
    }
}

async fn a_wait(input: Value, with_dependent: bool) -> ThreadHandle {
    let call = |id: &str, input: Value| ModelToolCall {
        call_id: id.into(),
        tool_id: "wait".into(),
        arguments: OpaquePayload::new("application/json", 1, input.to_string()).unwrap(),
        presentation_contract: None,
        rejection: None,
    };
    let mut calls = vec![call("wait", input)];
    if with_dependent {
        calls.push(call("dependent", json!({"kind":"delay","durationMs":1})));
    }
    let thread =
        ThreadHandle::start("plan-wait".into(), DynModelSession::new(OnePlan(calls))).unwrap();
    let definition = ToolDefinition::json(
        "wait",
        "Native waiting",
        pl_agent_tool::typed::input_schema_for::<WaitSpec>(),
    )
    .unwrap();
    let prepared = Registration::prepare("wait".into(), OpaquePayload::text("wait")).unwrap();
    thread
        .register_tools(vec![PlanWait::registration(definition, prepared)])
        .await
        .unwrap();
    thread
}

fn run_wait(
    thread: &ThreadHandle,
) -> tokio::task::JoinHandle<Result<crate::thread::TurnCompletion, super::super::ThreadError>> {
    let thread = thread.clone();
    tokio::spawn(async move {
        thread
            .run_turn(TurnInput {
                turn_id: "turn".into(),
                attempt_prefix: "turn".into(),
                content: vec![],
                max_model_steps: ModelStepLimit::Limited(1.try_into().unwrap()),
                cancellation: CancellationToken::new(),
            })
            .await
    })
}

async fn wait_started(thread: &ThreadHandle) {
    let mut snapshots = thread.subscribe();
    tokio::time::timeout(Duration::from_secs(2), async {
        while !snapshots
            .next()
            .await
            .unwrap()
            .tasks
            .values()
            .any(|task| task.call_id == "wait")
        {}
    })
    .await
    .unwrap();
}

async fn result_of(thread: &ThreadHandle, id: &str) -> Value {
    thread
        .effects()
        .await
        .unwrap()
        .into_iter()
        .flat_map(|effect| effect.deliveries.to_vec())
        .find(|delivery| delivery.call_id == id)
        .unwrap()
        .output
        .data()
        .unwrap()
        .clone()
}

async fn send(thread: &ThreadHandle, id: &str, source_id: &str) -> u64 {
    thread
        .send_message(ThreadMessage {
            id: id.into(),
            source_id: source_id.into(),
            kind: crate::context::AgentMessageKind::Unclassified,
            payload: OpaquePayload::text(id),
            context: vec![],
        })
        .await
        .unwrap()
}

#[tokio::test(start_paused = true)]
async fn delay_releases_the_plan_only_when_its_timer_elapses() {
    let thread = a_wait(json!({"kind":"delay","durationMs":5000}), true).await;
    let run = run_wait(&thread);
    wait_started(&thread).await;
    let current = thread
        .capture_current(CancellationToken::new())
        .await
        .unwrap();
    let encoded = serde_json::to_value(&current).unwrap();
    assert_eq!(encoded["state"]["planWait"]["callId"], "wait");
    assert_eq!(encoded["state"]["planWait"]["condition"]["kind"], "delay");
    let until_ms = encoded["state"]["planWait"]["untilMs"].as_i64().unwrap();
    assert!(until_ms > current.saved_at);
    let decoded: super::super::current::ThreadCurrent = serde_json::from_value(encoded).unwrap();
    let restored = ThreadHandle::restore_current(decoded, None).unwrap();
    assert_ne!(restored.runtime_epoch(), thread.runtime_epoch());
    let resumed = restored
        .capture_current(CancellationToken::new())
        .await
        .unwrap();
    let bound = resumed.state.plan_wait.as_ref().unwrap();
    assert_eq!(bound.until_ms, until_ms);
    assert_eq!(
        bound.deadline(until_ms + 1).unwrap(),
        tokio::time::Instant::now()
    );
    restored.close().await.unwrap();
    tokio::time::advance(Duration::from_secs(4)).await;
    assert!(!run.is_finished());
    assert!(
        !thread
            .snapshot()
            .tasks
            .values()
            .any(|task| task.call_id == "dependent")
    );
    run.await.unwrap().unwrap();
    assert_eq!(result_of(&thread, "wait").await["status"], "delay_elapsed");
    assert_eq!(
        result_of(&thread, "dependent").await["status"],
        "delay_elapsed"
    );
    let current = thread
        .capture_current(CancellationToken::new())
        .await
        .unwrap();
    assert!(current.state.plan_wait.is_none());
    thread.close().await.unwrap();
}

#[tokio::test(start_paused = true)]
async fn user_input_interrupts_delay_and_skips_its_dependency_once() {
    let thread = a_wait(json!({"kind":"delay","durationMs":5000}), true).await;
    let run = run_wait(&thread);
    wait_started(&thread).await;
    let input = ThreadInput {
        id: "redirect".into(),
        purpose: InputPurpose::Message,
        payload: OpaquePayload::text("skip timer"),
        context: vec![],
    };
    thread.submit_input(input, None).await.unwrap();
    run.await.unwrap().unwrap();
    assert_eq!(
        result_of(&thread, "wait").await["status"],
        "interrupted_by_input"
    );
    assert_eq!(result_of(&thread, "dependent").await["status"], "skipped");
    tokio::time::advance(Duration::from_secs(6)).await;
    let outcomes = thread
        .effects()
        .await
        .unwrap()
        .into_iter()
        .flat_map(|effect| effect.deliveries.to_vec())
        .filter(|delivery| matches!(delivery.call_id.as_str(), "wait" | "dependent"))
        .count();
    assert_eq!(outcomes, 2);
    thread.close().await.unwrap();
}

#[tokio::test(start_paused = true)]
async fn inbox_wait_uses_a_matching_event_or_reports_an_expired_cursor() {
    for expired in [false, true] {
        let thread = a_wait(
            json!({
                "kind":"event","source":"inbox","afterCursor":0,"match":{"sourceId":"wanted"}
            }),
            false,
        )
        .await;
        if expired {
            send(&thread, "before-wait", "wanted").await;
        }
        let run = run_wait(&thread);
        if !expired {
            wait_started(&thread).await;
            send(&thread, "other-event", "other").await;
            assert!(!run.is_finished());
            let cursor = send(&thread, "matching-event", "wanted").await;
            run.await.unwrap().unwrap();
            assert_eq!(result_of(&thread, "wait").await["eventCursor"], cursor);
            assert_eq!(result_of(&thread, "wait").await["status"], "event_received");
        } else {
            run.await.unwrap().unwrap();
            assert_eq!(
                result_of(&thread, "wait").await["status"],
                "event_source_gap"
            );
        }
        thread.close().await.unwrap();
    }
}
