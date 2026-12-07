//! Owns failed candidate closures across refresh retries and cancelled shutdown waiters.
use any_agent::{
    thread::{AgentHost, RuntimeBundle, ThreadError, ThreadSnapshot},
    tool::opaque::{RejectedTools, ToolError},
};
use pl_lifecycle::TaskCompletion;
use std::sync::{Arc, Mutex};

#[derive(Clone, Default)]
pub(crate) struct NativeToolCandidates {
    entries: Arc<Mutex<Vec<Arc<Entry>>>>,
}
struct Entry {
    thread: AgentHost,
    operation: Option<String>,
    gate: tokio::sync::Mutex<()>,
    resources: Mutex<Option<Resources>>,
}
enum Resources {
    Failed(Arc<tokio::task::JoinError>),
    Rejected(Box<RejectedTools>),
    // The owned transfer may retire candidates or register a final reconfiguration.
    // Joining is replayable, but a resource-bearing failure is transferred only once under gate.
    Retiring(TaskCompletion<Mutex<Option<TransferFailure>>>),
}
#[derive(Debug)]
enum TransferFailure {
    Core(ThreadError),
    // The product has already transferred any remaining persistence/recovery obligation to its
    // existing owners before returning this resource-free error. Core must not be replayed.
    Product(anyhow::Error),
}
struct Lease {
    entry: Arc<Entry>,
    resources: Option<Resources>,
}
impl Drop for Lease {
    fn drop(&mut self) {
        if let Some(resources) = self.resources.take() {
            *self
                .entry
                .resources
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(resources);
        }
    }
}
#[derive(Debug, thiserror::Error)]
#[error("rejected tool candidate cleanup failed: {0}")]
struct CleanupFailure(#[source] Arc<ToolError>);

#[derive(Debug, thiserror::Error)]
#[error(
    "tool candidate retirement failed ({cleanup}); operation: {operation:?}; original refusal: {rejection:?}"
)]
struct RetirementFailure {
    cleanup: String,
    operation: Option<String>,
    rejection: Option<String>,
}

impl NativeToolCandidates {
    pub(crate) fn has_obligations(&self) -> bool {
        !self
            .entries
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .is_empty()
    }
    pub(crate) fn retain(&self, thread: AgentHost, resources: Box<RejectedTools>) {
        self.insert(thread, Resources::Rejected(resources), None);
    }

    pub(crate) async fn stage_runtime_bundle(
        &self,
        thread: AgentHost,
        update: any_agent::thread::RuntimeBundle,
    ) -> anyhow::Result<any_agent::thread::RuntimeBundleReceipt> {
        let owner = thread.clone();
        let operation = format!("install Native resources {}", update.desired);
        self.transfer(thread, operation, async move {
            owner
                .apply_runtime_update(update)
                .await
                .map_err(TransferFailure::Core)
        })
        .await
    }

    /// Owns both the core handoff and the mandatory product continuation. The continuation must
    /// transfer any unfinished persistence/recovery obligation before returning an error.
    pub(super) async fn reconfigure<T, F, C>(
        &self,
        thread: AgentHost,
        update: RuntimeBundle,
        operation: String,
        complete: F,
    ) -> anyhow::Result<T>
    where
        T: Send + 'static,
        F: FnOnce(Arc<ThreadSnapshot>) -> C + Send + 'static,
        C: std::future::Future<Output = anyhow::Result<T>> + Send + 'static,
    {
        let owner = thread.clone();
        self.transfer(thread, operation, async move {
            let receipt = owner
                .apply_runtime_update(update)
                .await
                .map_err(TransferFailure::Core)?;
            let snapshot = receipt
                .installed()
                .await
                .map_err(|error| TransferFailure::Product(anyhow::Error::new(error)))?;
            complete(snapshot).await.map_err(TransferFailure::Product)
        })
        .await
    }

