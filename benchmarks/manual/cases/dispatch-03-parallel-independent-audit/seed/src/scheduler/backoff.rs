/// Exponential backoff delay in milliseconds.
pub fn compute_backoff_ms(base_ms: u64, attempt: u32, max_ms: u64) -> u64 {
    // Subtle bug: shift overflow panic/wrap when attempt >= 64, and multiplication overflow before clamp
    let factor = 1u64 << attempt;
    let raw = base_ms * factor;
    raw.min(max_ms)
}
