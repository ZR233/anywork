//! Ephemeral ParentWakeGate controlling whether a child settlement wakes its Native parent.
//!
//! Facts are always persisted to the parent inbox; only wake advancement is gated.
//! Defaults to `Any` (every terminal report wakes the parent). `All` is an extension point
//! for future coordinated multi-child launches (`runRef`) and automatically breaks on failure,
//! user interaction, or direct user input.
use std::collections::BTreeSet;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) enum ParentWakeMode {
    #[default]
    Any,
    All {
        pending_children: BTreeSet<String>,
    },
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct ParentWakeGate {
    mode: ParentWakeMode,
}

impl ParentWakeGate {
    pub(crate) fn arm_all(pending_children: BTreeSet<String>) -> Self {
        if pending_children.is_empty() {
            return Self::default();
        }
        Self {
            mode: ParentWakeMode::All { pending_children },
        }
    }

    pub(crate) fn is_any(&self) -> bool {
        matches!(self.mode, ParentWakeMode::Any)
    }

    /// Record that `child_id` reached a terminal settlement.
    /// Returns `true` when the parent Turn should wake now (and resets the gate back to `Any`).
    pub(crate) fn record_child_settled(&mut self, child_id: &str, is_failure: bool) -> bool {
        match &mut self.mode {
            ParentWakeMode::Any => true,
            ParentWakeMode::All { pending_children } => {
                if is_failure {
                    self.mode = ParentWakeMode::Any;
                    return true;
                }
                pending_children.remove(child_id);
                if pending_children.is_empty() {
                    self.mode = ParentWakeMode::Any;
                    true
                } else {
                    false
                }
            }
        }
    }

    /// Drop a child that left the session from an `All` barrier.
    ///
    /// A closed member can never report again, so keeping it listed would hold every later
    /// sibling report without waking the parent; the barrier closes as soon as it is satisfied.
    pub(crate) fn forget_child(&mut self, child_id: &str) {
        if let ParentWakeMode::All { pending_children } = &mut self.mode {
            pending_children.remove(child_id);
            if pending_children.is_empty() {
                self.mode = ParentWakeMode::Any;
            }
        }
    }

    /// Break any `All` barrier (on child interaction/decision or user interruption).
    #[cfg(test)]
    pub(crate) fn break_gate(&mut self) {
        self.mode = ParentWakeMode::Any;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn any_mode_wakes_on_every_child() {
        let mut gate = ParentWakeGate::default();
        assert!(gate.is_any());
        assert!(gate.record_child_settled("child-a", false));
        assert!(gate.is_any());
    }

    #[test]
    fn all_mode_holds_until_last_child_succeeds_then_resets() {
        let mut gate =
            ParentWakeGate::arm_all(["c1".to_owned(), "c2".to_owned()].into_iter().collect());
        assert!(!gate.record_child_settled("c1", false));
        assert!(!gate.is_any());
        assert!(gate.record_child_settled("c2", false));
        assert!(gate.is_any());
    }

    #[test]
    fn all_mode_breaks_immediately_on_failure_or_manual_break() {
        let mut gate =
            ParentWakeGate::arm_all(["c1".to_owned(), "c2".to_owned()].into_iter().collect());
        assert!(gate.record_child_settled("c1", true));
        assert!(gate.is_any());

        let mut gate =
            ParentWakeGate::arm_all(["c1".to_owned(), "c2".to_owned()].into_iter().collect());
        gate.break_gate();
        assert!(gate.is_any());
        assert!(gate.record_child_settled("c1", false));
    }
}
