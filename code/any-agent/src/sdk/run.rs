use std::{
    collections::{BTreeSet, VecDeque},
    future::IntoFuture,
    num::NonZeroU32,
    sync::Arc,
};

use futures::{FutureExt, StreamExt, future::BoxFuture, stream::BoxStream};
use pl_bus::RecvError;
use pl_model::completion::InferenceBillingRecord;

use super::Agent;
use crate::{
    context::ContextContent,
    model::{ModelConnectionEvent, ModelError},
    thread::{
        AgentCommittedEvent, AttemptOutcome, CommittedEvents, ContextCompactionEvent, CoreEvent,
        CoreLiveEvent, EventReadError, LoopEventSubscription, ModelStepLimit, ThreadError,
        ThreadLifecycle, ThreadSnapshot, ThreadSubscription, ToolDelivery, TurnRecord, TurnState,
        input::{
            InputChange, InputDriverOptions, InputExecution, InputInstallation, InputRecord,
            InputState,
        },
        interactions::{InteractionRecord, InteractionState},
        permissions::{PermissionRecord, PermissionState},
        task::{TaskRecord, TaskStatus},
    },
};

/// Limits frozen for a new Turn. A missing step limit allows the owner to run until it settles.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
#[non_exhaustive]
pub struct RunLimits {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_model_steps: Option<NonZeroU32>,
}

impl RunLimits {
    pub fn with_max_model_steps(mut self, limit: ModelStepLimit) -> Self {
        self.max_model_steps = match limit {
            ModelStepLimit::Unlimited => None,
            ModelStepLimit::Limited(value) => Some(value),
        };
        self
    }

    pub(super) fn driver_options(self) -> InputDriverOptions {
        InputDriverOptions {
            max_model_steps: self
                .max_model_steps
                .map_or(ModelStepLimit::Unlimited, ModelStepLimit::Limited),
        }
    }
}

/// The committed disposition, last accepted model text and recorded provider accounting of a Turn.
#[derive(Debug, Clone)]
pub struct Turn {
    pub input_id: String,
    pub turn_id: String,
    pub state: TurnState,
    pub model_steps: u32,
    pub text: String,
    pub billing: Vec<InferenceBillingRecord>,
}

/// A durable fact or live preview from one accepted prompt.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub enum TurnStreamItem {
    InputAccepted(InputRecord),
    TurnStarted(TurnRecord),
    TextDelta(String),
    TextReplaced { item_id: String, text: String },
    ToolStarted(Box<TaskRecord>),
    ToolCompleted(ToolDelivery),
    PermissionRequired(PermissionRecord),
    InteractionRequired(InteractionRecord),
    ContextCompaction(ContextCompactionEvent),
    ModelConnection(ModelConnectionEvent),
    Completed(Turn),
}

