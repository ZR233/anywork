//! Product behavior over the session-owned membership/activation/close transaction.
//!
//! Configuration, physical workspace eligibility, storage and product publication stay here.
//! The Core assembly layer owns registration and commit; these implementations use that same
//! transaction rather than copying membership into a second product registry.
pub(crate) use crate::session::Reservation;
pub(crate) use crate::thread_assembler::{
    AssignmentKind, ChildThreadRequest, ClosePurpose, EntryPurpose, Registry, SessionRuntime,
    State, ThreadAssemblyError, WorkspaceBindingAdmission, WorkspacePreparationOwner, children,
    observation, tools,
};
pub(crate) use agents::StudioAgentHost;
use any_agent::thread::{AgentHost, ThreadError, ThreadLifecycle};
pub(crate) use close_storage::CloseStorage;
use std::sync::Arc;
pub(crate) mod acp;
pub(crate) mod agent_close;
pub(crate) mod agent_close_recovery;
pub(crate) mod agent_evaluation;
pub(crate) mod agent_review;
pub(crate) mod agents;
pub(crate) mod close_storage;
pub(crate) mod delegation_models;
pub(crate) mod host_agent_tools;
pub(crate) mod host_workspace_tools;
pub(crate) mod native_delivery;
pub(crate) mod native_terminal;
pub(crate) mod owner;
pub(crate) mod pending_delivery;
pub(crate) mod report_receiver;
pub(crate) mod review_delivery;
pub(crate) mod review_dispatch;
pub(crate) mod run_ref;
pub(crate) mod wake_leases;

pub(crate) mod admission;
mod lifecycle;
pub(crate) mod observation_delivery;
