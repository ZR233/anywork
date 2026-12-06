//! 低频产品状态快照：agent、settings、recovery、MCP、LSP、skills、thread mode
//! catalog、provider usage、model performance、updater 与 persistence 状态的
//! 读取、维护与事件发射。

use crate::{StudioProductEventEnvelope, StudioProductEventKind};
use pl_studio_statistics::StudioModelPerformanceSnapshot;

use super::ProductEventBus;

// Equivalent typed event adapters share expansion; domain deduplication stays at its owner.
macro_rules! snapshot_emitters {
    ($( $(#[$meta:meta])* $name:ident($value:ident: $ty:ty) => $kind:expr; )*) => {
        impl ProductEventBus {
            $($(#[$meta])* pub fn $name(&self, $value: $ty) -> StudioProductEventEnvelope {
                self.emit($kind)
            })*
        }
    };
}

snapshot_emitters! {
    emit_model_performance_state(state: StudioModelPerformanceSnapshot) => StudioProductEventKind::ModelPerformanceStateChanged(state);
}

#[cfg(test)]
#[path = "snapshots_tests.rs"]
mod tests;
