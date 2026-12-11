//! Observation publication for a generation. The application adapter retains only its delivery lease.
use any_agent::thread::AgentHost;
use futures::future::BoxFuture;
use pl_studio_protocol::Turn;
use pl_studio_storage::ClosePurpose;
use std::{fmt, sync::Arc};

use crate::{
    ThreadAssemblyError, close_storage::CloseStorage, generation::GenerationRegistry,
    session_state::NativePreparationHost,
};

/// Effects provided by the one existing Native observation owner. No member state or
/// close admission can be modified through the port.
pub trait NativeAssemblyObserver: fmt::Debug + Send + Sync {
    fn attach(&self, id: String, thread: AgentHost, scope: Arc<dyn NativePreparationHost>);
    fn drain<'a>(
        &'a self,
        id: &'a str,
        purpose: ClosePurpose,
    ) -> BoxFuture<'a, Result<(), ThreadAssemblyError>>;
    fn synchronize<'a>(&'a self, id: &'a str) -> BoxFuture<'a, Result<(), ThreadAssemblyError>>;
    fn begin_close(
        &self,
        id: &str,
        thread: &AgentHost,
        purpose: ClosePurpose,
    ) -> Option<BoxFuture<'static, Result<(), ThreadAssemblyError>>>;
    fn current_turn(&self, id: &str) -> Option<Arc<Turn>>;
}

impl<H> GenerationRegistry<H> {
    pub fn publish_observation(&self, id: &str, thread: &AgentHost) {
        let observer =
            {
                let mut state = self.state();
                if let Some(CloseStorage::Execution {
                    observation_installed,
                    ..
                }) =
                    state.session.members.entries.get_mut(id).and_then(|entry| {
                        entry.native_mut().ok()?.attachment.close_storage.as_mut()
                    })
                {
                    *observation_installed = true;
                }
                state.observer.clone()
            };
        if let Some(observer) = observer
            && let Some(scope) = self.native_scope(thread)
        {
            observer.attach(id.to_owned(), thread.clone(), scope);
        }
    }

    pub fn native_scope(&self, thread: &AgentHost) -> Option<Arc<dyn NativePreparationHost>> {
        self.state()
            .session
            .members
            .entries
            .values()
            .filter_map(|entry| entry.native().ok())
            .find(|native| native.thread.same_instance(thread))
            .map(|native| native.attachment.resources.clone())
    }

    fn observation_installed(&self, id: &str) -> bool {
        !matches!(
            self.state()
                .session
                .members
                .entries
                .get(id)
                .and_then(|entry| entry.native().ok()?.attachment.close_storage.as_ref()),
            Some(CloseStorage::Execution {
                observation_installed: false,
                ..
            })
        )
    }

    pub async fn drain_observation(
        &self,
        id: &str,
        purpose: ClosePurpose,
    ) -> Result<(), ThreadAssemblyError> {
        if !self.observation_installed(id) {
            return Ok(());
        }
        let observer = self.state().observer.clone();
        if let Some(observer) = observer {
            observer.drain(id, purpose).await?;
        }
        Ok(())
    }

    pub async fn synchronize_observation(&self, id: &str) -> Result<(), ThreadAssemblyError> {
        if !self.observation_installed(id) {
            return Ok(());
        }
        let observer = self
            .state()
            .observer
            .clone()
            .ok_or(ThreadAssemblyError::Closed)?;
        observer.synchronize(id).await
    }

    pub fn seal_observation(
        &self,
        id: &str,
        thread: &AgentHost,
        purpose: ClosePurpose,
    ) -> Option<BoxFuture<'static, Result<(), ThreadAssemblyError>>> {
        let observer = self.state().observer.clone()?;
        observer.begin_close(id, thread, purpose)
    }

    pub fn current_terminal_turn(&self, id: &str) -> Option<Arc<Turn>> {
        let observer = self.state().observer.clone()?;
        observer.current_turn(id)
    }

    pub fn has_observation(&self) -> bool {
        self.state().observer.is_some()
    }
}
