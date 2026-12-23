use super::ClosePurpose;
use crate::thread::native_tests::{install, install_idle_controls};
use crate::{
    context::{ContextContent, OpaquePayload},
    model::{
        DynModelSession, ModelError, ModelRequest, ModelSession, ModelStepOutput, ModelToolCall,
        PreparedModelCall,
    },
    thread::{
        AgentHost, ModelStepLimit, ThreadError, ThreadLifecycle, TurnInput,
        cold::{ColdStoreError, StorageFaultKind},
        history_sink::{StorageFaultReport, StorageSignal, ThreadPersistenceLink},
        input::{InputPurpose, ThreadInput},
    },
    tool::{
        ToolOutput,
        opaque::{CallContext, ProcessAdmission, ProcessBootstrap, Registration, ToolError},
    },
};
use pl_agent_tool::{Tool, ToolDefinition, ToolHandle};
use std::sync::{
    Arc, LazyLock,
    atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering},
};
use tokio_util::sync::CancellationToken;

struct BackgroundModel {
    issued: bool,
    closed: Arc<AtomicUsize>,
}

impl ModelSession for BackgroundModel {
    async fn prepare(&mut self, request: ModelRequest) -> Result<PreparedModelCall, ModelError> {
        let tool_calls = if std::mem::replace(&mut self.issued, true) {
            vec![]
        } else {
            vec![ModelToolCall {
                presentation_contract: None,
                rejection: None,
                call_id: "held-call".into(),
                tool_id: "run_code".into(),
                arguments: OpaquePayload::new(
                    "application/json",
                    1,
                    r#"{"code":"launch held process","wakeIntervalMs":-1}"#,
                )
                .unwrap(),
            }]
        };
        Ok(PreparedModelCall::new(async move {
            Ok(ModelStepOutput {
                turn_action: Default::default(),
                attempt_id: request.attempt_id,
                base_context_revision: request.context.revision,
                content: vec![ContextContent::Text {
                    text: "background work accepted".into(),
                }],
                tool_calls,
                private_context: None,
                usage: Default::default(),
            })
        }))
    }

    async fn close(&mut self) -> Result<(), ModelError> {
        self.closed.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }
}

#[derive(Debug, Default)]
struct HeldTool {
    started: CancellationToken,
    cancelled: CancellationToken,
    release: CancellationToken,
    joined: AtomicBool,
    close_attempts: AtomicUsize,
}

struct HeldToolInstance(Arc<HeldTool>);

impl Tool for HeldToolInstance {
    type Input = OpaquePayload;
    type Context = CallContext;
    type Output = ToolOutput;
    type Error = ToolError;

    fn definition(&self) -> &ToolDefinition {
        static DEFINITION: LazyLock<ToolDefinition> = LazyLock::new(|| {
            ToolDefinition::text("held", "Text tool for thread close tests")
                .expect("valid definition")
        });
        &DEFINITION
    }

    async fn execute(
        &self,
        _: OpaquePayload,
        context: CallContext,
    ) -> Result<ToolOutput, ToolError> {
        context
            .tasks
            .as_ref()
            .unwrap()
            .take_process_bootstrap()
            .expect("reserved process")
            .into_reservation::<()>()
            .unwrap();
        self.0.started.cancel();
        context.cancellation.cancelled().await;
        self.0.cancelled.cancel();
        self.0.release.cancelled().await;
        self.0.joined.store(true, Ordering::SeqCst);
        Err(ToolError::new(ThreadError::Cancelled))
    }

    async fn close(&self) -> Result<(), ToolError> {
        assert!(self.0.joined.load(Ordering::SeqCst));
        if self.0.close_attempts.fetch_add(1, Ordering::SeqCst) == 0 {
            return Err(ToolError::new(std::io::Error::other(
                "resource close failed once",
            )));
        }
        Ok(())
    }
}

#[derive(Debug)]
struct SaveProbe {
    admitted: AtomicU64,
    durable: AtomicU64,
    admissions: AtomicUsize,
    signal: tokio::sync::watch::Sender<StorageSignal>,
}

