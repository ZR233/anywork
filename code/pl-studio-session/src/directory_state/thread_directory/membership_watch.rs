//! Child membership uses separate watch cursors for synchronous tool target
//! invalidation and for asynchronous waiting, both under the directory commit lock.

use std::collections::BTreeMap;
use tokio::sync::watch;

/// The generation prevents an old lease from reclaiming a later registration.
#[derive(Debug)]
pub(super) struct KeyedWatch<K> {
    entries: BTreeMap<K, Entry>,
    generation: u64,
}

#[derive(Debug)]
struct Entry {
    generation: u64,
    sender: watch::Sender<()>,
}

pub(super) struct WatchLease<K> {
    key: K,
    generation: u64,
}

impl<K> Default for KeyedWatch<K> {
    fn default() -> Self {
        Self {
            entries: BTreeMap::new(),
            generation: 0,
        }
    }
}

impl<K: Clone + Ord> KeyedWatch<K> {
    pub(super) fn subscribe(&mut self, key: K) -> (watch::Receiver<()>, WatchLease<K>) {
        let entry = self.entries.entry(key.clone()).or_insert_with(|| {
            self.generation = self
                .generation
                .checked_add(1)
                .expect("watch registration generation exhausted");
            Entry {
                generation: self.generation,
                sender: watch::channel(()).0,
            }
        });
        (
            entry.sender.subscribe(),
            WatchLease {
                key,
                generation: entry.generation,
            },
        )
    }

    pub(super) fn reclaim(&mut self, lease: &WatchLease<K>) {
        if self.entries.get(&lease.key).is_some_and(|entry| {
            entry.generation == lease.generation && entry.sender.receiver_count() == 0
        }) {
            self.entries.remove(&lease.key);
        }
    }
}

impl<K: Ord> KeyedWatch<K> {
    /// 没有接收者时回收空通道；否则只发布最新唤醒，不积压业务值。
    pub(super) fn wake<Q>(&mut self, key: &Q)
    where
        K: std::borrow::Borrow<Q>,
        Q: Ord + ?Sized,
    {
        let idle = self
            .entries
            .get(key)
            .is_some_and(|entry| entry.sender.receiver_count() == 0);
        if idle {
            self.entries.remove(key);
            return;
        }
        if let Some(entry) = self.entries.get(key) {
            entry.sender.send_replace(());
        }
    }
}
