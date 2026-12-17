use std::fmt;

/// Canonical domain errors returned by [`crate::DispatchEngine`] and config parsers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DispatchError {
    InvalidConfig(String),
    UnknownTenant(String),
    UnknownWorker(String),
    UnknownJob(String),
    QuotaExceeded {
        tenant_id: String,
        active: usize,
        limit: usize,
    },
    NoEligibleWorker {
        job_id: String,
        region: String,
    },
    WorkerCapacityExhausted {
        worker_id: String,
    },
    DuplicateWorker(String),
}

impl DispatchError {
    pub fn code(&self) -> &'static str {
        match self {
            Self::InvalidConfig(_) => "invalid_config",
            Self::UnknownTenant(_) => "unknown_tenant",
            Self::UnknownWorker(_) => "unknown_worker",
            Self::UnknownJob(_) => "unknown_job",
            Self::QuotaExceeded { .. } => "quota_exceeded",
            Self::NoEligibleWorker { .. } => "no_eligible_worker",
            Self::WorkerCapacityExhausted { .. } => "worker_capacity_exhausted",
            Self::DuplicateWorker(_) => "duplicate_worker",
        }
    }
}

impl fmt::Display for DispatchError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidConfig(msg) => write!(f, "invalid config: {msg}"),
            Self::UnknownTenant(id) => write!(f, "unknown tenant: {id}"),
            Self::UnknownWorker(id) => write!(f, "unknown worker: {id}"),
            Self::UnknownJob(id) => write!(f, "unknown job: {id}"),
            Self::QuotaExceeded {
                tenant_id,
                active,
                limit,
            } => write!(
                f,
                "tenant {tenant_id} quota exceeded (active={active}, limit={limit})"
            ),
            Self::NoEligibleWorker { job_id, region } => {
                write!(f, "no eligible worker for job {job_id} in region {region}")
            }
            Self::WorkerCapacityExhausted { worker_id } => {
                write!(f, "worker {worker_id} has no free slots")
            }
            Self::DuplicateWorker(id) => write!(f, "worker already registered: {id}"),
        }
    }
}

impl std::error::Error for DispatchError {}
