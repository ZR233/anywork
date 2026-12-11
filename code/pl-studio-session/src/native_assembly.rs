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
