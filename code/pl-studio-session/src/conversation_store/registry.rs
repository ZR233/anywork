use super::{ConversationStore, StateStore};
use pl_studio_storage::{coordinator::ThreadPersistenceCoordinator, history::HistoryStore};
use std::{
    collections::BTreeMap,
    future::Future,
    sync::{Arc, Mutex, Weak},
};

/// The weak registry for Native conversation projections. Persistence admission and both
/// physical writers remain with `ThreadPersistenceCoordinator`.
#[derive(Default, Clone)]
pub struct ConversationRegistry {
    entries: Arc<Mutex<BTreeMap<String, Weak<ConversationStore>>>>,
}

impl ConversationRegistry {
    /// Reuses the current projection without opening History or registering a writer.
    pub fn resident(&self, thread_id: &str) -> Option<Arc<ConversationStore>> {
        let mut entries = self
            .entries
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let active = entries.get(thread_id).and_then(Weak::upgrade);
        if active.is_none() {
            entries.remove(thread_id);
        }
        active
    }

    /// Opens or reuses the projection with the supplied writer admission and Current codec.
    /// Recheck after the await: concurrent callers must receive the same registered projection.
    pub async fn open(
        &self,
        thread_id: &str,
        persistence: &ThreadPersistenceCoordinator,
        current: impl FnOnce() -> anyhow::Result<StateStore>,
        history: impl Future<Output = anyhow::Result<HistoryStore>>,
    ) -> anyhow::Result<Arc<ConversationStore>> {
        if let Some(active) = self.resident(thread_id) {
            return Ok(active);
        }
        let state = current()?;
        let opened = ConversationStore::new(history.await?, state, persistence.clone())?;
        let mut entries = self
            .entries
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(active) = entries.get(thread_id).and_then(Weak::upgrade) {
            return Ok(active);
        }
        entries.retain(|_, session| session.strong_count() > 0);
        entries.insert(thread_id.to_owned(), Arc::downgrade(&opened));
        Ok(opened)
    }

    /// Retires a deleted projection within the existing physical persistence cleanup.
    pub fn forget_deleted(
        &self,
        persistence: &ThreadPersistenceCoordinator,
        thread_id: &str,
    ) -> anyhow::Result<()> {
        persistence.forget_deleted(thread_id, || {
            self.entries
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .remove(thread_id);
        })
    }
}