/// Admission, decoding or observation errors, including an explicit retained-window gap.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum TurnStreamError {
    #[error(transparent)]
    Owner(#[from] ThreadError),
    #[error(transparent)]
    Observation(#[from] EventReadError),
    #[error("could not read committed model accounting: {0}")]
    Model(#[source] Box<ModelError>),
    #[error("input {input_id} was discarded before execution")]
    Discarded { input_id: String },
    #[error("input {input_id} is still queued because execution is paused")]
    InputPaused { input_id: String },
    #[error("input {input_id} is still queued because the execution driver stopped: {source}")]
    InputBlocked {
        input_id: String,
        #[source]
        source: Arc<ThreadError>,
    },
    #[error("the owner closed before input {input_id} reached a terminal Turn")]
    Closed { input_id: String },
    #[error("Turn {} did not finish successfully", .0.turn_id)]
    Unsuccessful(Box<Turn>),
}

/// One prompt awaiting submission. Awaiting it returns the committed result of its own Turn.
#[must_use = "await the prompt or call stream() to submit it"]
pub struct Prompt<'a> {
    agent: &'a Agent,
    text: String,
}

impl<'a> Prompt<'a> {
    pub(super) fn new(agent: &'a Agent, text: String) -> Self {
        Self { agent, text }
    }

    /// Submits the prompt and starts observing from before its admission. Dropping the stream
    /// stops observation. Once admitted, execution continues under the owner's normal rules.
    pub async fn stream(self) -> Result<TurnStream, TurnStreamError> {
        let (start, commits) = self.agent.host.observe();
        let live = self.agent.host.subscribe_events();
        let snapshots = self.agent.host.subscribe();
        let accepted = self.agent.queue(self.text).await?;
        let observer = TurnObserver {
            commits,
            cursor: start.cursor,
            snapshots,
            snapshots_open: true,
            blocked: None,
            live,
            live_open: true,
            live_attempt_id: None,
            live_items: BTreeSet::new(),
            input_id: accepted.input.id.clone(),
            items: VecDeque::from([TurnStreamItem::InputAccepted(accepted)]),
            turn_id: None,
            text: String::new(),
            billing: Vec::new(),
            inference_ids: BTreeSet::new(),
            call_ids: BTreeSet::new(),
            compaction_ids: BTreeSet::new(),
            done: false,
        };
        let items = futures::stream::unfold(observer, |mut observer| async {
            observer.next().await.map(|item| (item, observer))
        });
        Ok(TurnStream {
            items: items.boxed(),
        })
    }
}

impl<'a> IntoFuture for Prompt<'a> {
    type Output = Result<Turn, TurnStreamError>;
    type IntoFuture = BoxFuture<'a, Self::Output>;

    fn into_future(self) -> Self::IntoFuture {
        Box::pin(async move {
            let mut stream = self.stream().await?;
            loop {
                match stream.next().await {
                    Some(Ok(TurnStreamItem::Completed(turn))) => {
                        return match turn.state {
                            TurnState::Finished(_) => Ok(turn),
                            _ => Err(TurnStreamError::Unsuccessful(Box::new(turn))),
                        };
                    }
                    Some(Ok(_)) => {}
                    Some(Err(error)) => return Err(error),
                    None => unreachable!("prompt observation ends with a terminal item or error"),
                }
            }
        })
    }
}

/// Ordered committed results and live text previews for one prompt.
#[must_use = "poll the stream to observe the Turn"]
pub struct TurnStream {
    items: BoxStream<'static, Result<TurnStreamItem, TurnStreamError>>,
}

impl TurnStream {
    pub async fn next(&mut self) -> Option<Result<TurnStreamItem, TurnStreamError>> {
        self.items.next().await
    }
}

impl futures::Stream for TurnStream {
    type Item = Result<TurnStreamItem, TurnStreamError>;

    fn poll_next(
        mut self: std::pin::Pin<&mut Self>,
        context: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Option<Self::Item>> {
        self.items.as_mut().poll_next(context)
    }
}

struct TurnObserver {
    commits: CommittedEvents,
    cursor: u64,
    snapshots: ThreadSubscription,
    snapshots_open: bool,
    blocked: Option<(u64, TurnStreamError)>,
    live: LoopEventSubscription,
    live_open: bool,
    live_attempt_id: Option<String>,
    live_items: BTreeSet<String>,
    input_id: String,
    items: VecDeque<TurnStreamItem>,
    turn_id: Option<String>,
    text: String,
    billing: Vec<InferenceBillingRecord>,
    inference_ids: BTreeSet<String>,
    call_ids: BTreeSet<String>,
    compaction_ids: BTreeSet<String>,
    done: bool,
}

fn pending_input_error(snapshot: &ThreadSnapshot, input_id: &str) -> Option<TurnStreamError> {
    if snapshot.lifecycle != ThreadLifecycle::Open
        || !snapshot
            .inputs
            .iter()
            .any(|input| input.input.id == input_id && input.state == InputState::Pending)
    {
        return None;
    }
    let source = match snapshot.input_installations.get(input_id) {
        Some(InputInstallation::Failed(error)) => Some(error),
        // The candidate can settle even if a restored Turn put the input driver back on pause.
        Some(InputInstallation::Waiting { .. }) => return None,
        None => match &snapshot.input_execution {
            InputExecution::Failed { error } => Some(error),
            _ => None,
        },
    };
    if let Some(source) = source {
        Some(TurnStreamError::InputBlocked {
            input_id: input_id.to_owned(),
            source: source.clone(),
        })
    } else if matches!(snapshot.input_execution, InputExecution::Paused)
        && snapshot.execution.is_none()
    {
        Some(TurnStreamError::InputPaused {
            input_id: input_id.to_owned(),
        })
    } else {
        None
    }
}

impl TurnObserver {
    async fn next(&mut self) -> Option<Result<TurnStreamItem, TurnStreamError>> {
        loop {
            if let Some(item) = self.items.pop_front() {
                return Some(Ok(item));
            }
            if self.done {
                return None;
            }
            // A driver failure may be published right after this input's terminal commit.
            // Honor the original journal record before interpreting a coalescing snapshot.
            if self.turn_id.is_none()
                && self
                    .blocked
                    .as_ref()
                    .is_some_and(|(through, _)| self.cursor >= *through)
            {
                if let Some(Some(latest)) = self.snapshots.next().now_or_never() {
                    self.observe_input(&latest);
                    continue;
                }
                self.done = true;
                return self.blocked.take().map(|(_, error)| Err(error));
            }
            let result = tokio::select! {
                commit = self.commits.next() => match commit {
                    Ok(Some(commit)) => {
                        self.cursor = commit.sequence();
                        self.commit(&commit)
                    }
                    Ok(None) => Err(TurnStreamError::Closed { input_id: self.input_id.clone() }),
                    Err(error) => Err(error.into()),
                },
                snapshot = self.snapshots.next(), if self.snapshots_open && self.turn_id.is_none() => {
                    match snapshot {
                        Some(snapshot) => self.observe_input(&snapshot),
                        None => self.snapshots_open = false,
                    }
                    Ok(())
                },
                live = self.live.receiver.recv(), if self.live_open && self.turn_id.is_some() => {
                    match live {
                        Ok(batch) => {
                            if batch.runtime_epoch != self.live.runtime_epoch
                                || batch.is_resync_required()
                            {
                                self.resync_live();
                            } else if batch.event_seq > self.live.last_event_seq {
                                self.live.last_event_seq = batch.event_seq;
                                self.live(&batch);
                            }
                        }
                        Err(RecvError::Lagged { .. }) => {
                            self.resync_live();
                        }
                        Err(RecvError::Closed) => self.live_open = false,
                    }
                    Ok(())
                }
            };
            if let Err(error) = result {
                self.done = true;
                self.items.clear();
                return Some(Err(error));
            }
        }
    }

    fn observe_input(&mut self, snapshot: &ThreadSnapshot) {
        self.blocked = pending_input_error(snapshot, &self.input_id)
            .map(|error| (snapshot.commit_sequence, error));
    }

    fn commit(&mut self, commit: &AgentCommittedEvent) -> Result<(), TurnStreamError> {
        let effect = &commit.effect;
        let turn = effect
            .turn
            .as_ref()
            .filter(|turn| turn.input_id.as_deref() == Some(&self.input_id));
        if let Some(turn) = turn {
            self.turn_id = Some(turn.turn_id.clone());
            if turn.state == TurnState::Running {
                self.items
                    .push_back(TurnStreamItem::TurnStarted(turn.clone()));
            }
        }
        if self.turn_id.is_none()
            && let Some(replaced_turn_id) = effect.inputs.iter().find_map(|change| match change {
                InputChange::Transition {
                    id,
                    state: InputState::Discarded,
                    replaced_turn_id,
                    ..
                } if id == &self.input_id => Some(replaced_turn_id),
                _ => None,
            })
        {
            // A replacement can discard model input before its assigned Turn has published Running.
            let Some(turn_id) = replaced_turn_id else {
                return Err(TurnStreamError::Discarded {
                    input_id: self.input_id.clone(),
                });
            };
            self.turn_id = Some(turn_id.clone());
        }
        let Some(turn_id) = &self.turn_id else {
            return Ok(());
        };
        for permission in effect.permissions.iter().filter(|permission| {
            permission.turn_id == *turn_id && permission.state == PermissionState::Pending
        }) {
            self.items
                .push_back(TurnStreamItem::PermissionRequired(permission.clone()));
        }
        for interaction in effect.interactions.iter().filter(|interaction| {
            interaction.request.turn_id == *turn_id
                && interaction.state == InteractionState::Pending
        }) {
            self.items
                .push_back(TurnStreamItem::InteractionRequired(interaction.clone()));
        }
        for event in effect.context_compactions.iter() {
            let belongs = match event {
                ContextCompactionEvent::Started {
                    operation_id,
                    turn_id: Some(source),
                    ..
                } if source == turn_id => self.compaction_ids.insert(operation_id.clone()),
                ContextCompactionEvent::Finished { operation_id, .. } => {
                    self.compaction_ids.remove(operation_id)
                }
                _ => false,
            };
            if belongs {
                self.items
                    .push_back(TurnStreamItem::ContextCompaction(event.clone()));
            }
        }
        self.items.extend(
            effect
                .model_connection_events
                .iter()
                .filter(|event| event.turn_id == *turn_id)
                .cloned()
                .map(TurnStreamItem::ModelConnection),
        );
        if let Some(attempt) = &effect.attempt
            && attempt.turn_id == *turn_id
            && let AttemptOutcome::Committed(output) = &attempt.outcome
        {
            self.call_ids
                .extend(output.tool_calls.iter().map(|call| call.call_id.clone()));
            self.text = output
                .content
                .iter()
                .filter_map(|part| match part {
                    ContextContent::Text { text } => Some(text.as_ref()),
                    _ => None,
                })
                .collect();
        }
        let billing = commit
            .billing_for_turn(turn_id)
            .map_err(|error| TurnStreamError::Model(Box::new(error)))?;
        self.billing.extend(
            billing
                .into_iter()
                .filter(|record| self.inference_ids.insert(record.inference_id.clone())),
        );
        for task in effect.tasks.iter().filter(|task| task.turn_id == *turn_id) {
            self.call_ids.insert(task.call_id.clone());
            if task.status == TaskStatus::Running && task.revision == 1 {
                self.items
                    .push_back(TurnStreamItem::ToolStarted(Box::new(task.clone())));
            }
        }
        for delivery in effect
            .deliveries
            .iter()
            .filter(|delivery| self.call_ids.contains(&delivery.call_id))
        {
            self.items
                .push_back(TurnStreamItem::ToolCompleted(delivery.clone()));
        }
        if let Some(turn) = turn
            && turn.state != TurnState::Running
        {
            self.items.push_back(TurnStreamItem::Completed(Turn {
                input_id: self.input_id.clone(),
                turn_id: turn.turn_id.clone(),
                state: turn.state.clone(),
                model_steps: turn.model_steps,
                text: std::mem::take(&mut self.text),
                billing: std::mem::take(&mut self.billing),
            }));
            self.done = true;
        }
        Ok(())
    }

    fn clear_live_items(&mut self) {
        self.live_attempt_id = None;
        for item_id in std::mem::take(&mut self.live_items) {
            self.items.push_back(TurnStreamItem::TextReplaced {
                item_id,
                text: String::new(),
            });
        }
    }

    fn resync_live(&mut self) {
        if !self.live.resync() {
            self.live_open = false;
            self.clear_live_items();
            return;
        }
        let Some(turn_id) = self.turn_id.as_deref() else {
            return;
        };
        let Some(model) = &self.live.view.model_progress else {
            self.clear_live_items();
            return;
        };
        let belongs_to_turn = self
            .live
            .view
            .attempts
            .iter()
            .rev()
            .find(|attempt| attempt.attempt_id == model.attempt_id)
            .is_some_and(|attempt| attempt.turn_id == turn_id);
        if !belongs_to_turn {
            self.clear_live_items();
            return;
        }
        let mut next_items = std::collections::BTreeMap::new();
        for event in self.live.live_baseline() {
            if let CoreLiveEvent::TextStreamDelta {
                attempt_id,
                item_id,
                text,
                ..
            } = event
                && attempt_id == model.attempt_id
            {
                next_items.insert(item_id, text);
            }
        }
        let attempt_changed = self.live_attempt_id.as_deref() != Some(model.attempt_id.as_str());
        for old_item in std::mem::take(&mut self.live_items) {
            if attempt_changed || !next_items.contains_key(&old_item) {
                self.items.push_back(TurnStreamItem::TextReplaced {
                    item_id: old_item,
                    text: String::new(),
                });
            }
        }
        if next_items.is_empty() {
            self.live_attempt_id = None;
            return;
        }
        self.live_attempt_id = Some(model.attempt_id.clone());
        for (item_id, text) in next_items {
            self.live_items.insert(item_id.clone());
            self.items
                .push_back(TurnStreamItem::TextReplaced { item_id, text });
        }
    }

    fn live(&mut self, batch: &crate::thread::LoopEventBatch) {
        let Some(turn_id) = self.turn_id.clone() else {
            return;
        };
        for event in &batch.events {
            let CoreEvent::Live(CoreLiveEvent::TextStreamDelta {
                attempt_id,
                item_id,
                text,
                replace,
                ..
            }) = event
            else {
                continue;
            };
            if batch.turn_for_attempt(attempt_id) == Some(turn_id.as_str()) {
                if self.live_attempt_id.as_deref() != Some(attempt_id.as_str()) {
                    self.clear_live_items();
                    self.live_attempt_id = Some(attempt_id.clone());
                }
                self.live_items.insert(item_id.clone());
                self.items.push_back(if *replace {
                    TurnStreamItem::TextReplaced {
                        item_id: item_id.clone(),
                        text: text.clone(),
                    }
                } else {
                    TurnStreamItem::TextDelta(text.clone())
                });
            }
        }
    }
}

#[cfg(test)]
mod input_wait_tests {
    use super::*;
    use crate::{
        context::OpaquePayload,
        thread::input::{InputPurpose, ThreadInput},
    };

    #[test]
    fn pending_candidate_outlives_restored_driver_pause_and_delivers_its_failure() {
        let id = "waiting-for-restored-route";
        let mut snapshot = ThreadSnapshot {
            input_execution: InputExecution::Paused,
            inputs: Arc::from([InputRecord {
                accepted_sequence: 1,
                input: ThreadInput {
                    id: id.into(),
                    purpose: InputPurpose::Queued,
                    payload: OpaquePayload::text(id),
                    context: Vec::new(),
                },
                ordinal: 1,
                revision: 1,
                state: InputState::Pending,
            }]),
            input_installations: Arc::new(
                [(id.into(), InputInstallation::Waiting { generation: 2 })].into(),
            ),
            ..Default::default()
        };
        assert!(pending_input_error(&snapshot, id).is_none());
        let failure = Arc::new(ThreadError::StaleRuntimeBundle);
        Arc::make_mut(&mut snapshot.input_installations)
            .insert(id.into(), InputInstallation::Failed(failure.clone()));
        assert!(matches!(
            pending_input_error(&snapshot, id),
            Some(TurnStreamError::InputBlocked { input_id, source })
                if input_id == id && Arc::ptr_eq(&source, &failure)
        ));
        Arc::make_mut(&mut snapshot.input_installations).clear();
        assert!(matches!(
            pending_input_error(&snapshot, id),
            Some(TurnStreamError::InputPaused { input_id }) if input_id == id
        ));
    }

    #[tokio::test]
    async fn resync_live_clears_stale_text_on_empty_cut_and_attempt_switch() {
        use crate::model::{
            ActiveModelProgress, AggregateChannel, ModelProgress, ObservedPart,
            ObservedPartIdentity,
        };
        use crate::thread::{AgentHost, AttemptStatus, RequestAttempt};

        let host = AgentHost::start_current("sdk-resync-reset".into(), None).unwrap();
        let (start, commits) = host.observe();
        let mut observer = TurnObserver {
            commits,
            cursor: start.cursor,
            snapshots: host.subscribe(),
            snapshots_open: true,
            blocked: None,
            live: host.subscribe_events(),
            live_open: true,
            live_attempt_id: Some("attempt-1".into()),
            live_items: BTreeSet::from(["item-old".into()]),
            input_id: "input-1".into(),
            items: VecDeque::new(),
            turn_id: Some("turn-1".into()),
            text: String::new(),
            billing: Vec::new(),
            inference_ids: BTreeSet::new(),
            call_ids: BTreeSet::new(),
            compaction_ids: BTreeSet::new(),
            done: false,
        };

        // Case 1: authoritative cut has no active model progress (e.g., entered tool phase).
        observer.resync_live();
        match observer.items.pop_front() {
            Some(TurnStreamItem::TextReplaced { item_id, text }) => {
                assert_eq!(item_id, "item-old");
                assert!(text.is_empty());
            }
            other => panic!("expected empty TextReplaced reset, got {other:?}"),
        }
        assert!(observer.live_items.is_empty());
        assert!(observer.live_attempt_id.is_none());

        // Case 2: switched attempt replaces cleanly and clears stale item from previous attempt.
        observer.live_attempt_id = Some("attempt-1".into());
        observer.live_items.insert("item-old".into());
        let mut next_view = (*observer.live.view).clone();
        next_view.attempts = Arc::from([RequestAttempt {
            turn_id: "turn-1".into(),
            attempt_id: "attempt-2".into(),
            retry_of: Some("attempt-1".into()),
            input_revision: 0,
            status: AttemptStatus::Running,
            usage: None,
            facts: None,
        }]);
        next_view.model_progress = Some(ActiveModelProgress {
            attempt_id: "attempt-2".into(),
            progress: ModelProgress::new(
                1,
                vec![
                    ObservedPart::new(ObservedPartIdentity::Aggregate {
                        channel: AggregateChannel::Text,
                    })
                    .appended("fresh attempt text"),
                ],
            ),
        });
        let fresh_live = crate::thread::LoopEventBatch::new(
            Arc::from("sdk-resync-reset"),
            observer.live.runtime_epoch,
            observer.live.last_event_seq + 1,
            &next_view,
            vec![CoreEvent::Live(CoreLiveEvent::TextStreamDelta {
                attempt_id: "attempt-2".into(),
                item_id: "item-new".into(),
                generation: 0,
                text: "fresh attempt text".into(),
                replace: true,
            })],
        );
        observer.live(&fresh_live);
        match observer.items.pop_front() {
            Some(TurnStreamItem::TextReplaced { item_id, text }) => {
                assert_eq!(item_id, "item-old");
                assert!(text.is_empty());
            }
            other => panic!("expected stale item clear on attempt switch, got {other:?}"),
        }
        match observer.items.pop_front() {
            Some(TurnStreamItem::TextReplaced { item_id, text }) => {
                assert_eq!(item_id, "item-new");
                assert_eq!(text, "fresh attempt text");
            }
            other => panic!("expected new attempt text replacement, got {other:?}"),
        }
        host.close().await.unwrap();
    }
}
