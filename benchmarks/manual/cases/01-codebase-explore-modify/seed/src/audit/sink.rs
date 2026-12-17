use crate::audit::AuditEvent;

/// In-memory append-only audit log for inspection and deterministic assertions.
#[derive(Debug, Default)]
pub struct AuditSink {
    events: Vec<AuditEvent>,
}

impl AuditSink {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn record(&mut self, event: AuditEvent) {
        self.events.push(event);
    }

    pub fn events(&self) -> &[AuditEvent] {
        &self.events
    }

    pub fn len(&self) -> usize {
        self.events.len()
    }

    pub fn is_empty(&self) -> bool {
        self.events.is_empty()
    }
}
