//! Runtime assembly, startup, recovery, and shutdown.

mod builder;
mod framework;
mod initialization;
mod project;
pub use project::StudioSkillsHandle;
mod recovery;
pub(super) use recovery::WorkspaceRecovery;
mod recovery_task;
pub(crate) mod shutdown;
mod snapshot;

mod thread_activation;