    async fn transfer<T: Send + 'static>(
        &self,
        thread: AgentHost,
        operation: String,
        transfer: impl std::future::Future<Output = Result<T, TransferFailure>> + Send + 'static,
    ) -> anyhow::Result<T> {
        let (completed, result) = tokio::sync::oneshot::channel();
        let transfer_operation = operation.clone();
        let task = tokio::spawn(async move {
            match transfer.await {
                Ok(value) => {
                    // All product obligations are complete (or durably transferred) before this
                    // response. Losing its receiver never discards a post-commit continuation.
                    let _ = completed.send(Ok(value));
                    Mutex::new(None)
                }
                Err(error) => {
                    let diagnostic = match &error {
                        TransferFailure::Core(ThreadError::RejectedTools(resources)) => {
                            RetirementFailure {
                                cleanup: resources.to_string(),
                                operation: Some(transfer_operation),
                                rejection: resources.rejection().map(ToString::to_string),
                            }
                            .into()
                        }
                        TransferFailure::Core(error) => anyhow::anyhow!(
                            "tool transfer failed ({error}); operation: {transfer_operation}"
                        ),
                        TransferFailure::Product(error) => anyhow::anyhow!(
                            "product completion failed ({error:#}); operation: {transfer_operation}"
                        ),
                    };
                    // Another retry waiter can settle the task first. Keep the original outcome
                    // available independently, but leave its resource box in this owned task.
                    let _ = completed.send(Err(diagnostic));
                    Mutex::new(Some(error))
                }
            }
        });
        let entry = self.insert(
            thread,
            Resources::Retiring(TaskCompletion::from_join_handle(task)),
            Some(operation),
        );
        let settlement = self.retry_entry(entry).await;
        match (result.await, settlement) {
            (Ok(Ok(value)), Ok(())) => Ok(value),
            (_, Err(error)) | (Ok(Err(error)), Ok(())) => Err(error),
            (Err(error), Ok(())) => Err(error.into()),
        }
    }

    fn insert(
        &self,
        thread: AgentHost,
        resources: Resources,
        operation: Option<String>,
    ) -> Arc<Entry> {
        let entry = Arc::new(Entry {
            thread,
            operation,
            gate: Default::default(),
            resources: Mutex::new(Some(resources)),
        });
        self.entries
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(entry.clone());
        entry
    }
    pub(crate) async fn retry(&self, thread: Option<&AgentHost>) -> anyhow::Result<()> {
        let entries = self
            .entries
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .iter()
            .filter(|entry| thread.is_none_or(|thread| thread.same_instance(&entry.thread)))
            .cloned()
            .collect::<Vec<_>>();
        let outcomes =
            futures::future::join_all(entries.into_iter().map(|entry| self.retry_entry(entry)))
                .await;
        for outcome in outcomes {
            outcome?;
        }
        Ok(())
    }

    async fn retry_entry(&self, entry: Arc<Entry>) -> anyhow::Result<()> {
        // This permit serializes cleanup operations; the resource data lock never spans IO.
        let _permit = entry.gate.lock().await;
        let resources = entry
            .resources
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take();
        let mut lease = Lease {
            entry: entry.clone(),
            resources,
        };
        match &mut lease.resources {
            Some(Resources::Rejected(resources)) => {
                if let Err(error) = resources.retry_close().await {
                    let error = anyhow::Error::new(CleanupFailure(error));
                    return Err(match &entry.operation {
                        Some(operation) => error.context(operation.clone()),
                        None => error,
                    });
                }
                lease.resources = None;
            }
            Some(Resources::Retiring(task)) => {
                let result = task.join().await;
                // A cancelled waiter returns this same completion via Lease. Only the gate
                // holder may take a business failure and transfer its original resource box.
                lease.resources = None;
                let result = match result {
                    Ok(result) => result,
                    Err(error) => {
                        lease.resources = Some(Resources::Failed(error.clone()));
                        return Err(anyhow::Error::new(
                            crate::thread_assembler::ThreadAssemblyError::Resource {
                                operation: "join Native candidate transfer",
                                source: Box::new(error),
                            },
                        ));
                    }
                };
                let failure = result
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .take();
                if let Some(error) = failure {
                    match error {
                        TransferFailure::Core(ThreadError::RejectedTools(resources)) => {
                            let diagnostic = RetirementFailure {
                                cleanup: resources.to_string(),
                                operation: entry.operation.clone(),
                                rejection: resources.rejection().map(ToString::to_string),
                            };
                            lease.resources = Some(Resources::Rejected(resources));
                            return Err(diagnostic.into());
                        }
                        TransferFailure::Core(error) => {
                            self.remove(&entry);
                            return Err(error.into());
                        }
                        TransferFailure::Product(error) => {
                            self.remove(&entry);
                            return Err(error);
                        }
                    }
                }
            }
            Some(Resources::Failed(error)) => {
                return Err(anyhow::Error::new(
                    crate::thread_assembler::ThreadAssemblyError::Resource {
                        operation: "join Native candidate transfer",
                        source: Box::new(error.clone()),
                    },
                ));
            }
            None => {}
        }
        self.remove(&entry);
        Ok(())
    }

    fn remove(&self, entry: &Arc<Entry>) {
        self.entries
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .retain(|current| !Arc::ptr_eq(current, entry));
    }
}

