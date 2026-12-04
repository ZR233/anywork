use crate::binding_host;
use any_agent::{
    context::OpaquePayload,
    model::{
        DynModelSession, ModelError, ModelRequest, ModelSession, ModelStepOutput, ModelToolCall,
        PreparedModelCall,
    },
    thread::{
        AgentHost, HistoryExport, ModelStepLimit, ThreadEffectBatch, ThreadError, ToolDelivery,
        ToolDeliveryTarget, ToolOutcome, UsageSummary,
        cold::{ColdStoreError, DurableToolTask, StorageIdleStatus, StoragePressure},
        current::{RuntimeEpoch, ThreadCurrent},
        history_sink::{HistorySink, HistorySinkHandle},
        task::{LifetimeOwner, TaskKind, TaskRecord, TaskStatus},
    },
    tool::ToolOutput,
};
use pl_tool::lua::LuaTool;
use serde_json::{Value, json};
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};
use std::time::Duration;

const THREAD_ID: &str = "task-query-after-relocation";
const TASK_ID: &str = "task:original-call";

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
        kind: TaskKind::Program,
        lifetime_owner: LifetimeOwner::Thread,
        origin_program_id: None,
        process_domain: None,
        wake_interval: None,
        started_at_ms: None,
        finished_at_ms: None,
        call_id: "original-call".into(),
        tool_id: "run_code".into(),
        turn_id: "saved-turn".into(),
        revision: 2,
        status: TaskStatus::Succeeded,
        cancel_requested: false,
        invocation: None,
        parent_call_id: None,
        external_epoch: None,
        acknowledgement: None,
        started_sequence: Some(1),
    };
    let output = ToolOutput::json(json!({"output":"保存的结果","error":null}));
    let delivery = ToolDelivery {
        target: ToolDeliveryTarget::Inbox {
            message_id: format!("task-result:{TASK_ID}"),
        },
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

async fn query_saved_program(
    relocated: bool,
    fact: Option<DurableToolTask>,
    queries: &[Value],
) -> (Vec<ToolDelivery>, usize) {
    let mut current = ThreadCurrent::new(THREAD_ID.into(), RuntimeEpoch::new());
    if relocated {
        let mut relocated = saved_original().task;
        relocated.call_id = "relocated-call".into();
        relocated.cancel_requested = true;
        current.state.start_task(relocated).unwrap();
    }
    let model = binding_host::Calls {
        calls: queries
            .iter()
            .map(|args| ("task".into(), args.to_string()))
            .collect(),
        requests: Default::default(),
    };
    let thread = AgentHost::restore_current(current, Some(DynModelSession::new(model))).unwrap();
    let reads = Arc::new(AtomicUsize::new(0));
    thread
        .attach_history(HistorySinkHandle::new(SavedOriginal {
            fact,
            reads: reads.clone(),
        }))
        .await
        .unwrap();
    thread
        .register_tools(binding_host::native_tools(LuaTool::new(), []))
        .await
        .unwrap();
    let result = tokio::time::timeout(
        Duration::from_secs(10),
        thread.resume_current(
            "query".into(),
            ModelStepLimit::Unlimited,
            Default::default(),
        ),
    )
    .await;
    let effects = thread.effects().await.unwrap();
    thread.close().await.unwrap();
    result.unwrap().unwrap();
    let deliveries: Vec<_> = effects
        .iter()
        .flat_map(|effect| effect.deliveries.iter())
        .filter(|delivery| delivery.tool_id == "task")
        .cloned()
        .collect();
    assert_eq!(deliveries.len(), queries.len());
    (deliveries, reads.load(Ordering::Relaxed))
}

fn task_data(delivery: &ToolDelivery) -> &Value {
    assert!(
        matches!(delivery.outcome, ToolOutcome::Succeeded),
        "{delivery:?}"
    );
    delivery.output.data().unwrap()
}

#[tokio::test]
async fn task_read_pages_the_utf8_original_after_current_relocates_the_call() {
    let original = saved_original();
    let expected =
        serde_json::to_string(original.delivery.as_ref().unwrap().output.result()).unwrap();
    let first_character = expected.find('保').unwrap();
    let next_character = expected.find('存').unwrap();
    let query = |cursor, limit| json!({"op":"read", "id":TASK_ID, "cursor":cursor, "limit":limit});
    let queries = [
        json!({"op":"get", "id":TASK_ID}),
        query(0, first_character + 1),
        query(first_character, 1),
        query(next_character, 65536),
        query(first_character + 1, 1),
    ];
    let (deliveries, reads) = query_saved_program(true, Some(original), &queries).await;
    assert_eq!(
        reads,
        queries.len(),
        "terminal queries use the original from History"
    );
    let summary = task_data(&deliveries[0]);
    assert_eq!(summary["id"], TASK_ID);
    assert_eq!(summary["status"], "succeeded");
    assert_eq!(
        summary["cancelRequested"], false,
        "use the saved task's identity and state"
    );
    assert_eq!(summary["resultAvailable"], true);
    let mut reconstructed = String::new();
    for (delivery, cursor, next) in [
        (&deliveries[1], 0, Some(first_character)),
        (&deliveries[2], first_character, Some(next_character)),
        (&deliveries[3], next_character, None),
    ] {
        let data = task_data(delivery);
        assert_eq!(
            data,
            &json!({
                "id":TASK_ID, "cursor":cursor, "nextCursor":next,
                "content":&expected[cursor..next.unwrap_or(expected.len())], "terminal":true
            })
        );
        reconstructed.push_str(data["content"].as_str().unwrap());
    }
    assert_eq!(reconstructed, expected);
    let ToolOutcome::Failed(error) = &deliveries[4].outcome else {
        panic!("task.read accepted a cursor inside a UTF-8 character");
    };
    assert_eq!(error.control_error_code(), "invalid_argument");
    assert_read_error(&deliveries[4], "invalid_argument");
}

#[tokio::test]
async fn task_read_loads_a_program_absent_from_current() {
    let original = saved_original();
    let expected =
        serde_json::to_string(original.delivery.as_ref().unwrap().output.result()).unwrap();
    let (deliveries, reads) =
        query_saved_program(false, Some(original), &[json!({"op":"read", "id":TASK_ID})]).await;
    assert_eq!(reads, 1);
    assert_eq!(
        task_data(&deliveries[0]),
        &json!({
            "id":TASK_ID, "cursor":0, "nextCursor":null, "content":expected, "terminal":true
        })
    );
}

#[tokio::test]
async fn task_read_rejects_mismatched_history_identity_and_outcome() {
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
            query_saved_program(true, Some(original), &[json!({"op":"read", "id":TASK_ID})]).await;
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
        assert_read_error(&deliveries[0], "invalid_argument");
    }
}

