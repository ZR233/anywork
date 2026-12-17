use dispatch_hub::audit::AuditEvent;
use dispatch_hub::config::parser::parse_config;
use dispatch_hub::{
    DispatchEngine, DispatchError, FallbackMode, JobRequest, Priority, WorkerSpec, WorkerState,
};

#[test]
fn burst_pool_config_parse_and_layered_precedence() {
    let cfg = parse_config(
        r#"
        [global]
        global_burst_pool = 5
        fallback_mode = "burst_pool"
        allow_cross_region_fallback = true
        allow_low_priority_burst = false
        soft_limit = 1
        hard_limit = 3

        [tenant.allow_low]
        allow_low_priority_burst = true

        [tenant.inherit_global]
        soft_limit = 2
        "#,
    )
    .expect("burst_pool config must parse");

    let p_global = cfg.resolve_policy("unknown_default").unwrap();
    assert_eq!(p_global.fallback_mode, FallbackMode::BurstPool);
    assert!(!p_global.allow_low_priority_burst);

    let p_allow = cfg.resolve_policy("allow_low").unwrap();
    assert_eq!(p_allow.fallback_mode, FallbackMode::BurstPool);
    assert!(p_allow.allow_low_priority_burst);

    let p_inherit = cfg.resolve_policy("inherit_global").unwrap();
    assert_eq!(p_inherit.fallback_mode, FallbackMode::BurstPool);
    assert!(!p_inherit.allow_low_priority_burst);
    assert_eq!(p_inherit.quota.soft_limit, 2);

    // Tenant explicitly disabling global allow_low_priority_burst = true
    let cfg_override_false = parse_config(
        r#"
        [global]
        global_burst_pool = 3
        fallback_mode = "burst_pool"
        allow_low_priority_burst = true
        soft_limit = 1
        hard_limit = 2

        [tenant.strict]
        allow_low_priority_burst = false
        "#,
    )
    .unwrap();
    assert!(
        cfg_override_false
            .resolve_policy("other")
            .unwrap()
            .allow_low_priority_burst
    );
    assert!(
        !cfg_override_false
            .resolve_policy("strict")
            .unwrap()
            .allow_low_priority_burst
    );
}