impl SaveProbe {
    fn attach() -> (Arc<Self>, ThreadPersistenceLink) {
        let (link, mut commits, signal) = ThreadPersistenceLink::channel();
        let probe = Arc::new(Self {
            admitted: AtomicU64::new(0),
            durable: AtomicU64::new(0),
            admissions: AtomicUsize::new(0),
            signal,
        });
        let worker = Arc::clone(&probe);
        tokio::spawn(async move {
            while let Some(export) = commits.recv().await {
                let seq = export.effect.sequence;
                worker.admissions.fetch_add(1, Ordering::SeqCst);
                worker.admitted.fetch_max(seq, Ordering::SeqCst);
                worker.durable.fetch_max(seq, Ordering::SeqCst);
                worker.signal.send_modify(|s| {
                    s.durable_sequence = s.durable_sequence.max(seq);
                    s.idle_reclaimable = true;
                });
            }
        });
        (probe, link)
    }

    fn set_fault(&self, fault: bool) {
        self.signal.send_modify(|s| {
            s.fault = fault.then(|| StorageFaultReport {
                kind: StorageFaultKind::WriteFailed,
                generation: 1,
                error: Arc::new(ColdStoreError {
                    source: Box::new(std::io::Error::other(
                        "final save must be skipped for deletion",
                    )),
                }),
            });
        });
    }
}

async fn close(thread: &AgentHost, purpose: ClosePurpose) -> Result<(), ThreadError> {
    match purpose {
        ClosePurpose::Preserve => thread.close().await,
        ClosePurpose::Delete => thread.close_for_deletion().await,
    }
}

async fn exercise_close(purpose: ClosePurpose) {
    let model_closed = Arc::new(AtomicUsize::new(0));
    let thread = AgentHost::start(
        "close-purpose".into(),
        DynModelSession::new(BackgroundModel {
            issued: false,
            closed: model_closed.clone(),
        }),
    )
    .unwrap();
    let (store, link) = SaveProbe::attach();
    thread.attach_history(link).await.unwrap();
    let tool = Arc::new(HeldTool::default());
    let instance = HeldToolInstance(tool.clone());
    let registration =
        Registration::prepare("held".into(), instance.definition().clone(), false).unwrap();
    install(
        &thread,
        |_, context| async move {
            let receipt = context
                .tasks
                .unwrap()
                .spawn_nested("held".into(), OpaquePayload::text("held"))
                .await
                .map_err(ToolError::new)?;
            Ok(ToolOutput::json(
                serde_json::json!({"output": receipt.id, "error": null}),
            ))
        },
        vec![
            registration
                .attach(ToolHandle::new(instance))
                .with_process_spawn(ProcessAdmission::new(
                    |_| Ok("workspace".into()),
                    |_, domain| Ok(ProcessBootstrap::new(domain.to_owned(), ())),
                )),
        ],
    )
    .await;
    thread
        .run_turn(TurnInput {
            turn_id: "background".into(),
            attempt_prefix: "attempt".into(),
            content: vec![ContextContent::Text {
                text: "start background work".into(),
            }],
            max_model_steps: ModelStepLimit::Limited(3.try_into().unwrap()),
            cancellation: CancellationToken::new(),
        })
        .await
        .unwrap();
    tool.started.cancelled().await;
    thread
        .submit_input(
            ThreadInput {
                id: "queued-before-close".into(),
                purpose: InputPurpose::Message,
                payload: OpaquePayload::text("pending work"),
                context: vec![ContextContent::Text {
                    text: "pending work".into(),
                }],
            },
            None,
        )
        .await
        .unwrap();
    assert!(thread.snapshot().continuation.is_none());
    let target_seq = thread.snapshot().commit_sequence;
    while store.admitted.load(Ordering::SeqCst) < target_seq {
        tokio::task::yield_now().await;
    }
    let admissions = store.admissions.load(Ordering::SeqCst);
    store.set_fault(true);
    let mut closing = Box::pin(close(&thread, purpose));
    tokio::select! {
        result = &mut closing => panic!("close skipped the real task join: {result:?}"),
        () = tool.cancelled.cancelled() => {}
    }
    assert!(!tool.joined.load(Ordering::SeqCst));
    assert!(futures::poll!(&mut closing).is_pending());
    tool.release.cancel();
    assert!(closing.await.is_err(), "first resource close must fail");
    assert!(tool.joined.load(Ordering::SeqCst));
    assert_eq!(model_closed.load(Ordering::SeqCst), 1);

    match purpose {
        ClosePurpose::Delete => {
            close(&thread, purpose).await.unwrap();
            assert_eq!(store.admissions.load(Ordering::SeqCst), admissions);
            assert!(thread.snapshot().continuation.is_none());
        }
        ClosePurpose::Preserve => {
            assert!(
                close(&thread, purpose).await.is_err(),
                "save failure is retained"
            );
            let target_seq = thread.snapshot().commit_sequence;
            while store.admitted.load(Ordering::SeqCst) < target_seq {
                tokio::task::yield_now().await;
            }
            assert!(store.admissions.load(Ordering::SeqCst) > admissions);
            assert!(thread.snapshot().continuation.is_some());
            store.set_fault(false);
            close(&thread, purpose).await.unwrap();
        }
    }
    assert_eq!(thread.snapshot().lifecycle, ThreadLifecycle::Closed);
    assert!(tool.close_attempts.load(Ordering::SeqCst) >= 2);
    assert_eq!(model_closed.load(Ordering::SeqCst), 1);
    assert!(matches!(
        close(&thread, purpose).await,
        Err(ThreadError::Closed)
    ));
}

