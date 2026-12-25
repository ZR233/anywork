use crate::protocol::*;
use any_agent::thread::{AgentHost, ThreadSnapshot, ThreadSubscription};
use pl_acp::session::{Event, Observer, schema};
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
    pending_host_event: Option<AcpSessionEvent>,
    active_skills: Vec<pl_studio_protocol::ActiveSkill>,
    host_tool_calls: Vec<schema::ToolCall>,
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
            pending_host_event: None,
            active_skills,
            host_tool_calls: Vec::new(),
            ended: false,
        }
    }

    pub async fn recv(&mut self) -> Option<AcpSessionEvent> {
        loop {
            if self.ended {
                return None;
            }
            if let Some(event) = self.pending_host_event.take() {
                return Some(event);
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
                snapshot = next_program_snapshot(&mut self.program_updates) => {
                    if let Some(snapshot) = snapshot && let Some(owner) = self.program_owner.get() {
                        let calls = project_host_calls(owner, &snapshot, &self.host_tool_calls).await;
                        if self.host_tool_calls != calls {
                            self.host_tool_calls = calls.clone();
                            self.pending_host_event = Some(AcpSessionEvent::HostToolsUpdated { calls });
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

async fn project_host_calls(
    owner: &AgentHost,
    snapshot: &ThreadSnapshot,
    previous: &[schema::ToolCall],
) -> Vec<schema::ToolCall> {
    use any_agent::thread::task::{TaskKind, TaskStatus};
    let mut rows = snapshot
        .tasks
        .values()
        .chain(snapshot.terminal_tasks.iter())
        .filter(|task| {
            task.external_epoch.is_some()
                && (task.kind == TaskKind::Program
                    || task.tool_id == pl_tool::file_display::TOOL_SHOW_FILES)
        })
        .collect::<Vec<_>>();
    rows.sort_unstable_by_key(|task| task.started_sequence);
    let mut calls = Vec::with_capacity(rows.len());
    for task in rows {
        let status = match task.status {
            TaskStatus::Running | TaskStatus::Cancelling => schema::ToolCallStatus::InProgress,
            TaskStatus::Succeeded => schema::ToolCallStatus::Completed,
            _ => schema::ToolCallStatus::Failed,
        };
        if task.status.is_terminal()
            && let Some(call) = previous.iter().find(|call| {
                call.tool_call_id.0.as_ref() == task.id
                    && call.status == status
                    && call.raw_output.is_some()
            })
        {
            calls.push(call.clone());
            continue;
        }
        let raw_output = if task.tool_id == pl_tool::file_display::TOOL_SHOW_FILES
            && task.status == TaskStatus::Succeeded
        {
            Some(
                serde_json::json!({"displayId": crate::studio::runtime::file_display::program_display_id(&task.call_id)}),
            )
        } else {
            let live = snapshot
                .deliveries
                .iter()
                .find(|delivery| delivery.call_id == task.call_id);
            let retained = if live.is_none()
                && task.kind == TaskKind::Program
                && task.status.is_terminal()
            {
                owner
                    .external_tool_delivery(&task.id, tokio_util::sync::CancellationToken::new())
                    .await
                    .ok()
                    .flatten()
            } else {
                None
            };
            live.or(retained.as_ref()).and_then(|delivery| {
                delivery
                    .output
                    .content()
                    .iter()
                    .find_map(|part| match part {
                        any_agent::context::ContextContent::Text { text } => {
                            Some(serde_json::json!(bounded_text(text)))
                        }
                        _ => None,
                    })
            })
        };
        let input = task
            .invocation
            .as_ref()
            .map(|call| serde_json::json!(bounded_text(call.arguments.content())));
        calls.push(
            schema::ToolCall::new(task.id.clone(), format!("anywork_{}", task.tool_id))
                .name(format!("anywork_{}", task.tool_id))
                .kind(schema::ToolKind::Execute)
                .status(status)
                .raw_input(input)
                .raw_output(raw_output),
        );
    }
    calls
}

fn bounded_text(text: &str) -> &str {
    &text[..text.floor_char_boundary(4096)]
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
