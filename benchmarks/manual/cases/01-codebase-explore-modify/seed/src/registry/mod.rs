pub mod health;

use std::collections::BTreeMap;

use crate::error::DispatchError;
use crate::model::worker::{WorkerNode, WorkerSpec, WorkerState};

/// Authoritative worker pool registry and slot reservation tracker.
#[derive(Debug, Default)]
pub struct WorkerRegistry {
    workers: BTreeMap<String, WorkerNode>,
}

impl WorkerRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn register(&mut self, spec: WorkerSpec) -> Result<(), DispatchError> {
        if self.workers.contains_key(&spec.worker_id) {
            return Err(DispatchError::DuplicateWorker(spec.worker_id));
        }
        let id = spec.worker_id.clone();
        self.workers.insert(id, WorkerNode::from_spec(spec));
        Ok(())
    }

    pub fn get(&self, worker_id: &str) -> Option<&WorkerNode> {
        self.workers.get(worker_id)
    }

    pub fn get_mut(&mut self, worker_id: &str) -> Option<&mut WorkerNode> {
        self.workers.get_mut(worker_id)
    }

    pub fn iter(&self) -> impl Iterator<Item = &WorkerNode> {
        self.workers.values()
    }

    pub fn set_state(&mut self, worker_id: &str, state: WorkerState) -> Result<(), DispatchError> {
        let worker = self
            .workers
            .get_mut(worker_id)
            .ok_or_else(|| DispatchError::UnknownWorker(worker_id.to_string()))?;
        worker.state = state;
        Ok(())
    }

    pub fn reserve_slots(&mut self, worker_id: &str, slots: usize) -> Result<(), DispatchError> {
        let worker = self
            .workers
            .get_mut(worker_id)
            .ok_or_else(|| DispatchError::UnknownWorker(worker_id.to_string()))?;
        if worker.free_slots() < slots {
            return Err(DispatchError::WorkerCapacityExhausted {
                worker_id: worker_id.to_string(),
            });
        }
        worker.active_slots += slots;
        Ok(())
    }

    pub fn release_slots(&mut self, worker_id: &str, slots: usize) {
        if let Some(worker) = self.workers.get_mut(worker_id) {
            worker.active_slots = worker.active_slots.saturating_sub(slots);
        }
    }

    pub fn draining_worker_ids(&self) -> Vec<String> {
        self.workers
            .values()
            .filter(|w| w.state == WorkerState::Draining)
            .map(|w| w.worker_id.clone())
            .collect()
    }
}
