//! ACP business resources; membership and preparation remain owned by SessionRuntime.
mod agy_telemetry;
mod api;

mod agent_info;
pub(super) mod host_tools;
mod observation;
mod projection;
pub(in crate::studio::runtime) mod resources;
pub(in crate::studio::runtime) mod saved_config;
#[cfg(all(test, target_os = "linux"))]
mod title_tests;
mod workflow_plan;

pub(crate) use api::AcpBusinessOwner;
pub use api::{AcpSessionOpen, PreparedAcpComposer, StudioAcpHandle};
pub use observation::{AcpSessionCompletion, AcpSessionObservation};
pub(in crate::studio::runtime) use resources::PermissionDecision;
pub(crate) use resources::{AcpCloseOutcome, AcpResources, AcpUnsentPrompt};
pub(super) use workflow_plan::{AcpInteractionRun, AcpPlanConfirmation, InteractionStatus};
pub(crate) use workflow_plan::{AcpPlanToolContext, AcpWorkflowPlanOwner};

/// Admission facts for a new ACP child only, never reused for activation or recovery.
pub(crate) struct AcpChildOpen {
    pub(crate) definition: crate::config::AcpServiceDefinition,
    pub(crate) expected_connection_revision: Option<u64>,
    pub(crate) has_explicit_config: bool,
    pub(crate) direct_report:
        Option<std::sync::Arc<crate::session::host_agent_tools::once::DirectReport>>,
}

#[cfg(all(test, target_os = "linux"))]
mod collaboration_tests;

#[cfg(all(test, target_os = "linux"))]
mod session_tests;
