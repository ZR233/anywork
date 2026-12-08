use std::time::Duration;
use tokio::time::Instant;

/// One bounded owner per bot, deliberately stricter than per-target 5 QPS.
/// It stores no target map and releases the scheduling lock before HTTP starts.
pub struct SendRate(tokio::sync::Mutex<Instant>);

pub struct SendPermit<'a>(tokio::sync::MutexGuard<'a, Instant>);

impl SendRate {
    pub fn new() -> Self {
        Self(tokio::sync::Mutex::new(Instant::now()))
    }

    pub async fn acquire(&self) -> SendPermit<'_> {
        let next = self.0.lock().await;
        tokio::time::sleep_until(*next).await;
        SendPermit(next)
    }
}

impl Default for SendRate {
    fn default() -> Self {
        Self::new()
    }
}

impl SendPermit<'_> {
    /// Keep eligibility through the short durable-intent write, then measure
    /// spacing at HTTP dispatch. No scheduling/admission lock crosses HTTP.
    pub fn start(mut self) {
        *self.0 = Instant::now() + Duration::from_millis(200);
    }
}
