//! One assembly and resource-owner registry for root, child and restored Threads.
pub(crate) mod activation;
pub(crate) mod agent_operations;
pub(crate) use crate::studio::session_runtime::agent_review;
pub(crate) use crate::studio::session_runtime::agents;
pub(crate) use crate::studio::session_runtime::owner as agent_services;
pub(crate) mod assembly;
pub(crate) mod close;
pub(crate) mod entry_registry;
pub(crate) use crate::studio::session_runtime::host_agent_tools;
pub(crate) use crate::studio::session_runtime::host_workspace_tools;
pub(crate) use agents::StudioAgentHost;
pub(crate) use tools::{WorkspaceRegistrationSink, show_files_tool};

pub(crate) use crate::studio::session_runtime::delegation_models;
#[cfg(test)]
pub(crate) use agents::archive_tests::spawn_failed_archive_fixture;
pub(crate) mod observation;
pub(crate) use crate::studio::session_runtime::review_delivery;
pub(crate) use crate::studio::session_runtime::review_dispatch;
pub use activation::{StudioActivationFactory, ThreadActivation, ThreadPreparation};
pub(crate) use pl_studio_session::interaction_key;
pub(crate) use pl_studio_session::interaction_projection;
pub(crate) mod user_input;
pub use user_input::{UserInteractionError, project_user_input};
pub(crate) mod interaction_router;
pub(crate) use interaction_key::encode as encode_interaction_key;
pub use interaction_key::{InteractionKeyError, decode_interaction_key};
pub(crate) use interaction_router::project_pending_child_interactions;
pub use interaction_router::{StudioInteractionError, project_thread_interaction};
pub(crate) mod approval;
pub(crate) mod permission_projection;
pub(crate) mod plan_confirmation;
pub(crate) use approval::{ApprovalHost, StudioApprovalOptions};
pub(crate) use approval::{authorize_remote_workspace, execution_routes_authorize};
#[cfg(test)]
pub(crate) use permission_projection::{APPROVAL_RESPONSE_FORMAT, StoredApprovalDecision};
pub use permission_projection::{PermissionProjectionError, project_execution_permission};
pub(crate) use plan_confirmation::document_identity as plan_confirmation_document_identity;
pub use plan_confirmation::{PlanInteractionError, project_plan_confirmation};
pub(crate) mod child_resources;
pub(crate) use child_resources::WorkspaceBindingAdmission;
pub use child_resources::WorkspacePreparationOwner;
pub(crate) mod children;
pub(crate) use crate::studio::session_runtime::close_storage;
pub(crate) use agent_services::WorkspaceRecoveryPublisher;
pub(crate) use child_resources::CleanupGate;
pub(crate) use close_storage::CloseStorage;

pub(crate) use pl_studio_storage::ClosePurpose;

pub(crate) use pl_studio_session::shutdown::CloseWait as AcpCloseWait;

pub(crate) mod published_resources;
pub use children::{ChildThreadRequest, StudioChildFactory};
pub(crate) use published_resources::ArchiveScopeSeal;
pub(crate) mod mcp;
pub(crate) mod media;
pub(crate) mod tools;
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};
pub use tools::{StudioCommandBinding, StudioThreadTools, StudioWorkspaceTools};

pub use crate::studio::WorkspaceUsageLease;
use any_agent::{
    context::ResourceAccess,
    thread::{AgentHost, ContextCapacity, ThreadError, ThreadLifecycle, current::ThreadCurrent},
    tool::opaque::Registration,
};
use pl_model::config::ResolvedModelRoute;
pub use pl_studio_session::{ThreadAssemblyError, ThreadPreparationGuard};