#[tokio::test]
async fn deletion_close_joins_background_and_retries_resources_without_final_save() {
    tokio::time::timeout(
        std::time::Duration::from_secs(10),
        exercise_close(ClosePurpose::Delete),
    )
    .await
    .unwrap();
}

#[tokio::test]
async fn preserving_close_joins_background_and_retains_final_save_failure() {
    tokio::time::timeout(
        std::time::Duration::from_secs(10),
        exercise_close(ClosePurpose::Preserve),
    )
    .await
    .unwrap();
}

struct ActiveModel {
    started: CancellationToken,
    call_dropped: Arc<AtomicBool>,
    closing: CancellationToken,
    release: CancellationToken,
    closed: Arc<AtomicBool>,
}

struct CallDrop(Arc<AtomicBool>);
impl Drop for CallDrop {
    fn drop(&mut self) {
        self.0.store(true, Ordering::SeqCst);
    }
}

impl ModelSession for ActiveModel {
    async fn prepare(&mut self, request: ModelRequest) -> Result<PreparedModelCall, ModelError> {
        let started = self.started.clone();
        let dropped = self.call_dropped.clone();
        Ok(PreparedModelCall::new(async move {
            let _call = CallDrop(dropped);
            started.cancel();
            request.cancellation.cancelled().await;
            Err(ModelError {
                context_recovery: None,
                kind: crate::model::ModelFailureKind::Cancelled,
                details: None,
                usage: Box::default(),
                source: None,
            })
        }))
    }

    async fn close(&mut self) -> Result<(), ModelError> {
        assert!(self.call_dropped.load(Ordering::SeqCst));
        self.closing.cancel();
        self.release.cancelled().await;
        self.closed.store(true, Ordering::SeqCst);
        Ok(())
    }
}

async fn exercise_active_turn_close(purpose: ClosePurpose) {
    let started = CancellationToken::new();
    let closing = CancellationToken::new();
    let release = CancellationToken::new();
    let call_dropped = Arc::new(AtomicBool::new(false));
    let model_closed = Arc::new(AtomicBool::new(false));
    let thread = AgentHost::start(
        "active-close".into(),
        DynModelSession::new(ActiveModel {
            started: started.clone(),
            call_dropped: call_dropped.clone(),
            closing: closing.clone(),
            release: release.clone(),
            closed: model_closed.clone(),
        }),
    )
    .unwrap();
    install_idle_controls(&thread).await;
    let (store, link) = SaveProbe::attach();
    thread.attach_history(link).await.unwrap();
    let running = {
        let thread = thread.clone();
        tokio::spawn(async move {
            thread
                .run_turn(TurnInput {
                    turn_id: "still-running".into(),
                    attempt_prefix: "active-attempt".into(),
                    content: vec![ContextContent::Text {
                        text: "execute".into(),
                    }],
                    max_model_steps: ModelStepLimit::Limited(3.try_into().unwrap()),
                    cancellation: CancellationToken::new(),
                })
                .await
        })
    };
    started.cancelled().await;
    assert!(thread.snapshot().execution.is_some());
    let target_seq = thread.snapshot().commit_sequence;
    while store.admitted.load(Ordering::SeqCst) < target_seq {
        tokio::task::yield_now().await;
    }
    let admissions = store.admissions.load(Ordering::SeqCst);
    store.set_fault(true);
    let mut closing_thread = Box::pin(close(&thread, purpose));
    tokio::select! {
        result = &mut closing_thread => panic!("close skipped model cleanup: {result:?}"),
        () = closing.cancelled() => {}
    }
    assert!(call_dropped.load(Ordering::SeqCst));
    assert!(!model_closed.load(Ordering::SeqCst));
    assert!(futures::poll!(&mut closing_thread).is_pending());
    assert!(matches!(
        running.await.unwrap(),
        Err(ThreadError::Cancelled)
    ));
    assert_eq!(
        thread.snapshot().continuation.is_some(),
        purpose == ClosePurpose::Preserve
    );
    release.cancel();
    let result = closing_thread.await;
    assert!(model_closed.load(Ordering::SeqCst));
    match purpose {
        ClosePurpose::Delete => {
            result.unwrap();
            assert_eq!(store.admissions.load(Ordering::SeqCst), admissions);
            assert!(thread.snapshot().continuation.is_none());
        }
        ClosePurpose::Preserve => {
            assert!(result.is_err());
            let target_seq = thread.snapshot().commit_sequence;
            while store.admitted.load(Ordering::SeqCst) < target_seq {
                tokio::task::yield_now().await;
            }
            assert!(store.admissions.load(Ordering::SeqCst) > admissions);
            let continuation = thread.snapshot().continuation.clone().unwrap();
            assert_eq!(
                continuation.reason,
                Some(crate::thread::ContinuationReason::HostShutdown)
            );
            store.set_fault(false);
            thread.close().await.unwrap();
        }
    }
}

