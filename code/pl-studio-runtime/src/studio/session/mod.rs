//! 会话运行时所有权。
//!
//! 应用持有活动 [`SessionTable`]。每个 [`SessionRuntime`] 是一个会话代次，内部
//! [`crate::session::Registry`] 是该代次的成员登记，不是应用级成员表。
//! 代次只沿 Open → Closing → Closed 前进；失败留在 Closing，旧对象不能 reopen。
pub(crate) mod activation;
pub(crate) mod admission;
mod agent_runtime;
pub(crate) mod assembly;
pub(crate) mod child_resources;
pub(crate) mod children;
pub(crate) mod close;
pub(crate) mod close_storage;
mod generation;
mod lifecycle;
pub(crate) mod published_resources;
mod table;

pub(crate) mod acp;
pub(crate) mod agent_operations;
pub(crate) mod agents;
pub(crate) mod delegation_models;
pub(crate) mod host_agent_tools;
pub(crate) mod host_workspace_tools;
pub(crate) mod mcp;
pub(crate) mod owner;
pub(crate) mod tools;

pub(crate) mod agent_close;
pub(crate) mod agent_close_recovery;
pub(crate) mod agent_evaluation;
pub(crate) mod agent_review;
pub(crate) mod pending_delivery;
pub(crate) mod report_receiver;
pub(crate) mod review_delivery;
pub(crate) mod review_dispatch;
pub(crate) mod run_ref;
pub(crate) mod wake_leases;

pub(crate) mod approval;
pub(crate) mod interaction_router;
pub(crate) mod native_delivery;
pub(crate) mod native_terminal;
pub(crate) mod observation;
pub(crate) mod observation_delivery;
pub(crate) mod permission_projection;
pub(crate) mod plan_confirmation;
pub(crate) mod user_input;

pub(crate) use agent_runtime::{NativeResources, StudioBackends};
pub(crate) type AgentRuntime = pl_studio_session::members::AgentRuntime<StudioBackends>;
#[cfg(test)]
pub(crate) type AgentInstance = pl_studio_session::members::AgentInstance<StudioBackends>;
#[cfg(test)]
pub(crate) type NativeThreadRuntime =
    pl_studio_session::members::NativeThreadRuntime<NativeResources>;
pub(crate) type PreparedResources =
    pl_studio_session::session_state::PreparedResources<StudioBackends>;
pub(crate) use pl_studio_session::session_state::Reservation;
pub(crate) use table::SessionTable;
pub(crate) use table::WeakSessionTable;

/// 一个会话代次的执行、准备与关闭 owner。
///
/// 成员 `close` 仍按 id 收束单个成员。会话收束是 [`Self::close_session`]：它与成员
/// 方法同名会冲突，因此用这个名字承载 design 中的 `Session::close`。
#[derive(Debug, Clone)]
pub(crate) struct SessionRuntime(pub(crate) Arc<Registry>);

impl SessionRuntime {
    /// 创建一个 Open 代次。安装服务与观察由 [`SessionTable`] 的 installer 完成。
    pub(crate) fn open(id: crate::SessionId) -> Self {
        Self(Arc::new(Registry::open(id)))
    }

    pub(crate) fn id(&self) -> &crate::SessionId {
        self.0.id()
    }

    pub(crate) fn phase(&self) -> SessionPhase {
        self.0.phase()
    }
}

#[cfg(test)]
impl Default for SessionRuntime {
    fn default() -> Self {
        Self::open(crate::SessionId::new("test-session").expect("valid test session"))
    }
}

/// 会话代次事实属于 `pl-studio-session`；本模块只把 Runtime 的代次接到它上面。
pub(crate) use pl_studio_session::SessionPhase;

pub(crate) use agents::StudioAgentHost;
pub(crate) use tools::{WorkspaceRegistrationSink, show_files_tool};

pub use activation::{StudioActivationFactory, ThreadActivation, ThreadPreparation};
#[cfg(test)]
pub(crate) use agents::archive_tests::spawn_failed_archive_fixture;
pub(crate) use approval::{ApprovalHost, StudioApprovalOptions};
pub(crate) use approval::{authorize_remote_workspace, execution_routes_authorize};
pub(crate) use child_resources::WorkspaceBindingAdmission;
pub use child_resources::WorkspacePreparationOwner;
#[cfg(test)]
pub(crate) use close_storage::CloseStorage;
pub use interaction_key::{InteractionKeyError, decode_interaction_key};
pub use interaction_router::StudioInteractionError;
pub(crate) use owner::WorkspaceRecoveryPublisher;
pub(crate) use pl_studio_session::interaction_key;

