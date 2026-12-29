use crate::protocol::*;
use any_agent::thread::{AgentHost, ThreadSnapshot, ThreadSubscription};
use pl_acp::session::{Event, Observer};
use std::sync::{Arc, OnceLock, Weak};
use tokio::sync::watch;

use super::{AcpResources, projection};

pub(super) type Publication = Option<Result<(), AcpBusinessFailure>>;

/// A repeatable borrow of the original preparation's product publication result.
/// This does not observe protocol open or consume any SDK updates.
#[derive(Clone)]
pub struct AcpSessionCompletion {
    pub(super) publication: watch::Receiver<Publication>,
}

impl AcpSessionCompletion {
    pub(super) fn result(&self) -> Publication {
        self.publication.borrow().clone()
    }

    pub async fn wait(&self) -> Result<(), AcpBusinessFailure> {
        let mut publication = self.publication.clone();
        loop {
            if let Some(result) = publication.borrow_and_update().clone() {
                return result;
            }
            publication
                .changed()
                .await
                .map_err(|_| projection::preparation("ACP preparation stopped"))?;
        }
    }
}

/// Directly consumes the one SDK window, with no forwarding queue. Ready is
/// delivered only after the original Session preparation has published membership.
pub struct AcpSessionObservation {
    pub(super) observer: Observer,
    completion: AcpSessionCompletion,
    activity_updates: Option<watch::Receiver<()>>,
    activity_owner: Weak<AcpResources>,
    last_activity: Option<AcpSessionActivity>,
    workflow_updates: Option<watch::Receiver<Option<AcpWorkflowStateSnapshot>>>,
    program_updates: Option<ThreadSubscription>,
    program_owner: Arc<OnceLock<AgentHost>>,
    host_revision: u64,
    host_updates: watch::Receiver<super::host_tools::HostWindow>,
    active_skills: Vec<pl_studio_protocol::ActiveSkill>,
    ended: bool,
}

impl AcpSessionObservation {
    pub(super) fn new(
        observer: Observer,
        resources: &Arc<AcpResources>,
        initial_activity: Option<AcpSessionActivity>,
        mut activity_updates: watch::Receiver<()>,
        workflow_updates: Option<watch::Receiver<Option<AcpWorkflowStateSnapshot>>>,
        active_skills: Vec<pl_studio_protocol::ActiveSkill>,
    ) -> Self {
        if initial_activity.is_none() && resources.read_activity() != AcpSessionActivity::Idle {
            activity_updates.mark_changed();
        }
        let program_owner = resources.program_owner.clone();
        Self {
            observer,
            completion: resources.completion.clone(),
            activity_updates: Some(activity_updates),
            activity_owner: Arc::downgrade(resources),
            last_activity: Some(initial_activity.unwrap_or_default()),
            workflow_updates,
            program_updates: program_owner.get().map(AgentHost::subscribe),
            program_owner,
            host_revision: 0,
            host_updates: resources.host_tools.subscribe(),
            active_skills,
            ended: false,
        }
    }