#[tokio::test]
async fn deletion_close_cancels_active_model_without_recovery_or_final_flush() {
    tokio::time::timeout(
        std::time::Duration::from_secs(10),
        exercise_active_turn_close(ClosePurpose::Delete),
    )
    .await
    .unwrap();
}

#[tokio::test]
async fn preserving_close_cancels_active_model_with_host_shutdown_and_final_flush() {
    tokio::time::timeout(
        std::time::Duration::from_secs(10),
        exercise_active_turn_close(ClosePurpose::Preserve),
    )
    .await
    .unwrap();
}

#[tokio::test]
async fn deletion_seal_ignores_faulted_storage_signal_and_closes_cleanly() {
    tokio::time::timeout(std::time::Duration::from_secs(10), async {
        let thread = AgentHost::start_current("faulted-delete".into(), None).unwrap();
        let (store, link) = SaveProbe::attach();
        thread.attach_history(link).await.unwrap();
        thread
            .submit_input(
                ThreadInput {
                    id: "owed-before-delete".into(),
                    purpose: InputPurpose::Message,
                    payload: OpaquePayload::text("unsaved input"),
                    context: vec![ContextContent::Text {
                        text: "unsaved input".into(),
                    }],
                },
                None,
            )
            .await
            .unwrap();
        let target_seq = thread.snapshot().commit_sequence;
        while store.admitted.load(Ordering::SeqCst) < target_seq {
            tokio::task::yield_now().await;
        }
        let admissions = store.admissions.load(Ordering::SeqCst);
        store.set_fault(true);
        thread.prepare_close_for_deletion();
        thread.close_for_deletion().await.unwrap();
        assert_eq!(store.admissions.load(Ordering::SeqCst), admissions);
        assert_eq!(thread.snapshot().lifecycle, ThreadLifecycle::Closed);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn preserving_close_fails_on_storage_fault_signal_and_succeeds_after_recovery() {
    tokio::time::timeout(std::time::Duration::from_secs(10), async {
        let thread = AgentHost::start_current("faulted-preserve".into(), None).unwrap();
        let (store, link) = SaveProbe::attach();
        thread.attach_history(link).await.unwrap();
        thread
            .submit_input(
                ThreadInput {
                    id: "owed-before-preserve".into(),
                    purpose: InputPurpose::Message,
                    payload: OpaquePayload::text("pending save"),
                    context: vec![],
                },
                None,
            )
            .await
            .unwrap();
        store.set_fault(true);
        assert!(thread.close().await.is_err());
        assert_eq!(thread.snapshot().lifecycle, ThreadLifecycle::Closing);
        store.set_fault(false);
        thread.close().await.unwrap();
        assert_eq!(thread.snapshot().lifecycle, ThreadLifecycle::Closed);
    })
    .await
    .unwrap();
}

struct PreparingModel {
    entered: CancellationToken,
    release: CancellationToken,
}

impl ModelSession for PreparingModel {
    async fn prepare(&mut self, request: ModelRequest) -> Result<PreparedModelCall, ModelError> {
        self.entered.cancel();
        tokio::select! {
            () = self.release.cancelled() => {}
            () = request.cancellation.cancelled() => {
                return Err(ModelError {
                    context_recovery: None,
                    kind: crate::model::ModelFailureKind::Cancelled,
                    details: None,
                    usage: Box::default(),
                    source: None,
                });
            }
        }
        Ok(PreparedModelCall::new(async move {
            Ok(ModelStepOutput {
                turn_action: Default::default(),
                attempt_id: request.attempt_id,
                base_context_revision: request.context.revision,
                content: vec![],
                tool_calls: vec![],
                private_context: None,
                usage: Default::default(),
            })
        }))
    }

    async fn close(&mut self) -> Result<(), ModelError> {
        Ok(())
    }
}

#[tokio::test]
async fn drain_execution_stops_preparing_turn_before_turn_record_exists() {
    tokio::time::timeout(std::time::Duration::from_secs(10), async {
        let entered = CancellationToken::new();
        let release = CancellationToken::new();
        let thread = AgentHost::start(
            "drain-preparing".into(),
            DynModelSession::new(PreparingModel {
                entered: entered.clone(),
                release: release.clone(),
            }),
        )
        .unwrap();
        install_idle_controls(&thread).await;
        let running = tokio::spawn({
            let thread = thread.clone();
            async move {
                thread
                    .run_turn(TurnInput {
                        turn_id: "prep-turn".into(),
                        attempt_prefix: "prep".into(),
                        content: vec![ContextContent::Text { text: "hi".into() }],
                        max_model_steps: ModelStepLimit::Limited(1.try_into().unwrap()),
                        cancellation: CancellationToken::new(),
                    })
                    .await
            }
        });
        entered.cancelled().await;
        assert!(thread.snapshot().execution.is_some());
        thread.drain_execution().await.unwrap();
        assert!(thread.snapshot().execution.is_none());
        assert!(matches!(
            running.await.unwrap(),
            Err(ThreadError::Cancelled)
        ));
        thread.close().await.unwrap();
    })
    .await
    .unwrap();
}

struct FailModelCloseOnce {
    attempts: Arc<AtomicUsize>,
    first_failed: CancellationToken,
}

impl ModelSession for FailModelCloseOnce {
    async fn prepare(&mut self, request: ModelRequest) -> Result<PreparedModelCall, ModelError> {
        Ok(PreparedModelCall::new(async move {
            Ok(ModelStepOutput {
                turn_action: Default::default(),
                attempt_id: request.attempt_id,
                base_context_revision: request.context.revision,
                content: vec![],
                tool_calls: vec![],
                private_context: None,
                usage: Default::default(),
            })
        }))
    }

    async fn close(&mut self) -> Result<(), ModelError> {
        if self.attempts.fetch_add(1, Ordering::SeqCst) == 0 {
            self.first_failed.cancel();
            return Err(ModelError {
                context_recovery: None,
                kind: crate::model::ModelFailureKind::Unavailable,
                details: None,
                usage: Box::default(),
                source: None,
            });
        }
        Ok(())
    }
}

#[tokio::test]
async fn concurrent_close_coalesces_upgrades_to_delete_and_allows_observation_while_closing() {
    tokio::time::timeout(std::time::Duration::from_secs(10), async {
        let model_attempts = Arc::new(AtomicUsize::new(0));
        let first_failed = CancellationToken::new();
        let thread = AgentHost::start(
            "coalesce-close".into(),
            DynModelSession::new(FailModelCloseOnce {
                attempts: model_attempts.clone(),
                first_failed: first_failed.clone(),
            }),
        )
        .unwrap();
        let c1 = tokio::spawn({
            let thread = thread.clone();
            async move { thread.close().await }
        });
        first_failed.cancelled().await;
        assert!(c1.await.unwrap().is_err());
        assert_eq!(thread.snapshot().lifecycle, ThreadLifecycle::Closing);

        let observer = thread.subscribe_events();
        assert_eq!(observer.view.lifecycle, ThreadLifecycle::Closing);

        // Retry with concurrent Preserve + Delete upgrade coalesces cleanly.
        let c2 = tokio::spawn({
            let thread = thread.clone();
            async move { thread.close().await }
        });
        let c3 = tokio::spawn({
            let thread = thread.clone();
            async move { thread.close_for_deletion().await }
        });
        c2.await.unwrap().unwrap();
        c3.await.unwrap().unwrap();
        assert_eq!(model_attempts.load(Ordering::SeqCst), 2);
        assert_eq!(thread.snapshot().lifecycle, ThreadLifecycle::Closed);
    })
    .await
    .unwrap();
}
