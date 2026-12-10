//! Frozen authority and original material for one terminal handoff.
use any_agent::thread::ThreadSnapshot;
use anyhow::Result;
use pl_protocol::{AgentWorkspaceAssignmentSnapshot, AgentWorkspaceMode};
use pl_studio_storage::thread_writer::{
    HistoryChannel, TerminalMaterialRetention, finish_material_bytes,
};
use pl_tool::finish_turn::SavedFinishTurn;
use std::sync::{Arc, atomic::AtomicU64};

/// First-send authority is provenance, never inferred from whether a notification wakes its parent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReviewDeliverySource {
    LiveTerminal,
    Reconciliation,
}

#[derive(Clone)]
pub struct TerminalDelivery {
    pub thread: crate::Thread,
    pub sequence: u64,
    pub authority: Arc<TerminalAuthority>,
    pub original: Arc<any_agent::thread::inbox::ThreadMessage>,
    pub finish: Option<Arc<SavedFinishTurn>>,
    pub source: ReviewDeliverySource,
    pub revocation: Arc<AtomicU64>,
    pub channel: Option<Arc<HistoryChannel>>,
    pub wake: bool,
    /// Child wake leases this exact terminal Turn settles.
    pub settlement: crate::wake_leases::NativeTerminalSettlement,
    pub _material: Option<Arc<TerminalMaterialRetention>>,
}
/// Frozen authority, not a partial ThreadSnapshot masquerading as a complete core state. The
/// workspace opaque record shares its original payload; the only Profile fact used by dispatch
/// is its validated workspace mode. Context, inbox, inputs and unrelated extensions never enter.
#[derive(serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TerminalAuthority {
    workspace: Option<any_agent::thread::extensions::ExtensionRecord>,
    profile_mode: Option<AgentWorkspaceMode>,
}
impl TerminalAuthority {
    pub fn capture(snapshot: &ThreadSnapshot) -> Result<Self> {
        let profile_mode =
            crate::model_route::saved_profile(snapshot)?.map(|(profile, _)| profile.workspace_mode);
        Ok(Self {
            workspace: snapshot
                .extensions
                .get(crate::workspace_receipt::EXTENSION)
                .cloned(),
            profile_mode,
        })
    }

    pub fn retained_bytes(&self) -> u64 {
        (std::mem::size_of::<Self>() as u64).saturating_add(self.workspace.as_ref().map_or(
            0,
            |record| {
                (record.payload.content().len() as u64)
                    .saturating_add(record.payload.format().len() as u64)
            },
        ))
    }

    pub fn profile_mode(&self) -> Option<AgentWorkspaceMode> {
        self.profile_mode
    }

    pub fn assignment(&self) -> Result<Option<AgentWorkspaceAssignmentSnapshot>> {
        self.workspace
            .as_ref()
            .map(|record| crate::workspace_receipt::from_payload(&record.payload))
            .transpose()
    }
}

pub fn terminal_material_bytes(
    authority: &TerminalAuthority,
    original: &any_agent::thread::inbox::ThreadMessage,
    finish: Option<&pl_tool::finish_turn::SavedFinishTurn>,
) -> u64 {
    // The producer retains these materials only, not an effect, prepared items or checkpoint.
    // The queue's normal prepared/effect accounting owns those until its durable ACK.
    (original.payload.content().len() as u64)
        .saturating_mul(2)
        .saturating_add(original.id.len() as u64)
        .saturating_add(original.source_id.len() as u64)
        .saturating_add(authority.retained_bytes())
        .saturating_add(finish.map_or(0, finish_material_bytes))
        .saturating_add(4096)
}
