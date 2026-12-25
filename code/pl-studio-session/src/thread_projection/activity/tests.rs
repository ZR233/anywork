use super::*;
use any_agent::model::{
    ActiveModelProgress, AggregateChannel, ModelProgress, ObservedPartIdentity,
};
use any_agent::thread::{
    ActiveExecution,
    interactions::{InteractionRecord, InteractionRequest},
    task::{LifetimeOwner, TaskStatus},
};
use std::{sync::Arc, time::Duration};

fn running_state(text: &str) -> ThreadSnapshot {
    let attempt: RequestAttempt = serde_json::from_value(serde_json::json!({
        "turnId": "turn",
        "attemptId": "attempt",
        "retryOf": null,
        "inputRevision": 0,
        "status": {"kind": "running"}
    }))
    .unwrap();
    ThreadSnapshot {
        turns: Arc::from([TurnRecord {
            turn_id: "turn".into(),
            input_id: Some("input".into()),
            state: TurnState::Running,
            model_steps: 1,
            elapsed_ms: None,
        }]),
        attempts: Arc::from([attempt]),
        model_progress: Some(ActiveModelProgress {
            attempt_id: "attempt".into(),
            progress: ModelProgress::new(
                1,
                vec![
                    ObservedPart::new(ObservedPartIdentity::Aggregate {
                        channel: AggregateChannel::Text,
                    })
                    .appended(text),
                ],
            ),
        }),
        ..Default::default()
    }
}

#[test]
fn production_activity_uses_only_current_attempt_progress_and_replacement_content() {
    let mut state = running_state("old response");
    let original = project_activity("thread", &state, None).unwrap();
    assert_eq!(original.kind, ThreadActivityKind::Responding);
    assert_eq!(original.summary, "old response");

    let current = state.model_progress.as_mut().unwrap();
    let ended = current.progress.parts()[0].clone().ended();
    current.progress = ModelProgress::new(
        2,
        vec![
            ended,
            ObservedPart::new(ObservedPartIdentity::Aggregate {
                channel: AggregateChannel::Reasoning,
            })
            .appended("current reasoning"),
        ],
    );
    let replacement = project_activity("thread", &state, Some(&original)).unwrap();
    assert_eq!(replacement.kind, ThreadActivityKind::Thinking);
    assert_eq!(replacement.summary, "current reasoning");

    state.model_progress.as_mut().unwrap().attempt_id = "retired".into();
    let without_progress = project_activity("thread", &state, Some(&replacement)).unwrap();
    assert!(without_progress.summary.is_empty());
    assert_eq!(without_progress.attempt_id.as_deref(), Some("attempt"));
}

#[test]
fn pre_turn_execution_uses_real_identity_in_all_five_phases() {
    let mut projection = ActivityProjection::default();
    for (phase, kind) in [
        (ExecutionPhase::Preparing, ThreadActivityKind::Preparing),
        (
            ExecutionPhase::AwaitingStorage,
            ThreadActivityKind::Preparing,
        ),
        (ExecutionPhase::Running, ThreadActivityKind::Preparing),
        (ExecutionPhase::Stopping, ThreadActivityKind::Stopping),
    ] {
        let state = ThreadSnapshot {
            execution: Some(ActiveExecution {
                id: "opaque-execution:id".into(),
                phase,
                turn_id: None,
            }),
            // Without a Turn this unrelated model phase is not a provider call fact.
            model_execution: Some(ModelExecutionPhase::Running),
            ..Default::default()
        };
        let activity = projection.observe("thread", &state).unwrap();
        assert_eq!(activity.turn_id, None);
        assert_eq!(
            activity.execution_id.as_deref(),
            Some("opaque-execution:id")
        );
        assert_eq!(activity.kind, kind);
        assert_eq!(
            activity.identity,
            ThreadActivity::identity("opaque-execution:id", "preparing", kind)
        );
        assert!(
            projection
                .versions
                .as_ref()
                .is_none_or(|versions| versions.model.is_none())
        );
    }
    assert!(
        projection
            .observe("thread", &ThreadSnapshot::default())
            .is_none()
    );
    assert!(projection.current().is_none());
}

