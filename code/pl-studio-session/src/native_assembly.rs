//! The prepared Native inputs retained by the Session assembly transaction.
use crate::{
    ThreadAssemblyError, ThreadPreparationGuard, conversation_store::ProjectionBinding,
    workspace_preparation::WorkspaceUsageLease,
};
use any_agent::{
    context::ResourceAccess,
    thread::{ContextCapacity, current::ThreadCurrent},
    tool::opaque::Registration,
};
use pl_model::config::ResolvedModelRoute;
use std::{collections::BTreeMap, sync::Arc};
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
    /// Complete current facts restored from `context.sqlite`. New Threads start with no value.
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
    pub history_sink: Option<Arc<ProjectionBinding>>,
}

impl StudioThreadSpec {
    pub fn frozen_delegation(
        &self,
    ) -> Result<pl_studio_protocol::DelegationSettings, ThreadAssemblyError> {
        let selection = match &self.current {
            Some(current) => crate::delegation::saved(&current.state.to_paused_snapshot()),
            None => self
                .initial_extensions
                .get(crate::delegation::EXTENSION)
                .map(crate::delegation::decode)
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

use crate::{members::ThreadActivation, session_state::NativePreparationHost};
use std::future::Future;

/// Preparation cancellation belongs to the assembler, independently of individual waiting clients.
#[derive(Debug)]
pub struct ThreadPreparation<N: NativePreparationHost> {
    pub workspace_owner: crate::workspace_preparation::WorkspacePreparationOwner<N>,
    pub identity: ThreadActivation,
    pub cancellation: tokio_util::sync::CancellationToken,
    /// Preflighted collaboration registrations; no physical tool allocation has started yet.
    pub agent_controls: Vec<Registration>,
    /// Root-only strategy read from canonical saved/newly admitted facts before tool preflight.
    pub delegation: Option<pl_studio_protocol::DelegationSettings>,
    /// The complete checkpoint read for this preparation, when present.
    pub current: Option<ThreadCurrent>,
}

/// Resolves an existing product task into fresh model/tool resources and saved facts.
pub trait StudioActivationFactory<N: NativePreparationHost>:
    std::fmt::Debug + Send + Sync + 'static
{
    /// Reads this generation's complete Current and, for a root, selects its frozen strategy.
    /// Runs only for the activation owner, before allocating physical resources.
    fn prepare_execution(
        &self,
        identity: &ThreadActivation,
    ) -> impl Future<
        Output = Result<
            (
                Option<pl_studio_protocol::DelegationSettings>,
                Option<ThreadCurrent>,
            ),
            ThreadAssemblyError,
        >,
    > + Send;

    /// Owns cleanup of allocations when preparation fails before returning a spec.
    /// Must honor cancellation and must not execute restored model calls or tool effects.
    fn prepare(
        &self,
        request: ThreadPreparation<N>,
    ) -> impl Future<Output = Result<StudioThreadSpec, ThreadAssemblyError>> + Send;
}
