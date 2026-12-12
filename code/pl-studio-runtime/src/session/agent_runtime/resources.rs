//! Resources owned by one Native materialization, including its preparation period.
use std::sync::{Arc, Mutex};

use crate::studio::session_runtime::native_delivery::Observation;
use crate::studio::thread_factory::{mcp_index::ThreadMcpSlot, tool_bindings::ToolBinding};
use pl_studio_session::native_resources::{NativeBindingSlot, NativeToolCandidates};

#[derive(Default)]
pub(crate) struct NativeResources {
    /// Installed before admitting the initial message of a single-use Native child.
    pub(crate) direct_report: std::sync::OnceLock<
        Arc<crate::studio::session_runtime::host_agent_tools::once::DirectReport>,
    >,
    pub(crate) tool_binding: NativeBindingSlot,
    pub(crate) mcp: ThreadMcpSlot,
    pub(crate) observations: Mutex<Vec<Arc<Observation>>>,
    pub(crate) candidates: NativeToolCandidates,
}

impl std::fmt::Debug for NativeResources {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("NativeResources").finish_non_exhaustive()
    }
}

impl NativeResources {
    /// Decode the known host binding type from this member's Core-owned publication.
    pub(crate) fn binding(&self) -> Option<ToolBinding> {
        self.tool_binding
            .with_binding(|binding: Option<&ToolBinding>| binding.cloned())
    }

    pub(crate) fn cancel_tool_producers(&self) {
        let lifetime = self
            .tool_binding
            .with_binding(|binding: Option<&ToolBinding>| {
                binding.map(|binding| binding.lifetime.clone())
            });
        if let Some(lifetime) = lifetime {
            lifetime.cancel();
        }
        self.mcp.cancel_producers();
    }
    pub(crate) fn has_obligations(&self) -> bool {
        self.tool_binding
            .with_binding(|binding: Option<&ToolBinding>| binding.is_some())
            || self.mcp.has_obligations()
            || !self
                .observations
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .is_empty()
            || self.candidates.has_obligations()
    }
}
