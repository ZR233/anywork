//! Progress of one retained execution commit. The session stores the real frozen facts;
//! its adapters acknowledge each operation only after the corresponding owner accepts it.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BatchStage {
    Prepared,
    Admitted,
    Frozen,
    Staged,
    Transferred,
    Displayed,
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

    /// Attach the original fixed History window before staging the terminal obligation.
    pub fn facts_before_staging(&mut self) -> Option<&mut F> {
        if self.stage == BatchStage::Frozen {
            self.frozen.as_mut()
        } else {
            None
        }
    }

    pub fn stage_terminal(&mut self) {
        self.advance(BatchStage::Frozen, BatchStage::Staged);
    }

    pub fn transferred_terminal(&mut self) {
        self.advance(BatchStage::Staged, BatchStage::Transferred);
    }

    pub fn presented(&mut self) {
        self.advance(BatchStage::Transferred, BatchStage::Displayed);
    }

    pub fn exported(&mut self) {
        self.advance(BatchStage::Displayed, BatchStage::Exported);
    }

    fn advance(&mut self, previous: BatchStage, next: BatchStage) {
        assert_eq!(self.stage, previous, "invalid retained batch transition");
        self.stage = next;
    }
}

/// Effects for the one retained batch. The caller already owns the execution worker and
/// its Storage qualification; this port does not spawn work or acquire another worker.
///
/// A successful effect may leave its stage unchanged only when the corresponding
/// obligation is still unavailable. Durability is the Storage writer's own receipt,
/// not inferred by the session from admission or any display callback.
pub trait ExecutionCommitEffects<C> {
    fn pending_stage(&self) -> Option<BatchStage>;
    fn perform_stage(
        &mut self,
        stage: BatchStage,
        context: C,
    ) -> impl std::future::Future<Output = anyhow::Result<()>> + Send;
}

/// Finish the current batch in commit order, resuming after the last accepted effect.
/// Do not take a second batch or yield ownership of the pending facts to the caller.
pub async fn finish_pending<C: Copy>(
    effects: &mut impl ExecutionCommitEffects<C>,
    context: C,
) -> anyhow::Result<()> {
    while let Some(stage) = effects.pending_stage() {
        effects.perform_stage(stage, context).await?;
        if effects.pending_stage() == Some(stage) {
            anyhow::bail!("retained handoff has not reached its terminal stage");
        }
    }
    Ok(())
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
