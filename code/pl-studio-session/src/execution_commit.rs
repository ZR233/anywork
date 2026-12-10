//! Progress of one retained execution commit. The session stores the real frozen facts;
//! its adapters acknowledge each operation only after the corresponding owner accepts it.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BatchStage {
    Prepared,
    Admitted,
    Frozen,
    Staged,
    Transferred,
    Exported,
}

pub struct CommitBatch<F> {
    stage: BatchStage,
    frozen: Option<F>,
}

impl<F> CommitBatch<F> {
    pub fn prepared() -> Self {
        Self {
            stage: BatchStage::Prepared,
            frozen: None,
        }
    }

    pub fn stage(&self) -> BatchStage {
        self.stage
    }

    /// A successful writer acceptance is observed under the writer qualification lock.
    /// This is not a durability acknowledgement.
    pub fn accepted_by_writer(&mut self) {
        self.advance(BatchStage::Prepared, BatchStage::Admitted);
    }

    pub fn freeze(&mut self, facts: F) {
        self.advance(BatchStage::Admitted, BatchStage::Frozen);
        self.frozen = Some(facts);
    }

    pub fn facts(&self) -> Option<&F> {
        self.frozen.as_ref()
    }

    pub fn stage_terminal(&mut self) {
        self.advance(BatchStage::Frozen, BatchStage::Staged);
    }

    pub fn transferred_terminal(&mut self) {
        self.advance(BatchStage::Staged, BatchStage::Transferred);
    }

    pub fn exported(&mut self) {
        self.advance(BatchStage::Transferred, BatchStage::Exported);
    }

    fn advance(&mut self, previous: BatchStage, next: BatchStage) {
        assert_eq!(self.stage, previous, "invalid retained batch transition");
        self.stage = next;
    }
}

/// The one outstanding transfer of a retained terminal effect. Staging moves responsibility
/// from the prepared batch before external admission. A failed or cancelled wait leaves the
/// original transfer present; an accepted handoff can clear only that exact entry.
pub struct TerminalHandoff<T> {
    pending: std::sync::Mutex<Option<std::sync::Arc<T>>>,
}

impl<T> Default for TerminalHandoff<T> {
    fn default() -> Self {
        Self {
            pending: std::sync::Mutex::new(None),
        }
    }
}

impl<T> TerminalHandoff<T> {
    fn slot(&self) -> std::sync::MutexGuard<'_, Option<std::sync::Arc<T>>> {
        self.pending
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    pub fn is_empty(&self) -> bool {
        self.slot().is_none()
    }

    pub fn stage(&self, terminal: std::sync::Arc<T>) {
        let mut slot = self.slot();
        assert!(
            slot.is_none(),
            "terminal responsibility was validated before admission"
        );
        *slot = Some(terminal);
    }

    /// `accept` validates the original writer fence and transfers to the existing terminal owner.
    /// No slot lock is held while awaiting that owner.
    pub async fn transfer<F>(
        &self,
        accept: impl FnOnce(std::sync::Arc<T>) -> F,
    ) -> anyhow::Result<()>
    where
        F: std::future::Future<Output = anyhow::Result<()>>,
    {
        let pending = self.slot().clone();
        let Some(pending) = pending else {
            return Ok(());
        };
        accept(pending.clone()).await?;
        let mut slot = self.slot();
        if slot
            .as_ref()
            .is_some_and(|active| std::sync::Arc::ptr_eq(active, &pending))
        {
            *slot = None;
        }
        Ok(())
    }
}
