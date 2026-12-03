use super::*;
use crate::context::ResourceReference;
use crate::thread::{
    cold::{
        ColdStoreError, DurableToolTask, OutputRepair, OutputRetryFuture, OutputRetryObligation,
        OutputRetryOutcome, OutputStorageFault, StorageFaultKind, StorageIdleStatus,
        StoragePressure,
    },
    history_sink::{HistorySink, HistorySinkHandle},
};
use std::sync::{
    Mutex,
    atomic::{AtomicBool, AtomicUsize, Ordering},
};

#[derive(Debug, Default)]
struct History {
    exports: Mutex<Vec<Arc<HistoryExport>>>,
    reads: Mutex<Vec<String>>,
    fail_next_read: AtomicBool,
}

impl History {
    fn original(&self, id: &str) -> Option<DurableToolTask> {
        self.exports.lock().unwrap().iter().find_map(|export| {
            let effect = &export.effect;
            let task = effect
                .tasks
                .iter()
                .find(|task| task.id == id && task.status.is_terminal())?;
            let delivery = effect
                .deliveries
                .iter()
                .find(|delivery| delivery.call_id == task.call_id)?;
            Some(DurableToolTask {
                task: task.clone(),
                delivery: Some(delivery.clone()),
            })
        })
    }

    fn repairs(&self) -> Vec<OutputRepair> {
        self.exports
            .lock()
            .unwrap()
            .iter()
            .flat_map(|export| export.effect.delivery_repairs.iter().cloned())
            .collect()
    }
}

impl HistorySink for Arc<History> {
    fn fold_usage(&self, _: &mut UsageSummary, _: &ThreadEffectBatch) {}

    fn reserve_observed_item(&self, _: &str, _: &str, _: &str) -> Result<(), ColdStoreError> {
        Ok(())
    }

    fn reserve_operation_output(
        &self,
        _: &str,
        _: &str,
        max_bytes: u64,
    ) -> Result<u64, ColdStoreError> {
        Ok(max_bytes)
    }

    fn charge_operation_output(&self, _: &str, _: &str, _: u64) -> Result<(), ColdStoreError> {
        Ok(())
    }

    fn release_operation_output(&self, _: &str, _: &str) {}

    fn pressure(&self, _: &str) -> StoragePressure {
        StoragePressure {
            durable_sequence: self
                .exports
                .lock()
                .unwrap()
                .last()
                .map_or(0, |export| export.effect.sequence),
            ..StoragePressure::default()
        }
    }

    fn idle_status(&self, thread: &str) -> StorageIdleStatus {
        StorageIdleStatus {
            pressure: self.pressure(thread),
            reclaimable_thread_bytes: Some(0),
        }
    }

    fn subscribe_pressure(&self, _: &str) -> Option<watch::Receiver<()>> {
        None
    }

    fn admit(&self, thread: &str, export: Arc<HistoryExport>) -> Result<(), ColdStoreError> {
        assert_eq!(thread, "native");
        self.exports.lock().unwrap().push(export);
        Ok(())
    }

    async fn read_saved_tool_task(
        &self,
        thread: &str,
        id: &str,
    ) -> Result<Option<DurableToolTask>, ColdStoreError> {
        assert_eq!(thread, "native");
        self.reads.lock().unwrap().push(id.to_owned());
        if self.fail_next_read.swap(false, Ordering::SeqCst) {
            return Err(storage_error("cold lookup unavailable"));
        }
        Ok(self.original(id))
    }
}

fn storage_error(message: &str) -> ColdStoreError {
    ColdStoreError {
        source: Box::new(std::io::Error::other(message)),
    }
}

#[derive(Debug)]
struct ArchiveRepair {
    call_id: String,
    attempts: Arc<AtomicUsize>,
}

impl OutputRetryObligation for ArchiveRepair {
    fn identity(&self) -> String {
        self.call_id.clone()
    }

    fn retry(&self) -> OutputRetryFuture<'_> {
        Box::pin(async move {
            self.attempts.fetch_add(1, Ordering::SeqCst);
            Ok(OutputRetryOutcome::StoredWithRepair(OutputRepair {
                call_id: self.call_id.clone(),
                reference: ResourceReference::new(
                    "pl.test.resource:cold-repair".into(),
                    format!("sha256:{}", "12".repeat(32)),
                    1,
                    "text/plain".into(),
                )
                .unwrap(),
            }))
        })
    }

    fn received_bytes(&self) -> u64 {
        1
    }

    fn location(&self) -> String {
        self.call_id.clone()
    }

    fn kind(&self) -> StorageFaultKind {
        StorageFaultKind::WriteFailed
    }
}

