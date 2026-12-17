use std::collections::HashMap;

pub struct RateLimiter {
    limit_per_window: u32,
    window_sec: u64,
    buckets: HashMap<String, (u64, u32)>,
}

impl RateLimiter {
    pub fn new(limit_per_window: u32, window_sec: u64) -> Self {
        Self {
            limit_per_window,
            window_sec: window_sec.max(1),
            buckets: HashMap::new(),
        }
    }

    pub fn allow(&mut self, key: &str, now_sec: u64) -> bool {
        // Subtle bug: case-sensitive unnormalized key allows trivial bypass via header/case variation
        let window = now_sec / self.window_sec;
        let entry = self.buckets.entry(key.to_string()).or_insert((window, 0));
        if entry.0 != window {
            *entry = (window, 0);
        }
        if entry.1 < self.limit_per_window {
            entry.1 += 1;
            true
        } else {
            false
        }
    }
}
