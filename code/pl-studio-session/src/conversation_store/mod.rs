//! Per-Thread execution, Current publication and archive-admission lifetime.
//! Current has no history cursor or completion publication allocator.
mod registry;
mod state;

use crate::native_delivery::RetainedProjection;
use futures::{
    FutureExt,
    future::{BoxFuture, Shared},
};
use pl_studio_storage::{
    ClosePurpose,
    coordinator::ThreadPersistenceCoordinator,
    current_writer::{CurrentFailure, CurrentLifecycle, CurrentSource, CurrentWriter},
    history::HistoryStore,
    thread_writer::{HistoryChannel, ThreadStorageSink},
};
pub use registry::ConversationRegistry;
pub use state::StateStore;
use std::sync::{Arc, Mutex};

type Initialization = Shared<BoxFuture<'static, Result<(), Arc<anyhow::Error>>>>;
type Initializer =
    Arc<dyn Fn() -> BoxFuture<'static, anyhow::Result<RetainedProjection>> + Send + Sync>;
enum Mode {
    Cold,
    Initializing { operation: Initialization },
    Ready,
    Faulted { factory: Initializer },
}

pub struct ConversationStore {
    lifecycle: tokio::sync::Mutex<()>,
    mode: Mutex<Mode>,
    driver_taken: std::sync::atomic::AtomicBool,
    history: HistoryStore,
    state: tokio::sync::Mutex<StateStore>,
    persistence: ThreadPersistenceCoordinator,
    retained: Mutex<Option<RetainedProjection>>,
    execution: Mutex<ExecutionBinding>,
}

#[derive(Default)]
struct ExecutionBinding {
    incarnation: usize,
    active: bool,
    channel: std::sync::Weak<HistoryChannel>,
}

impl std::fmt::Debug for ConversationStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ConversationStore").finish_non_exhaustive()
    }
}

impl ConversationStore {
    /// 初始化操作归 Store 保留；取消一个等待者不会取消原恢复操作。
    pub(crate) async fn initialize_projection(
        self: &Arc<Self>,
        factory: Initializer,
    ) -> anyhow::Result<()> {
        let operation = {
            let _gate = self.lifecycle.lock().await;
            let mut mode = self
                .mode
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if let Mode::Ready = &*mode {
                return Ok(());
            }
            if let Mode::Initializing { operation, .. } = &*mode {
                operation.clone()
            } else {
                let factory = match &*mode {
                    Mode::Faulted { factory, .. } => factory.clone(),
                    Mode::Cold => factory,
                    Mode::Ready | Mode::Initializing { .. } => {
                        unreachable!("handled initialized modes")
                    }
                };
                let weak = Arc::downgrade(self);
                let retry = factory.clone();
                let initializer = factory.clone();
                let operation = async move {
                    let result = initializer().await;
                    let store = weak.upgrade().ok_or_else(|| {
                        Arc::new(anyhow::anyhow!("conversation closed during initialization"))
                    })?;
                    let _gate = store.lifecycle.lock().await;
                    match result {
                        Ok(retained) => {
                            *store
                                .retained
                                .lock()
                                .unwrap_or_else(std::sync::PoisonError::into_inner) =
                                Some(retained);
                            *store
                                .mode
                                .lock()
                                .unwrap_or_else(std::sync::PoisonError::into_inner) = Mode::Ready;
                            Ok(())
                        }
                        Err(error) => {
                            let error = Arc::new(error);
                            *store
                                .mode
                                .lock()
                                .unwrap_or_else(std::sync::PoisonError::into_inner) =
                                Mode::Faulted { factory: retry };
                            Err(error)
                        }
                    }
                }
                .boxed()
                .shared();
                *mode = Mode::Initializing {
                    operation: operation.clone(),
                };
                operation
            }
        };
        operation
            .await
            .map_err(|error| ProjectionInitializationError(error).into())
    }

    #[cfg(feature = "test-support")]
    pub async fn initialize_projection_for_test(
        self: &Arc<Self>,
        initialize: Arc<
            dyn Fn() -> BoxFuture<'static, anyhow::Result<crate::thread_projection::LiveProjection>>
                + Send
                + Sync,
        >,
    ) -> anyhow::Result<()> {
        self.initialize_projection(Arc::new(move || {
            let operation = initialize();
            Box::pin(async move {
                Ok(RetainedProjection {
                    projection: operation.await?,
                    pending: None,
                })
            })
        }))
        .await
    }

