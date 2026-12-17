use crate::model::worker::WorkerNode;

/// Deterministically selects the best candidate worker.
///
/// Ordering:
/// 1. Lowest utilization ratio (`active_slots / capacity`)
/// 2. Lowest absolute `active_slots`
/// 3. Lexicographically smallest `worker_id`
pub fn pick_best<'a>(candidates: &[&'a WorkerNode]) -> Option<&'a WorkerNode> {
    candidates.iter().copied().min_by(|a, b| {
        let lhs = a.active_slots.saturating_mul(b.capacity);
        let rhs = b.active_slots.saturating_mul(a.capacity);
        lhs.cmp(&rhs)
            .then_with(|| a.active_slots.cmp(&b.active_slots))
            .then_with(|| a.worker_id.cmp(&b.worker_id))
    })
}
