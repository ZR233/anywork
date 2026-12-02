use crate::protocol::*;
use pl_acp::session::{Event, Observer};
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
    workflow_updates: Option<watch::Receiver<Option<AcpWorkflowStateSnapshot>>>,
    skill_updates: Option<watch::Receiver<Vec<String>>>,
    throughput_updates: Option<watch::Receiver<Option<AcpMeasuredThroughput>>>,
    ended: bool,
}

impl AcpSessionObservation {
    pub(super) fn new(
        observer: Observer,
        completion: AcpSessionCompletion,
        workflow_updates: Option<watch::Receiver<Option<AcpWorkflowStateSnapshot>>>,
        skill_updates: Option<watch::Receiver<Vec<String>>>,
        throughput_updates: watch::Receiver<Option<AcpMeasuredThroughput>>,
    ) -> Self {
        Self {
            observer,
            completion,
            workflow_updates,
            skill_updates,
            throughput_updates: Some(throughput_updates),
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
                state = watch_change(&mut self.workflow_updates) => {
                    if let Some(Some(state)) = state {
                        return Some(AcpSessionEvent::WorkflowStateUpdated {
                            state: Box::new(state),
                        });
                    }
                    continue;
                }
                active_skills = watch_change(&mut self.skill_updates) => {
                    if let Some(active_skills) = active_skills {
                        return Some(AcpSessionEvent::ActiveSkillsUpdated { active_skills });
                    }
                    continue;
                }
                event = self.observer.recv() => event,
                throughput = watch_change(&mut self.throughput_updates) => {
                    if let Some(Some(throughput)) = throughput {
                        return Some(AcpSessionEvent::MeasuredThroughputUpdated { throughput });
                    }
                    continue;
                }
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
                    Ok(()) => AcpSessionEvent::Ready { response },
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
                Some(Event::Permission { id, request }) => AcpSessionEvent::Permission {
                    id: AcpPermissionId {
                        instance: id.instance,
                        sequence: id.sequence,
                    },
                    request,
                },
                Some(Event::Configured(response)) => AcpSessionEvent::Configured { response },
                Some(Event::ModeSet(mode_id)) => AcpSessionEvent::ModeSet { mode_id },
                Some(Event::HostPromptStarted(run)) => AcpSessionEvent::HostPromptStarted {
                    run: projection::run(run),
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
    pub(super) fn observe_active_skills(
        &self,
    ) -> (Vec<String>, Option<watch::Receiver<Vec<String>>>) {
        let Some(tools) = self.workspace_tools.get() else {
            return (Vec::new(), None);
        };
        let mut updates = tools.subscribe_active_skills();
        let current = updates.borrow_and_update().clone();
        (current, Some(updates))
    }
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