    pub fn new(
        history: HistoryStore,
        state: StateStore,
        persistence: ThreadPersistenceCoordinator,
    ) -> anyhow::Result<Arc<Self>> {
        Ok(Arc::new(Self {
            lifecycle: tokio::sync::Mutex::new(()),
            mode: Mutex::new(Mode::Cold),
            driver_taken: std::sync::atomic::AtomicBool::new(false),
            history,
            state: tokio::sync::Mutex::new(state),
            persistence,
            retained: Mutex::new(None),
            execution: Mutex::new(ExecutionBinding::default()),
        }))
    }

    /// Presentation may borrow an existing Current writer, never install or replace one.
    pub async fn require_current_owner(
        &self,
        epoch: any_agent::thread::current::RuntimeEpoch,
    ) -> anyhow::Result<()> {
        let state = self.state.lock().await;
        anyhow::ensure!(
            state.current_save_state()?.runtime_epoch == Some(epoch),
            "observer has a stale Current writer"
        );
        Ok(())
    }

    /// Registers the live Core owner as the independent current JSON source.
    ///
    /// This path never opens or waits for history. The writer observes the owner's small dirty
    /// watch and periodically captures current; close consumes the owner's final handoff.
    pub async fn attach_current(&self, handle: any_agent::thread::AgentHost) -> anyhow::Result<()> {
        let epoch = handle.runtime_epoch();
        let mut state = self.state.lock().await;
        let current = state.current_save_state().ok();
        if current.as_ref().is_some_and(|current| {
            current.runtime_epoch == Some(epoch) && current.lifecycle == CurrentLifecycle::Open
        }) {
            return Ok(());
        }
        if current
            .as_ref()
            .is_some_and(|current| current.runtime_epoch != Some(epoch))
        {
            let _gate = self.lifecycle.lock().await;
            anyhow::ensure!(
                !self.driver_taken.load(std::sync::atomic::Ordering::Acquire),
                "previous Current projection owner has not joined"
            );
            let mut mode = self
                .mode
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            anyhow::ensure!(
                !matches!(*mode, Mode::Initializing { .. }),
                "previous Current projection initialization has not joined"
            );
            let mut retained = self
                .retained
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            anyhow::ensure!(
                retained
                    .as_ref()
                    .is_none_or(|value| value.pending.is_none()),
                "previous projection still owns an unhanded reliable fact"
            );
            // A successor starts its own Current and classifier. Archive facts already handed to
            // the old reliable channel keep their original run identity and lifetime there.
            *retained = None;
            *mode = Mode::Cold;
        }
        let previous = match current.as_ref() {
            Some(current) if current.lifecycle == CurrentLifecycle::Open => current.runtime_epoch,
            Some(current) if current.lifecycle == CurrentLifecycle::Closing => {
                anyhow::bail!("current writer is still closing its registered owner");
            }
            Some(_) | None => None,
        };
        state
            .attach_current(
                self.persistence.clone(),
                previous,
                epoch,
                CurrentSource::from_thread(handle),
            )
            .await
    }

    pub async fn close_current(
        &self,
        handle: &any_agent::thread::AgentHost,
        purpose: ClosePurpose,
    ) -> anyhow::Result<()> {
        self.state
            .lock()
            .await
            .close_current(handle.runtime_epoch(), purpose)
            .await
    }

    /// The Current writer this owner registered for `epoch`, whether or not the writer admitted
    /// it. The registration precedes the writer's own admission and is the provable side effect
    /// of `attach_current`: a refused admission still leaves this owner's writer to close, join
    /// and inspect for a final receipt.
    pub async fn registered_current_writer_for(
        &self,
        epoch: any_agent::thread::current::RuntimeEpoch,
    ) -> Option<Arc<CurrentWriter>> {
        self.state.lock().await.registered_current_writer_for(epoch)
    }

    pub async fn wait_with_confirmed_current<T>(
        &self,
        handle: &any_agent::thread::AgentHost,
        operation: impl Future<Output = T>,
    ) -> Result<T, CurrentFailure> {
        let writer = self.state.lock().await.registered_current_writer();
        match writer {
            Some(writer) => {
                writer
                    .wait_with_confirmed_current(handle.runtime_epoch(), operation)
                    .await
            }
            None => Ok(operation.await),
        }
    }

    pub async fn flush_current(
        &self,
        epoch: any_agent::thread::current::RuntimeEpoch,
    ) -> anyhow::Result<()> {
        self.state.lock().await.flush_current(epoch).await?;
        Ok(())
    }

