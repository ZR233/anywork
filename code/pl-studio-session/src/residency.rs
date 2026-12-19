//! 驻留 Thread actor 的 LRU 双端队列。
//!
//! 只有当前页面/最近访问的会话保留驻留 actor；超过容量时从队首淘汰空闲
//! actor（淘汰前由调用方 flush 该 Thread 的全部 pending commits，被淘汰
//! Thread 保留目录索引与全部 durable 状态，再次访问时按需恢复）。

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex};

/// 未选中、无显式 pin 的驻留 Thread actor 容量。
const INACTIVE_RESIDENT_CAPACITY: usize = 4;

#[derive(Clone)]
pub struct ThreadResidency {
    /// Every LRU operation is a short critical section without awaits, so a plain mutex is enough.
    order: Arc<Mutex<VecDeque<String>>>,
    pinned: Arc<Mutex<HashMap<String, usize>>>,
    capacity: usize,
}

pub struct ThreadResidencyPins {
    residency: ThreadResidency,
    thread_ids: Vec<String>,
}

impl Drop for ThreadResidencyPins {
    fn drop(&mut self) {
        for thread_id in &self.thread_ids {
            self.residency.unpin(thread_id);
        }
    }
}

impl Default for ThreadResidency {
    fn default() -> Self {
        Self {
            order: Arc::new(Mutex::new(VecDeque::new())),
            pinned: Arc::new(Mutex::new(HashMap::new())),
            capacity: INACTIVE_RESIDENT_CAPACITY,
        }
    }
}

impl ThreadResidency {
    pub fn new() -> Self {
        Self::default()
    }

    /// 访问或驻留时移到队尾；不改变容量语义。
    pub fn touch(&self, thread_id: &str) {
        let mut order = self
            .order
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        order.retain(|id| id != thread_id);
        order.push_back(thread_id.to_string());
    }

    /// 移除已淘汰条目。
    pub fn remove(&self, thread_id: &str) {
        self.order
            .lock()
            .expect("residency order lock poisoned")
            .retain(|id| id != thread_id);
    }

    /// 返回超出非 pin 容量的队首候选（按最久未使用排序）。
    ///
    /// 活跃订阅与当前选择由内部 pin 表达，不占用 inactive LRU 名额。
    pub fn over_capacity(&self) -> Vec<String> {
        let order = self
            .order
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let pinned = self
            .pinned
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let inactive = order
            .iter()
            .filter(|id| !pinned.contains_key(*id))
            .cloned()
            .collect::<Vec<_>>();
        if inactive.len() <= self.capacity {
            return Vec::new();
        }
        let excess = inactive.len().saturating_sub(self.capacity);
        inactive.into_iter().take(excess).collect()
    }

    /// 订阅 pin：有活跃订阅的线程不参与 LRU 淘汰（design/17 §17.5）。
    pub fn pin(&self, thread_id: &str) {
        let mut pinned = self
            .pinned
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        *pinned.entry(thread_id.to_owned()).or_default() += 1;
    }

    /// 在一个跨 Thread 操作期间临时钉住完整 owner 集合。
    pub fn pin_many(&self, thread_ids: impl IntoIterator<Item = String>) -> ThreadResidencyPins {
        let thread_ids = thread_ids.into_iter().collect::<Vec<_>>();
        for thread_id in &thread_ids {
            self.pin(thread_id);
        }
        ThreadResidencyPins {
            residency: self.clone(),
            thread_ids,
        }
    }

    pub fn unpin(&self, thread_id: &str) {
        let mut pinned = self
            .pinned
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(count) = pinned.get_mut(thread_id) {
            *count -= 1;
            if *count == 0 {
                pinned.remove(thread_id);
            }
        }
    }

    pub fn is_pinned(&self, thread_id: &str) -> bool {
        self.pinned
            .lock()
            .expect("residency pinned lock poisoned")
            .contains_key(thread_id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn overlapping_pins_release_only_their_own_lease_and_preserve_lru_order() {
        let residency = ThreadResidency::new();
        for id in ["a", "b", "c", "d", "e", "f"] {
            residency.touch(id);
        }
        let candidates = residency.over_capacity();
        assert_eq!(candidates, ["a", "b"]);
        let first = residency.pin_many(["a".into(), "b".into()]);
        let second = residency.pin_many(["b".into()]);
        // enforce_residency_limit rechecks these pins after taking its candidate snapshot.
        assert!(candidates.iter().all(|id| residency.is_pinned(id)));
        assert!(residency.over_capacity().is_empty());

        drop(first);
        assert!(!residency.is_pinned("a"));
        assert!(
            residency.is_pinned("b"),
            "the second lease still owns its pin"
        );
        assert_eq!(residency.over_capacity(), ["a"]);
        residency.touch("a");
        assert_eq!(residency.over_capacity(), ["c"]);

        drop(second);
        assert!(!residency.is_pinned("b"));
        assert_eq!(residency.over_capacity(), ["b", "c"]);
        residency.remove("b");
        assert_eq!(residency.over_capacity(), ["c"]);
    }
}
