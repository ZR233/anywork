use std::time::Duration;
use std::{
    collections::hash_map::DefaultHasher,
    hash::{Hash, Hasher},
};

pub(crate) const RESPONSES_WEBSOCKET_CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
pub(crate) const RESPONSES_WEBSOCKET_SEND_TIMEOUT: Duration = Duration::from_secs(300);
pub(crate) const RESPONSES_WEBSOCKET_MAX_RETRIES: u32 = MODEL_MAX_RETRIES;
pub(crate) const MODEL_MAX_RETRIES: u32 = 5;
pub(crate) const HTTP_CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
pub(crate) const FINITE_REQUEST_TIMEOUT: Duration = Duration::from_secs(300);

pub(crate) fn model_request_retry_delay(
    retry_number: u32,
    jitter_key: &str,
    timeout_failure: bool,
) -> Duration {
    let multiplier = 1_u64 << retry_number.saturating_sub(1).min(4);
    let base_ms = if timeout_failure {
        (5_000 * multiplier).min(60_000)
    } else {
        200 * multiplier
    };
    let delay_ms = {
        let mut hasher = DefaultHasher::new();
        jitter_key.hash(&mut hasher);
        retry_number.hash(&mut hasher);
        let jitter_percent = 90 + hasher.finish() % 21;
        base_ms * jitter_percent / 100
    };
    Duration::from_millis(delay_ms)
}
