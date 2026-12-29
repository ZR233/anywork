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

#[cfg(all(test, target_os = "linux"))]
mod collaboration_tests;

#[cfg(all(test, target_os = "linux"))]
mod session_tests;