#[test]
fn burst_borrowing_audit_order_metrics_and_idempotent_release() {
    let cfg = parse_config(
        r#"
        [global]
        global_burst_pool = 2
        fallback_mode = "burst_pool"
        allow_cross_region_fallback = true
        soft_limit = 1
        hard_limit = 3
        "#,
    )
    .unwrap();

    let mut engine = DispatchEngine::new(cfg);
    engine
        .register_worker(WorkerSpec::new("w-primary", "us-east", 2))
        .unwrap();
    engine
        .register_worker(WorkerSpec::new("w-secondary", "eu-west", 4))
        .unwrap();

    // Job 1 fits within soft_limit on primary (regular slot)
    let j1 = engine
        .submit_job(JobRequest::new("j-1", "t1", "us-east"))
        .unwrap();
    assert!(!j1.used_burst);
    assert!(!j1.cross_region);
    assert_eq!(engine.quota().burst_in_use(), 0);

    // Job 2 exceeds soft_limit (1 -> 2 <= hard_limit 3), uses burst on primary region first
    let j2 = engine
        .submit_job(JobRequest::new("j-2", "t1", "us-east").with_priority(Priority::Normal))
        .unwrap();
    assert_eq!(j2.worker_id, "w-primary");
    assert!(j2.used_burst);
    assert!(!j2.cross_region);
    assert_eq!(engine.quota().burst_in_use(), 1);
    assert_eq!(engine.metrics().burst_dispatches, 1);
    assert_eq!(engine.metrics().cross_region_fallbacks, 0);

    // Audit order: BurstBorrowed immediately precedes Dispatched for j-2
    let events = engine.audit_events();
    let len = events.len();
    assert!(len >= 2);
    assert_eq!(
        events[len - 2],
        AuditEvent::BurstBorrowed {
            job_id: "j-2".into(),
            tenant_id: "t1".into(),
            worker_id: "w-primary".into(),
            region: "us-east".into(),
        }
    );
    assert_eq!(
        events[len - 1],
        AuditEvent::Dispatched {
            job_id: "j-2".into(),
            tenant_id: "t1".into(),
            worker_id: "w-primary".into(),
            region: "us-east".into(),
            cross_region: false,
        }
    );

    // Job 3: primary worker is now full (2/2) AND tenant is at 2 >= soft_limit -> burst + cross-region
    let j3 = engine
        .submit_job(JobRequest::new("j-3", "t1", "us-east").with_priority(Priority::High))
        .unwrap();
    assert_eq!(j3.worker_id, "w-secondary");
    assert!(j3.used_burst);
    assert!(j3.cross_region);
    assert_eq!(engine.quota().burst_in_use(), 2);
    assert_eq!(engine.metrics().burst_dispatches, 2);
    assert_eq!(engine.metrics().cross_region_fallbacks, 1);

    // Verify BurstBorrowed before Dispatched for j-3 as well
    let events = engine.audit_events();
    let len = events.len();
    assert_eq!(
        events[len - 2],
        AuditEvent::BurstBorrowed {
            job_id: "j-3".into(),
            tenant_id: "t1".into(),
            worker_id: "w-secondary".into(),
            region: "eu-west".into(),
        }
    );
    assert!(matches!(
        &events[len - 1],
        AuditEvent::Dispatched {
            job_id,
            worker_id,
            region,
            cross_region: true,
            ..
        } if job_id == "j-3" && worker_id == "w-secondary" && region == "eu-west"
    ));

    // Double complete/cancel must be idempotent and never double-release burst slots
    assert!(engine.complete_job("j-2").unwrap());
    assert_eq!(engine.quota().burst_in_use(), 1);
    assert!(!engine.complete_job("j-2").unwrap());
    assert!(!engine.cancel_job("j-2").unwrap());
    assert_eq!(engine.quota().burst_in_use(), 1);

    assert!(engine.cancel_job("j-3").unwrap());
    assert_eq!(engine.quota().burst_in_use(), 0);
    assert!(!engine.cancel_job("j-3").unwrap());
    assert_eq!(engine.quota().burst_in_use(), 0);
}

#[test]
fn low_priority_burst_denied_unless_tenant_allows() {
    let cfg = parse_config(
        r#"
        [global]
        global_burst_pool = 4
        fallback_mode = "burst_pool"
        allow_cross_region_fallback = true
        allow_low_priority_burst = false
        soft_limit = 1
        hard_limit = 3

        [tenant.vip]
        allow_low_priority_burst = true
        "#,
    )
    .unwrap();

    let mut engine = DispatchEngine::new(cfg);
    engine
        .register_worker(WorkerSpec::new("w-1", "us-east", 6))
        .unwrap();

    // Fill soft_limit for normal tenant "std"
    engine
        .submit_job(JobRequest::new("s-1", "std", "us-east"))
        .unwrap();
    let err = engine
        .submit_job(JobRequest::new("s-2", "std", "us-east").with_priority(Priority::Low))
        .unwrap_err();
    assert_eq!(err.code(), "burst_denied_for_priority");
    assert!(matches!(err, DispatchError::BurstDeniedForPriority { .. }));
    assert_eq!(engine.quota().burst_in_use(), 0);
    assert_eq!(engine.quota().active_for("std"), 1);
    assert!(matches!(
        engine.audit_events().last(),
        Some(AuditEvent::Rejected { job_id, reason, .. })
            if job_id == "s-2" && reason == "burst_denied_for_priority"
    ));

    // Tenant "vip" with allow_low_priority_burst = true succeeds
    engine
        .submit_job(JobRequest::new("v-1", "vip", "us-east"))
        .unwrap();
    let v2 = engine
        .submit_job(JobRequest::new("v-2", "vip", "us-east").with_priority(Priority::Low))
        .unwrap();
    assert!(v2.used_burst);
    assert_eq!(engine.quota().burst_in_use(), 1);
}

