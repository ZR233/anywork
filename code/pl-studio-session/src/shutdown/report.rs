use std::{sync::Arc, time::Instant};

use crate::{SessionId, ThreadAssemblyError, generation::SessionCloseReport};
use pl_studio_protocol::prelude::{
    CloseStatus, ReleaseState, ResourceCloseReport, ShutdownIssue, ShutdownIssueCode,
    ShutdownOperation, ShutdownResourceDomain, ShutdownResourceId,
};

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum WriteConfirmation {
    #[default]
    Unknown,
    Confirmed,
}

/// Per-write acknowledgements. A source sequence or worker exit is not a save.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct MemberObligations {
    pub through_effect_seq: Option<u64>,
    pub current: WriteConfirmation,
    pub history: WriteConfirmation,
    pub directory: WriteConfirmation,
    /// The reliable worker already handed its cut to the original RunCapture registry.
    /// This report does not retain another history read lease.
    pub final_cut: bool,
}

impl MemberObligations {
    /// Incorporate evidence from the original worker for this same Core epoch.
    pub fn include(&mut self, other: Self) {
        if let Some(sequence) = other.through_effect_seq {
            if self
                .through_effect_seq
                .is_some_and(|through| through != sequence)
            {
                return;
            }
            self.through_effect_seq = Some(sequence);
        }
        if other.current == WriteConfirmation::Confirmed {
            self.current = other.current;
        }
        if other.history == WriteConfirmation::Confirmed {
            self.history = other.history;
        }
        if other.directory == WriteConfirmation::Confirmed {
            self.directory = other.directory;
        }
        self.final_cut |= other.final_cut;
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RegistrationBoundary {
    Frozen,
    Unconfirmed,
}

/// Only Session's own consumers. Runtime must also settle its other readers and
/// users, including an exporter's RunHistoryWindow.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SessionConsumers {
    pub lsp: ReleaseState,
    pub ssh: ReleaseState,
    pub product_database: ReleaseState,
    pub calls_database: ReleaseState,
}

impl SessionConsumers {
    pub const UNKNOWN: Self = Self {
        lsp: ReleaseState::Unknown,
        ssh: ReleaseState::Unknown,
        product_database: ReleaseState::Unknown,
        calls_database: ReleaseState::Unknown,
    };
    pub const RELEASED: Self = Self {
        lsp: ReleaseState::Released,
        ssh: ReleaseState::Released,
        product_database: ReleaseState::Released,
        calls_database: ReleaseState::Released,
    };

    fn include(&mut self, next: Self) {
        fn combine(left: ReleaseState, right: ReleaseState) -> ReleaseState {
            match (left, right) {
                (ReleaseState::Retained, _) | (_, ReleaseState::Retained) => ReleaseState::Retained,
                (ReleaseState::Unknown, _) | (_, ReleaseState::Unknown) => ReleaseState::Unknown,
                _ => ReleaseState::Released,
            }
        }
        self.lsp = combine(self.lsp, next.lsp);
        self.ssh = combine(self.ssh, next.ssh);
        self.product_database = combine(self.product_database, next.product_database);
        self.calls_database = combine(self.calls_database, next.calls_database);
    }
}

#[derive(Debug)]
pub struct MemberCloseReport {
    pub thread_id: String,
    pub acp_instance: Option<u64>,
    pub close: ResourceCloseReport,
    pub execution_stopped: bool,
    pub delivery_stopped: bool,
    pub obligations: MemberObligations,
    pub consumers: SessionConsumers,
    pub errors: Vec<ThreadAssemblyError>,
}

impl MemberCloseReport {
    pub fn new(thread_id: String, resource: ShutdownResourceId, acp_instance: Option<u64>) -> Self {
        Self {
            thread_id,
            acp_instance,
            close: resource_report(resource, CloseStatus::NotStarted, ReleaseState::Unknown),
            execution_stopped: false,
            delivery_stopped: false,
            obligations: MemberObligations::default(),
            consumers: SessionConsumers::UNKNOWN,
            errors: Vec::new(),
        }
    }

    pub fn finish(&mut self, started: Instant, result: Result<(), ThreadAssemblyError>) {
        self.close.elapsed_ms = elapsed_ms(started);
        if let Err(error) = result {
            self.errors.insert(0, error);
        }
        self.close.status = if self.errors.is_empty() {
            CloseStatus::Closed
        } else {
            CloseStatus::Failed
        };
        self.close.issues = self.errors.iter().map(shutdown_issue).collect();
    }

    pub fn confirm_retirement(&mut self) {
        self.close.release = ReleaseState::Released;
        self.execution_stopped = true;
        self.delivery_stopped = true;
        self.consumers = SessionConsumers::RELEASED;
    }

    pub(crate) fn block(&mut self, blocked_by: Vec<ShutdownResourceId>) {
        self.close.status = CloseStatus::Blocked;
        self.close.blocked_by = blocked_by;
        self.close.release = ReleaseState::Retained;
    }

    pub(crate) fn can_stop_collaboration(&self) -> bool {
        self.execution_stopped && self.delivery_stopped
    }
}

/// Terminal result retained by the original generation close task.
#[derive(Debug)]
pub struct GenerationCloseReport {
    pub members: Vec<Arc<MemberCloseReport>>,
    pub collaboration: ResourceCloseReport,
    pub membership: RegistrationBoundary,
    pub errors: Vec<ThreadAssemblyError>,
}

impl GenerationCloseReport {
    pub fn succeeded(&self) -> bool {
        self.errors.is_empty()
            && self.collaboration.status == CloseStatus::Closed
            && self
                .members
                .iter()
                .all(|member| member.close.status == CloseStatus::Closed)
    }