#[cfg(test)]
mod tests {
    use any_agent::{
        context::OpaquePayload,
        tool::{
            ToolOutput,
            opaque::{CallContext, Registration, RuntimeTool},
        },
    };
    use pl_agent_tool::{Tool, ToolDefinition};
    use std::future::Future;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;
    use tokio::sync::{Semaphore, mpsc, oneshot};
    use tokio::time::timeout;

    use super::*;

    const WAIT_LIMIT: Duration = Duration::from_secs(2);

    struct CloseProbe {
        attempts: AtomicUsize,
        drops: AtomicUsize,
        release: Semaphore,
        started: mpsc::UnboundedSender<(usize, usize)>,
        fail_through: usize,
    }

    struct ControlledCandidate(Arc<CloseProbe>);

    impl Tool for ControlledCandidate {
        type Input = OpaquePayload;
        type Context = CallContext;
        type Output = ToolOutput;
        type Error = ToolError;

        fn definition(&self) -> &ToolDefinition {
            static DEFINITION: std::sync::LazyLock<ToolDefinition> =
                std::sync::LazyLock::new(|| {
                    ToolDefinition::text("controlled_candidate", "Controlled candidate cleanup")
                        .unwrap()
                });
            &DEFINITION
        }

        async fn execute(&self, _: OpaquePayload, _: CallContext) -> Result<ToolOutput, ToolError> {
            panic!("a rejected candidate must never execute")
        }

        async fn close(&self) -> Result<(), ToolError> {
            let attempt = self.0.attempts.fetch_add(1, Ordering::SeqCst) + 1;
            self.0
                .started
                .send((self as *const Self as usize, attempt))
                .unwrap();
            self.0.release.acquire().await.unwrap().forget();
            if attempt <= self.0.fail_through {
                Err(ToolError::new(std::io::Error::other(
                    "controlled resource close failure",
                )))
            } else {
                Ok(())
            }
        }
    }

    impl Drop for ControlledCandidate {
        fn drop(&mut self) {
            self.0.drops.fetch_add(1, Ordering::SeqCst);
        }
    }

    fn candidate(
        id: &str,
        fail_through: usize,
        permits: usize,
    ) -> (
        Registration,
        Arc<CloseProbe>,
        mpsc::UnboundedReceiver<(usize, usize)>,
    ) {
        let (started, events) = mpsc::unbounded_channel();
        let probe = Arc::new(CloseProbe {
            attempts: AtomicUsize::new(0),
            drops: AtomicUsize::new(0),
            release: Semaphore::new(permits),
            started,
            fail_through,
        });
        let tool = ControlledCandidate(probe.clone());
        let registration = Registration::prepare(id.into(), tool.definition().clone(), false)
            .unwrap()
            .attach(RuntimeTool::new(tool));
        (registration, probe, events)
    }

