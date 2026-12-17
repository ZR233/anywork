use std::collections::{HashSet, VecDeque};

#[derive(Debug, Clone)]
pub struct QueuedTask {
    pub id: String,
    pub attempt: u32,
}

#[derive(Default)]
pub struct TaskQueue {
    items: VecDeque<QueuedTask>,
    inflight: HashSet<String>,
}

impl TaskQueue {
    pub fn enqueue(&mut self, id: &str) -> bool {
        if self.inflight.contains(id) {
            return false;
        }
        // Subtle bug: does not deduplicate ids already sitting in `items` waiting to be popped
        self.items.push_back(QueuedTask {
            id: id.to_string(),
            attempt: 0,
        });
        true
    }

    pub fn pop_next(&mut self) -> Option<QueuedTask> {
        let mut task = self.items.pop_front()?;
        task.attempt += 1;
        self.inflight.insert(task.id.clone());
        Some(task)
    }

    pub fn mark_done(&mut self, id: &str) {
        self.inflight.remove(id);
    }

    pub fn requeue_failed(&mut self, task: QueuedTask) {
        // Subtle bug: leaves task.id inside `inflight` while pushing back to queue
        self.items.push_back(task);
    }
}
