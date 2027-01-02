//! Single-row ACP activity from the resident instance, independent of directory membership.

use super::desktop_activity::Request;
use super::*;
use pl_studio_protocol::{AcpDirectoryActivity, AcpSessionReference, AgentBackend};

#[derive(Clone, PartialEq, Eq)]
struct AcpActivitySource {
    session_id: String,
    agent_id: String,
    parent_agent_id: Option<String>,
    reference: AcpSessionReference,
    instance: u64,
}

impl AcpActivitySource {
    fn matches_member(&self, agent: &AgentDirectoryRecord) -> bool {
        !agent.explicitly_closed
            && self.session_id == agent.session_id
            && self.agent_id == agent.agent_id
            && self.parent_agent_id == agent.parent_agent_id
            && matches!(&agent.backend, AgentBackend::Acp { reference } if *reference == self.reference)
    }
}

pub(super) struct AcpActivityProjection {
    source: AcpActivitySource,
    attached: bool,
    pub(super) activity: Option<AcpDirectoryActivity>,
}

impl AcpActivityProjection {
    pub(super) fn matches_member(&self, agent: &AgentDirectoryRecord) -> bool {
        self.source.matches_member(agent)
    }
}

/// Owns admission for one published instance. Driver exit, cancellation, and task drop retire it.
pub struct AcpActivityObservation {
    events: StudioDirectoryState,
    thread_id: String,
    source: AcpActivitySource,
}

impl StudioDirectoryState {
    pub fn attach_acp_activity(
        &self,
        agent: &AgentDirectoryRecord,
        instance: u64,
    ) -> Option<AcpActivityObservation> {
        self.attach_acp_activity_with(agent, instance, None)
    }

    pub fn attach_acp_activity_with(
        &self,
        agent: &AgentDirectoryRecord,
        instance: u64,
        initial: Option<AcpDirectoryActivity>,
    ) -> Option<AcpActivityObservation> {
        self.attach_acp_activity_with_requests(
            agent,
            instance,
            initial,
            acp_has_work(initial),
            Vec::new(),
        )
    }

    /// Initial requests are a baseline, including those loaded by a reconnect.
    pub fn attach_acp_activity_with_requests(
        &self,
        agent: &AgentDirectoryRecord,
        instance: u64,
        initial: Option<AcpDirectoryActivity>,
        has_work: bool,
        pending_request_ids: Vec<String>,
    ) -> Option<AcpActivityObservation> {
        let AgentBackend::Acp { reference } = &agent.backend else {
            return None;
        };
        let source = AcpActivitySource {
            session_id: agent.session_id.clone(),
            agent_id: agent.agent_id.clone(),
            parent_agent_id: agent.parent_agent_id.clone(),
            reference: reference.clone(),
            instance,
        };
        let mut index = self
            .thread_index
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let (session, published) = index.directory_facts(&agent.thread_id)?;
        if session.archived
            || !source.matches_member(published)
            || index
                .acp_activity
                .get(&agent.thread_id)
                .is_some_and(|current| current.source.instance >= instance)
        {
            return None;
        }
        let previous = index.acp_activity.insert(
            agent.thread_id.clone(),
            AcpActivityProjection {
                source: source.clone(),
                attached: true,
                activity: initial,
            },
        );
        if previous.and_then(|previous| previous.activity) != initial {
            self.notify_acp_activity(&mut index, &agent.thread_id);
        }
        index.update_desktop_activity(
            &agent.thread_id,
            has_work,
            acp_requests(pending_request_ids),
            true,
        );
        Some(AcpActivityObservation {
            events: self.clone(),
            thread_id: agent.thread_id.clone(),
            source,
        })
    }

    fn notify_acp_activity(&self, index: &mut ThreadDirectoryIndex, thread_id: &str) {
        self.bump(&self.revisions.thread);
        let _ = index
            .updates
            .notify(THREAD_METADATA.at(thread_id.to_owned()));
        // Root activity can now put a member into (or out of) a filtered window.
        // Wake pull observers without publishing a structural upsert or persisting activity.
        if index
            .directory_facts(thread_id)
            .is_some_and(|(_, agent)| agent.is_root_agent())
        {
            let _ = self.directory_updates.notify(THREAD_WINDOW.at(()));
        }
    }
}

impl AcpActivityObservation {
    pub fn update(&self, activity: Option<AcpDirectoryActivity>) {
        self.update_with_requests(activity, acp_has_work(activity), Vec::new());
    }

    /// Accepts exact request identities alongside logical work, even when the
    /// coarse directory row still reports the same waiting status.
    pub fn update_with_requests(
        &self,
        activity: Option<AcpDirectoryActivity>,
        has_work: bool,
        pending_request_ids: Vec<String>,
    ) {
        let mut index = self
            .events
            .thread_index
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(projection) = index
            .acp_activity
            .get_mut(&self.thread_id)
            .filter(|projection| projection.attached && projection.source == self.source)
        else {
            return;
        };
        if projection.activity != activity {
            projection.activity = activity;
            self.events.notify_acp_activity(&mut index, &self.thread_id);
        }
        index.update_desktop_activity(
            &self.thread_id,
            has_work,
            acp_requests(pending_request_ids),
            false,
        );
    }
}

impl Drop for AcpActivityObservation {
    fn drop(&mut self) {
        let mut index = self
            .events
            .thread_index
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(projection) = index
            .acp_activity
            .get_mut(&self.thread_id)
            .filter(|projection| projection.source == self.source)
        {
            // Retire the source, retaining only its admission watermark
            // until directory membership changes.
            projection.attached = false;
            if projection.activity.take().is_some() {
                self.events.notify_acp_activity(&mut index, &self.thread_id);
            }
            index.clear_desktop_activity(&self.thread_id);
        }
    }
}

fn acp_requests(ids: Vec<String>) -> HashSet<Request> {
    ids.into_iter().map(Request::Acp).collect()
}

fn acp_has_work(activity: Option<AcpDirectoryActivity>) -> bool {
    matches!(
        activity,
        Some(
            AcpDirectoryActivity::Running
                | AcpDirectoryActivity::Parked
                | AcpDirectoryActivity::Cancelling
        )
    )
}