/// Already resolved product inputs. Tool instances are transferred once, never cloned.
pub struct StudioThreadSpec {
    /// Product factories supply the canonical workspace use. Standalone, non-Studio assemblers
    /// without a product workspace may leave this absent.
    pub workspace_usage: Option<WorkspaceUsageLease>,
    /// Owns unpublished preparation until the assembler registers its cleanup owner.
    pub preparation_guard: Option<ThreadPreparationGuard>,
    /// Root-only controls prepared from one Profile generation before allocating physical tools.
    pub agent_controls: Vec<Registration>,
    pub execution: any_agent::thread::input::InputDriverOptions,
    pub id: String,
    pub parent_id: Option<String>,
    pub route: ResolvedModelRoute,
    /// The preflighted configuration; Core opens and installs it with the tools and host facts.
    pub model: Option<any_agent::thread::RuntimeModel>,
    /// Complete current facts restored from `current.json`. New Threads start with no value.
    ///
    /// The assembler hands this exact object to Core, preserving saved model-call, tool-preview and
    /// context facts; it never converts through a legacy checkpoint.
    pub current: Option<ThreadCurrent>,
    /// Initial instructions and records for a new Thread only; never used to re-render recovery.
    pub initial_context: Vec<any_agent::context::ContextRecord>,
    /// Latest host facts queued after assembly. Recovery may supply them; they never re-render
    /// frozen instructions or replace restored history.
    pub initial_runtime_facts: Vec<any_agent::thread::RuntimeFact>,
    pub initial_extensions: BTreeMap<String, any_agent::context::OpaquePayload>,
    pub tools: Vec<Registration>,
    pub resources: ResourceAccess,
    pub capacity: ContextCapacity,
    pub(crate) history_sink: Option<crate::studio::storage::thread_writer::ThreadStorageSink>,
}

impl StudioThreadSpec {
    fn frozen_delegation(&self) -> Result<crate::DelegationSettings, ThreadAssemblyError> {
        let selection = match &self.current {
            Some(current) => crate::studio::delegation::saved(&current.state.to_paused_snapshot()),
            None => self
                .initial_extensions
                .get(crate::studio::delegation::EXTENSION)
                .map(crate::studio::delegation::decode)
                .transpose(),
        }
        .map_err(|source| ThreadAssemblyError::Resource {
            operation: "decode frozen root delegation selection",
            source: source.into(),
        })?;
        selection.ok_or_else(|| {
            ThreadAssemblyError::Identity("root has no frozen delegation selection".into())
        })
    }
}

impl std::fmt::Debug for StudioThreadSpec {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("StudioThreadSpec")
            .field("id", &self.id)
            .field("parent_id", &self.parent_id)
            .field(
                "current_revision",
                &self
                    .current
                    .as_ref()
                    .map(|current| current.snapshot_revision),
            )
            .field("tools", &self.tools.len())
            .finish_non_exhaustive()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum EntryPurpose {
    Execution,
    CloseStorage,
    ReportReceiver,
}

use crate::session::AgentInstance;

type ActivationOutcome = Result<AgentHost, Arc<ThreadAssemblyError>>;
#[derive(Debug)]
pub(crate) struct Preparation {
    pub(crate) resources: crate::session::PreparedResources,
    pub(crate) identity: Option<crate::AgentThreadIdentity>,
    /// The factory has stopped; its original preparation still owns settlement until ACK.
    pub(crate) settlement: Option<WorkspacePreparationOwner>,
    pub(crate) parent_id: Option<String>,
    pub(crate) cancellation: tokio_util::sync::CancellationToken,
    pub(crate) result: Option<tokio::sync::watch::Receiver<Option<ActivationOutcome>>>,
}

#[derive(Debug)]
pub(crate) struct FailedPreparation {
    pub(crate) resources: crate::session::PreparedResources,
    pub(crate) identity: Option<crate::AgentThreadIdentity>,
    pub(crate) settlement: Option<WorkspacePreparationOwner>,
    pub(crate) gate: tokio::sync::Mutex<()>,
}

/// One transaction boundary for registration, activation publication and close admission.
/// Sub-owners never acquire independent locks: a commit spanning them remains atomic.
#[derive(Debug, Default)]
pub(crate) struct State {
    pub(crate) members: EntryRegistry,
    pub(crate) activation: ActivationCoordinator,
    pub(crate) close: CloseCoordinator,
    pub(crate) dispatch: agent_operations::ReviewDispatcher,
    pub(crate) agent_services: Option<Arc<agent_services::StudioSessionOwner>>,
    pub(crate) observation: Option<observation::AssemblyObservation>,
    pub(crate) child_factory: Option<children::ChildFactory>,
    pub(crate) child_wake_leases: pl_studio_session::wake_leases::ChildWakeLeases,
    pub(crate) parent_wake_gates: BTreeMap<String, pl_studio_session::wake_gate::ParentWakeGate>,
}

pub(crate) use activation::ActivationCoordinator;
pub(crate) use close::CloseCoordinator;
pub(crate) use entry_registry::{EntryRegistry, MemberClosing};

pub(crate) type SessionCloseReport = Arc<Vec<(String, Arc<ThreadAssemblyError>)>>;

/// Prepared session installation data. The table checks and commits these slots; it does not run callbacks.
#[derive(Clone)]
pub(crate) struct SessionAssignment(pub(crate) AssignmentKind);

#[derive(Clone)]
pub(crate) enum AssignmentKind {
    Installation {
        services: Option<Arc<agent_services::StudioSessionOwner>>,
        child_factory: children::ChildFactory,
    },
    Observation(observation::AssemblyObservation),
    WorkspaceRecovery(WorkspaceRecoveryPublisher),
}

impl SessionAssignment {
    fn kind(&self) -> &AssignmentKind {
        &self.0
    }