#[test]
fn turn_admission_preserves_the_execution_identity() {
    let mut state = ThreadSnapshot {
        execution: Some(ActiveExecution {
            id: "execution".into(),
            phase: ExecutionPhase::Preparing,
            turn_id: None,
        }),
        ..Default::default()
    };
    let mut projection = ActivityProjection::default();
    let preparing = projection.observe("thread", &state).unwrap();
    state.turns = running_state("").turns;
    state.execution.as_mut().unwrap().phase = ExecutionPhase::Running;
    state.execution.as_mut().unwrap().turn_id = Some("turn".into());
    state.model_execution = Some(ModelExecutionPhase::PreparingContext);
    let admitted = projection.observe("thread", &state).unwrap();
    assert_eq!(admitted.turn_id.as_deref(), Some("turn"));
    assert_eq!(admitted.execution_id.as_deref(), Some("execution"));
    assert_eq!(preparing.identity, admitted.identity);
}

fn conflicting_sources() -> ThreadSnapshot {
    let mut state = running_state("foreground response");
    state.execution = Some(ActiveExecution {
        id: "execution".into(),
        phase: ExecutionPhase::Running,
        turn_id: Some("turn".into()),
    });
    state.tasks.insert(
        "background".into(),
        TaskRecord {
            kind: TaskKind::Process,
            lifetime_owner: LifetimeOwner::Thread,
            origin_program_id: Some("completed-program".into()),
            process_domain: Some("host".into()),
            wake_interval: None,
            started_at_ms: Some(1_234),
            finished_at_ms: None,
            parent_call_id: None,
            invocation: None,
            id: "background".into(),
            call_id: "background-call".into(),
            tool_id: "exec".into(),
            turn_id: "background-turn".into(),
            revision: 1,
            status: TaskStatus::Running,
            cancel_requested: true,
            external_epoch: None,
            acknowledgement: None,
            started_sequence: Some(5),
        },
    );
    state.interactions.insert(
        "question".into(),
        InteractionRecord {
            created_at: 1,
            updated_at: 1,
            continuation_id: None,
            request: InteractionRequest {
                id: "question".into(),
                turn_id: "question-turn".into(),
                payload: any_agent::context::OpaquePayload::new("test.question", 1, "{}").unwrap(),
            },
            revision: 1,
            state: InteractionState::Pending,
            extension_mutations: vec![],
        },
    );
    state
}

#[test]
fn running_turn_keeps_ownership_with_unrelated_tool_and_question() {
    let state = conflicting_sources();
    for (has_attempt, execution_turn, kind, execution_id) in [
        (
            true,
            "turn",
            ThreadActivityKind::Responding,
            Some("execution"),
        ),
        (
            false,
            "turn",
            ThreadActivityKind::Preparing,
            Some("execution"),
        ),
        (true, "unrelated-turn", ThreadActivityKind::Responding, None),
    ] {
        let mut state = state.clone();
        state.execution.as_mut().unwrap().turn_id = Some(execution_turn.into());
        if !has_attempt {
            state.attempts = Arc::from([]);
            state.model_progress = None;
            state.model_execution = Some(ModelExecutionPhase::PreparingContext);
        }
        let activity = project_activity("thread", &state, None).unwrap();
        assert_eq!(activity.kind, kind);
        assert_eq!(activity.turn_id.as_deref(), Some("turn"));
        assert_eq!(activity.execution_id.as_deref(), execution_id);
        assert_eq!(activity.tools.background, 1);
        if execution_id.is_none() {
            assert_eq!(
                activity.identity,
                ThreadActivity::identity("turn", "attempt", kind)
            );
        }
    }
}