    async fn close_started(
        waiter: &mut (impl Future<Output = anyhow::Result<()>> + Unpin),
        events: &mut mpsc::UnboundedReceiver<(usize, usize)>,
    ) -> (usize, usize) {
        timeout(WAIT_LIMIT, async {
            tokio::select! {
                result = waiter => panic!("cleanup completed before its release: {result:?}"),
                event = events.recv() => event.expect("candidate close signal was lost"),
            }
        })
        .await
        .expect("candidate close never started")
    }

    fn rejected_identity(entry: &Entry) -> usize {
        let resources = entry.resources.lock().unwrap();
        let Some(Resources::Rejected(resources)) = resources.as_ref() else {
            panic!("the original rejected batch must remain owned for retry")
        };
        resources.as_ref() as *const RejectedTools as usize
    }

    #[tokio::test]
    async fn rejected_batch_retry_gate_and_cancel_keep_the_original_resources() {
        // A closed real owner refuses this batch before claiming it. The handle must close the
        // candidates and return an actual resource-bearing RejectedTools, not a fabricated error.
        let thread = AgentHost::start_external("rejected-batch".into()).unwrap();
        thread.close().await.unwrap();
        let owner = NativeToolCandidates::default();
        let (failed, failed_probe, mut failed_events) = candidate("failed", 2, 0);
        let (settled, settled_probe, mut settled_events) = candidate("settled", 0, 1);
        let core_calls = Arc::new(AtomicUsize::new(0));
        let continuations = Arc::new(AtomicUsize::new(0));
        let count_core = core_calls.clone();
        let count_continuation = continuations.clone();
        let worker = thread.clone();
        let (rejected, identity) = oneshot::channel();
        let mut transfer =
            Box::pin(
                owner.transfer(thread, "controlled rejected batch".into(), async move {
                    count_core.fetch_add(1, Ordering::SeqCst);
                    let result = worker.register_tools(vec![failed, settled]).await;
                    if let Err(ThreadError::RejectedTools(resources)) = &result {
                        assert!(matches!(resources.rejection(), Some(ThreadError::Closed)));
                        rejected
                            .send(resources.as_ref() as *const RejectedTools as usize)
                            .unwrap();
                    } else {
                        panic!("a failed candidate close must return the original batch")
                    }
                    result.map_err(TransferFailure::Core)?;
                    count_continuation.fetch_add(1, Ordering::SeqCst);
                    Ok(())
                }),
            );
        let (original_tool, attempt) = close_started(&mut transfer, &mut failed_events).await;
        assert_eq!(attempt, 1);
        assert_eq!(close_started(&mut transfer, &mut settled_events).await.1, 1);
        let entry = {
            let entries = owner.entries.lock().unwrap();
            assert_eq!(entries.len(), 1);
            entries[0].clone()
        };
        drop(transfer);
        assert!(owner.has_obligations());
        failed_probe.release.add_permits(1);
        let original_batch = timeout(WAIT_LIMIT, identity).await.unwrap().unwrap();

        // Read without consuming under the same owner gate/Lease protocol. Keep an extra shared
        // output reference alive while the real retry path transfers its Box: no Arc exclusivity.
        let shared = {
            let _permit = entry.gate.lock().await;
            let resources = entry.resources.lock().unwrap().take();
            let lease = Lease {
                entry: entry.clone(),
                resources,
            };
            let Some(Resources::Retiring(task)) = &lease.resources else {
                panic!("cancelled transfer waiter lost its original completion")
            };
            let output = timeout(WAIT_LIMIT, task.join()).await.unwrap().unwrap();
            drop(lease);
            output
        };
        assert!(Arc::strong_count(&shared) >= 2);
        {
            let outcome = shared.lock().unwrap();
            let Some(TransferFailure::Core(ThreadError::RejectedTools(resources))) =
                outcome.as_ref()
            else {
                panic!("shared completion lost the resource-bearing business failure")
            };
            assert_eq!(
                resources.as_ref() as *const RejectedTools as usize,
                original_batch
            );
        }
        let refusal = timeout(WAIT_LIMIT, owner.retry(None))
            .await
            .unwrap()
            .unwrap_err();
        assert!(refusal.downcast_ref::<RetirementFailure>().is_some());
        assert!(
            shared.lock().unwrap().is_none(),
            "the Box was not transferred once"
        );
        assert_eq!(rejected_identity(&entry), original_batch);
        assert_eq!(settled_probe.attempts.load(Ordering::SeqCst), 1);
        assert_eq!(settled_probe.drops.load(Ordering::SeqCst), 1);
        assert_eq!(failed_probe.drops.load(Ordering::SeqCst), 0);

        let mut retry = Box::pin(owner.retry(None));
        assert_eq!(
            close_started(&mut retry, &mut failed_events).await,
            (original_tool, 2)
        );
        let mut concurrent = Box::pin(owner.retry(None));
        assert!(
            futures::poll!(&mut concurrent).is_pending(),
            "a second same-Entry waiter must not ACK an empty leased slot or delete its owner"
        );
        assert!(owner.has_obligations());
        failed_probe.release.add_permits(1);
        let failure = timeout(WAIT_LIMIT, retry).await.unwrap().unwrap_err();
        assert!(failure.downcast_ref::<CleanupFailure>().is_some());
        assert_eq!(rejected_identity(&entry), original_batch);

        assert_eq!(
            close_started(&mut concurrent, &mut failed_events).await,
            (original_tool, 3)
        );
        let mut after_cancel = Box::pin(owner.retry(None));
        assert!(futures::poll!(&mut after_cancel).is_pending());
        drop(concurrent);
        assert_eq!(rejected_identity(&entry), original_batch);
        assert!(
            owner.has_obligations(),
            "cancelling a cleanup waiter lost its owner"
        );
        assert_eq!(failed_probe.drops.load(Ordering::SeqCst), 0);
        assert!(futures::poll!(&mut after_cancel).is_pending());
        assert_eq!(failed_probe.attempts.load(Ordering::SeqCst), 3);
        assert_eq!(
            failed_events.try_recv(),
            Err(mpsc::error::TryRecvError::Empty)
        );
        failed_probe.release.add_permits(1);
        timeout(WAIT_LIMIT, after_cancel).await.unwrap().unwrap();
        assert!(!owner.has_obligations());
        assert_eq!(failed_probe.attempts.load(Ordering::SeqCst), 3);
        assert_eq!(failed_probe.drops.load(Ordering::SeqCst), 1);
        assert_eq!(settled_probe.attempts.load(Ordering::SeqCst), 1);
        assert_eq!(core_calls.load(Ordering::SeqCst), 1);
        assert_eq!(continuations.load(Ordering::SeqCst), 0);
        assert!(shared.lock().unwrap().is_none());
        owner.retry(None).await.unwrap();
        assert_eq!(failed_probe.attempts.load(Ordering::SeqCst), 3);
    }

