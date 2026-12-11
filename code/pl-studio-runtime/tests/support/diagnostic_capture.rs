use anyhow::Result;
use std::sync::{Arc, Mutex};

#[derive(Clone, Default)]
pub(crate) struct DiagnosticCapture(Arc<Mutex<Vec<u8>>>);

impl<'writer> tracing_subscriber::fmt::MakeWriter<'writer> for DiagnosticCapture {
    type Writer = tracing_subscriber::fmt::writer::MutexGuardWriter<'writer, Vec<u8>>;

    fn make_writer(&'writer self) -> Self::Writer {
        tracing_subscriber::fmt::MakeWriter::make_writer(self.0.as_ref())
    }
}

impl DiagnosticCapture {
    pub(crate) fn subscriber(
        &self,
        directives: &str,
    ) -> impl tracing::Subscriber + Send + Sync + 'static {
        tracing_subscriber::fmt()
            .with_env_filter(tracing_subscriber::EnvFilter::new(directives))
            .with_ansi(false)
            .without_time()
            .with_writer(self.clone())
            .finish()
    }

    pub(crate) fn text(&self) -> Result<String> {
        Ok(String::from_utf8(self.0.lock().unwrap().clone())?)
    }
}
