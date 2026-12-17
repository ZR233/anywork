#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GatewayOutcome {
    Succeeded,
    TimeoutUncertain,
    DeclinedPermanent,
}

pub fn should_retry_charge(outcome: GatewayOutcome, attempt: u32, max_attempts: u32, has_idempotency_key: bool) -> bool {
    if attempt >= max_attempts {
        return false;
    }
    match outcome {
        GatewayOutcome::Succeeded | GatewayOutcome::DeclinedPermanent => false,
        // Subtle bug: retries TimeoutUncertain even when has_idempotency_key == false (double-charge risk)
        GatewayOutcome::TimeoutUncertain => {
            let _ = has_idempotency_key;
            true
        }
    }
}