    #[tokio::test]
    async fn cancelled_transfer_and_retry_waiters_keep_one_product_continuation() {
        let thread = AgentHost::start_external("candidate-transfer".into()).unwrap();
        let owner = NativeToolCandidates::default();
        let (entered, entry) = oneshot::channel();
        let (release, released) = oneshot::channel();
        let completed = Arc::new(AtomicUsize::new(0));
        let count = completed.clone();
        let mut transfer = Box::pin(owner.transfer(
            thread.clone(),
            "controlled product continuation".into(),
            async move {
                entered.send(()).unwrap();
                released.await.unwrap();
                count.fetch_add(1, Ordering::SeqCst);
                // A single response need not be Sync or replayable.
                Ok(std::cell::Cell::new(7))
            },
        ));
        assert!(futures::poll!(&mut transfer).is_pending());
        entry.await.unwrap();
        drop(transfer);
        assert!(owner.has_obligations());
        let mut retry = Box::pin(owner.retry(None));
        assert!(futures::poll!(&mut retry).is_pending());
        drop(retry);
        assert!(owner.has_obligations());
        release.send(()).unwrap();
        owner.retry(None).await.unwrap();
        assert!(!owner.has_obligations());
        owner.retry(None).await.unwrap();
        assert_eq!(completed.load(Ordering::SeqCst), 1);
        thread.close().await.unwrap();
    }