    pub(crate) fn workspace_recovery(publisher: WorkspaceRecoveryPublisher) -> Self {
        Self(AssignmentKind::WorkspaceRecovery(publisher))
    }
}

/// Outcome of admitting one assignment onto one generation.
pub(crate) enum AssignmentAdmission {
    Ready,
    /// The generation is already leaving and is not an installation target.
    Skipping,
    Rejected(ThreadAssemblyError),
}

pub(crate) struct AssignmentGuard<'a> {
    state: std::sync::MutexGuard<'a, State>,
}

impl<'a> AssignmentGuard<'a> {
    pub(crate) fn new(state: std::sync::MutexGuard<'a, State>) -> Self {
        Self { state }
    }
}

impl AssignmentGuard<'_> {
    pub(crate) fn admission(&self, assignment: &SessionAssignment) -> AssignmentAdmission {
        if self.state.close.closing {
            return AssignmentAdmission::Skipping;
        }
        match self.reject_reason(assignment) {
            Some(error) => AssignmentAdmission::Rejected(error),
            None => AssignmentAdmission::Ready,
        }
    }

    pub(crate) fn accepts(
        &self,
        assignment: &SessionAssignment,
    ) -> Result<(), ThreadAssemblyError> {
        self.reject_reason(assignment).map_or(Ok(()), Err)
    }

    pub(crate) fn commit(&mut self, assignment: &SessionAssignment) {
        match assignment.kind() {
            AssignmentKind::Installation {
                services,
                child_factory,
            } => {
                if let Some(services) = services {
                    self.state.agent_services = Some(Arc::clone(services));
                }
                self.state.child_factory = Some(child_factory.clone());
            }
            AssignmentKind::Observation(observation) => {
                self.state.observation = Some(observation.clone());
            }
            AssignmentKind::WorkspaceRecovery(publisher) => {
                let services = self
                    .state
                    .agent_services
                    .as_mut()
                    .expect("recovery admission requires agent services");
                // In-flight operations keep the leases they already captured.
                Arc::make_mut(services).workspace_recovery = Some(publisher.clone());
            }
        }
    }

    fn reject_reason(&self, assignment: &SessionAssignment) -> Option<ThreadAssemblyError> {
        let busy = self.state.close.closing
            || !self.state.members.entries.is_empty()
            || self.state.activation.has_root_preparations();
        let rejected = match assignment.kind() {
            AssignmentKind::Installation { services, .. } => {
                busy || (services.is_some() && self.state.agent_services.is_some())
                    || self.state.child_factory.is_some()
            }
            AssignmentKind::Observation(_) => busy || self.state.observation.is_some(),
            AssignmentKind::WorkspaceRecovery(_) => {
                busy || self
                    .state
                    .agent_services
                    .as_ref()
                    .is_none_or(|services| services.workspace_recovery.is_some())
            }
        };
        rejected.then_some(ThreadAssemblyError::Closed)
    }
}

pub(crate) type Registry =
    pl_studio_session::generation::GenerationRegistry<State, SessionCloseReport>;

impl pl_studio_session::generation::GenerationResources for State {
    fn seal(&mut self) {
        self.close.closing = true;
    }

    fn cancel_on_drop(&mut self) {
        self.seal();
        for (_, preparation) in self.activation.preparations() {
            preparation.cancellation.cancel();
        }
        for (_, child) in self.activation.preparing_children() {
            child.cancellation.cancel();
        }
        for entry in self.members.entries.values() {
            entry.cancel();
        }
    }
}

pub(crate) use crate::session::SessionRuntime;

#[cfg(test)]
#[path = "thread_assembler/close_tests.rs"]
pub(crate) mod close_regression_tests;

#[cfg(test)]
#[path = "thread_assembler/wake_lease_tests.rs"]
pub(crate) mod wake_lease_tests;

#[cfg(test)]
pub(crate) mod test_support;
