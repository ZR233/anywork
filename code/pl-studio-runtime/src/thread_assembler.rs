//! One assembly and resource-owner registry for root, child and restored Threads.
pub(crate) mod activation;
pub(crate) mod agent_operations;
pub(crate) use crate::studio::session_runtime::agents;
pub(crate) use crate::studio::session_runtime::owner as agent_services;
pub(crate) mod assembly;
pub(crate) mod close;
pub(crate) use crate::studio::session_runtime::host_agent_tools;
pub(crate) use crate::studio::session_runtime::host_workspace_tools;
pub(crate) use agents::StudioAgentHost;
pub(crate) use tools::{WorkspaceRegistrationSink, show_files_tool};

pub(crate) use crate::studio::session_runtime::delegation_models;
#[cfg(test)]
pub(crate) use agents::archive_tests::spawn_failed_archive_fixture;
pub(crate) mod observation;
pub use activation::{StudioActivationFactory, ThreadActivation, ThreadPreparation};
pub(crate) use pl_studio_session::interaction_key;
pub(crate) mod interaction_router;
pub(crate) mod user_input;
pub use interaction_key::{InteractionKeyError, decode_interaction_key};
pub use interaction_router::StudioInteractionError;
pub(crate) mod approval;
pub(crate) mod permission_projection;
pub(crate) mod plan_confirmation;
pub(crate) use approval::{ApprovalHost, StudioApprovalOptions};
pub(crate) use approval::{authorize_remote_workspace, execution_routes_authorize};
pub(crate) mod child_resources;
pub(crate) use child_resources::WorkspaceBindingAdmission;
pub use child_resources::WorkspacePreparationOwner;
pub(crate) mod children;
pub(crate) use crate::studio::session_runtime::close_storage;
pub(crate) use agent_services::WorkspaceRecoveryPublisher;
pub(crate) use close_storage::CloseStorage;

pub(crate) use pl_studio_storage::ClosePurpose;

pub(crate) use pl_studio_session::shutdown::CloseWait as AcpCloseWait;

pub(crate) mod published_resources;
pub use children::{ChildThreadRequest, StudioChildFactory};
pub(crate) use published_resources::ArchiveScopeSeal;
pub(crate) mod mcp;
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

pub(crate) use pl_studio_session::session_service::FailedPreparation;
#[cfg(test)]
pub(crate) use pl_studio_session::session_service::Preparation;

/// One transaction boundary for registration, activation publication and close admission.
/// Sub-owners never acquire independent locks: a commit spanning them remains atomic.
#[derive(Debug)]
pub(crate) struct State {
    pub(crate) service: pl_studio_session::SessionService,
    unpublished_children: BTreeMap<String, child_resources::UnpublishedChild>,
    pub(crate) storage_attachment: Arc<dyn close_storage::StorageAttachment>,
    pub(crate) agent_services: Option<Arc<agent_services::StudioSessionOwner>>,
    pub(crate) observation: Option<observation::AssemblyObservation>,
    pub(crate) child_factory: Option<children::ChildFactory>,
}

impl Default for State {
    fn default() -> Self {
        Self {
            service: Default::default(),
            unpublished_children: Default::default(),
            storage_attachment: Arc::new(close_storage::NativeStorageAttachment),
            agent_services: None,
            observation: None,
            child_factory: None,
        }
    }
}

pub(crate) use pl_studio_session::members::EntryPurpose;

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

pub(crate) struct AssignmentGuard<'a> {
    state: std::sync::MutexGuard<'a, State>,
}

impl<'a> AssignmentGuard<'a> {
    pub(crate) fn new(state: std::sync::MutexGuard<'a, State>) -> Self {
        Self { state }
    }
}

impl AssignmentGuard<'_> {
    #[cfg(test)]
    pub(crate) fn ensure_pre_assembly(&self) -> Result<(), ThreadAssemblyError> {
        if self.state.close.closing
            || !self.state.members.entries.is_empty()
            || self.state.activation.has_root_preparations()
        {
            return Err(ThreadAssemblyError::Closed);
        }
        Ok(())
    }

    pub(crate) fn admission(
        &self,
        assignment: &SessionAssignment,
    ) -> pl_studio_session::AssignmentAdmission<ThreadAssemblyError> {
        self.state.assignment_admission(self.slots_fit(assignment))
    }

    pub(crate) fn accepts(
        &self,
        assignment: &SessionAssignment,
    ) -> Result<(), ThreadAssemblyError> {
        self.state.require_assignment(self.slots_fit(assignment))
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

    // The host binds its actual factory/observation/recovery slots under the table's
    // existing assignment guard. Session evaluates domain availability for every slot.
    fn slots_fit(&self, assignment: &SessionAssignment) -> bool {
        match assignment.kind() {
            AssignmentKind::Installation { services, .. } => {
                (services.is_none() || self.state.agent_services.is_none())
                    && self.state.child_factory.is_none()
            }
            AssignmentKind::Observation(_) => self.state.observation.is_none(),
            AssignmentKind::WorkspaceRecovery(_) => self
                .state
                .agent_services
                .as_ref()
                .is_some_and(|services| services.workspace_recovery.is_none()),
        }
    }
}

pub(crate) type Registry =
    pl_studio_session::generation::GenerationRegistry<State, SessionCloseReport>;

impl std::ops::Deref for State {
    type Target = pl_studio_session::SessionService;

    fn deref(&self) -> &Self::Target {
        &self.service
    }
}
impl std::ops::DerefMut for State {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.service
    }
}

impl State {
    // The original map of physical resources not yet transferred to Session membership.
    pub(crate) fn unpublished_child(&self, id: &str) -> Option<&child_resources::UnpublishedChild> {
        self.unpublished_children.get(id)
    }

    pub(crate) fn is_unpublished_child(&self, id: &str) -> bool {
        self.unpublished_children.contains_key(id)
    }

    pub(crate) fn unpublished_children(
        &self,
    ) -> impl Iterator<Item = (&String, &child_resources::UnpublishedChild)> {
        self.unpublished_children.iter()
    }

    fn hold_unpublished_child(&mut self, id: &str, child: child_resources::UnpublishedChild) {
        self.unpublished_children.insert(id.to_owned(), child);
    }

    pub(crate) fn take_unpublished_child(
        &mut self,
        id: &str,
    ) -> Option<child_resources::UnpublishedChild> {
        self.unpublished_children.remove(id)
    }

    pub(crate) fn is_held(&self, id: &str) -> bool {
        self.activation.is_held(id) || self.is_unpublished_child(id)
    }

    pub(crate) fn is_admitted(&self, id: &str) -> bool {
        self.activation.is_admitted(id) || self.is_unpublished_child(id)
    }
}

impl pl_studio_session::generation::GenerationResources for State {
    fn seal(&mut self) {
        self.close.closing = true;
    }

    fn cancel_on_drop(&mut self) {
        self.service.cancel_preparations_and_members();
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

#[cfg(test)]
#[path = "thread_assembler/media_host_tests.rs"]
mod media_host_tests;
