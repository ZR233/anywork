use std::sync::Arc;

/// Transfers a retained failure without cloning its text or losing its typed classification.
///
/// `anyhow::Error` is not cloneable. The observation owner keeps the original `Arc`; each reader
/// receives a borrowing error adapter that this mapper unwraps before applying the existing rules.
pub fn shared_session_error(error: Arc<anyhow::Error>) -> anyhow::Error {
    anyhow::Error::new(SharedSessionError(error))
}

#[derive(Debug)]
pub struct SharedSessionError(Arc<anyhow::Error>);

impl std::fmt::Display for SharedSessionError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        std::fmt::Display::fmt(self.0.as_ref(), formatter)
    }
}

impl std::error::Error for SharedSessionError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(self.0.as_ref().as_ref())
    }
}

impl SharedSessionError {
    pub fn original(&self) -> &anyhow::Error {
        &self.0
    }
}
