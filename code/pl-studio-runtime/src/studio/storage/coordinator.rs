//! Runtime assembly of the Storage persistence owner with the Session projection registry and
//! the independent call-writer diagnostic source.

pub(in crate::studio) mod projection;

use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex, Weak},
};

use anyhow::Result;
pub(crate) use pl_studio_storage::coordinator::ThreadPersistenceProgress;
use pl_studio_storage::coordinator::{
    PersistenceQueuePeer, ThreadPersistenceCoordinator as StorageCoordinator,
};

use crate::studio::conversation_store::ConversationStore;
use crate::studio::storage::calls::CallsStore;

#[derive(Debug, Clone)]
pub(crate) struct ThreadPersistenceCoordinator {
    storage: StorageCoordinator,
    conversations: Arc<Mutex<BTreeMap<String, Weak<ConversationStore>>>>,
}

impl Default for ThreadPersistenceCoordinator {
    fn default() -> Self {
        Self {
            storage: StorageCoordinator::new(
                crate::studio::instance::directory_key,
                crate::agent_host::current_file::legacy_codec(),
            ),
            conversations: Default::default(),
        }
    }
}

impl std::ops::Deref for ThreadPersistenceCoordinator {
    type Target = StorageCoordinator;

    fn deref(&self) -> &Self::Target {
        &self.storage
    }
}

impl ThreadPersistenceCoordinator {
    pub(in crate::studio) fn forget_deleted(&self, thread_id: &str) -> Result<()> {
        self.storage.forget_deleted(thread_id, || {
            self.conversations
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .remove(thread_id);
        })
    }

    pub(crate) fn conversation_store(&self, thread_id: &str) -> Option<Arc<ConversationStore>> {
        let mut chats = self
            .conversations
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let active = chats.get(thread_id).and_then(Weak::upgrade);
        if active.is_none() {
            chats.remove(thread_id);
        }
        active
    }

    pub(crate) fn install_conversation_store(
        &self,
        thread_id: &str,
        session: Arc<ConversationStore>,
    ) -> Arc<ConversationStore> {
        let mut chats = self
            .conversations
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(active) = chats.get(thread_id).and_then(Weak::upgrade) {
            return active;
        }
        chats.retain(|_, session| session.upgrade().is_some());
        chats.insert(thread_id.to_owned(), Arc::downgrade(&session));
        session
    }

    pub(crate) fn queue_state(
        &self,
        calls: &CallsStore,
    ) -> crate::StudioPersistenceQueueStateSnapshot {
        self.queue_state_if_changed(calls, None)
            .expect("no prior queue revision")
    }

    pub(crate) fn queue_state_if_changed(
        &self,
        calls: &CallsStore,
        previous: Option<u64>,
    ) -> Option<crate::StudioPersistenceQueueStateSnapshot> {
        self.storage.queue_state_if_changed(
            || {
                let cut = calls.queue_progress();
                PersistenceQueuePeer {
                    revision: cut.revision,
                    updated_at: cut.updated_at,
                    pending_operations: cut.pending_operations,
                    pending_bytes: cut.pending_bytes,
                    in_flight_bytes: cut.in_flight_bytes,
                    oldest_pending_at: cut.oldest_pending_at,
                    last_error: cut.last_error,
                    statistics_gap: cut.statistics_gap,
                }
            },
            previous,
        )
    }
}
