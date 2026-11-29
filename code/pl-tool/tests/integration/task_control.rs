use crate::binding_host;
use pl_core::{
    model::DynModelSession,
    thread::{
        HistoryExport, ModelStepLimit, ThreadEffectBatch, ThreadError, ThreadHandle, ToolDelivery,
        ToolOutcome, UsageSummary,
        cold::{ColdStoreError, DurableToolTask, StorageIdleStatus, StoragePressure},
        current::{RuntimeEpoch, ThreadCurrent},
        history_sink::{HistorySink, HistorySinkHandle},
        task::{TaskRecord, TaskStatus},
    },
    tool::ToolOutput,
};
use pl_tool::{
    binding::{ToolCallPolicy, prepare_registration},
    task_control::{TaskControlKind, TaskControlTool, query_definition},
};
use serde_json::{Value, json};
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

const THREAD_ID: &str = "task-query-after-relocation";
const TASK_ID: &str = "task:original-call";

#[path = "task_control/wait_wire.rs"]
mod wait_wire;

#[derive(Debug)]
struct SavedOriginal {
    fact: Option<DurableToolTask>,
    reads: Arc<AtomicUsize>,
}

impl HistorySink for SavedOriginal {
    fn fold_usage(&self, _: &mut UsageSummary, _: &ThreadEffectBatch) {}
    fn reserve_observed_item(&self, _: &str, _: &str, _: &str) -> Result<(), ColdStoreError> {
        Ok(())
    }
    fn reserve_operation_output(&self, _: &str, _: &str, max: u64) -> Result<u64, ColdStoreError> {
        Ok(max)
    }
    fn charge_operation_output(&self, _: &str, _: &str, _: u64) -> Result<(), ColdStoreError> {
        Ok(())
    }
    fn release_operation_output(&self, _: &str, _: &str) {}
    fn pressure(&self, _: &str) -> StoragePressure {
        StoragePressure::default()
    }
    fn idle_status(&self, thread_id: &str) -> StorageIdleStatus {
        StorageIdleStatus {
            pressure: self.pressure(thread_id),
            reclaimable_thread_bytes: None,
        }
    }
    fn subscribe_pressure(&self, _: &str) -> Option<tokio::sync::watch::Receiver<()>> {
        None
    }
    fn admit(&self, _: &str, _: Arc<HistoryExport>) -> Result<(), ColdStoreError> {
        Ok(())
    }
    async fn read_saved_tool_task(
        &self,
        thread_id: &str,
        id: &str,
    ) -> Result<Option<DurableToolTask>, ColdStoreError> {
        assert_eq!(thread_id, THREAD_ID);
        assert_eq!(id, TASK_ID);
        self.reads.fetch_add(1, Ordering::Relaxed);
        Ok(self.fact.clone())
    }
}

fn saved_original() -> DurableToolTask {
    let task = TaskRecord {
        id: TASK_ID.into(),
        call_id: "original-call".into(),
        tool_id: "producer".into(),
        turn_id: "saved-turn".into(),
        revision: 2,
        status: TaskStatus::Succeeded,
        cancel_requested: false,
        invocation: None,
        parent_call_id: None,
        acknowledgement: None,
        started_sequence: Some(1),
    };
    let output = ToolOutput::text("保存的结果".into());
    let delivery = ToolDelivery {
        target: Default::default(),
        call_id: task.call_id.clone(),
        tool_id: task.tool_id.clone(),
        delivered_context: output.content().to_vec(),
        output,
        outcome: ToolOutcome::Succeeded,
        cancellation_cause: None,
    };
    DurableToolTask {
        task,
        delivery: Some(delivery),
    }
}