struct FailedProcessArchive {
    release: CancellationToken,
    attempts: Arc<AtomicUsize>,
}

impl Tool for FailedProcessArchive {
    type Input = OpaquePayload;
    type Context = CallContext;
    type Output = ToolOutput;
    type Error = ToolError;

    fn definition(&self) -> &ToolDefinition {
        static DEFINITION: LazyLock<ToolDefinition> = LazyLock::new(|| {
            ToolDefinition::text("archive_probe", "Process with a failed output archive").unwrap()
        });
        &DEFINITION
    }

    async fn execute(
        &self,
        _: OpaquePayload,
        context: CallContext,
    ) -> Result<ToolOutput, ToolError> {
        self.release.cancelled().await;
        Err(ToolError::new(
            OutputStorageFault::new(
                StorageFaultKind::WriteFailed,
                Arc::new(storage_error("original archive failed")),
            )
            .with_obligation(Arc::new(ArchiveRepair {
                call_id: context.call_id,
                attempts: self.attempts.clone(),
            })),
        )
        .with_output(ToolOutput::json(json!({"text": "captured"}))))
    }
}

#[tokio::test]
async fn evicted_delivery_uses_history_for_repair_and_original_program_queries() {
    // Complete enough already admitted siblings during the pause to evict both old deliveries.
    const SIBLINGS: usize = 257;
    let (thread, mut steps) = model_thread();
    let history = Arc::new(History::default());
    thread
        .attach_history(HistorySinkHandle::new(history.clone()))
        .await
        .unwrap();
    let release_process = CancellationToken::new();
    let archive_attempts = Arc::new(AtomicUsize::new(0));
    let process = FailedProcessArchive {
        release: release_process.clone(),
        attempts: archive_attempts.clone(),
    };
    let registration =
        Registration::prepare("archive_probe".into(), process.definition().clone(), false)
            .unwrap()
            .attach(ToolHandle::new(process))
            .with_process_spawn(ProcessAdmission::new(
                |_| Ok("workspace".into()),
                |_, _| Ok(ProcessBootstrap::new("workspace".into(), ())),
            ));
    let release_first = CancellationToken::new();
    let release_siblings = CancellationToken::new();
    let release_parent = CancellationToken::new();
    let (started, mut starts) = mpsc::unbounded_channel();
    install(
        &thread,
        {
            let release_first = release_first.clone();
            let release_siblings = release_siblings.clone();
            let release_parent = release_parent.clone();
            move |arguments, context| {
                let input: Value = serde_json::from_str(arguments.content()).unwrap();
                let code = input["code"].as_str().unwrap();
                let release = match code {
                    "parent" => release_parent.clone(),
                    "first" => release_first.clone(),
                    _ => release_siblings.clone(),
                };
                let parent = code == "parent";
                let started = started.clone();
                async move {
                    let process = if parent {
                        Some(
                            context
                                .tasks
                                .unwrap()
                                .spawn_nested("archive_probe".into(), OpaquePayload::text("keep"))
                                .await
                                .unwrap()
                                .id,
                        )
                    } else {
                        None
                    };
                    started.send(process).unwrap();
                    release.cancelled().await;
                    Ok(ToolOutput::json(
                        json!({"output": "原始 🧭", "error": null}),
                    ))
                }
            }
        },
        vec![registration],
    )
    .await;
    let running = run(&thread);
    let mut calls = vec![call(
        "parent",
        "run_code",
        json!({"code": "parent","wakeIntervalMs":-1}),
    )];
    calls.extend((0..SIBLINGS).map(|index| {
        call(
            &format!("sibling-{index}"),
            "run_code",
            json!({"code": if index == 0 {"first"} else {"sibling"}, "wakeIntervalMs": -1}),
        )
    }));
    next_step(&mut steps).await.respond.send(calls).unwrap();
    let process_id = tokio::time::timeout(Duration::from_secs(15), async {
        let mut process_id = None;
        for _ in 0..=SIBLINGS {
            if let Some(id) = starts.recv().await.unwrap() {
                process_id = Some(id);
            }
        }
        process_id.unwrap()
    })
    .await
    .expect("all Programs admitted before storage paused");
    release_process.cancel();
    let fault = observe(&thread, |snapshot| {
        snapshot.persistence.resume_required && history.original(&process_id).is_some()
    })
    .await;
    release_first.cancel();
    let old = "task:sibling-0";
    observe(&thread, |_| history.original(old).is_some()).await;
    release_siblings.cancel();
    // The full retention window must complete and persist before testing eviction.
    observe_within(&thread, Duration::from_secs(5), |snapshot| {
        !snapshot
            .tasks
            .values()
            .any(|task| task.id.starts_with("task:sibling-") && !task.status.is_terminal())
            && snapshot.persistence.durable_sequence == snapshot.commit_sequence
    })
    .await;
    let snapshot = thread.snapshot();
    let process_original = history.original(&process_id).unwrap().delivery.unwrap();
    assert!(
        !snapshot
            .deliveries
            .iter()
            .any(|delivery| delivery.call_id == process_original.call_id)
    );
    assert!(!thread.effects().await.unwrap().iter().any(|effect| {
        effect
            .deliveries
            .iter()
            .any(|delivery| delivery.call_id == process_original.call_id)
    }));
    history.fail_next_read.store(true, Ordering::SeqCst);
    let error = thread.retry_output_storage().await.unwrap_err();
    assert!(matches!(&error, ThreadError::Storage(_)));
    assert!(
        error.to_string().contains("cold lookup unavailable"),
        "{error}"
    );
    assert!(history.repairs().is_empty());
    assert!(!thread.snapshot().persistence.resume_ready);
    assert!(matches!(
        thread
            .resume_storage(fault.persistence.fault_generation)
            .await,
        Err(ThreadError::StorageRecoveryUnverified { .. })
    ));
    thread.retry_output_storage().await.unwrap();
    thread.retry_output_storage().await.unwrap();
    assert_eq!(archive_attempts.load(Ordering::SeqCst), 1);
    let repairs = history.repairs();
    assert_eq!(repairs.len(), 1);
    assert_eq!(repairs[0].call_id, process_original.call_id);
    assert_eq!(repairs[0].reference.id(), "pl.test.resource:cold-repair");
    assert_eq!(
        history.reads.lock().unwrap().as_slice(),
        [process_id.as_str(), process_id.as_str()]
    );
    assert!(
        !thread
            .snapshot()
            .inbox
            .iter()
            .any(|record| record.message.source_id == process_id)
    );
    assert_eq!(
        history
            .exports
            .lock()
            .unwrap()
            .iter()
            .flat_map(|export| export.effect.deliveries.iter())
            .filter(|delivery| delivery.call_id == process_original.call_id)
            .count(),
        1
    );

    release_parent.cancel();
    observe(&thread, |snapshot| snapshot.persistence.resume_ready).await;
    thread
        .resume_storage(fault.persistence.fault_generation)
        .await
        .unwrap();
    let completion = next_step(&mut steps).await;
    assert_eq!(completion.request.context.records.iter().filter(|record| {
        matches!(&record.source, ContextSource::AgentMessage { source_id, .. } if source_id == &process_id)
    }).count(), 1);
    completion
        .respond
        .send(vec![
            call("get-old", "task", json!({"op":"get","id":old})),
            call("read-old", "task", json!({"op":"read","id":old})),
        ])
        .unwrap();
    let queried = next_step(&mut steps).await;
    let result = |id: &str| -> Value {
        let record = queried.request.context.records.iter().find(|record| {
            matches!(&record.source, ContextSource::ToolResult { call_id, .. } if call_id == id)
        }).unwrap();
        let [ContextContent::Text { text }] = record.content.as_slice() else {
            panic!("expected one JSON control result");
        };
        serde_json::from_str(text).unwrap()
    };
    assert_eq!(result("get-old")["id"], old);
    assert_eq!(result("get-old")["resultAvailable"], true);
    let expected = history.original(old).unwrap().delivery.unwrap();
    let page = result("read-old");
    assert_eq!(page["terminal"], true);
    assert_eq!(
        page["content"],
        serde_json::to_string(expected.output.result()).unwrap()
    );
    assert_eq!(
        history.reads.lock().unwrap().as_slice(),
        [process_id.as_str(), process_id.as_str(), old, old]
    );
    queried.respond.send(Vec::new()).unwrap();
    complete(running).await;
    thread.close().await.unwrap();
}