    pub(crate) fn take_projection(&self) -> anyhow::Result<Option<RetainedProjection>> {
        anyhow::ensure!(
            !self
                .driver_taken
                .swap(true, std::sync::atomic::Ordering::AcqRel),
            "conversation already has an execution driver"
        );
        Ok(self
            .retained
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take())
    }

    pub(crate) fn retain_projection(&self, retained: Option<RetainedProjection>) {
        let mut slot = self
            .retained
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        assert!(
            slot.is_none(),
            "conversation already has a projection owner"
        );
        *slot = retained;
        self.driver_taken
            .store(false, std::sync::atomic::Ordering::Release);
    }

    pub(crate) fn admit_prepared(
        &self,
        binding: &ProjectionBinding,
        retained: &mut RetainedProjection,
    ) -> anyhow::Result<()> {
        let execution = self
            .execution
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        anyhow::ensure!(
            std::ptr::eq(self, binding.conversation.as_ref())
                && execution.active
                && execution.incarnation == binding.incarnation,
            "stale conversation execution binding"
        );
        anyhow::ensure!(
            matches!(
                *self
                    .mode
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner),
                Mode::Ready
            ),
            "conversation is not ready for admission"
        );
        let pending = retained
            .pending
            .as_mut()
            .ok_or_else(|| anyhow::anyhow!("no retained handoff"))?;
        if pending.batch.stage() == crate::execution_commit::BatchStage::Prepared {
            binding
                .channel
                .accept_prepared(&pending.write, pending.prepared.history.clone())?;
            pending.batch.accepted_by_writer();
        }
        Ok(())
    }

    pub fn validate_history(&self, history: &HistoryStore) -> anyhow::Result<()> {
        anyhow::ensure!(
            self.history.thread_id() == history.thread_id()
                && self.history.database_id() == history.database_id(),
            crate::chat::ChatError::StaleContent
        );
        Ok(())
    }

    pub fn attach_execution(&self, binding: &ProjectionBinding) -> anyhow::Result<()> {
        anyhow::ensure!(
            std::ptr::eq(self, binding.conversation.as_ref()),
            "binding belongs to another conversation"
        );
        let mut execution = self
            .execution
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        anyhow::ensure!(
            if execution.active {
                execution.incarnation == binding.incarnation
            } else {
                binding.incarnation > execution.incarnation
            },
            "execution binding is stale or another execution is attached"
        );
        *execution = ExecutionBinding {
            incarnation: binding.incarnation,
            active: true,
            channel: Arc::downgrade(&binding.channel),
        };
        Ok(())
    }

    pub fn detach_execution(&self, binding: &ProjectionBinding) {
        let mut execution = self
            .execution
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if execution.incarnation == binding.incarnation {
            execution.active = false;
        }
    }
}

impl Drop for ConversationStore {
    fn drop(&mut self) {
        // 先释放投影引用的身份索引，再发布最终预算，避免残留已释放索引的旧计数。
        drop(
            self.retained
                .get_mut()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .take(),
        );
        if let Some(channel) = self
            .execution
            .get_mut()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .channel
            .upgrade()
        {
            channel.release_projection_retention();
        }
    }
}

/// Identifies one real writer attachment through observation retries and all close joins.
#[derive(Debug)]
pub struct ProjectionBinding {
    pub conversation: Arc<ConversationStore>,
    pub incarnation: usize,
    pub storage: ThreadStorageSink,
    pub channel: Arc<HistoryChannel>,
}

impl ProjectionBinding {
    pub fn new(
        storage: ThreadStorageSink,
        channel: Arc<HistoryChannel>,
        conversation: Arc<ConversationStore>,
    ) -> Arc<Self> {
        use std::sync::atomic::{AtomicUsize, Ordering};
        static NEXT_PROJECTION_BINDING: AtomicUsize = AtomicUsize::new(1);
        Arc::new(Self {
            storage,
            channel,
            conversation,
            incarnation: NEXT_PROJECTION_BINDING.fetch_add(1, Ordering::Relaxed),
        })
    }
}

impl Drop for ProjectionBinding {
    fn drop(&mut self) {
        self.conversation.detach_execution(self);
    }
}

/// A shared initialization failure retains the original typed chain for all waiters.
#[derive(Debug)]
pub struct ProjectionInitializationError(Arc<anyhow::Error>);

impl ProjectionInitializationError {
    pub fn original(&self) -> &anyhow::Error {
        &self.0
    }
}

impl std::fmt::Display for ProjectionInitializationError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        std::fmt::Display::fmt(self.original(), f)
    }
}

impl std::error::Error for ProjectionInitializationError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(self.original().as_ref())
    }
}
