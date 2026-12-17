use platform_core::auth::limiter::RateLimiter;
use platform_core::billing::ledger::{BillingLedger, ChargeRecord};
use platform_core::scheduler::backoff::compute_backoff_ms;

#[test]
fn basic_subsystem_smoke() {
    let mut lim = RateLimiter::new(2, 60);
    assert!(lim.allow("client-a", 10));
    assert!(lim.allow("client-a", 11));
    assert!(!lim.allow("client-a", 12));

    let mut ledger = BillingLedger::default();
    ledger.credit("t1", 500);
    let rem = ledger
        .charge(ChargeRecord {
            idempotency_key: "k1".into(),
            tenant_id: "t1".into(),
            cents: 200,
        })
        .unwrap();
    assert_eq!(rem, 300);

    assert_eq!(compute_backoff_ms(100, 2, 10_000), 400);
}
