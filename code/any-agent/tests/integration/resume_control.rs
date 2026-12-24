use crate::preparation;
use crate::support;

use any_agent::{
    context::{ContextSnapshot, ContextSource},
    model::{
        DynModelSession, ModelError, ModelRequest, ModelSession, ModelToolCall, PreparedModelCall,
    },
    thread::{
        AgentHost, ContinuationDisposition, ContinuationRead, ModelStepLimit, ResumeRequest,
        ThreadError, TurnOutcome, input::InputDriverOptions,
    },
};
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicUsize, Ordering},
};

struct ContinuingModel {
    requests: Arc<Mutex<Vec<ContextSnapshot>>>,
    calls: Arc<AtomicUsize>,
}
impl ModelSession for ContinuingModel {
    async fn prepare(&mut self, request: ModelRequest) -> Result<PreparedModelCall, ModelError> {
        self.requests.lock().unwrap().push(request.context.clone());
        self.calls.fetch_add(1, Ordering::SeqCst);
        Ok(PreparedModelCall::new(async move {
            Ok(support::response(
                &request,
                vec![ModelToolCall {
                    call_id: format!("{}:discover", request.attempt_id),
                    tool_id: "api".into(),
                    arguments: any_agent::context::OpaquePayload::text("{}"),
                    rejection: None,
                    presentation_contract: None,
                }],
            ))
        }))
    }
    async fn close(&mut self) -> Result<(), ModelError> {
        Ok(())
    }
}

fn options() -> InputDriverOptions {
    InputDriverOptions {
        max_model_steps: ModelStepLimit::Limited(1.try_into().unwrap()),
    }
}

async fn paused() -> (
    AgentHost,
    Arc<AtomicUsize>,
    Arc<Mutex<Vec<ContextSnapshot>>>,
) {
    let calls = Arc::new(AtomicUsize::new(0));
    let requests = Arc::new(Mutex::new(vec![]));
    let thread = crate::support::start_current(
        "resume-control".into(),
        Some(DynModelSession::new(ContinuingModel {
            requests: requests.clone(),
            calls: calls.clone(),
        })),
    )
    .await
    .unwrap();
    let mut input = support::turn("first");
    input.max_model_steps = options().max_model_steps;
    let result = thread.run_turn(input).await.unwrap();
    assert_eq!(result.outcome, TurnOutcome::StepLimit);
    assert!(thread.snapshot().continuation.is_some());
    (thread, calls, requests)
}

fn request(thread: &AgentHost, id: &str) -> ResumeRequest {
    ResumeRequest {
        operation_id: id.into(),
        expected_continuation_token: thread.snapshot().continuation.as_ref().unwrap().id.clone(),
        request_digest: None,
    }
}

