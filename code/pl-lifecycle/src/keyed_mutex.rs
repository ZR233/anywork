use std::{
    collections::HashMap,
    fmt,
    hash::Hash,
    sync::{Arc, Mutex, Weak},
};

use tokio::sync::OwnedMutexGuard;
use tokio_util::sync::CancellationToken;

/// 按键分片的异步互斥锁。
///
/// 不同键之间的异步操作完全并发；相同键串行执行。底层映射仅保存 `Weak` 引用，
/// 并在最后一个持有者或等待者退出（包括取消）时通过 RAII 自动回收键条目，
/// 不随临时键增长而泄漏内存。
pub struct KeyedMutex<K> {
    entries: Arc<Mutex<HashMap<K, Weak<tokio::sync::Mutex<()>>>>>,
}

impl<K> Clone for KeyedMutex<K> {
    fn clone(&self) -> Self {
        Self {
            entries: Arc::clone(&self.entries),
        }
    }
}

impl<K> Default for KeyedMutex<K> {
    fn default() -> Self {
        Self {
            entries: Arc::new(Mutex::new(HashMap::new())),
        }
    }
}

impl<K: fmt::Debug> fmt::Debug for KeyedMutex<K> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let active_keys = self
            .entries
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .len();
        f.debug_struct("KeyedMutex")
            .field("active_keys", &active_keys)
            .finish()
    }
}

struct EntryRef<K: Eq + Hash> {
    key: K,
    mutex: Option<Arc<tokio::sync::Mutex<()>>>,
    entries: Arc<Mutex<HashMap<K, Weak<tokio::sync::Mutex<()>>>>>,
}

impl<K: Eq + Hash> EntryRef<K> {
    fn clone_mutex(&self) -> Arc<tokio::sync::Mutex<()>> {
        Arc::clone(
            self.mutex
                .as_ref()
                .expect("KeyedMutex entry stays present until Drop"),
        )
    }
}

impl<K: Eq + Hash> Drop for EntryRef<K> {
    fn drop(&mut self) {
        let Some(mutex) = self.mutex.take() else {
            return;
        };
        let mut map = self
            .entries
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let weak = Arc::downgrade(&mutex);
        // 在短同步锁内释放本引用，线性化并发 drop 与 get_or_insert，防止遗漏回收或 ABA 误删。
        drop(mutex);
        if map
            .get(&self.key)
            .is_some_and(|stored| Weak::ptr_eq(stored, &weak) && stored.strong_count() == 0)
        {
            map.remove(&self.key);
        }
    }
}

/// 持有指定键异步互斥权的 RAII 守卫。
///
/// 字段声明顺序保证先释放 `_permit`（归还异步锁及其内部 `Arc`），再由 `_entry` 回收空表项。
pub struct KeyedMutexGuard<K: Eq + Hash> {
    _permit: OwnedMutexGuard<()>,
    _entry: EntryRef<K>,
}

impl<K: Eq + Hash + fmt::Debug> fmt::Debug for KeyedMutexGuard<K> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("KeyedMutexGuard")
            .field("key", &self._entry.key)
            .finish()
    }
}

impl<K: Eq + Hash + Clone> KeyedMutex<K> {
    pub fn new() -> Self {
        Self::default()
    }

    fn entry(&self, key: K) -> EntryRef<K> {
        let mutex = {
            let mut map = self
                .entries
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if let Some(existing) = map.get(&key).and_then(Weak::upgrade) {
                existing
            } else {
                let created = Arc::new(tokio::sync::Mutex::new(()));
                map.insert(key.clone(), Arc::downgrade(&created));
                created
            }
        };
        EntryRef {
            key,
            mutex: Some(mutex),
            entries: Arc::clone(&self.entries),
        }
    }

    /// 异步获取指定键的互斥守卫。
    pub async fn lock(&self, key: K) -> KeyedMutexGuard<K> {
        let entry = self.entry(key);
        let permit = entry.clone_mutex().lock_owned().await;
        KeyedMutexGuard {
            _permit: permit,
            _entry: entry,
        }
    }

    /// 尝试非阻塞获取指定键的互斥守卫。
    pub fn try_lock(&self, key: K) -> Option<KeyedMutexGuard<K>> {
        let entry = self.entry(key);
        let permit = entry.clone_mutex().try_lock_owned().ok()?;
        Some(KeyedMutexGuard {
            _permit: permit,
            _entry: entry,
        })
    }

    /// 响应取消令牌获取指定键的互斥守卫；取消时返回 `None` 并自动回收空表项。
    pub async fn lock_cancellable(
        &self,
        key: K,
        cancellation: &CancellationToken,
    ) -> Option<KeyedMutexGuard<K>> {
        if cancellation.is_cancelled() {
            return None;
        }
        let entry = self.entry(key);
        let permit = cancellation
            .run_until_cancelled(entry.clone_mutex().lock_owned())
            .await?;
        Some(KeyedMutexGuard {
            _permit: permit,
            _entry: entry,
        })
    }

    /// 当前活跃（被持有或正在等待）的键数量，用于诊断与测试。
    pub fn active_keys(&self) -> usize {
        self.entries
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .len()
    }
}

#[cfg(test)]
mod tests {
    use super::KeyedMutex;
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };
    use tokio::sync::Barrier;
    use tokio_util::sync::CancellationToken;

    #[tokio::test]
    async fn distinct_keys_run_concurrently_and_reclaim_on_drop() {
        let locks = KeyedMutex::<String>::new();
        let barrier = Arc::new(Barrier::new(2));

        let a = {
            let locks = locks.clone();
            let barrier = Arc::clone(&barrier);
            tokio::spawn(async move {
                let _guard = locks.lock("ws-a".to_owned()).await;
                barrier.wait().await;
            })
        };
        let b = {
            let locks = locks.clone();
            let barrier = Arc::clone(&barrier);
            tokio::spawn(async move {
                let _guard = locks.lock("ws-b".to_owned()).await;
                barrier.wait().await;
            })
        };

        a.await.unwrap();
        b.await.unwrap();
        assert_eq!(locks.active_keys(), 0);
    }

    #[tokio::test]
    async fn same_key_serializes_and_cancelled_waiter_reclaims_entry() {
        let locks = KeyedMutex::<String>::new();
        let entered = Arc::new(AtomicUsize::new(0));
        let holder = locks.lock("same".to_owned()).await;
        assert!(locks.try_lock("same".to_owned()).is_none());

        let cancel = CancellationToken::new();
        let waiter = {
            let locks = locks.clone();
            let cancel = cancel.clone();
            let entered = Arc::clone(&entered);
            tokio::spawn(async move {
                if let Some(_guard) = locks.lock_cancellable("same".to_owned(), &cancel).await {
                    entered.fetch_add(1, Ordering::SeqCst);
                }
            })
        };

        tokio::task::yield_now().await;
        cancel.cancel();
        waiter.await.unwrap();
        assert_eq!(entered.load(Ordering::SeqCst), 0);
        assert_eq!(locks.active_keys(), 1);

        drop(holder);
        assert_eq!(locks.active_keys(), 0);
    }

    #[tokio::test]
    async fn unbounded_transient_keys_do_not_leak_memory() {
        let locks = KeyedMutex::<String>::new();
        for index in 0..1000 {
            let _guard = locks.lock(format!("transient-{index}")).await;
        }
        assert_eq!(locks.active_keys(), 0);
    }
}
