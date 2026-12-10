//! Runtime attachment policy; the reliable queue and append-only writer live in Storage.

use super::*;
use crate::agent_host::session::ConnectorCompletion;
use crate::studio::conversation_store::ConversationStore;
use any_agent::thread::{ThreadSnapshot, inbox::ThreadMessage};
use pl_studio_storage::{
    history::HistoryEvent,
    resource_store::FileResourceStore,
    thread_writer::{AdmissionObserver, NativeHistoryProjection, ThreadStorageSink as StorageSink},
};

/// Identity of Session's live projection attachment, separate from Storage writer registration.
static NEXT_PROJECTION_BINDING: AtomicUsize = AtomicUsize::new(1);

#[derive(Clone, Debug)]
pub(crate) struct ThreadStorageSink {
    writer: StorageSink,
    conversation: Arc<ConversationStore>,
    #[cfg(feature = "benchmarks")]
    pub(super) thread: crate::Thread,
}

impl std::ops::Deref for ThreadStorageSink {
    type Target = StorageSink;

    fn deref(&self) -> &Self::Target {
        &self.writer
    }
}

struct NativeProjection {
    store: StudioStore,
    parent_thread_id: Option<String>,
}

impl NativeHistoryProjection for NativeProjection {
    fn terminal_obligation<'a>(
        &'a self,
        original: &'a ThreadMessage,
        state: &'a ThreadSnapshot,
        finish: Option<Arc<pl_tool::finish_turn::SavedFinishTurn>>,
        resources: &'a FileResourceStore,
        recorded_at: i64,
    ) -> std::pin::Pin<Box<dyn Future<Output = Result<Option<HistoryEvent>>> + Send + 'a>> {
        Box::pin(async move {
            let native_recipient = self.parent_thread_id.as_deref().is_some_and(|parent| {
                self.store
                    .catalog()
                    .agent_by_thread(parent)
                    .is_some_and(|agent| !matches!(agent.backend, crate::AgentBackend::Acp { .. }))
            });
            if !native_recipient {
                return Ok(None);
            }
            crate::studio::session_runtime::native_terminal::obligation_event(
                original,
                state,
                finish,
                resources,
                recorded_at,
            )
            .await
            .map(Some)
        })
    }

    #[cfg(feature = "benchmarks")]
    fn effect_encoding(&self) {
        self.store
            .calls()
            .observation()
            .increment(BenchMetric::EffectEncode);
    }
}

impl ThreadStorageSink {
    pub(crate) async fn new(store: StudioStore, thread: crate::Thread) -> Result<Self> {
        let catalog = store.catalog();
        let registered = catalog
            .agent_by_thread(&thread.id)
            .context("Thread is not registered in the Studio catalog")?;
        let session_workspace = catalog
            .get_session(&registered.session_id)
            .map(|session| session.workspace_id)
            .context("session is not registered in the Studio catalog")?;
        anyhow::ensure!(
            session_workspace == thread.workspace_id
                && store.workspaces().get(&thread.workspace_id).is_some(),
            "Thread {} Project identity is not registered in workspaces",
            thread.id
        );
        // Complete any one-shot format upgrade before reserving a new writer
        // incarnation. Maintenance must never retire this initializer's channel.
        let history = store.history(&thread.id).await?;
        let registration = store
            .thread_persistence()
            .register_history_writer(&thread.id)?;
        let conversation = store.conversation_store(&thread.id).await?;
        conversation.validate_history(&history)?;
        let resources = store.session_resources(history.thread_id())?;
        let writer = StorageSink::start_registered(
            history,
            registration,
            resources,
            Arc::new(NativeProjection {
                store,
                parent_thread_id: thread.parent_thread_id.clone(),
            }),
            conversation.clone(),
        )
        .await?;
        Ok(Self {
            writer,
            conversation,
            #[cfg(feature = "benchmarks")]
            thread,
        })
    }

    pub(in crate::studio) fn with_export_run(mut self, run_id: &str) -> Self {
        self.writer = self.writer.with_export_run(run_id);
        self
    }

    pub(in crate::studio) fn into_storage(self) -> StorageSink {
        self.writer
    }

    pub(crate) fn binding(&self) -> ThreadStorageBinding {
        ThreadStorageBinding::new(
            self.clone(),
            self.channel().clone(),
            self.conversation.clone(),
        )
    }

    /// ACP retains its provider transcript independently. This writer only receives Core facts.
    pub(in crate::studio) async fn attach_external(
        history: HistoryStore,
        resources: FileResourceStore,
        thread: &any_agent::thread::AgentHost,
    ) -> Result<Arc<HistoryChannel>> {
        attach_isolated_projection(
            history,
            resources,
            thread,
            Arc::new(AtomicU64::new(0)),
            None,
            true,
            None,
        )
        .await
    }

    pub(crate) async fn attach_isolated(
        history: HistoryStore,
        resources: FileResourceStore,
        thread: &any_agent::thread::AgentHost,
        budget: Arc<AtomicU64>,
        files: tokio::sync::mpsc::UnboundedSender<super::FileDisplayFact>,
        completion: Arc<ConnectorCompletion>,
    ) -> Result<Arc<HistoryChannel>> {
        attach_isolated_projection(
            history,
            resources,
            thread,
            budget,
            Some(files),
            false,
            Some(Arc::new(move |write| completion.admitted(write))),
        )
        .await
    }
}

pub(super) async fn attach_isolated_projection(
    history: HistoryStore,
    resources: FileResourceStore,
    thread: &any_agent::thread::AgentHost,
    budget: Arc<AtomicU64>,
    files: Option<tokio::sync::mpsc::UnboundedSender<super::FileDisplayFact>>,
    retain_inbox_originals: bool,
    admission_observer: Option<AdmissionObserver>,
) -> Result<Arc<HistoryChannel>> {
    let channel = Arc::new(HistoryChannel::new(budget));
    let projection = super::projection::bind(&history, &channel, thread.runtime_epoch())?;
    let projection = super::projection::run(
        history.thread_id().to_owned(),
        channel.clone(),
        projection,
        files,
    );
    StorageSink::attach_isolated(
        history,
        channel.clone(),
        resources,
        thread,
        Box::pin(projection),
        retain_inbox_originals,
        admission_observer,
    )
    .await?;
    Ok(channel)
}

/// One actual writer incarnation, retained through attachment and all close joins.
#[derive(Debug)]
pub(crate) struct ThreadStorageBinding {
    pub(crate) conversation: Arc<crate::studio::conversation_store::ConversationStore>,
    pub(crate) incarnation: usize,
    pub(crate) storage: ThreadStorageSink,
    pub(crate) channel: Arc<HistoryChannel>,
}

impl ThreadStorageBinding {
    pub(crate) fn new(
        storage: ThreadStorageSink,
        channel: Arc<HistoryChannel>,
        conversation: Arc<crate::studio::conversation_store::ConversationStore>,
    ) -> Self {
        Self {
            storage,
            channel,
            conversation,
            incarnation: NEXT_PROJECTION_BINDING.fetch_add(1, Ordering::Relaxed),
        }
    }
}

impl Drop for ThreadStorageBinding {
    fn drop(&mut self) {
        self.conversation.detach_execution(self);
    }
}