#[test]
fn silent_detached_process_keeps_its_domain_after_foreground_ends() {
    let mut state = conflicting_sources();
    state.interactions.clear();
    let task = state.tasks.get_mut("background").unwrap();
    task.turn_id = "turn".into();
    task.cancel_requested = false;
    let command = format!("  printf '%s\\n' '{}'  ", "完整输出".repeat(100));
    task.invocation = Some(any_agent::model::ModelToolCall {
        call_id: task.call_id.clone(),
        tool_id: task.tool_id.clone(),
        arguments: any_agent::context::OpaquePayload::new(
            "application/json",
            1,
            serde_json::json!({
                "command": command,
                "purpose": "检查远程执行输出",
                "cwd": "probe"
            })
            .to_string(),
        )
        .unwrap(),
        presentation_contract: Some(any_agent::model::ToolPresentationContract::new(
            "builtin.exec@3",
        )),
        rejection: None,
    });
    let scheduled = project_activity("thread", &state, None).unwrap();
    assert_eq!(scheduled.tools.active[0].domain.as_deref(), Some("host"));
    assert_eq!(scheduled.tools.active[0].started_at_ms, Some(1_234));
    assert!(scheduled.tools.active[0].background_execution.is_none());
    assert_eq!(scheduled.tools.active[0].summary, command);
    assert_eq!(
        scheduled.tools.active[0].purpose.as_deref(),
        Some("检查远程执行输出")
    );
    assert_eq!(scheduled.tools.active[0].cwd.as_deref(), Some("probe"));

    let target = crate::ToolExecutionMetadata {
        requested_domain: Some("host".into()),
        domain: "host".into(),
        transport: None,
        target_label: None,
        resolved_cwd: Some("/host/probe".into()),
    };
    let progress = any_agent::thread::current::SavedToolProgress {
        source_run_id: Default::default(),
        version: 1,
        parts: Vec::new(),
        execution: Some(target.clone()),
    }
    .restore()
    .unwrap();
    state.tool_progress.insert("background".into(), progress);
    let streaming = project_activity("thread", &state, Some(&scheduled)).unwrap();
    assert_eq!(streaming.kind, ThreadActivityKind::Responding);
    assert_eq!(
        streaming.tools.active[0].background_execution.as_ref(),
        Some(&target)
    );
    assert!(streaming.revision > scheduled.revision);
    assert_eq!(
        streaming.tools.active[0].cwd.as_deref(),
        Some("/host/probe")
    );

    state.execution = None;
    state.turns = Arc::from([]);
    state.model_progress = None;
    state.attempts = Arc::from([]);
    let background = project_activity("thread", &state, Some(&streaming)).unwrap();
    assert_eq!(background.kind, ThreadActivityKind::Idle);
    assert_eq!(background.tools.active[0].kind, TaskKind::Process);
    assert_eq!(background.tools.active[0].summary, command);
    assert_eq!(
        background.tools.active[0].purpose.as_deref(),
        Some("检查远程执行输出")
    );
    assert_eq!(
        background.tools.active[0].background_execution.as_ref(),
        Some(&target)
    );
    state
        .tasks
        .get_mut("background")
        .unwrap()
        .invocation
        .as_mut()
        .unwrap()
        .presentation_contract = None;
    let legacy = project_activity("thread", &state, Some(&background)).unwrap();
    assert_eq!(legacy.tools.active[0].purpose, None);
    assert_eq!(legacy.tools.active[0].summary, command);
    state.tasks.get_mut("background").unwrap().status = TaskStatus::Succeeded;
    assert!(project_activity("thread", &state, Some(&background)).is_none());
}