#[tokio::test]
async fn task_read_distinguishes_missing_and_unavailable_cold_originals() {
    let query = json!({"op":"read", "id":TASK_ID, "cursor":0});
    let mut no_delivery = saved_original();
    no_delivery.delivery = None;
    for (fact, code) in [(None, "not_found"), (Some(no_delivery), "not_available")] {
        let (terminal, reads) = query_saved_program(true, fact, std::slice::from_ref(&query)).await;
        assert_eq!(reads, 1);
        let ToolOutcome::Failed(error) = &terminal[0].outcome else {
            panic!("terminal task without an original must fail paging");
        };
        assert_eq!(error.control_error_code(), code);
        assert_read_error(&terminal[0], code);
    }
}

fn assert_read_error(delivery: &ToolDelivery, code: &str) {
    let data = delivery.output.data().unwrap();
    assert_eq!(data["error"]["code"], code);
    assert!(data.get("content").is_none(), "{data}");
    assert!(data.get("nextCursor").is_none(), "{data}");
}

struct LiveProgramBatch(bool);

impl ModelSession for LiveProgramBatch {
    async fn prepare(&mut self, request: ModelRequest) -> Result<PreparedModelCall, ModelError> {
        let tool_calls = if std::mem::replace(&mut self.0, true) {
            Vec::new()
        } else {
            [
                (
                    "original-call",
                    "run_code",
                    json!("--! wake_ms=-1\nwhile true do sleep(1000) end"),
                ),
                ("read-live", "task", json!({"op":"read", "id":TASK_ID})),
                ("cancel-live", "task", json!({"op":"cancel", "id":TASK_ID})),
            ]
            .into_iter()
            .map(|(call_id, tool_id, args)| ModelToolCall {
                call_id: call_id.into(),
                tool_id: tool_id.into(),
                arguments: if let Some(source) = args.as_str() {
                    OpaquePayload::new("text/plain", 1, source).unwrap()
                } else {
                    OpaquePayload::new("application/json", 1, args.to_string()).unwrap()
                },
                rejection: None,
                presentation_contract: None,
            })
            .collect()
        };
        Ok(PreparedModelCall::new(async move {
            Ok(ModelStepOutput {
                attempt_id: request.attempt_id,
                base_context_revision: request.context.revision,
                tool_calls,
                content: Vec::new(),
                private_context: None,
                usage: Default::default(),
                turn_action: Default::default(),
            })
        }))
    }

