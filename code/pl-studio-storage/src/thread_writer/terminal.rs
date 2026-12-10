use pl_tool::finish_turn::SavedFinishTurn;

/// One shared prepared-material charge. The callback captures only weak owners, so an admitted
/// batch cannot create an owner -> queue -> batch -> owner cycle.
pub struct TerminalMaterialRetention(Option<Box<dyn FnOnce() + Send + Sync>>);
impl TerminalMaterialRetention {
    pub fn new(release: impl FnOnce() + Send + Sync + 'static) -> Self {
        Self(Some(Box::new(release)))
    }
}
impl std::fmt::Debug for TerminalMaterialRetention {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("TerminalMaterialRetention")
    }
}
impl Drop for TerminalMaterialRetention {
    fn drop(&mut self) {
        if let Some(release) = self.0.take() {
            release();
        }
    }
}

#[derive(Debug, thiserror::Error)]
#[error("terminal material byte reservation is unavailable")]
pub struct TerminalBudgetBlocked;
#[derive(Debug, thiserror::Error)]
#[error("terminal delivery integrity blocked: {0}")]
pub struct TerminalIntegrityError(pub &'static str);

pub fn finish_material_bytes(finish: &SavedFinishTurn) -> u64 {
    (std::mem::size_of::<SavedFinishTurn>() as u64)
        .saturating_add(finish.message.len() as u64)
        .saturating_add(
            finish
                .feedback_message
                .as_ref()
                .map_or(0, |text| text.len()) as u64,
        )
        .saturating_add(finish.review.as_ref().map_or(0, |review| {
            review.summary.len() + review.reviewed_version.len()
        }) as u64)
}
