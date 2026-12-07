use std::{fmt, future::Future, pin::Pin, sync::Arc};

/// A resource belonging to one AgentHost incarnation, not to a tool catalog generation.
///
/// Implementations must be idempotent and tolerate concurrent calls. Shutdown callbacks must
/// not depend on a tool catalog or wait for the AgentHost actor to finish closing.
pub trait ThreadResource: Send + Sync + 'static {
    /// Synchronously seal admission and request cancellation. Must not wait for in-flight work.
    fn begin_shutdown(&self);

    /// Wait for owned work and I/O to finish without releasing data needed for preservation.
    fn stop_and_join(&self) -> Pin<Box<dyn Future<Output = ()> + Send + '_>>;

    /// Release retained data after joining. Must be safe to retry if the waiter was cancelled.
    fn release(&self) -> Pin<Box<dyn Future<Output = ()> + Send + '_>>;
}

#[derive(Clone, Default)]
pub(super) struct OwnedResources(Vec<Arc<dyn ThreadResource>>);

impl fmt::Debug for OwnedResources {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("OwnedResources")
            .field(&self.0.len())
            .finish()
    }
}

impl OwnedResources {
    pub(super) fn insert(&mut self, resource: Arc<dyn ThreadResource>) {
        if !self
            .0
            .iter()
            .any(|existing| Arc::ptr_eq(existing, &resource))
        {
            self.0.push(resource);
        }
    }

    pub(super) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub(super) fn begin_shutdown(&self) {
        for resource in &self.0 {
            resource.begin_shutdown();
        }
    }

    pub(super) async fn stop_and_join(&self) {
        for resource in &self.0 {
            resource.stop_and_join().await;
        }
    }

    pub(super) async fn release(&self) {
        for resource in &self.0 {
            resource.release().await;
        }
    }
}