async fn query_relocated_task(
    status: TaskStatus,
    fact: Option<DurableToolTask>,
    cursors: &[Option<usize>],
) -> (Vec<ToolDelivery>, usize) {
    let mut resident = saved_original().task;
    resident.call_id = "relocated-call".into();
    resident.cancel_requested = true;
    resident.status = status;
    let mut current = ThreadCurrent::new(THREAD_ID.into(), RuntimeEpoch::new());
    current.state.start_task(resident).unwrap();
    let model = binding_host::Calls {
        calls: cursors
            .iter()
            .map(|cursor| {
                (
                    "get_tool_task".into(),
                    json!({"taskId":TASK_ID, "resultCursor":cursor}).to_string(),
                )
            })
            .collect(),
        requests: Default::default(),
    };
    let thread = ThreadHandle::restore_current(current, Some(DynModelSession::new(model))).unwrap();
    let reads = Arc::new(AtomicUsize::new(0));
    thread
        .attach_history(HistorySinkHandle::new(SavedOriginal {
            fact,
            reads: reads.clone(),
        }))
        .await
        .unwrap();
    let definition = query_definition();
    let registration =
        prepare_registration("get_tool_task", &definition, ToolCallPolicy::DirectOnly).unwrap();
    thread
        .register_tools(vec![
            TaskControlTool::new(TaskControlKind::Query, definition)
                .registration(registration)
                .foreground(),
        ])
        .await
        .unwrap();
    thread
        .resume_current(
            "query".into(),
            ModelStepLimit::Unlimited,
            Default::default(),
        )
        .await
        .unwrap();
    let deliveries = thread
        .effects()
        .await
        .unwrap()
        .iter()
        .flat_map(|effect| effect.deliveries.iter())
        .filter(|delivery| delivery.tool_id == "get_tool_task")
        .cloned()
        .collect::<Vec<_>>();
    thread.close().await.unwrap();
    assert_eq!(deliveries.len(), cursors.len());
    (deliveries, reads.load(Ordering::Relaxed))
}

#[tokio::test]
async fn task_query_pages_the_history_pair_after_current_relocates_the_call() {
    let original = saved_original();
    let expected =
        serde_json::to_string(original.delivery.as_ref().unwrap().output.result()).unwrap();
    let (deliveries, reads) =
        query_relocated_task(TaskStatus::Succeeded, Some(original), &[None, Some(0)]).await;
    assert_eq!(
        reads, 1,
        "status-only lookup uses Current, paging reads History once"
    );
    let [status, page] = deliveries.as_slice() else {
        unreachable!()
    };
    assert!(matches!(status.outcome, ToolOutcome::Succeeded));
    assert_eq!(
        status.output.data().unwrap()["task"]["cancelRequested"],
        true
    );
    assert!(status.output.data().unwrap().get("result").is_none());
    assert!(
        matches!(page.outcome, ToolOutcome::Succeeded),
        "{:?}",
        page.outcome
    );
    assert_eq!(
        page.output.data(),
        Some(&json!({
            "task": {"taskId":TASK_ID,"toolId":"producer","status":"succeeded","cancelRequested":false},
            "result": {"content":expected,"totalBytes":expected.len(),"nextCursor":Value::Null}
        }))
    );
}

#[tokio::test]
async fn task_query_rejects_mismatched_history_identity_and_outcome() {
    for corrupt in ["taskId", "callId", "toolId", "outcome"] {
        let mut original = saved_original();
        let delivery = original.delivery.as_mut().unwrap();
        match corrupt {
            "taskId" => {
                original.task.id = "task:other-call".into();
                original.task.call_id = "other-call".into();
                delivery.call_id = "other-call".into();
            }
            "callId" => delivery.call_id = "relocated-call".into(),
            "toolId" => delivery.tool_id = "other-tool".into(),
            "outcome" => delivery.outcome = ToolOutcome::Cancelled,
            _ => unreachable!(),
        }
        let (deliveries, reads) =
            query_relocated_task(TaskStatus::Succeeded, Some(original), &[Some(0)]).await;
        assert_eq!(reads, 1);
        let ToolOutcome::Failed(error) = &deliveries[0].outcome else {
            panic!("accepted mismatched {corrupt}");
        };
        assert!(
            matches!(
                error.source.downcast_ref::<ThreadError>(),
                Some(ThreadError::InvalidIdentity)
            ),
            "{corrupt}: {error:?}"
        );
        assert!(deliveries[0].output.data().is_none());
    }
}

#[tokio::test]
async fn task_query_distinguishes_running_from_missing_terminal_original() {
    let (running, reads) = query_relocated_task(TaskStatus::Running, None, &[Some(0)]).await;
    assert_eq!(reads, 0);
    assert!(matches!(running[0].outcome, ToolOutcome::Succeeded));
    let data = running[0].output.data().unwrap();
    assert_eq!(data["task"]["status"], "running");
    assert!(data.get("result").is_none());

    let (terminal, reads) = query_relocated_task(TaskStatus::Succeeded, None, &[Some(0)]).await;
    assert_eq!(reads, 1);
    let ToolOutcome::Failed(error) = &terminal[0].outcome else {
        panic!("terminal task without an original must fail paging");
    };
    assert!(
        error
            .to_string()
            .contains("Original result for terminal task")
    );
}