async fn settled(thread: &AgentHost) {
    let mut changes = thread.subscribe();
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        while thread.snapshot().execution.is_some() {
            changes.next().await.unwrap();
        }
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn empty_pending_resume_uses_confirmed_context_and_replays_only_the_receipt() {
    let (thread, calls, requests) = paused().await;
    let request = request(&thread, "resume");
    assert_eq!(
        thread.read_resume(request.clone()).await.unwrap(),
        ContinuationRead::NotAccepted
    );
    let receipt = thread
        .resume_execution(
            request.clone(),
            InputDriverOptions {
                max_model_steps: ModelStepLimit::Limited(2.try_into().unwrap()),
            },
        )
        .await
        .unwrap();
    assert_eq!(receipt.disposition, ContinuationDisposition::Scheduled);
    settled(&thread).await;
    assert_eq!(calls.load(Ordering::SeqCst), 3);
    let snapshots = requests.lock().unwrap().clone();
    assert_eq!(
        snapshots[0]
            .records
            .iter()
            .filter(|r| matches!(r.source, ContextSource::User))
            .count(),
        snapshots[1]
            .records
            .iter()
            .filter(|r| matches!(r.source, ContextSource::User))
            .count()
    );
    let last = snapshots[1].records.last().expect("resume instruction");
    assert!(
        matches!(&last.source, ContextSource::Runtime { source_id } if source_id == "execution-resume")
    );
    assert_eq!(last.turn_id.as_deref(), Some(receipt.turn_id.as_str()));
    assert!(last.tool_calls.is_empty());
    assert_eq!(
        snapshots[2]
            .records
            .iter()
            .filter(|r| r.source == last.source)
            .collect::<Vec<_>>(),
        [last],
        "a second step must reuse the original instruction"
    );
    assert_eq!(snapshots[1].records.iter().filter(|record| {
        matches!(&record.source, ContextSource::RuntimeFact { source_id } if source_id == "execution-continuation")
    }).count(), 1);
    assert!(thread.snapshot().inputs.is_empty());
    assert!(thread.snapshot().terminal_inputs.is_empty());
    let replay = thread
        .resume_execution(request.clone(), options())
        .await
        .unwrap();
    assert_eq!(replay.execution_id, receipt.execution_id);
    assert_eq!(replay.accepted_revision, receipt.accepted_revision);
    assert_eq!(calls.load(Ordering::SeqCst), 3);
    let mut conflicting = request.clone();
    conflicting.expected_continuation_token.push('x');
    assert!(matches!(
        thread.resume_execution(conflicting, options()).await,
        Err(ThreadError::InvalidIdentity)
    ));
    thread.close().await.unwrap();
}

#[tokio::test]
async fn cache_eviction_makes_an_old_token_stale_instead_of_not_accepted() {
    let (thread, calls, _) = paused().await;
    let first = request(&thread, "operation-0");
    for index in 0..65 {
        let request = request(&thread, &format!("operation-{index}"));
        thread.resume_execution(request, options()).await.unwrap();
        settled(&thread).await;
    }
    assert_eq!(thread.snapshot().continuation_operations.len(), 64);
    assert_eq!(calls.load(Ordering::SeqCst), 66);
    assert!(matches!(
        thread.read_resume(first.clone()).await,
        Err(ThreadError::StaleContinuation)
    ));
    assert!(matches!(
        thread.resume_execution(first, options()).await,
        Err(ThreadError::StaleContinuation)
    ));
    thread.close().await.unwrap();
}

#[tokio::test]
async fn stop_before_admission_settles_scheduled_resume_without_calling_the_model() {
    let (thread, calls, _) = paused().await;
    let hold = preparation::HoldPreparation::install(&thread).await;
    let original = request(&thread, "scheduled");
    let accepted = thread
        .resume_execution(original.clone(), options())
        .await
        .unwrap();
    hold.entered().await;
    thread
        .interrupt_execution(accepted.execution_id.clone())
        .await
        .unwrap();
    settled(&thread).await;
    let ContinuationRead::Known(stopped) = thread.read_resume(original.clone()).await.unwrap()
    else {
        panic!("accepted receipt disappeared");
    };
    assert!(matches!(
        stopped.disposition,
        ContinuationDisposition::NotExecuted(any_agent::thread::ContinuationNotExecuted::Stopped)
    ));
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    assert_eq!(
        thread.resume_execution(original, options()).await.unwrap(),
        stopped
    );
    let fresh = request(&thread, "fresh");
    let next = thread.resume_execution(fresh, options()).await.unwrap();
    assert_ne!(next.execution_id, stopped.execution_id);
    settled(&thread).await;
    assert_eq!(calls.load(Ordering::SeqCst), 2);
    thread.close().await.unwrap();
}

#[tokio::test]
async fn closing_a_user_stopped_thread_preserves_its_reason_and_previously_accepted_input() {
    use any_agent::thread::{
        ContinuationReason,
        input::{InputPurpose, InputState, ThreadInput},
    };

    let (thread, calls, _) = paused().await;
    let hold = preparation::HoldPreparation::install(&thread).await;
    let started = thread
        .resume_execution(request(&thread, "prepare"), options())
        .await
        .unwrap();
    hold.entered().await;
    thread
        .interrupt_execution(started.execution_id)
        .await
        .unwrap();
    settled(&thread).await;

    let text = "already confirmed but not consumed";
    thread
        .submit_input(
            ThreadInput {
                id: "accepted-before-close".into(),
                purpose: InputPurpose::Message,
                payload: any_agent::context::OpaquePayload::text(text),
                context: vec![support::text(text)],
            },
            None,
        )
        .await
        .unwrap();
    let stopped = thread.snapshot().continuation.unwrap();
    thread.close().await.unwrap();
    let current = thread
        .capture_current(tokio_util::sync::CancellationToken::new())
        .await
        .unwrap();
    let saved_stop = current.state.continuation.unwrap();
    assert_eq!(saved_stop.id, stopped.id);
    assert_eq!(saved_stop.reason, Some(ContinuationReason::UserStop));
    assert!(current.state.inputs.iter().any(|input| {
        input.input.id == "accepted-before-close" && input.state == InputState::Pending
    }));
    assert_eq!(calls.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn cold_resume_accepts_only_the_matching_checkpoint_and_keeps_original_operation() {
    let (thread, calls, requests) = paused().await;
    let original = request(&thread, "cold-operation");
    let current = thread
        .capture_current(tokio_util::sync::CancellationToken::new())
        .await
        .unwrap();
    let epoch = current.saved_runtime_epoch;
    thread.close().await.unwrap();
    let restored = support::restore_current(
        current,
        Some(DynModelSession::new(ContinuingModel {
            calls: calls.clone(),
            requests: requests.clone(),
        })),
    )
    .await
    .unwrap();

    assert!(matches!(
        restored.resume_execution(original.clone(), options()).await,
        Err(ThreadError::StaleContinuation)
    ));
    assert!(matches!(
        restored
            .resume_from_checkpoint(
                original.clone(),
                options(),
                any_agent::thread::current::RuntimeEpoch::new()
            )
            .await,
        Err(ThreadError::StaleContinuation)
    ));
    let accepted = restored
        .resume_from_checkpoint(original.clone(), options(), epoch)
        .await
        .unwrap();
    settled(&restored).await;
    let ContinuationRead::Known(seen) = restored.read_resume(original.clone()).await.unwrap()
    else {
        panic!("original receipt was not retained");
    };
    assert_eq!(requests.lock().unwrap()[1].records.iter().filter(|record| {
        record.turn_id.as_ref() == Some(&accepted.turn_id)
            && matches!(&record.source, ContextSource::Runtime { source_id } if source_id == "execution-resume")
    }).count(), 1);
    assert_eq!(accepted.execution_id, seen.execution_id);
    assert_eq!(seen.disposition, ContinuationDisposition::Effective);
    assert_eq!(seen.request, original);
    assert_eq!(calls.load(Ordering::SeqCst), 2);
    restored.close().await.unwrap();
}

#[tokio::test]
async fn restart_issues_a_fresh_token_and_retains_scheduled_feedback_without_execution() {
    let (thread, calls, _) = paused().await;
    let hold = preparation::HoldPreparation::install(&thread).await;
    let original = request(&thread, "before-restart");
    let scheduled = thread
        .resume_execution(original.clone(), options())
        .await
        .unwrap();
    hold.entered().await;
    let current = thread
        .capture_current(tokio_util::sync::CancellationToken::new())
        .await
        .unwrap();
    thread
        .interrupt_execution(scheduled.execution_id.clone())
        .await
        .unwrap();
    settled(&thread).await;
    thread.close().await.unwrap();
    assert_eq!(calls.load(Ordering::SeqCst), 1);

    let (model, requests) = support::ScriptedModel::new(&[]);
    let restored = crate::support::restore_current(current, Some(DynModelSession::new(model)))
        .await
        .unwrap();
    assert!(requests.lock().unwrap().is_empty());
    let ContinuationRead::Known(receipt) = restored.read_resume(original.clone()).await.unwrap()
    else {
        panic!("saved receipt lost");
    };
    assert_eq!(
        receipt.disposition,
        ContinuationDisposition::NotExecuted(
            any_agent::thread::ContinuationNotExecuted::RestoredPaused
        )
    );
    assert_eq!(
        restored
            .resume_execution(original.clone(), options())
            .await
            .unwrap(),
        receipt
    );
    assert!(requests.lock().unwrap().is_empty());
    let fresh = request(&restored, "after-restart");
    assert_ne!(
        fresh.expected_continuation_token,
        original.expected_continuation_token
    );
    let accepted = restored.resume_execution(fresh, options()).await.unwrap();
    assert_ne!(accepted.execution_id, scheduled.execution_id);
    settled(&restored).await;
    assert_eq!(requests.lock().unwrap().len(), 1);
    restored.close().await.unwrap();
}