#[test]
fn detached_process_cancellation_does_not_mark_the_thread_stopping() {
    let mut state = conflicting_sources();
    state.execution = None;
    state.turns = Arc::from([]);
    let mut projection = ActivityProjection::default();
    for (cancel_requested, status, tool_state) in [
        (false, TaskStatus::Queued, ThreadActivityToolState::Running),
        (false, TaskStatus::Running, ThreadActivityToolState::Running),
        (
            true,
            TaskStatus::Cancelling,
            ThreadActivityToolState::Cancelling,
        ),
    ] {
        let process = state.tasks.get_mut("background").unwrap();
        process.cancel_requested = cancel_requested;
        process.status = status;
        let activity = projection.observe("thread", &state).unwrap();
        assert_eq!(activity.turn_id.as_deref(), Some("background-turn"));
        assert_eq!(activity.execution_id, None);
        assert_eq!(activity.kind, ThreadActivityKind::Idle);
        assert_eq!(activity.tools.count, 1);
        assert_eq!(activity.tools.background, 1);
        assert_eq!(activity.tools.active[0].call_id, "background-call");
        assert_eq!(activity.tools.active[0].state, tool_state);
    }
    state.tasks.clear();
    let question = projection.observe("thread", &state).unwrap();
    assert_eq!(question.turn_id.as_deref(), Some("question-turn"));
    assert_eq!(question.execution_id, None);
    assert_eq!(question.kind, ThreadActivityKind::AwaitingInput);
    state.interactions.clear();
    assert!(projection.observe("thread", &state).is_none());
}

#[test]
fn waiting_program_finishes_but_its_detached_process_keeps_output_and_identity() {
    use any_agent::model::{ToolProgress, ToolProgressPart};

    let mut state = conflicting_sources();
    state.interactions.clear();
    state.execution.as_mut().unwrap().phase = ExecutionPhase::Waiting;
    Arc::make_mut(&mut state.attempts)[0].status = AttemptStatus::Committed;
    let process = state.tasks.get_mut("background").unwrap();
    process.cancel_requested = false;
    process.origin_program_id = Some("program".into());
    let mut program = process.clone();
    program.id = "program".into();
    program.call_id = "program-call".into();
    program.tool_id = "run_code".into();
    program.turn_id = "turn".into();
    program.kind = TaskKind::Program;
    program.process_domain = None;
    program.origin_program_id = None;
    program.wake_interval = Some(Duration::from_millis(300_000));
    program.started_sequence = Some(4);
    state.tasks.insert(program.id.clone(), program);
    state.tool_progress.insert(
        "background".into(),
        ToolProgress::new(
            1,
            vec![ToolProgressPart::from_current(
                "stdout".into(),
                1,
                "captured before Program finished\n".into(),
            )],
        ),
    );

    let mut projection = ActivityProjection::default();
    let waiting = projection.observe("thread", &state).unwrap();
    assert_eq!(waiting.kind, ThreadActivityKind::Waiting);
    assert!(
        waiting.summary.is_empty(),
        "committed model text is historical"
    );
    assert_eq!(waiting.tools.count, 2);
    assert_eq!(waiting.tools.active[0].task_id.as_deref(), Some("program"));
    assert_eq!(waiting.tools.active[0].wake_interval_ms, Some(300_000));
    assert_eq!(
        waiting.tools.active[1].origin_program_id.as_deref(),
        Some("program")
    );
    assert_eq!(
        waiting.tools.active[1].origin_turn_id.as_deref(),
        Some("background-turn")
    );
    assert_eq!(waiting.tools.active[1].wake_interval_ms, None);

    state.tasks.get_mut("program").unwrap().wake_interval = None;
    let disabled = projection.observe("thread", &state).unwrap();
    assert_eq!(disabled.tools.active[0].wake_interval_ms, Some(-1));
    assert!(disabled.revision > waiting.revision);

    state.tasks.get_mut("program").unwrap().status = TaskStatus::Succeeded;
    state.execution = None;
    state.turns = Arc::from([]);
    state.attempts = Arc::from([]);
    state.model_progress = None;
    let idle = projection.observe("thread", &state).unwrap();
    assert_eq!(idle.kind, ThreadActivityKind::Idle);
    assert_eq!(idle.tools.count, 1);
    let process = &idle.tools.active[0];
    assert_eq!(process.task_id.as_deref(), Some("background"));
    assert_eq!(process.kind, TaskKind::Process);
    assert_eq!(process.domain.as_deref(), Some("host"));
    assert_eq!(
        process.output_preview.as_deref(),
        Some("captured before Program finished")
    );

    state.tasks.get_mut("background").unwrap().status = TaskStatus::Interrupted;
    assert!(projection.observe("thread", &state).is_none());
}