pub(crate) use pl_studio_storage::ClosePurpose;

pub(crate) use pl_studio_session::shutdown::CloseWait as AcpCloseWait;

pub use children::{ChildThreadRequest, StudioChildFactory};
pub(crate) use published_resources::ArchiveScopeSeal;
use std::{collections::BTreeSet, sync::Arc};
pub use tools::{StudioCommandBinding, StudioThreadTools, StudioWorkspaceTools};

#[cfg(test)]
pub use crate::studio::WorkspaceUsageLease;
#[cfg(test)]
use any_agent::thread::current::ThreadCurrent;
use any_agent::thread::{AgentHost, ThreadError, ThreadLifecycle};
pub use pl_studio_session::{ThreadAssemblyError, ThreadPreparationGuard};

pub use pl_studio_session::native_assembly::StudioThreadSpec;

pub(crate) type FailedPreparation =
    pl_studio_session::session_state::FailedPreparation<StudioBackends>;
#[cfg(test)]
pub(crate) type Preparation = pl_studio_session::session_state::Preparation<StudioBackends>;

/// Installation data that still depends on the Runtime's physical composition.
#[derive(Debug, Default)]
pub(crate) struct RuntimeAssembly {
    pub(crate) agent_services: Option<Arc<owner::StudioSessionOwner>>,
}

pub(crate) type State =
    pl_studio_session::generation::GenerationState<RuntimeAssembly, StudioBackends>;

pub(crate) use pl_studio_session::members::EntryPurpose;

pub(crate) use pl_studio_session::generation::SessionCloseReport;

/// A production installation publishes the physical factory and all member
/// services in one assignment, before any generation can be materialized.
#[derive(Clone)]
pub(crate) enum SessionAssignment {
    Installation {
        services: Arc<owner::StudioSessionOwner>,
        child_factory: children::ChildFactory,
    },
    Observation(
        Arc<dyn pl_studio_session::generation_observation::NativeAssemblyObserver<NativeResources>>,
    ),
    #[cfg(test)]
    ChildFactory(children::ChildFactory),
}

pub(crate) type AssignmentGuard<'a> =
    pl_studio_session::generation::AssignmentGuard<'a, RuntimeAssembly, StudioBackends>;

impl pl_studio_session::generation::HostAssignment<SessionAssignment, StudioBackends>
    for RuntimeAssembly
{
    fn product(
        assignment: &SessionAssignment,
    ) -> Option<&pl_studio_session::generation_storage::GenerationProduct> {
        match assignment {
            SessionAssignment::Installation { services, .. } => Some(&services.product),
            _ => None,
        }
    }

    fn child_factory(assignment: &SessionAssignment) -> Option<&children::ChildFactory> {
        match assignment {
            SessionAssignment::Installation { child_factory, .. } => Some(child_factory),
            #[cfg(test)]
            SessionAssignment::ChildFactory(factory) => Some(factory),
            _ => None,
        }
    }

    fn observer(
        assignment: &SessionAssignment,
    ) -> Option<
        &Arc<
            dyn pl_studio_session::generation_observation::NativeAssemblyObserver<NativeResources>,
        >,
    > {
        match assignment {
            SessionAssignment::Observation(observer) => Some(observer),
            _ => None,
        }
    }

    fn install(&mut self, assignment: &SessionAssignment) {
        if let SessionAssignment::Installation { services, .. } = assignment {
            self.agent_services = Some(Arc::clone(services));
        }
    }

    fn fits(&self, assignment: &SessionAssignment) -> bool {
        !matches!(assignment, SessionAssignment::Installation { .. })
            || self.agent_services.is_none()
    }
}

pub(crate) type Registry =
    pl_studio_session::generation::GenerationRegistry<RuntimeAssembly, StudioBackends>;

#[cfg(test)]
#[path = "close_tests.rs"]
pub(crate) mod close_regression_tests;

#[cfg(test)]
pub(crate) mod wake_lease_tests;

#[cfg(test)]
pub(crate) mod test_support;

#[cfg(test)]
mod media_host_tests;

#[cfg(test)]
pub(crate) mod session_close_tests;
