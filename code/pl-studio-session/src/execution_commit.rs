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