    pub(crate) fn all_released(&self) -> bool {
        self.collaboration.is_released()
            && self.members.iter().all(|member| member.close.is_released())
    }

    pub(crate) fn include_retired(&mut self, prior: &Self) {
        let attempted = self
            .members
            .iter()
            .map(|member| member.close.resource.clone())
            .collect::<std::collections::HashSet<_>>();
        self.members.extend(
            prior
                .members
                .iter()
                .filter(|member| {
                    member.close.is_released() && !attempted.contains(&member.close.resource)
                })
                .cloned(),
        );
    }

    #[cfg(feature = "test-support")]
    pub fn is_empty(&self) -> bool {
        self.succeeded()
    }

    pub(crate) fn task_failed(id: &SessionId, error: ThreadAssemblyError) -> Self {
        let mut collaboration = resource_report(
            session_resource(id, None),
            CloseStatus::Failed,
            ReleaseState::Unknown,
        );
        collaboration.issues.push(shutdown_issue(&error));
        Self {
            members: Vec::new(),
            collaboration,
            membership: RegistrationBoundary::Unconfirmed,
            errors: vec![error],
        }
    }
}

#[derive(Debug)]
pub struct SessionShutdownReport {
    pub resources: Vec<ResourceCloseReport>,
    pub members: Vec<Arc<MemberCloseReport>>,
    pub production_stopped: bool,
    pub membership: RegistrationBoundary,
    pub consumers: SessionConsumers,
    pub generations: Vec<SessionCloseReport>,
}

impl SessionShutdownReport {
    pub(crate) fn from_generations(generations: Vec<SessionCloseReport>) -> Self {
        let mut resources = Vec::new();
        let mut members = Vec::new();
        let mut consumers = SessionConsumers::RELEASED;
        let mut production_stopped = true;
        let mut membership = RegistrationBoundary::Frozen;
        for report in &generations {
            resources.push(report.collaboration.clone());
            if !report.collaboration.is_released() {
                production_stopped = false;
                consumers.include(SessionConsumers {
                    product_database: ReleaseState::Unknown,
                    ..SessionConsumers::RELEASED
                });
            }
            if report.membership == RegistrationBoundary::Unconfirmed {
                membership = RegistrationBoundary::Unconfirmed;
                consumers.include(SessionConsumers::UNKNOWN);
            }
            for member in &report.members {
                resources.push(member.close.clone());
                production_stopped &= member.can_stop_collaboration();
                consumers.include(member.consumers);
                members.push(member.clone());
            }
        }
        Self {
            resources,
            members,
            production_stopped,
            membership,
            consumers,
            generations,
        }
    }
}

pub(crate) fn session_resource(id: &SessionId, resource: Option<&str>) -> ShutdownResourceId {
    ShutdownResourceId {
        domain: ShutdownResourceDomain::Session,
        owner_id: id.to_string(),
        agent_id: None,
        epoch: None,
        resource_id: resource.map(str::to_owned),
    }
}

pub(crate) fn resource_report(
    resource: ShutdownResourceId,
    status: CloseStatus,
    release: ReleaseState,
) -> ResourceCloseReport {
    ResourceCloseReport {
        resource,
        operation: ShutdownOperation::Close,
        status,
        release,
        blocked_by: Vec::new(),
        issues: Vec::new(),
        elapsed_ms: 0,
        remaining_ms: None,
    }
}

pub(crate) fn elapsed_ms(start: Instant) -> u64 {
    u64::try_from(start.elapsed().as_millis()).unwrap_or(u64::MAX)
}

pub(crate) fn shutdown_issue(error: &ThreadAssemblyError) -> ShutdownIssue {
    use std::error::Error;
    let mut code = match error {
        ThreadAssemblyError::Thread(_) => ShutdownIssueCode::Thread,
        ThreadAssemblyError::Current(_) => ShutdownIssueCode::Storage,
        ThreadAssemblyError::ActivationPanicked => ShutdownIssueCode::TaskPanicked,
        _ => ShutdownIssueCode::ThreadAssembly,
    };
    let mut source = error.source();
    while let Some(cause) = source {
        if let Some(join) = cause.downcast_ref::<tokio::task::JoinError>() {
            code = if join.is_panic() {
                ShutdownIssueCode::TaskPanicked
            } else {
                ShutdownIssueCode::TaskCancelled
            };
            break;
        }
        if cause.is::<std::io::Error>() {
            code = ShutdownIssueCode::Io;
            break;
        }
        if cause.is::<any_agent::thread::cold::ColdStoreError>() {
            code = ShutdownIssueCode::Storage;
        }
        source = cause.source();
    }
    let original = error.acp_close_error();
    let message = match error {
        ThreadAssemblyError::Resource { operation, .. } => (*operation).to_owned(),
        _ => "Session member close did not complete".to_owned(),
    };
    ShutdownIssue {
        code,
        source_code: original.and_then(|original| {
            serde_json::to_value(original.code)
                .ok()
                .and_then(|value| value.as_str().map(str::to_owned))
        }),
        correlation_id: original.map(|original| original.correlation_id.clone()),
        retryable: original.is_none_or(|original| original.retryable),
        message,
    }
}