    pub async fn recv(&mut self) -> Option<AcpSessionEvent> {
        loop {
            if self.ended {
                return None;
            }
            let event = tokio::select! {
                biased;
                change = watch_change(&mut self.activity_updates) => {
                    if change.is_some()
                        && let Some(owner) = self.activity_owner.upgrade()
                    {
                        let activity = owner.read_activity();
                        if self.last_activity.as_ref() == Some(&activity) {
                            continue;
                        }
                        self.last_activity = Some(activity.clone());
                        return Some(AcpSessionEvent::ActivityUpdated { activity });
                    }
                    continue;
                }
                state = watch_change(&mut self.workflow_updates) => {
                    if let Some(Some(state)) = state {
                        return Some(AcpSessionEvent::WorkflowStateUpdated {
                            state: Box::new(state),
                        });
                    }
                    continue;
                }
                Ok(()) = self.host_updates.changed(), if self.program_updates.is_some() => {
                    let calls = self.host_updates.borrow_and_update().calls(&mut self.host_revision);
                    if !calls.is_empty() {
                        return Some(AcpSessionEvent::HostToolsUpdated { calls });
                    }
                    continue;
                }
                snapshot = next_program_snapshot(&mut self.program_updates) => {
                    if let Some(snapshot) = snapshot {
                        if let Some(resources) = self.activity_owner.upgrade() {
                            resources.host_tools.progress(&snapshot);
                        }
                        if let Ok(active_skills) = pl_studio_session::thread_projection::active_skills(&snapshot)
                            && self.active_skills != active_skills
                        {
                            self.active_skills = active_skills.clone();
                            return Some(AcpSessionEvent::ActiveSkillsUpdated { active_skills });
                        }
                    }
                    continue;
                }
                event = self.observer.recv() => event,
            };
            return Some(match event {
                Some(Event::Initialized {
                    capabilities,
                    server_info,
                }) => AcpSessionEvent::Initialized {
                    capabilities,
                    server_info: server_info.map(projection::server_info),
                },
                Some(Event::Ready(response)) => match self.completion.wait().await {
                    Ok(()) => {
                        // The SDK observer is available before Host MCP preparation.
                        // Ready publishes that original owner before the first prompt.
                        if self.program_updates.is_none() {
                            self.program_updates =
                                self.program_owner.get().map(AgentHost::subscribe);
                        }
                        AcpSessionEvent::Ready { response }
                    }
                    Err(error) => {
                        self.ended = true;
                        AcpSessionEvent::Failed { error }
                    }
                },
                Some(Event::Failed(error)) => {
                    self.ended = true;
                    let error = self
                        .completion
                        .wait()
                        .await
                        .err()
                        .unwrap_or_else(|| projection::failure(error));
                    AcpSessionEvent::Failed { error }
                }
                Some(Event::Update(update, performance)) => AcpSessionEvent::Update {
                    update,
                    text_performance: performance
                        .map(|sample| projection::text_performance(sample.performance)),
                    text_performance_run: performance.map(|sample| projection::run(sample.run)),
                },
                Some(Event::EntryPage { changes }) => AcpSessionEvent::EntryPage {
                    changes: changes.into_iter().map(projection::entry_change).collect(),
                },
                Some(Event::TextPerformance(sample)) => AcpSessionEvent::TextPerformance {
                    performance: projection::text_performance(sample.performance),
                    run: projection::run(sample.run),
                },
                Some(Event::Permission {
                    id,
                    request,
                    can_remember_for_session,
                }) => AcpSessionEvent::Permission {
                    id: AcpPermissionId {
                        instance: id.instance,
                        sequence: id.sequence,
                    },
                    request,
                    can_remember_for_session,
                },
                Some(Event::Configured(response)) => AcpSessionEvent::Configured { response },
                Some(Event::ModeSet(mode_id)) => AcpSessionEvent::ModeSet { mode_id },
                Some(Event::HostPromptStarted(run)) => AcpSessionEvent::HostPromptStarted {
                    run: projection::run(run),
                },
                Some(Event::RunStopping { run, stopping }) => AcpSessionEvent::RunStopping {
                    run: projection::run(run),
                    stopping,
                },
                Some(Event::Completed(value)) => AcpSessionEvent::Completed {
                    completed: projection::completed(value),
                },
                Some(Event::Gap(gap)) => {
                    self.ended = true;
                    AcpSessionEvent::Gap {
                        gap: projection::gap(gap),
                    }
                }
                None => {
                    self.ended = true;
                    match self.completion.wait().await {
                        Err(error) => AcpSessionEvent::Failed { error },
                        Ok(()) => return None,
                    }
                }
            });
        }
    }
}

impl AcpResources {
    pub(super) fn observe_active_skills(&self) -> Vec<pl_studio_protocol::ActiveSkill> {
        self.program_owner.get().map_or_else(Vec::new, |owner| {
            pl_studio_session::thread_projection::active_skills(&owner.snapshot())
                .unwrap_or_default()
        })
    }
}

async fn next_program_snapshot(
    subscription: &mut Option<ThreadSubscription>,
) -> Option<ThreadSnapshot> {
    let Some(updates) = subscription else {
        return std::future::pending().await;
    };
    let snapshot = updates.next().await;
    if snapshot.is_none() {
        *subscription = None;
    }
    snapshot
}

async fn watch_change<T: Clone>(updates: &mut Option<watch::Receiver<T>>) -> Option<T> {
    let Some(receiver) = updates else {
        return std::future::pending().await;
    };
    if receiver.changed().await.is_err() {
        *updates = None;
        return None;
    }
    Some(receiver.borrow_and_update().clone())
}
