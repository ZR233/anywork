use std::collections::BTreeMap;

use crate::audit::sink::AuditSink;
use crate::audit::AuditEvent;
use crate::config::HubConfig;
use crate::engine::reconcile;
use crate::error::DispatchError;
use crate::metrics::{MetricsCollector, MetricsSnapshot};
use crate::model::job::{DispatchLease, JobRequest};
use crate::model::worker::{WorkerSpec, WorkerState};
use crate::quota::ledger::QuotaLedger;
use crate::registry::health::{record_worker_failure, record_worker_recovery, HealthPolicy};
use crate::registry::WorkerRegistry;
use crate::routing::planner;

/// Coordinates worker selection, quota accounting, idempotent leases, audit logs, and metrics.
pub struct DispatchEngine {
    config: HubConfig,
    registry: WorkerRegistry,
    quota: QuotaLedger,
    audit: AuditSink,
    metrics: MetricsCollector,
    health_policy: HealthPolicy,
    pub(crate) active_leases: BTreeMap<String, DispatchLease>,
    pub(crate) idempotency_index: BTreeMap<String, String>,
}

impl DispatchEngine {
    pub fn new(config: HubConfig) -> Self {
        let burst = config.global_burst_pool;
        Self {
            config,
            registry: WorkerRegistry::new(),
            quota: QuotaLedger::new(burst),
            audit: AuditSink::new(),
            metrics: MetricsCollector::new(),
            health_policy: HealthPolicy::default(),
            active_leases: BTreeMap::new(),
            idempotency_index: BTreeMap::new(),
        }
    }

    pub fn config(&self) -> &HubConfig {
        &self.config
    }

    pub fn registry(&self) -> &WorkerRegistry {
        &self.registry
    }

    pub fn quota(&self) -> &QuotaLedger {
        &self.quota
    }

    pub fn audit_events(&self) -> &[AuditEvent] {
        self.audit.events()
    }

    pub fn metrics(&self) -> MetricsSnapshot {
        self.metrics.snapshot()
    }

    pub fn active_lease(&self, job_id: &str) -> Option<&DispatchLease> {
        self.active_leases.get(job_id)
    }

    pub fn register_worker(&mut self, spec: WorkerSpec) -> Result<(), DispatchError> {
        self.registry.register(spec)
    }

    pub fn set_worker_state(
        &mut self,
        worker_id: &str,
        state: WorkerState,
    ) -> Result<(), DispatchError> {
        self.registry.set_state(worker_id, state)
    }

    pub fn report_worker_failure(&mut self, worker_id: &str) -> Result<WorkerState, DispatchError> {
        record_worker_failure(&mut self.registry, worker_id, self.health_policy)
    }

    pub fn report_worker_recovery(
        &mut self,
        worker_id: &str,
    ) -> Result<WorkerState, DispatchError> {
        record_worker_recovery(&mut self.registry, worker_id)
    }

    pub fn reconcile_draining_workers(&mut self) -> usize {
        reconcile::reconcile_draining(
            &self.registry,
            &self.active_leases,
            &mut self.idempotency_index,
            &mut self.audit,
        )
    }

    /// Admits and places a job, or returns the existing active lease if `job_id` is already active.
    pub fn submit_job(&mut self, job: JobRequest) -> Result<DispatchLease, DispatchError> {
        if self.idempotency_index.contains_key(&job.job_id) {
            if let Some(existing) = self.active_leases.get(&job.job_id) {
                self.metrics.record_idempotent_hit();
                return Ok(existing.clone());
            }
        }

        let policy = self.config.resolve_policy(&job.tenant_id)?;

        if let Err(err) = self
            .quota
            .charge_regular(&job.tenant_id, job.slots, policy.quota)
        {
            self.metrics.record_rejection();
            self.audit.record(AuditEvent::Rejected {
                job_id: job.job_id,
                tenant_id: job.tenant_id,
                reason: err.code().to_string(),
            });
            return Err(err);
        }

        let Some(selection) = planner::select_worker(&self.registry, &job, &policy) else {
            self.quota.release(&job.tenant_id, job.slots, false);
            let err = DispatchError::NoEligibleWorker {
                job_id: job.job_id.clone(),
                region: job.preferred_region.clone(),
            };
            self.metrics.record_rejection();
            self.audit.record(AuditEvent::Rejected {
                job_id: job.job_id,
                tenant_id: job.tenant_id,
                reason: err.code().to_string(),
            });
            return Err(err);
        };

        self.registry
            .reserve_slots(&selection.worker_id, job.slots)?;

        let lease = DispatchLease {
            job_id: job.job_id.clone(),
            tenant_id: job.tenant_id.clone(),
            worker_id: selection.worker_id.clone(),
            region: selection.region.clone(),
            slots: job.slots,
            cross_region: selection.cross_region,
        };

        self.active_leases.insert(job.job_id.clone(), lease.clone());
        self.idempotency_index
            .insert(job.job_id.clone(), selection.worker_id.clone());

        self.audit.record(AuditEvent::Dispatched {
            job_id: lease.job_id.clone(),
            tenant_id: lease.tenant_id.clone(),
            worker_id: lease.worker_id.clone(),
            region: lease.region.clone(),
            cross_region: lease.cross_region,
        });
        self.metrics.record_dispatch(lease.cross_region);

        Ok(lease)
    }

    /// Marks an active job complete and releases worker and tenant quota slots.
    pub fn complete_job(&mut self, job_id: &str) -> Result<bool, DispatchError> {
        let Some(lease) = self.active_leases.remove(job_id) else {
            return Ok(false);
        };
        self.idempotency_index.remove(job_id);
        self.registry.release_slots(&lease.worker_id, lease.slots);
        self.quota.release(&lease.tenant_id, lease.slots, false);
        self.audit.record(AuditEvent::Completed {
            job_id: lease.job_id,
            tenant_id: lease.tenant_id,
            worker_id: lease.worker_id,
        });
        self.metrics.record_completion();
        Ok(true)
    }

    /// Cancels an active job and releases worker and tenant quota slots.
    pub fn cancel_job(&mut self, job_id: &str) -> Result<bool, DispatchError> {
        let Some(lease) = self.active_leases.remove(job_id) else {
            return Ok(false);
        };
        self.idempotency_index.remove(job_id);
        self.registry.release_slots(&lease.worker_id, lease.slots);
        self.quota.release(&lease.tenant_id, lease.slots, false);
        self.audit.record(AuditEvent::Cancelled {
            job_id: lease.job_id,
            tenant_id: lease.tenant_id,
            worker_id: lease.worker_id,
        });
        self.metrics.record_cancellation();
        Ok(true)
    }
}
