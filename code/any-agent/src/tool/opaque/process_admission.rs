//! Synchronous, invocation-scoped admission for registered Process authors.
use super::{OpaquePayload, ThreadError, ToolError};
use std::{any::Any, fmt, sync::Arc};

/// Identity assigned by the Thread Owner before a Process is published.
#[derive(Debug, Clone, Copy)]
pub struct ProcessAdmissionContext<'a> {
    pub thread_id: &'a str,
    pub task_id: &'a str,
}

type ReserveProcess = dyn Fn(ProcessAdmissionContext<'_>, &str) -> Result<ProcessBootstrap, ProcessAdmissionError>
    + Send
    + Sync;

/// Frozen author-supplied admission. The callbacks may only validate and reserve in memory.
#[derive(Clone)]
pub struct ProcessAdmission {
    validate: fn(&OpaquePayload) -> Result<String, ToolError>,
    reserve: Arc<ReserveProcess>,
}

impl fmt::Debug for ProcessAdmission {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("ProcessAdmission")
            .finish_non_exhaustive()
    }
}

impl ProcessAdmission {
    /// Pairs a pure input validator with the same author's frozen router and capacity reservation.
    /// `reserve` receives the validated requested domain and must return its canonical domain.
    /// Dropping the reservation must release capacity without starting a process.
    pub fn new(
        validate: fn(&OpaquePayload) -> Result<String, ToolError>,
        reserve: impl Fn(
            ProcessAdmissionContext<'_>,
            &str,
        ) -> Result<ProcessBootstrap, ProcessAdmissionError>
        + Send
        + Sync
        + 'static,
    ) -> Self {
        Self {
            validate,
            reserve: Arc::new(reserve),
        }
    }

    pub(crate) fn validate(&self, arguments: &OpaquePayload) -> Result<String, ThreadError> {
        crate::error_record::catch_sync_boundary("Process validation", || {
            (self.validate)(arguments)
        })
        .map_err(|error| ThreadError::Tool(Arc::new(ToolError::new(error))))?
        .map_err(|error| ThreadError::InvalidToolArguments(Arc::new(error)))
    }

    pub(crate) fn reserve(
        &self,
        context: ProcessAdmissionContext<'_>,
        domain: &str,
    ) -> Result<ProcessBootstrap, ThreadError> {
        let bootstrap = crate::error_record::catch_sync_boundary("Process reservation", || {
            (self.reserve)(context, domain)
        })
        .map_err(|error| ThreadError::Tool(Arc::new(ToolError::new(error))))?
        .map_err(|error| ThreadError::ProcessAdmission(Arc::new(error)))?;
        if bootstrap.domain().trim().is_empty() {
            return Err(ThreadError::InvalidToolExecutionMetadata);
        }
        Ok(bootstrap)
    }
}

/// An owned, non-serializable reservation. Only the author can consume its private concrete type.
pub struct ProcessBootstrap {
    domain: String,
    reservation: Box<dyn Any + Send>,
}

impl fmt::Debug for ProcessBootstrap {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("ProcessBootstrap")
            .field("domain", &self.domain)
            .finish_non_exhaustive()
    }
}

impl ProcessBootstrap {
    pub fn new<T: Send + 'static>(canonical_domain: String, reservation: T) -> Self {
        Self {
            domain: canonical_domain,
            reservation: Box::new(reservation),
        }
    }

    pub fn domain(&self) -> &str {
        &self.domain
    }

    /// Transfers the original typed reservation. A mismatched type drops the reservation.
    pub fn into_reservation<T: Send + 'static>(self) -> Result<T, ThreadError> {
        self.reservation
            .downcast::<T>()
            .map(|reservation| *reservation)
            .map_err(|_| ThreadError::InvalidIdentity)
    }
}

/// Author-side rejection before the Owner accepts a PID. The original error remains available.
#[derive(Debug, thiserror::Error)]
pub enum ProcessAdmissionError {
    #[error("process capacity unavailable: {0}")]
    CapacityUnavailable(#[source] ToolError),
    #[error("process domain unavailable: {0}")]
    DomainUnavailable(#[source] ToolError),
    #[error("process permission denied: {0}")]
    PermissionDenied(#[source] ToolError),
    #[error("process admission is unavailable: {0}")]
    NotAvailable(#[source] ToolError),
}

impl ProcessAdmissionError {
    pub(crate) fn code(&self) -> &'static str {
        match self {
            Self::CapacityUnavailable(_) => "capacity_unavailable",
            Self::DomainUnavailable(_) => "domain_unavailable",
            Self::PermissionDenied(_) => "permission_denied",
            Self::NotAvailable(_) => "not_available",
        }
    }
}
