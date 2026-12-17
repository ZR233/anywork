use dispatch_hub::audit::AuditEvent;
use dispatch_hub::compat::legacy_v1::parse_legacy_v1;
use dispatch_hub::config::parser::parse_config;
use dispatch_hub::{
    DispatchEngine, DispatchError, FallbackMode, JobRequest, Priority, WorkerSpec, WorkerState,
};

#[test]
fn parses_layered_config_and_dispatches_in_primary_region() {
    let cfg = parse_config(
        r#"
        [global]
        global_burst_pool = 4
        fallback_mode = "none"
        soft_limit = 2
        hard_limit = 5

        [tenant.alpha]
        fallback_mode = "cross_region"
        allow_cross_region_fallback = true
        soft_limit = 3
        "#,
    )
    .expect("valid config");

    let policy = cfg.resolve_policy("alpha").unwrap();
    assert_eq!(policy.fallback_mode, FallbackMode::CrossRegion);
    assert!(policy.allow_cross_region_fallback);
    assert_eq!(policy.quota.soft_limit, 3);
    assert_eq!(policy.quota.hard_limit, 5);

    let mut engine = DispatchEngine::new(cfg);
    engine
        .register_worker(WorkerSpec::new("w-us-1", "us-east", 4).with_capability("gpu"))
        .unwrap();
    engine
        .register_worker(WorkerSpec::new("w-us-2", "us-east", 4).with_capability("gpu"))
        .unwrap();

    let lease = engine
        .submit_job(JobRequest::new("j-1", "alpha", "us-east").with_capability("gpu"))
        .unwrap();
    assert_eq!(lease.worker_id, "w-us-1");
    assert!(!lease.cross_region);

    let dup = engine
        .submit_job(JobRequest::new("j-1", "alpha", "us-east").with_capability("gpu"))
        .unwrap();
    assert_eq!(dup, lease);
    assert_eq!(engine.metrics().idempotent_hits, 1);

    assert!(engine.complete_job("j-1").unwrap());
    assert!(!engine.complete_job("j-1").unwrap());
    assert_eq!(engine.quota().active_for("alpha"), 0);
}

#[test]
fn cross_region_fallback_uses_secondary_healthy_worker() {
    let cfg = parse_config(
        r#"
        [global]
        fallback_mode = "cross_region"
        allow_cross_region_fallback = true
        soft_limit = 4
        hard_limit = 4
        "#,
    )
    .unwrap();

    let mut engine = DispatchEngine::new(cfg);
    engine
        .register_worker(WorkerSpec::new("w-primary", "us-east", 1))
        .unwrap();
    engine
        .register_worker(WorkerSpec::new("w-backup", "eu-west", 2))
        .unwrap();

    let first = engine
        .submit_job(JobRequest::new("j-1", "beta", "us-east"))
        .unwrap();
    assert!(!first.cross_region);

    let second = engine
        .submit_job(JobRequest::new("j-2", "beta", "us-east").with_priority(Priority::High))
        .unwrap();
    assert_eq!(second.worker_id, "w-backup");
    assert!(second.cross_region);
    assert_eq!(engine.metrics().cross_region_fallbacks, 1);
}

#[test]
fn rejects_when_soft_limit_exceeded_without_burst_mode() {
    let cfg = parse_legacy_v1(
        r#"
        default_soft_limit = 1
        default_hard_limit = 3
        "#,
    )
    .unwrap();

    let mut engine = DispatchEngine::new(cfg);
    engine
        .register_worker(WorkerSpec::new("w-1", "us-east", 4))
        .unwrap();

    engine
        .submit_job(JobRequest::new("j-1", "gamma", "us-east"))
        .unwrap();
    let err = engine
        .submit_job(JobRequest::new("j-2", "gamma", "us-east"))
        .unwrap_err();
    assert!(matches!(err, DispatchError::QuotaExceeded { .. }));
    assert!(matches!(
        engine.audit_events().last(),
        Some(AuditEvent::Rejected { reason, .. }) if reason == "quota_exceeded"
    ));

    engine
        .set_worker_state("w-1", WorkerState::Offline)
        .unwrap();
    assert_eq!(
        engine.registry().get("w-1").unwrap().state,
        WorkerState::Offline
    );
}