#[test]
fn duplicate_submit_remains_idempotent_after_reconcile_draining_workers() {
    let cfg = parse_config(
        r#"
        [global]
        global_burst_pool = 2
        fallback_mode = "burst_pool"
        soft_limit = 2
        hard_limit = 4
        "#,
    )
    .unwrap();

    let mut engine = DispatchEngine::new(cfg);
    engine
        .register_worker(WorkerSpec::new("w-1", "us-east", 2))
        .unwrap();
    engine
        .register_worker(WorkerSpec::new("w-2", "us-east", 2))
        .unwrap();

    let lease1 = engine
        .submit_job(JobRequest::new("job-dup", "t1", "us-east"))
        .unwrap();
    assert_eq!(lease1.worker_id, "w-1");
    assert_eq!(engine.quota().active_for("t1"), 1);

    engine
        .set_worker_state("w-1", WorkerState::Draining)
        .unwrap();
    let observed = engine.reconcile_draining_workers();
    assert_eq!(observed, 1);

    let dispatches_before = engine
        .audit_events()
        .iter()
        .filter(|e| matches!(e, AuditEvent::Dispatched { .. }))
        .count();

    // Duplicate submit must return original lease idempotently without charging quota or re-dispatching
    let lease2 = engine
        .submit_job(JobRequest::new("job-dup", "t1", "us-east"))
        .unwrap();
    assert_eq!(lease2, lease1);
    assert_eq!(engine.quota().active_for("t1"), 1);
    assert_eq!(engine.registry().get("w-1").unwrap().active_slots, 1);
    assert_eq!(engine.registry().get("w-2").unwrap().active_slots, 0);
    assert_eq!(engine.metrics().idempotent_hits, 1);

    let dispatches_after = engine
        .audit_events()
        .iter()
        .filter(|e| matches!(e, AuditEvent::Dispatched { .. }))
        .count();
    assert_eq!(dispatches_after, dispatches_before);
}

#[test]
fn draining_and_quarantined_workers_never_accept_fallback_jobs() {
    let cfg = parse_config(
        r#"
        [global]
        global_burst_pool = 3
        fallback_mode = "burst_pool"
        allow_cross_region_fallback = true
        soft_limit = 2
        hard_limit = 4
        "#,
    )
    .unwrap();

    let mut engine = DispatchEngine::new(cfg);
    engine
        .register_worker(WorkerSpec::new("w-primary-full", "us-east", 1))
        .unwrap();
    engine
        .register_worker(WorkerSpec::new("w-eu-draining", "eu-west", 4))
        .unwrap();
    engine
        .register_worker(WorkerSpec::new("w-ap-quarantined", "ap-south", 4))
        .unwrap();

    engine
        .set_worker_state("w-eu-draining", WorkerState::Draining)
        .unwrap();
    engine
        .set_worker_state("w-ap-quarantined", WorkerState::Quarantined)
        .unwrap();

    // Occupy primary worker
    engine
        .submit_job(JobRequest::new("j-1", "t1", "us-east"))
        .unwrap();

    // Next job must fail with NoEligibleWorker — must NOT land on Draining or Quarantined secondary workers!
    let err = engine
        .submit_job(JobRequest::new("j-2", "t1", "us-east"))
        .unwrap_err();
    assert!(matches!(err, DispatchError::NoEligibleWorker { .. }));
    assert_eq!(
        engine.registry().get("w-eu-draining").unwrap().active_slots,
        0
    );
    assert_eq!(
        engine
            .registry()
            .get("w-ap-quarantined")
            .unwrap()
            .active_slots,
        0
    );
    assert_eq!(engine.quota().active_for("t1"), 1);
    assert_eq!(engine.quota().burst_in_use(), 0);

    // Same check under FallbackMode::CrossRegion
    let cfg_cr = parse_config(
        r#"
        [global]
        fallback_mode = "cross_region"
        allow_cross_region_fallback = true
        soft_limit = 4
        hard_limit = 4
        "#,
    )
    .unwrap();
    let mut engine_cr = DispatchEngine::new(cfg_cr);
    engine_cr
        .register_worker(WorkerSpec::new("w-sec-drain", "eu-west", 4))
        .unwrap();
    engine_cr
        .set_worker_state("w-sec-drain", WorkerState::Draining)
        .unwrap();
    let err = engine_cr
        .submit_job(JobRequest::new("j-cr", "t1", "us-east"))
        .unwrap_err();
    assert!(matches!(err, DispatchError::NoEligibleWorker { .. }));
}