    async fn close(&mut self) -> Result<(), ModelError> {
        Ok(())
    }
}

#[tokio::test]
async fn task_read_of_live_program_is_empty_then_task_cancel_settles_it() {
    let reads = Arc::new(AtomicUsize::new(0));
    let thread = AgentHost::start(
        THREAD_ID.into(),
        DynModelSession::new(LiveProgramBatch(false)),
    )
    .unwrap();
    thread
        .attach_history(HistorySinkHandle::new(SavedOriginal {
            fact: None,
            reads: reads.clone(),
        }))
        .await
        .unwrap();
    thread
        .register_tools(binding_host::native_tools(LuaTool::new(), []))
        .await
        .unwrap();
    let result = tokio::time::timeout(
        Duration::from_secs(10),
        thread.run_turn(binding_host::turn("live")),
    )
    .await;
    let snapshot = thread.snapshot();
    let effects = thread.effects().await.unwrap();
    thread.close().await.unwrap();
    result.unwrap().unwrap();
    assert_eq!(reads.load(Ordering::Relaxed), 0);
    let deliveries = || effects.iter().flat_map(|effect| effect.deliveries.iter());
    let read = deliveries()
        .find(|delivery| delivery.call_id == "read-live")
        .unwrap();
    assert_eq!(
        task_data(read),
        &json!({
            "id":TASK_ID, "cursor":0, "nextCursor":null, "content":"", "terminal":false
        })
    );
    let cancel = deliveries()
        .find(|delivery| delivery.call_id == "cancel-live")
        .unwrap();
    assert_eq!(
        task_data(cancel),
        &json!({"id":TASK_ID,"cancellation":"requested"})
    );
    let [program]: [_; 1] = deliveries()
        .filter(|delivery| delivery.tool_id == "run_code")
        .collect::<Vec<_>>()
        .try_into()
        .unwrap();
    assert!(matches!(program.outcome, ToolOutcome::Cancelled));
    let [(call, receipt)]: [_; 1] = crate::program_evidence::program_receipts(&snapshot.context)
        .try_into()
        .unwrap();
    assert_eq!(call, "original-call");
    assert_eq!(receipt, json!({"id": TASK_ID, "status": "running"}));
    let [report]: [_; 1] = crate::program_evidence::program_reports(&snapshot.context)
        .try_into()
        .unwrap();
    assert_eq!(report.event["id"], TASK_ID);
    assert_eq!(report.event["status"], "cancelled");
}
