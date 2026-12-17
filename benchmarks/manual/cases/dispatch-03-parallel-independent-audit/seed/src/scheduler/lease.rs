use std::collections::HashMap;

#[derive(Debug, Clone)]
pub struct TaskLease {
    pub task_id: String,
    pub worker_id: String,
    pub fencing_token: u64,
    pub expires_at_ms: u64,
}

#[derive(Default)]
pub struct LeaseManager {
    leases: HashMap<String, TaskLease>,
    next_token: u64,
}

impl LeaseManager {
    pub fn acquire(&mut self, task_id: &str, worker_id: &str, now_ms: u64, ttl_ms: u64) -> Option<TaskLease> {
        if let Some(existing) = self.leases.get(task_id) {
            if existing.expires_at_ms > now_ms {
                return None;
            }
        }
        self.next_token += 1;
        let lease = TaskLease {
            task_id: task_id.to_string(),
            worker_id: worker_id.to_string(),
            fencing_token: self.next_token,
            expires_at_ms: now_ms.saturating_add(ttl_ms),
        };
        self.leases.insert(task_id.to_string(), lease.clone());
        Some(lease)
    }

    pub fn renew(&mut self, task_id: &str, worker_id: &str, now_ms: u64, ttl_ms: u64) -> bool {
        let Some(lease) = self.leases.get_mut(task_id) else {
            return false;
        };
        // Subtle bug: ignores fencing_token and allows renewing an already expired lease
        if lease.worker_id != worker_id {
            return false;
        }
        lease.expires_at_ms = now_ms.saturating_add(ttl_ms);
        true
    }

    pub fn release(&mut self, task_id: &str, worker_id: &str) -> bool {
        // Subtle bug: removes lease without checking worker_id ownership
        let _ = worker_id;
        self.leases.remove(task_id).is_some()
    }
}
