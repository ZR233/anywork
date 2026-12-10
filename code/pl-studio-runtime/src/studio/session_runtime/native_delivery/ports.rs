//! The Runtime authorizes directory cuts and terminal ownership; Session drives their ordering.

use super::ObservationServices;
use crate::studio::{
    StudioDirectoryState, StudioRecoveryRegistry, StudioStore,
    directory_state::NativeAgentObservation,
};
use any_agent::thread::{AgentHost, ThreadSnapshot};
use anyhow::{Context, Result};
use futures::future::BoxFuture;
use pl_studio_protocol::{StudioRecoveryIssue, Thread, ThreadStatus};
use pl_studio_session::native_delivery::{
    NativeDelivery, NativeExecutionDelivery, NativeProductPublication, ProjectionStorage,
    TerminalCut, TerminalDelivery,
};
use pl_studio_storage::write_behind::ThreadWriteBehindWriter;
use std::sync::Arc;

impl ObservationServices {
    pub(super) fn delivery_for(&self, id: &str) -> NativeDelivery {
        let lookup = MemberLookup {
            directory: self.events.clone(),
            sessions: self.sessions.clone(),
        };
        NativeDelivery {
            config: self.config.clone(),
            statistics: self.statistics.clone(),
            storage: (*self.store).clone(),
            run_export: self.run_export.clone(),
            products: Arc::new(ProductPublication {
                id: id.into(),
                observation: self.events.begin_native_observation(id),
                lookup: lookup.clone(),
                store: self.store.clone(),
                recovery: self.recovery.clone(),
                writer: self.writer.clone(),
            }),
            execution: Arc::new(ExecutionDelivery {
                lookup,
                store: self.store.clone(),
            }),
        }
    }
}

#[derive(Clone)]
struct MemberLookup {
    directory: StudioDirectoryState,
    sessions: crate::session::WeakSessionTable,
}

pub(super) fn session_of(
    directory: &StudioDirectoryState,
    sessions: &crate::session::WeakSessionTable,
    id: &str,
) -> Option<crate::session::SessionRuntime> {
    if let Some((identity, _, _)) = directory.agent_execution_identity(id) {
        return sessions.upgrade()?.get(&identity.session_id);
    }
    sessions.upgrade()?.holding(id)
}

impl MemberLookup {
    fn require(&self, id: &str) -> Result<crate::session::SessionRuntime> {
        session_of(&self.directory, &self.sessions, id).context("Thread has no resident session")
    }
}

struct ExecutionDelivery {
    lookup: MemberLookup,
    store: StudioStore,
}

impl NativeExecutionDelivery for ExecutionDelivery {
    fn open_projection_storage<'a>(
        &'a self,
        id: &'a str,
    ) -> BoxFuture<'a, Result<ProjectionStorage>> {
        Box::pin(async move {
            let conversation = self.store.conversation_store(id).await?;
            let binding = session_of(&self.lookup.directory, &self.lookup.sessions, id)
                .map(|session| session.projection_storage_binding(id))
                .transpose()?
                .flatten()
                .context("execution has no storage binding")?;
            let history = self.store.history(id).await?;
            Ok(ProjectionStorage {
                conversation,
                binding: Arc::clone(&binding.projection),
                history,
            })
        })
    }

    fn take_terminal_delivery(&self, delivery: Arc<TerminalDelivery>) -> BoxFuture<'_, Result<()>> {
        Box::pin(async move {
            self.lookup
                .require(&delivery.thread.id)?
                .start_terminal_delivery(delivery)
                .await
        })
    }
}

struct ProductPublication {
    id: String,
    observation: Option<NativeAgentObservation>,
    lookup: MemberLookup,
    store: StudioStore,
    recovery: StudioRecoveryRegistry,
    writer: ThreadWriteBehindWriter,
}

impl NativeProductPublication for ProductPublication {
    fn association<'a>(&'a self, id: &'a str) -> BoxFuture<'a, Result<Thread>> {
        Box::pin(async move {
            if let Some(thread) = self.lookup.directory.thread_snapshot(id)? {
                return Ok(thread);
            }
            let row = self
                .store
                .read_thread(id)
                .await?
                .context("observed Thread has no product association")?;
            Ok(Thread::from(row))
        })
    }

    fn accept_terminal_cut(
        &self,
        status: ThreadStatus,
        committed_at: i64,
        snapshot: &ThreadSnapshot,
    ) -> Result<TerminalCut> {
        let observation = self.observation.as_ref();
        let directory = &self.lookup.directory;
        let accepted =
            directory.patch_thread_runtime(observation, status, committed_at, snapshot, None)?;
        Ok(if observation.is_none() {
            TerminalCut::Untracked
        } else if accepted.is_some() || directory.native_observation_covers(observation, snapshot) {
            TerminalCut::Covered
        } else {
            TerminalCut::Revoked
        })
    }

    fn publish_directory(
        &self,
        thread: Thread,
        snapshot: &ThreadSnapshot,
        summary: Option<String>,
    ) -> Result<()> {
        let directory = &self.lookup.directory;
        if let Some(row) = directory.patch_thread_runtime(
            self.observation.as_ref(),
            thread.status,
            thread.updated_at,
            snapshot,
            Some(summary),
        )? {
            directory.update_child_interactions(&row.thread_id, snapshot)?;
        }
        Ok(())
    }

    fn publish_cleanup(&self, thread: &AgentHost, id: &str, issue: Option<StudioRecoveryIssue>) {
        self.recovery.update_if_current(id, issue, || {
            session_of(&self.lookup.directory, &self.lookup.sessions, &self.id)
                .and_then(|session| session.observed_thread(&self.id))
                .is_some_and(|current| current.same_instance(thread))
        });
    }

    fn flush_admitted_directory(&self) -> BoxFuture<'_, Result<()>> {
        let target = self.writer.admitted_ticket();
        Box::pin(async move { self.writer.flush_through(target).await.map_err(Into::into) })
    }
}
