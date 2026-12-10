//! Locate the original candidate owner through weak Session positions.
use any_agent::thread::{AgentHost, RuntimeBundle, ThreadError, ThreadSnapshot};
pub use pl_studio_session::native_resources::NativeToolCandidates;
use std::sync::Arc;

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
