//! Runtime assembly and the shared `LatestObservation` adapter for the Session-owned directory
//! state. The ordered directory snapshots, revisions and project/thread/member/child-interaction
//! reads and commits live in `pl_studio_session::directory_state`; this module only wires the
//! product storage handle, the physical lease rule and the runtime observation envelope.

use std::ops::Deref;

use pl_lifecycle::CancellationToken;
use pl_studio_session::directory_state::StudioDirectoryState as DirectoryState;
use pl_studio_storage::worktree_lease::WorktreeLease;
use pl_studio_storage::write_behind::ThreadWriteBehindWriter;

use crate::studio::StudioStore;
use crate::studio::runtime::latest_observation::LatestObservation;
use crate::studio::worktree::worktree_lease::WorktreeLeasePhysical;

pub(in crate::studio) use pl_studio_session::directory_state::NativeAgentObservation;

/// The physical identity rule the worktree owner applies to an embedded close lease.
fn validate_lease(lease: &WorktreeLease) -> anyhow::Result<()> {
    Ok(lease.validate_identity()?)
}

#[derive(Clone)]
pub struct StudioDirectoryState {
    inner: DirectoryState,
}

impl Deref for StudioDirectoryState {
    type Target = DirectoryState;

    fn deref(&self) -> &DirectoryState {
        &self.inner
    }
}

impl StudioDirectoryState {
    pub(in crate::studio) fn new(
        store: StudioStore,
        writer: ThreadWriteBehindWriter,
        bus: pl_bus::Bus,
    ) -> Self {
        Self {
            inner: DirectoryState::new(store.product().clone(), writer, bus, validate_lease),
        }
    }

    pub(crate) fn observe_agent_directory(
        &self,
        owner_epoch: &str,
        cancellation: CancellationToken,
        runtime_cancellation: CancellationToken,
    ) -> LatestObservation<crate::StudioAgentDirectoryState> {
        let signal = self.subscribe_agent_directory();
        let owner = self.clone();
        LatestObservation::open(
            signal,
            owner_epoch,
            cancellation,
            runtime_cancellation,
            move |last| std::future::ready(Ok(owner.read_agent_directory_if_changed(last))),
            |value| value.state.revision(),
        )
    }

    pub(crate) fn observe_session_agents(
        &self,
        session_id: String,
        owner_epoch: &str,
        cancellation: CancellationToken,
        runtime_cancellation: CancellationToken,
    ) -> crate::StudioResult<LatestObservation<crate::StudioSessionAgentsState>> {
        let session_id = pl_protocol::SessionId::new(session_id)
            .map_err(|_| crate::StudioError::invalid_argument("session_id is required"))?;
        let signal = self.subscribe_session_agents(&session_id);
        let owner = self.clone();
        Ok(LatestObservation::open(
            signal,
            owner_epoch,
            cancellation,
            runtime_cancellation,
            move |last| std::future::ready(Ok(owner.read_session_agents(&session_id, last))),
            |value| value.directory.state.revision(),
        ))
    }

    pub(crate) fn observe_child_interactions(
        &self,
        host_thread_id: String,
        owner_epoch: &str,
        cancellation: CancellationToken,
        runtime_cancellation: CancellationToken,
    ) -> LatestObservation<crate::StudioChildInteractionsState> {
        let signal = self.subscribe_child_interactions(host_thread_id.clone());
        let owner = self.clone();
        LatestObservation::open(
            signal,
            owner_epoch,
            cancellation,
            runtime_cancellation,
            move |_| {
                std::future::ready(Ok(Some(
                    owner.read_child_interactions_state(&host_thread_id),
                )))
            },
            |value| value.state.revision(),
        )
    }

    pub(crate) fn observe_project_directory(
        &self,
        owner_epoch: &str,
        cancellation: CancellationToken,
        runtime_cancellation: CancellationToken,
    ) -> LatestObservation<crate::StudioProjectDirectoryState> {
        let signal = self.subscribe_project_directory();
        let owner = self.clone();
        LatestObservation::open(
            signal,
            owner_epoch,
            cancellation,
            runtime_cancellation,
            move |_| {
                let owner = owner.clone();
                async move {
                    owner
                        .read_project_directory()
                        .await
                        .map(Some)
                        .map_err(crate::studio_error_from_anyhow)
                }
            },
            |value| value.state.revision(),
        )
    }
}