    #[tokio::test]
    async fn retirement_panic_remains_the_same_failure_across_retries() {
        let thread = AgentHost::start_external("candidate-panic".into()).unwrap();
        let owner = NativeToolCandidates::default();
        let first = owner
            .transfer::<()>(
                thread.clone(),
                "controlled retirement panic".into(),
                async { panic!("original candidate transfer panic") },
            )
            .await
            .unwrap_err();
        let again = owner.retry(None).await.unwrap_err();
        let first = first
            .chain()
            .find_map(|error| error.downcast_ref::<Arc<tokio::task::JoinError>>())
            .expect("first retirement failure retains the Tokio error");
        let again = again
            .chain()
            .find_map(|error| error.downcast_ref::<Arc<tokio::task::JoinError>>())
            .expect("retry retains the Tokio error");
        assert!(first.is_panic());
        assert!(Arc::ptr_eq(first, again));
        assert!(
            owner.has_obligations(),
            "task failure must not become a successful ACK"
        );
        thread.close().await.unwrap();
    }
}

/// The application schedules retries through weak Session positions; it owns no candidates.
#[derive(Clone)]
pub(super) struct RejectedToolOwners {
    sessions: crate::session::WeakSessionTable,
}
impl RejectedToolOwners {
    pub(super) fn new(sessions: crate::session::WeakSessionTable) -> Self {
        Self { sessions }
    }

    fn pool(&self, thread: &AgentHost) -> anyhow::Result<NativeToolCandidates> {
        let sessions = self.sessions.upgrade().ok_or(ThreadError::Closed)?;
        sessions
            .resident_sessions()
            .into_iter()
            .find_map(|session| session.native_resources(thread).ok())
            .map(|scope| scope.candidates.clone())
            .ok_or_else(|| ThreadError::Closed.into())
    }
    pub(super) async fn reconfigure<T, F, C>(
        &self,
        thread: AgentHost,
        update: RuntimeBundle,
        operation: String,
        complete: F,
    ) -> anyhow::Result<T>
    where
        T: Send + 'static,
        F: FnOnce(Arc<ThreadSnapshot>) -> C + Send + 'static,
        C: std::future::Future<Output = anyhow::Result<T>> + Send + 'static,
    {
        self.pool(&thread)?
            .reconfigure(thread, update, operation, complete)
            .await
    }
    pub(super) async fn retry(&self, thread: Option<&AgentHost>) -> anyhow::Result<()> {
        if let Some(thread) = thread {
            return self.pool(thread)?.retry(Some(thread)).await;
        }
        let Some(sessions) = self.sessions.upgrade() else {
            return Ok(());
        };
        let scopes = sessions
            .resident_sessions()
            .into_iter()
            .flat_map(|session| session.resource_scopes())
            .collect::<Vec<_>>();
        let outcomes =
            futures::future::join_all(scopes.iter().map(|scope| scope.candidates.retry(None)))
                .await;
        for outcome in outcomes {
            outcome?;
        }
        Ok(())
    }
}