#[tokio::test]
async fn interrupted_batch_pairs_calls_then_delivers_completed_background_result_once() {
    check_wait_plan(WaitPlanScenario::Waiting, None).await;
}

#[tokio::test]
async fn completed_wait_releases_dependent_call_once_even_when_input_arrives_after_start() {
    check_wait_plan(WaitPlanScenario::DependentStarted, None).await;
}

fn wait_plan_calls() -> [(&'static str, &'static str, Value); 4] {
    [
        ("a", "work", json!({"marker":"a"})),
        ("b", "work", json!({"marker":"b"})),
        (
            "w",
            "wait",
            json!({"kind":"task","mode":"all","refs":[{"callIndex":0},{"callIndex":1}]}),
        ),
        ("c", "work", json!({"marker":"c"})),
    ]
}

enum WaitPlanScenario {
    Waiting,
    DependentStarted,
    CancelPreparation,
}

async fn check_wait_plan(scenario: WaitPlanScenario, provider: Option<DynModelSession>) {
    use pl_agent_tool::{Tool, ToolDefinition};
    use pl_core::{
        context::{ContextContent, ContextSource, OpaquePayload},
        model::{
            ModelError, ModelRequest, ModelSession, ModelStepOutput, ModelToolCall,
            PreparedModelCall,
        },
        thread::{
            context_preparation::{
                ContextPreparation, ContextPreparationHook, ContextPreparationRequest,
                ContextPreparer,
            },
            input::{InputDriverOptions, InputPurpose, ThreadInput},
        },
        tool::opaque::{CallContext, RuntimeTool, ToolError},
    };
    use std::sync::atomic::AtomicBool;
    use std::time::Duration;
    use tokio::sync::{Notify, mpsc};

    let redirect_while_waiting = !matches!(scenario, WaitPlanScenario::DependentStarted);
    let preempt_preparation = matches!(scenario, WaitPlanScenario::CancelPreparation);

    struct PlanModel {
        requests: mpsc::UnboundedSender<ModelRequest>,
        dispatched: bool,
        provider: Option<DynModelSession>,
    }
    impl ModelSession for PlanModel {
        async fn prepare(
            &mut self,
            request: ModelRequest,
        ) -> Result<PreparedModelCall, ModelError> {
            self.requests.send(request.clone()).unwrap();
            if let Some(provider) = &mut self.provider {
                return provider.prepare(request).await;
            }
            let tool_calls = if std::mem::replace(&mut self.dispatched, true) {
                vec![]
            } else {
                wait_plan_calls()
                    .into_iter()
                    .map(|(id, name, args)| ModelToolCall {
                        call_id: id.into(),
                        tool_id: name.into(),
                        arguments: OpaquePayload::new("application/json", 1, args.to_string())
                            .unwrap(),
                        presentation_contract: None,
                        rejection: None,
                    })
                    .collect()
            };
            Ok(PreparedModelCall::new(async move {
                Ok(ModelStepOutput {
                    attempt_id: request.attempt_id,
                    base_context_revision: request.context.revision,
                    tool_calls,
                    content: vec![],
                    turn_action: Default::default(),
                    private_context: None,
                    usage: Default::default(),
                })
            }))
        }
        async fn close(&mut self) -> Result<(), ModelError> {
            if let Some(provider) = &mut self.provider {
                provider.close().await?;
            }
            Ok(())
        }
    }

    struct Work {
        definition: ToolDefinition,
        slow: Arc<Notify>,
        dependent: Arc<Notify>,
        started: mpsc::UnboundedSender<String>,
    }

    #[derive(Debug)]
    struct HoldRedirectPreparation {
        entered: Arc<Notify>,
        used: AtomicBool,
    }

    impl ContextPreparationHook for HoldRedirectPreparation {
        async fn before_step(&self, request: ContextPreparationRequest) -> ContextPreparation {
            if request
                .model
                .context
                .records
                .iter()
                .any(|record| record.id == "input:redirect")
                && !self.used.swap(true, Ordering::Relaxed)
            {
                let preview = serde_json::to_string(&request.model.context.records).unwrap();
                assert_eq!(preview.matches("result-b").count(), 1);
                self.entered.notify_one();
                request.model.cancellation.cancelled().await;
            }
            ContextPreparation::Unchanged
        }
    }
    impl Tool for Work {
        type Input = OpaquePayload;
        type Context = CallContext;
        type Output = ToolOutput;
        type Error = ToolError;

        fn definition(&self) -> &ToolDefinition {
            &self.definition
        }

        async fn execute(
            &self,
            input: OpaquePayload,
            _: CallContext,
        ) -> Result<ToolOutput, ToolError> {
            let args: Value = serde_json::from_str(input.content()).unwrap();
            let marker = args["marker"].as_str().unwrap().to_owned();
            self.started.send(marker.clone()).unwrap();
            match marker.as_str() {
                "a" => self.slow.notified().await,
                "c" => self.dependent.notified().await,
                _ => {}
            }
            Ok(ToolOutput::text(format!("result-{marker}")))
        }
    }

    tokio::time::timeout(Duration::from_secs(10), async {
        let (requests, mut observed) = mpsc::unbounded_channel();
        let (started, mut starts) = mpsc::unbounded_channel();
        let slow = Arc::new(Notify::new());
        let dependent = Arc::new(Notify::new());
        let thread = ThreadHandle::start(
            "batch-wait".into(),
            DynModelSession::new(PlanModel {
                requests,
                dispatched: false,
                provider,
            }),
        )
        .unwrap();
        let preparation_entered = Arc::new(Notify::new());
        if preempt_preparation {
            thread.set_context_preparation(Some(ContextPreparer::new(HoldRedirectPreparation {
                entered: preparation_entered.clone(),
                used: AtomicBool::new(false),
            }))).await.unwrap();
        }
        let definition = pl_tool::task_control::wait_definition();
        let registration =
            prepare_registration("wait", &definition, ToolCallPolicy::DirectOnly).unwrap();
        let work = ToolDefinition::json(
            "work",
            "Run one batch test task",
            json!({"type":"object","properties":{"marker":{"type":"string"}},"required":["marker"]}),
        )
        .unwrap();
        thread
            .register_tools(vec![
                prepare_registration("work", &work, ToolCallPolicy::DirectOnly)
                .unwrap()
                .attach(RuntimeTool::new(Work {
                    definition: work,
                    slow: slow.clone(),
                    dependent: dependent.clone(),
                    started,
                }))
                .with_background_request(|input| {
                    serde_json::from_str::<Value>(input.content()).unwrap()["marker"] != "c"
                }),
                TaskControlTool::new(TaskControlKind::Wait, definition).registration(registration),
            ])
            .await
            .unwrap();

        let input = |id: &str, body: &str| ThreadInput {
            id: id.into(),
            purpose: InputPurpose::Message,
            payload: OpaquePayload::text(body),
            context: vec![ContextContent::Text { text: body.into() }],
        };
        let driver = || {
            Some(InputDriverOptions {
                max_model_steps: ModelStepLimit::Unlimited,
            })
        };
        let mut snapshots = thread.subscribe();
        thread
            .submit_input(input("initial", "start the batch"), driver())
            .await
            .unwrap();
        observed.recv().await.unwrap();
        let mut both = [starts.recv().await.unwrap(), starts.recv().await.unwrap()];
        both.sort();
        assert_eq!(both, ["a", "b"]);
        loop {
            let snapshot = snapshots.next().await.expect("thread still open");
            if snapshot
                .tasks
                .values()
                .any(|task| task.tool_id == "wait" && task.status == TaskStatus::Running)
                && snapshot
                    .tasks
                    .values()
                    .chain(snapshot.terminal_tasks.iter())
                    .any(|task| is_work(task, "b") && task.status == TaskStatus::Succeeded)
            {
                break;
            }
        }
        assert!(starts.try_recv().is_err());
        assert!(observed.try_recv().is_err());

        if !redirect_while_waiting {
            slow.notify_one();
            assert_eq!(starts.recv().await.unwrap(), "c");
        }
        let redirect = thread
            .submit_input(input("redirect", "use only B"), driver())
            .await
            .unwrap();
        let repeated = thread
            .submit_input(input("redirect", "use only B"), driver())
            .await
            .unwrap();
        assert_eq!(repeated.ordinal, redirect.ordinal);
        assert!(matches!(
            thread.submit_input(input("redirect", "conflicting input"), driver()).await,
            Err(ThreadError::InvalidIdentity)
        ));
        if preempt_preparation {
            preparation_entered.notified().await;
        }
        if preempt_preparation {
            thread
                .submit_input(input("follow-up", "include a summary"), driver())
                .await
                .unwrap();
        }
        let next = observed.recv().await.unwrap();
        let records = &next.context.records;
        let assistant = records
            .iter()
            .position(|record| record.tool_calls.len() == 4)
            .unwrap();
        let suffix = &records[assistant + 1..];
        let pairs = suffix[..4]
            .iter()
            .map(|record| match &record.source {
                ContextSource::ToolResult { call_id, .. } => call_id.as_str(),
                other => panic!("expected tool result, got {other:?}"),
            })
            .collect::<Vec<_>>();
        let calls = &records[assistant].tool_calls;
        assert_eq!(pairs, calls.iter().map(|call| call.call_id.as_str()).collect::<Vec<_>>());
        for (call, (_, tool, arguments)) in calls.iter().zip(wait_plan_calls()) {
            assert_eq!(call.tool_id, tool);
            assert_eq!(serde_json::from_str::<Value>(call.arguments.content()).unwrap(), arguments);
        }
        let content = |record: &pl_core::context::ContextRecord| {
            serde_json::to_string(&record.content).unwrap()
        };
        for receipt in &suffix[..2] {
            assert!(content(receipt).contains("scheduled"));
        }
        if redirect_while_waiting {
            assert!(content(&suffix[2]).contains("interrupted_by_input"));
            assert!(content(&suffix[3]).contains("skipped"));
            assert!(content(&suffix[3]).contains("interrupted_by_input"));
        } else {
            assert!(content(&suffix[2]).contains("all_succeeded"));
            assert!(content(&suffix[3]).contains("detached_to_background"));
            assert!(thread.snapshot().tasks.values().any(|task| {
                is_work(task, "c") && task.status == TaskStatus::Running
            }));
            dependent.notify_one();
            loop {
                let snapshot = snapshots.next().await.expect("thread still open");
                if snapshot.tasks.values().chain(snapshot.terminal_tasks.iter())
                    .any(|task| is_work(task, "c") && task.status == TaskStatus::Succeeded)
                {
                    break;
                }
            }
        }
        assert_eq!(
            suffix
                .iter()
                .filter(|record| content(record).contains("result-b"))
                .count(),
            1
        );
        let b = suffix
            .iter()
            .position(|record| content(record).contains("result-b"))
            .unwrap();
        let redirect = suffix
            .iter()
            .position(|record| content(record).contains("use only B"))
            .unwrap();
        assert!(b >= 4 && b < redirect);
        assert_eq!(
            suffix.iter().filter(|record| content(record).contains("use only B")).count(),
            1
        );
        if preempt_preparation {
            assert!(content(&suffix[redirect + 1]).contains("include a summary"));
        }
        if preempt_preparation {
            let effects = thread.effects().await.unwrap();
            let preemptions = effects.iter().flat_map(|effect| effect.step_preemptions.iter()).collect::<Vec<_>>();
            assert_eq!(preemptions.len(), 1);
            assert_eq!(preemptions[0].phase, pl_core::thread::PreemptedStepPhase::Preparing);
            assert_eq!(preemptions[0].trigger_input_ids, ["follow-up"]);
        }
        assert_eq!(
            suffix
                .iter()
                .filter(|record| content(record).contains("result-a"))
                .count(),
            usize::from(!redirect_while_waiting),
        );
        // Let the production adapter finish sending the redirect before releasing A.
        while thread.snapshot().execution.is_some() {
            snapshots.next().await.expect("thread still open");
        }
        let effects = thread.effects().await.unwrap();
        let turn = effects.iter().filter_map(|effect| effect.turn.as_ref()).next_back().unwrap();
        assert_eq!(
            turn.state,
            pl_core::thread::TurnState::Finished(pl_core::thread::TurnOutcome::Completed)
        );
        if redirect_while_waiting {
            assert!(thread.snapshot().tasks.values().any(|task| {
                is_work(task, "a") && task.status == TaskStatus::Running
            }));
            slow.notify_one();
            loop {
                let snapshot = snapshots.next().await.expect("thread still open");
                if snapshot
                    .tasks
                    .values()
                    .chain(snapshot.terminal_tasks.iter())
                    .any(|task| is_work(task, "a") && task.status == TaskStatus::Succeeded)
                {
                    break;
                }
            }
        }
        assert!(starts.try_recv().is_err());
        thread.close().await.unwrap();
    })
    .await
    .expect("the thread should redirect without waiting for A");
}

fn is_work(task: &TaskRecord, marker: &str) -> bool {
    task.invocation.as_ref().is_some_and(|call| {
        task.tool_id == "work"
            && serde_json::from_str::<Value>(call.arguments.content()).unwrap()["marker"] == marker
    })
}
