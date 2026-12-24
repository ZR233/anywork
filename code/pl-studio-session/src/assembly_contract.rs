//! Assembly failure and transfer of unpublished preparation ownership.

use any_agent::thread::{ThreadError, current::CurrentError};
use pl_protocol::AgentBackendKind;
use pl_studio_protocol::prelude::StudioError;
use std::sync::Arc;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DeletionCloseReason {
    LspReleaseUnconfirmed,
    McpReleaseUnconfirmed,
    PreparationOwnerRemaining,
}

impl DeletionCloseReason {
    pub const fn label(self) -> &'static str {
        match self {
            Self::LspReleaseUnconfirmed => "lsp_release_unconfirmed",
            Self::McpReleaseUnconfirmed => "mcp_release_unconfirmed",
            Self::PreparationOwnerRemaining => "preparation_owner_remaining",
        }
    }
}

fn native_model_rejection(error: &pl_studio_config::ConfigRuntimeError) -> String {
    match error {
        pl_studio_config::ConfigRuntimeError::NativeModelRejected(error) => {
            format!(": {}", error.message)
        }
        _ => String::new(),
    }
}

#[derive(Debug, thiserror::Error)]
pub enum ThreadAssemblyError {
    #[error("cannot fork parent context: {0}")]
    ContextFork(&'static str),
    #[error("Agent backend {backend:?} is not supported by the Native runtime")]
    UnsupportedBackend { backend: AgentBackendKind },
    #[error("Thread activation failed")]
    ActivationFailed(#[source] Arc<ThreadAssemblyError>),
    #[error("Thread resource preparation panicked")]
    ActivationPanicked,
    #[error("Thread {0} has unpublished resources requiring cleanup")]
    Unpublished(String),
    #[error(transparent)]
    AcpClose(StudioError),
    #[error("Studio resource operation failed: {operation}")]
    Resource {
        operation: &'static str,
        #[source]
        source: Box<dyn std::error::Error + Send + Sync>,
    },
    #[error("member language-service release is unconfirmed")]
    LspRelease {
        #[source]
        source: Box<dyn std::error::Error + Send + Sync>,
    },
    #[error("member MCP release is unconfirmed")]
    McpRelease {
        #[source]
        source: Box<dyn std::error::Error + Send + Sync>,
    },
    /// Only child workspace preparation exposes its existing safe operational diagnostic.
    /// Other resource boundaries deliberately keep their original redacted Display behavior.
    #[error("prepare child workspace failed: {source}")]
    ChildWorkspacePreparation {
        #[source]
        source: Box<dyn std::error::Error + Send + Sync>,
    },
    #[error("only a root Thread may create child agents")]
    ChildDepth,
    #[error(
        "agent tree capacity of {0} reached (root, open and preparing children included); use close_agent only for agents whose delivery, review and revisions are all finished; idle agents awaiting integration must remain open"
    )]
    ChildCapacity(usize),
    #[error("Profile {0} does not accept a directory write scope")]
    WorkspaceScope(String),
    #[error("Profile {0} does not accept a review target")]
    ReviewTargetScope(String),
    #[error("review Profile {0} requires a review target agentId")]
    ReviewTargetMissing(String),
    #[error("review target {0} is not a reviewable child workspace")]
    ReviewTargetInvalid(String),
    #[error("child configuration resolution failed{}", native_model_rejection(.0))]
    Configuration(#[from] pl_studio_config::ConfigRuntimeError),
    #[error("child preparation worker failed")]
    PreparationWorker(#[from] tokio::task::JoinError),
    #[error("tool catalog registration failed")]
    Registry(#[from] any_agent::tool::opaque::RegistryError),
    #[error(transparent)]
    Definition(#[from] pl_agent_tool::DefinitionError),
    #[error(transparent)]
    ToolBinding(#[from] pl_tool::binding::BindingError),
    #[error("Thread assembly is closed")]
    Closed,
    #[error("initial context cannot replace restored Thread history during assembly")]
    InitialContextOnRecovery,
    #[error("Thread identity is already owned or has an invalid parent: {0}")]
    Identity(String),
    #[error("Thread tool binding was invalidated: {0}")]
    InvalidatedBinding(String),
    #[error("message identity {0} conflicts with an accepted delivery")]
    MessageConflict(String),
    #[error("Thread {thread_id} workspace is unavailable: {reason}")]
    Workspace { thread_id: String, reason: String },
    #[error("Thread is still being assembled: {0}")]
    Preparing(String),
    #[error("Thread {0} workspace close disposition is already frozen")]
    CloseDisposition(String),
    #[error("Thread close is waiting for descendant {0}")]
    Descendant(String),
    #[error("Thread subtree close failed for {id}")]
    SubtreeClose {
        id: String,
        #[source]
        first: Box<ThreadAssemblyError>,
        others: Vec<(String, ThreadAssemblyError)>,
    },
    #[error("model binding construction failed")]
    Binding(#[from] pl_protocol::PureError),
    #[error("model session construction failed")]
    Model(#[from] any_agent::model::ModelError),
    #[error("Thread setup or close failed")]
    Thread(#[from] ThreadError),
    #[error("Thread current setup failed")]
    Current(#[from] CurrentError),
    #[error("Thread {id} setup failed ({setup}); cleanup also failed ({cleanup})")]
    Cleanup {
        id: String,
        #[source]
        setup: Box<ThreadAssemblyError>,
        cleanup: Box<ThreadAssemblyError>,
    },
}

impl ThreadAssemblyError {
    /// Safe close-owner diagnostic, including failures outside the `Error::source`
    /// chain of a subtree or a failed preparation's cleanup.
    pub fn deletion_close_reason(&self) -> Option<DeletionCloseReason> {
        match self {
            Self::LspRelease { .. } => Some(DeletionCloseReason::LspReleaseUnconfirmed),
            Self::McpRelease { .. } => Some(DeletionCloseReason::McpReleaseUnconfirmed),
            Self::Preparing(_) => Some(DeletionCloseReason::PreparationOwnerRemaining),
            Self::ActivationFailed(error) => error.deletion_close_reason(),
            Self::Cleanup { setup, cleanup, .. } => cleanup
                .deletion_close_reason()
                .or_else(|| setup.deletion_close_reason()),
            Self::SubtreeClose { first, others, .. } => {
                first.deletion_close_reason().or_else(|| {
                    others
                        .iter()
                        .find_map(|(_, error)| error.deletion_close_reason())
                })
            }
            _ => None,
        }
    }

    pub fn acp_close_error(&self) -> Option<&StudioError> {
        match self {
            Self::AcpClose(error) => Some(error),
            Self::ActivationFailed(error) => error.acp_close_error(),
            Self::Cleanup { cleanup, .. } => cleanup.acp_close_error(),
            Self::SubtreeClose { first, others, .. } => first
                .acp_close_error()
                .or_else(|| others.iter().find_map(|(_, error)| error.acp_close_error())),
            _ => None,
        }
    }
}

/// Synchronous ownership transfer for preparation that has not entered the owner registry.
pub struct ThreadPreparationGuard(Option<Box<dyn FnOnce() + Send + Sync>>);
impl ThreadPreparationGuard {
    /// Arms the obligation before the preparation is published.
    pub fn new(cleanup: impl FnOnce() + Send + Sync + 'static) -> Self {
        Self(Some(Box::new(cleanup)))
    }
    /// Disarms cleanup once the registry owns the same preparation.
    pub fn disarm(mut self) {
        self.0.take();
    }
}
impl Drop for ThreadPreparationGuard {
    fn drop(&mut self) {
        if let Some(cleanup) = self.0.take() {
            cleanup();
        }
    }
}
