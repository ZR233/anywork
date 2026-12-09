//! One typed observation primitive: a join condition over precise targets, and a
//! notification-only delivery frontier that only moves on facts another observer can see.
//!
//! The owner keeps every observation fact. A host observes by naming precise targets, never by
//! parsing a report body and never by guessing a member identity. A target is a Program or
//! Process this owner admitted, or an opaque key the host bound to one precise external fact.
use super::*;
use serde::{Deserialize, Serialize};
use tokio::time::Instant;

/// The largest number of host-bound wake keys this owner keeps.
///
/// The registry rotates: a settled or not yet bound key is released before a live one, so a long
/// session keeps running instead of filling up with the keys of already finished runs.
const MAX_WAKE_KEYS: usize = 1024;

/// How a set of precise targets is joined.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JoinCondition {
    /// One settled target is enough.
    Any,
    /// Every target must be settled, and none of them may have failed.
    All,
}

/// One precisely identified observation target.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ObserveTarget {
    /// A top-level Program task this owner admitted.
    Program(String),
    /// A background Process task this owner admitted.
    Process(String),
    /// An opaque key the host bound to one precise external fact.
    WakeKey(String),
}

impl ObserveTarget {
    /// The owner's internal identity of this target.
    pub(super) fn identity(&self) -> String {
        match self {
            Self::Program(id) => format!("program:{id}"),
            Self::Process(id) => format!("process:{id}"),
            Self::WakeKey(key) => format!("key:{key}"),
        }
    }

    fn is_valid(&self) -> bool {
        match self {
            Self::Program(id) | Self::Process(id) => !id.is_empty() && id.len() <= 512,
            Self::WakeKey(key) => !key.is_empty() && key.len() <= 512,
        }
    }

    fn task_id(&self) -> Option<&str> {
        match self {
            Self::Program(id) | Self::Process(id) => Some(id),
            Self::WakeKey(_) => None,
        }
    }
}

/// The precise settlement of one target.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SettledTarget {
    /// The settled target.
    pub target: ObserveTarget,
    /// The terminal status of the settled target.
    pub status: task::TaskStatus,
    /// The opaque host reference of the settlement, such as a frozen report reference.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reference: Option<String>,
}

/// The owner's current view of one requested target.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TargetState {
    /// The requested target.
    pub target: ObserveTarget,
    /// The target's real status right now, when the owner knows one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<task::TaskStatus>,
    /// Whether the target settled with a published settlement.
    pub settled: bool,
}

/// Why one observation ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ObservationReason {
    /// The join condition holds.
    Condition,
    /// An actionable event ended the observation: a real interaction or a failure.
    Actionable,
    /// The observation deadline elapsed.
    Deadline,
    /// No relevant source is left to wait for.
    Idle,
    /// An unacknowledged batch was replayed unchanged.
    Replay,
    /// A non-blocking check found nothing to report yet.
    Pending,
}

/// A typed observation request.
///
/// The target set is fixed when the request is created. A later dispatch or an older run's
/// terminal record therefore never changes what this observation waits for.
#[derive(Debug, Clone)]
pub struct ObserveRequest {
    /// The cursor the caller last received. Presenting it acknowledges that batch.
    pub cursor: Option<String>,
    /// How the target set is joined.
    pub condition: JoinCondition,
    /// The immutable target set of this observation.
    pub targets: Vec<ObserveTarget>,
    /// The observation deadline. `None` waits for a fact, never for a period.
    pub deadline: Option<Instant>,
}

impl ObserveRequest {
    /// Starts an observation that waits for the given join condition.
    pub fn new(condition: JoinCondition) -> Self {
        Self {
            cursor: None,
            condition,
            targets: Vec::new(),
            deadline: None,
        }
    }

    /// Names the precise targets this observation waits for.
    pub fn with_targets(mut self, targets: Vec<ObserveTarget>) -> Self {
        self.targets = targets;
        self
    }

    /// Acknowledges the batch the caller last received.
    pub fn with_cursor(mut self, cursor: Option<String>) -> Self {
        self.cursor = cursor;
        self
    }

    /// Bounds the observation by an observation deadline.
    pub fn with_deadline(mut self, deadline: Option<Instant>) -> Self {
        self.deadline = deadline;
        self
    }
}

/// The owner's answer to a join condition.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConditionStatus {
    /// The condition holds; the settled targets are listed.
    Satisfied(Vec<SettledTarget>),
    /// The condition does not hold yet.
    Pending,
}

/// The outcome of one observation.
#[derive(Debug)]
pub struct Observation {
    /// The bounded batch this observation delivered. It is empty when nothing was deliverable.
    pub batch: external::EventBatch,
    /// The settled targets that satisfy the join condition.
    pub settled: Vec<SettledTarget>,
    /// Whether the join condition holds.
    pub satisfied: bool,
    /// Why the observation ended.
    pub reason: ObservationReason,
    /// The real status of every requested target right now.
    pub targets: Vec<TargetState>,
}

/// What one observation inspection answers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ObservationQuery {
    /// Acknowledge the carried cursor and judge the join condition. No batch is offered, so a
    /// check cannot leave an unacknowledged batch behind.
    Condition,
    /// Acknowledge the carried cursor, judge the join condition and deliver the bounded batch.
    Batch,
}

/// A notification-only subscription to the owner's delivery frontier.
///
/// The frontier is a signal, not a bus: it carries a version, never a payload. An observer
/// re-reads the owner's facts when the version moves.
#[derive(Debug, Clone)]
pub struct DeliverySubscription {
    updates: watch::Receiver<u64>,
}

impl DeliverySubscription {
    /// Waits for the next delivery fact. It returns `None` after the owner closed.
    pub async fn changed(&mut self) -> Option<u64> {
        self.updates.changed().await.ok()?;
        Some(*self.updates.borrow_and_update())
    }

    /// The delivery version this subscription has already seen.
    pub fn version(&self) -> u64 {
        *self.updates.borrow()
    }
}

/// One host-bound opaque wake key.
#[derive(Debug, Clone)]
pub(super) struct WakeKeyState {
    /// Whether the host bound this key to this owner.
    pub(super) bound: bool,
    /// The host's precise settlement, once it reported one.
    pub(super) settled: Option<(task::TaskStatus, Option<String>)>,
}

impl Owner {
    /// Moves the notification-only delivery frontier.
    ///
    /// Only a fact another observer can see moves it: a reliable Inbox fact, an acknowledgement,
    /// a precise settlement, a wake source or an explicit timer, and the owner's close. A token
    /// refresh, a log line or an ordinary snapshot publication never moves it.
    pub(super) fn bump_delivery(&self) {
        self.delivery.send_modify(|version| {
            *version = version.wrapping_add(1);
        });
    }

    /// Publishes one host report and the precise settlements it carries in the same cut.
    ///
    /// The report body stays opaque here: the owner admits it as a durable Inbox fact and never
    /// parses it. The settlements name opaque wake keys, and a report may arrive before the
    /// host bound its key; the binding adopts that settlement later. A report never authorizes a
    /// key by itself, and `actionable` decides whether the report ends a waiting observation or
    /// only accumulates in it.
    pub(super) fn publish_external_report(
        &mut self,
        message: inbox::ThreadMessage,
        settlements: Vec<SettledTarget>,
        actionable: bool,
    ) -> Result<u64, ThreadError> {
        if self.state.lifecycle != ThreadLifecycle::Open || self.interrupt.is_closing() {
            return Err(ThreadError::Closed);
        }
        if message.id.is_empty()
            || message.source_id.is_empty()
            || message.id.len() > 512
            || message.source_id.len() > 512
        {
            return Err(ThreadError::InvalidIdentity);
        }
        if message.payload.format() == input::CONTINUATION_PAYLOAD_FORMAT {
            return Err(ThreadError::InvalidControlInput);
        }
        if settlements
            .iter()
            .any(|settlement| !matches!(settlement.target, ObserveTarget::WakeKey(_)))
        {
            // A task settles on the owner's own committed delivery, so the host cannot report it.
            return Err(ThreadError::InvalidIdentity);
        }
        let previous = self.accepted_message_receipt(&message)?;
        let mut candidate = self.state.clone();
        let sequence = match previous {
            Some(sequence) => sequence,
            None => inbox::admit_message(&mut candidate, message)?,
        };
        self.state = candidate;
        if actionable {
            self.actionable_sequences.insert(sequence);
        }
        for settlement in settlements {
            self.record_wake_settlement(settlement);
        }
        self.publish()?;
        self.publish_snapshot();
        // A reliable Inbox fact is published, so the delivery frontier moves.
        self.bump_delivery();
        Ok(sequence)
    }

    /// Binds one opaque wake key to this owner.
    ///
    /// The key is opaque to the owner: it never parses it and never learns what it names. The
    /// binding is what makes a later settlement precise instead of a guess. A report may have
    /// settled the key before it was bound; the binding adopts that settlement.
    pub(super) fn bind_wake_key(&mut self, key: &str) -> Result<(), ThreadError> {
        if key.is_empty() || key.len() > 512 {
            return Err(ThreadError::InvalidIdentity);
        }
        if self.wake_keys.contains_key(key) {
            self.wake_keys
                .get_mut(key)
                .expect("the key was just found")
                .bound = true;
            self.bump_delivery();
            return Ok(());
        }
        self.evict_wake_keys();
        if self.wake_keys.len() >= MAX_WAKE_KEYS {
            return Err(ThreadError::WakeKeyCapacity);
        }
        self.wake_keys.insert(
            key.to_owned(),
            WakeKeyState {
                bound: true,
                settled: None,
            },
        );
        self.bump_delivery();
        Ok(())
    }

    /// Releases one wake key the host no longer observes.
    pub(super) fn release_wake_key(&mut self, key: &str) -> Result<(), ThreadError> {
        self.wake_keys.remove(key);
        self.bump_delivery();
        Ok(())
    }

    /// Makes room for one more wake key without dropping a live one.
    ///
    /// A settled key or a key the host has not bound yet is released first, so a long session
    /// keeps running instead of filling up with the keys of already finished runs.
    fn evict_wake_keys(&mut self) {
        if self.wake_keys.len() < MAX_WAKE_KEYS {
            return;
        }
        let released = self
            .wake_keys
            .iter()
            .find(|(_, state)| !state.bound || state.settled.is_some())
            .map(|(key, _)| key.clone());
        if let Some(key) = released {
            self.wake_keys.remove(&key);
        }
    }

    /// Records one precise settlement of a wake key.
    ///
    /// A report may arrive before the host bound its key. The settlement is recorded either way,
    /// but an unbound key stays unauthorized: only the host's own binding makes it observable.
    pub(super) fn record_wake_settlement(&mut self, settled: SettledTarget) {
        let ObserveTarget::WakeKey(key) = settled.target.clone() else {
            return;
        };
        self.evict_wake_keys();
        let state = self.wake_keys.entry(key).or_insert_with(|| WakeKeyState {
            bound: false,
            settled: None,
        });
        if state.settled.is_none() {
            state.settled = Some((settled.status, settled.reference));
        }
        self.bump_delivery();
    }

    /// Settles one bound wake key with the host's precise fact.
    pub(super) fn settle_wake_key(
        &mut self,
        key: &str,
        status: task::TaskStatus,
        reference: Option<String>,
    ) -> Result<(), ThreadError> {
        let Some(state) = self.wake_keys.get_mut(key) else {
            return Err(ThreadError::UnknownWakeKey {
                key: key.to_owned(),
            });
        };
        if !state.bound {
            return Err(ThreadError::UnknownWakeKey {
                key: key.to_owned(),
            });
        }
        if state.settled.is_some() {
            return Ok(());
        }
        state.settled = Some((status, reference));
        self.bump_delivery();
        Ok(())
    }

    /// The owner's own settlement fact for one target, when it holds one.
    ///
    /// A task settles only when its terminal delivery was committed, so a terminal status on its
    /// own never counts as a published settlement.
    fn settled_target(&self, target: &ObserveTarget) -> Option<SettledTarget> {
        let Some(id) = target.task_id() else {
            let ObserveTarget::WakeKey(key) = target else {
                return None;
            };
            let state = self.wake_keys.get(key)?;
            if !state.bound {
                return None;
            }
            let (status, reference) = state.settled.clone()?;
            return Some(SettledTarget {
                target: target.clone(),
                status,
                reference,
            });
        };
        let fact = self
            .completed_tasks
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(id)?;
        fact.delivery.as_ref()?;
        Some(SettledTarget {
            target: target.clone(),
            status: fact.task.status,
            reference: None,
        })
    }

    /// The real status of one target, when the owner knows one.
    fn target_status(&self, target: &ObserveTarget) -> Option<task::TaskStatus> {
        let Some(id) = target.task_id() else {
            let ObserveTarget::WakeKey(key) = target else {
                return None;
            };
            let state = self.wake_keys.get(key)?;
            return state.settled.as_ref().map(|(status, _)| *status);
        };
        if let Some(record) = self.state.tasks.get(id) {
            return Some(record.status);
        }
        if let Some(record) = self
            .state
            .terminal_tasks
            .iter()
            .find(|record| record.id == id)
        {
            return Some(record.status);
        }
        self.completed_tasks
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(id)
            .map(|fact| fact.task.status)
    }

    /// Whether the owner can still prove that one target exists.
    fn knows_target(&self, target: &ObserveTarget) -> bool {
        match target {
            ObserveTarget::WakeKey(key) => self.wake_keys.get(key).is_some_and(|state| state.bound),
            ObserveTarget::Program(id) | ObserveTarget::Process(id) => {
                self.state.tasks.contains_key(id)
                    || self
                        .state
                        .terminal_tasks
                        .iter()
                        .any(|record| record.id == *id)
                    || self
                        .completed_tasks
                        .read()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .get(id)
                        .is_some()
            }
        }
    }

    /// Judges the join condition against the owner's own facts.
    ///
    /// A target the owner cannot prove is refused instead of being waited for: history that
    /// cannot show the target exists is not a pending target.
    pub(super) fn condition_status(
        &self,
        request: &ObserveRequest,
    ) -> Result<(Vec<SettledTarget>, Vec<TargetState>), ThreadError> {
        if request.targets.is_empty() {
            if request.condition == JoinCondition::All {
                return Err(ThreadError::InvalidJoinCondition);
            }
            return Ok((Vec::new(), Vec::new()));
        }
        let mut settled = Vec::new();
        let mut states = Vec::new();
        for target in &request.targets {
            if !target.is_valid() {
                return Err(ThreadError::InvalidIdentity);
            }
            if !self.knows_target(target) {
                return Err(ThreadError::UnknownObservationTarget {
                    target: target.identity(),
                });
            }
            let entry = self.settled_target(target);
            states.push(TargetState {
                target: target.clone(),
                status: self.target_status(target),
                settled: entry.is_some(),
            });
            if let Some(entry) = entry {
                settled.push(entry);
            }
        }
        Ok((settled, states))
    }

    /// Whether one pending Inbox record must break a join that waits for specific targets.
    ///
    /// A target's own terminal record is the condition, not a break. Another member's failure
    /// and the messages the host marked actionable break the gate; an ordinary report and a
    /// progress tick only accumulate until the gate opens.
    fn breaks_gate(&self, targets: &[ObserveTarget]) -> bool {
        let tasks = targets
            .iter()
            .filter_map(|target| target.task_id())
            .collect::<std::collections::BTreeSet<_>>();
        for (record, deliver) in inbox::pending_delivery(&self.state, None) {
            if !deliver || record.is_program_tick() {
                continue;
            }
            if record.is_task_completion() {
                if tasks.contains(record.message.source_id.as_str()) {
                    continue;
                }
                if !completion_failed(record) {
                    continue;
                }
                return true;
            }
            if self.actionable_sequences.contains(&record.sequence) {
                return true;
            }
        }
        false
    }

    /// Whether the owner still holds a source this observation could wait for.
    fn has_relevant_source(&self) -> bool {
        self.has_deliverable_pending()
            || self
                .state
                .tasks
                .values()
                .any(|task| !task.status.is_terminal() && task.kind == task::TaskKind::Program)
            || self.ephemeral_wake_timer.is_some()
            || self.wake_registry.has_active()
            || self
                .wake_keys
                .values()
                .any(|state| state.bound && state.settled.is_none())
    }

    /// Answers one observation request in a single owner cut.
    ///
    /// `offer` decides whether the answer may create an offered batch. A condition check never
    /// creates one, so a check cannot leave an unacknowledged batch behind.
    pub(super) fn inspect_observation(
        &mut self,
        request: &ObserveRequest,
        query: ObservationQuery,
        cancellation: &CancellationToken,
    ) -> Result<Observation, ThreadError> {
        self.check_external_open()?;
        let confirmed = self.confirmed_cursor();
        // The deadline covers the acknowledgement: an expired observation never confirms a
        // batch, and it answers with the confirmed cursor so the caller can continue.
        if request
            .deadline
            .is_some_and(|deadline| Instant::now() >= deadline)
        {
            return Ok(Observation {
                batch: external::EventBatch {
                    events: Vec::new(),
                    timed_out: true,
                    cursor: confirmed,
                    has_more: false,
                },
                settled: Vec::new(),
                satisfied: false,
                reason: ObservationReason::Deadline,
                targets: Vec::new(),
            });
        }
        // A cancelled observation never confirms a batch, so a command that is still in the
        // mailbox cannot acknowledge anything after the caller left.
        if cancellation.is_cancelled() {
            return Err(ThreadError::Cancelled);
        }
        let confirmed = self.acknowledge_observation_cursor(request.cursor.as_deref())?;
        let (settled, targets) = self.condition_status(request)?;
        let satisfied = match request.condition {
            JoinCondition::Any => !settled.is_empty(),
            JoinCondition::All => {
                settled.len() == request.targets.len()
                    && settled
                        .iter()
                        .all(|entry| entry.status == task::TaskStatus::Succeeded)
            }
        };
        // An outstanding offer is replayed exactly as it was offered; it never becomes a
        // different batch, and the condition never creates a second one beside it.
        let offered = self.replay_offered();
        let gate = !request.targets.is_empty() && self.breaks_gate(&request.targets);
        let failed = !request.targets.is_empty()
            && settled
                .iter()
                .any(|entry| entry.status != task::TaskStatus::Succeeded);
        let deliverable = self.has_deliverable_pending();
        let reason = if satisfied {
            ObservationReason::Condition
        } else if gate || failed {
            ObservationReason::Actionable
        } else if offered.is_some() {
            ObservationReason::Replay
        } else if request.targets.is_empty() && deliverable {
            ObservationReason::Actionable
        } else if request.targets.is_empty() && !self.has_relevant_source() {
            ObservationReason::Idle
        } else {
            ObservationReason::Pending
        };
        if query == ObservationQuery::Condition {
            return Ok(Observation {
                batch: external::EventBatch {
                    events: Vec::new(),
                    timed_out: false,
                    cursor: confirmed,
                    has_more: false,
                },
                settled,
                satisfied,
                reason,
                targets,
            });
        }
        if matches!(reason, ObservationReason::Pending) {
            // A condition that does not hold creates no offered batch.
            return Ok(Observation {
                batch: external::EventBatch {
                    events: Vec::new(),
                    timed_out: false,
                    cursor: confirmed,
                    has_more: false,
                },
                settled,
                satisfied,
                reason,
                targets,
            });
        }
        let batch = match offered {
            Some(batch) => batch,
            None => self.offer_pending()?,
        };
        Ok(Observation {
            batch,
            settled,
            satisfied,
            reason,
            targets,
        })
    }
}

/// Whether one terminal record reports a failure rather than a success.
fn completion_failed(record: &inbox::InboxRecord) -> bool {
    record
        .message
        .context
        .first()
        .and_then(|content| match content {
            ContextContent::Text { text } => serde_json::from_str::<serde_json::Value>(text).ok(),
            _ => None,
        })
        .and_then(|value| {
            value
                .get("status")
                .and_then(|status| status.as_str())
                .map(|status| !matches!(status, "succeeded"))
        })
        .unwrap_or(false)
}

impl AgentHost {
    /// Subscribes to the notification-only delivery frontier.
    ///
    /// The frontier only carries a version. An observer re-reads the owner's facts when it
    /// moves, so a host-driven park can wait without holding a request open.
    pub fn subscribe_delivery(&self) -> DeliverySubscription {
        DeliverySubscription {
            updates: self.delivery.clone(),
        }
    }

    /// Publishes one host report and the precise settlements it carries in the same cut.
    ///
    /// The report body stays opaque to the owner: it never parses the text and never learns
    /// which run the report names. The settlements name opaque wake keys, and a report may
    /// arrive before the host bound its key; the binding adopts that settlement later. A report
    /// never authorizes a key by itself, and `actionable` decides whether the report ends a
    /// waiting observation or only accumulates in it.
    pub async fn publish_external_report(
        &self,
        message: inbox::ThreadMessage,
        settlements: Vec<SettledTarget>,
        actionable: bool,
    ) -> Result<u64, ThreadError> {
        let (reply, response) = oneshot::channel();
        self.user_commands
            .send(UserCommand::PublishExternalReport(
                message,
                settlements,
                actionable,
                reply,
            ))
            .await
            .map_err(|_| ThreadError::Closed)?;
        response.await.map_err(|_| ThreadError::Closed)?
    }

    /// Binds one opaque wake key to this owner.
    pub async fn bind_wake_key(&self, key: String) -> Result<(), ThreadError> {
        let (reply, response) = oneshot::channel();
        self.user_commands
            .send(UserCommand::BindWakeKey(key, reply))
            .await
            .map_err(|_| ThreadError::Closed)?;
        response.await.map_err(|_| ThreadError::Closed)?
    }

    /// Releases one wake key the host no longer observes.
    pub async fn release_wake_key(&self, key: String) -> Result<(), ThreadError> {
        let (reply, response) = oneshot::channel();
        self.user_commands
            .send(UserCommand::ReleaseWakeKey(key, reply))
            .await
            .map_err(|_| ThreadError::Closed)?;
        response.await.map_err(|_| ThreadError::Closed)?
    }

    /// Reports the precise settlement of one bound wake key.
    ///
    /// A repeated settlement settles nothing twice, so a late or duplicated terminal record
    /// cannot release a new generation.
    pub async fn settle_wake_key(
        &self,
        key: String,
        status: task::TaskStatus,
        reference: Option<String>,
    ) -> Result<(), ThreadError> {
        let (reply, response) = oneshot::channel();
        self.user_commands
            .send(UserCommand::SettleWakeKey(key, status, reference, reply))
            .await
            .map_err(|_| ThreadError::Closed)?;
        response.await.map_err(|_| ThreadError::Closed)?
    }

    /// Inspects the observation state without waiting.
    ///
    /// This is the non-blocking initial check a detached Program or a host-driven park runs
    /// first: it acknowledges the carried cursor, judges the join condition and reports the
    /// real status of every requested target.
    pub async fn initial_observation(
        &self,
        request: &ObserveRequest,
    ) -> Result<Observation, ThreadError> {
        let (reply, response) = oneshot::channel();
        self.user_commands
            .send(UserCommand::InspectObservation(
                request.clone(),
                ObservationQuery::Batch,
                CancellationToken::new(),
                reply,
            ))
            .await
            .map_err(|_| ThreadError::Closed)?;
        response.await.map_err(|_| ThreadError::Closed)?
    }

    /// Answers the join condition without waiting.
    ///
    /// This is the synchronous check a host-driven park runs before it parks: it acknowledges the
    /// carried cursor and reports whether the condition already holds. It never offers a batch.
    pub async fn check_condition(
        &self,
        request: &ObserveRequest,
    ) -> Result<ConditionStatus, ThreadError> {
        let observation = self.inspect_condition(request).await?;
        Ok(if observation.satisfied {
            ConditionStatus::Satisfied(observation.settled)
        } else {
            ConditionStatus::Pending
        })
    }

    async fn inspect_condition(
        &self,
        request: &ObserveRequest,
    ) -> Result<Observation, ThreadError> {
        let (reply, response) = oneshot::channel();
        self.user_commands
            .send(UserCommand::InspectObservation(
                request.clone(),
                ObservationQuery::Condition,
                CancellationToken::new(),
                reply,
            ))
            .await
            .map_err(|_| ThreadError::Closed)?;
        response.await.map_err(|_| ThreadError::Closed)?
    }

    /// Waits for the join condition, an actionable event, or the observation deadline.
    ///
    /// The observation never holds the owner's mailbox: it checks the owner's facts, then waits
    /// for the delivery frontier to move. Cancelling the observer ends this observation only; the
    /// work it submitted keeps running.
    pub async fn observe_join(
        &self,
        request: ObserveRequest,
        observer: CancellationToken,
    ) -> Result<Observation, ThreadError> {
        let mut updates = self.delivery.clone();
        let cancellation = observer.child_token();
        let _cancel_on_drop = cancellation.clone().drop_guard();
        let mut confirmed = format!("{}:0", self.runtime_epoch);
        loop {
            // Subscribe before the check: a fact published between the check and the wait still
            // moves the version, so the observation never loses a wakeup.
            let _ = updates.borrow_and_update();
            let (reply, response) = oneshot::channel();
            let inspection = async {
                self.user_commands
                    .send(UserCommand::InspectObservation(
                        request.clone(),
                        ObservationQuery::Batch,
                        cancellation.clone(),
                        reply,
                    ))
                    .await
                    .map_err(|_| ThreadError::Closed)?;
                response.await.map_err(|_| ThreadError::Closed)?
            };
            let deadline = request.deadline;
            let inspection = match deadline {
                Some(deadline) => {
                    tokio::select! {
                        biased;
                        _ = observer.cancelled() => return Err(ThreadError::Cancelled),
                        result = inspection => result?,
                        _ = tokio::time::sleep_until(deadline) => {
                            return Ok(self.deadline_observation(confirmed));
                        }
                    }
                }
                None => {
                    tokio::select! {
                        biased;
                        _ = observer.cancelled() => return Err(ThreadError::Cancelled),
                        result = inspection => result?,
                    }
                }
            };
            confirmed = inspection.batch.cursor.clone();
            if inspection.reason != ObservationReason::Pending {
                return Ok(inspection);
            }
            tokio::select! {
                biased;
                _ = observer.cancelled() => return Err(ThreadError::Cancelled),
                changed = updates.changed() => {
                    if changed.is_err() {
                        return Err(ThreadError::Closed);
                    }
                }
                _ = async {
                    match deadline {
                        Some(deadline) => tokio::time::sleep_until(deadline).await,
                        None => std::future::pending().await,
                    }
                } => return Ok(self.deadline_observation(confirmed)),
            }
        }
    }

    /// The answer an expired observation gives: the confirmed cursor and the deadline reason.
    fn deadline_observation(&self, confirmed: String) -> Observation {
        Observation {
            batch: external::EventBatch {
                events: Vec::new(),
                timed_out: true,
                cursor: confirmed,
                has_more: false,
            },
            settled: Vec::new(),
            satisfied: false,
            reason: ObservationReason::Deadline,
            targets: Vec::new(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn host() -> AgentHost {
        AgentHost::start_external("observe-fixture".into()).unwrap()
    }

    fn message(id: &str) -> inbox::ThreadMessage {
        inbox::ThreadMessage {
            id: id.to_owned(),
            source_id: "host".into(),
            kind: crate::context::AgentMessageKind::Report,
            payload: OpaquePayload::text("body"),
            context: Vec::new(),
        }
    }

    #[tokio::test]
    async fn a_wake_key_settles_only_when_the_host_settles_it() {
        let host = host();
        host.bind_wake_key("run-a".into()).await.unwrap();
        let request = ObserveRequest::new(JoinCondition::Any)
            .with_targets(vec![ObserveTarget::WakeKey("run-a".into())]);
        assert_eq!(
            host.check_condition(&request).await.unwrap(),
            ConditionStatus::Pending
        );
        host.settle_wake_key(
            "run-a".into(),
            task::TaskStatus::Succeeded,
            Some("report-1".into()),
        )
        .await
        .unwrap();
        let ConditionStatus::Satisfied(settled) = host.check_condition(&request).await.unwrap()
        else {
            panic!("a settled wake key must satisfy the condition");
        };
        assert_eq!(settled.len(), 1);
        assert_eq!(settled[0].status, task::TaskStatus::Succeeded);
        assert_eq!(settled[0].reference.as_deref(), Some("report-1"));

        // A repeated settlement settles nothing twice, so a late terminal record cannot
        // release the target a second time.
        host.settle_wake_key("run-a".into(), task::TaskStatus::Failed, None)
            .await
            .unwrap();
        let ConditionStatus::Satisfied(settled) = host.check_condition(&request).await.unwrap()
        else {
            panic!("the first settlement stays the fact");
        };
        assert_eq!(settled[0].status, task::TaskStatus::Succeeded);
        host.close().await.unwrap();
    }

    #[tokio::test]
    async fn an_unbound_wake_key_is_refused() {
        let host = host();
        assert!(matches!(
            host.settle_wake_key("ghost".into(), task::TaskStatus::Succeeded, None)
                .await,
            Err(ThreadError::UnknownWakeKey { .. })
        ));
        host.close().await.unwrap();
    }

    #[tokio::test]
    async fn an_unknown_target_is_refused_instead_of_waited_for() {
        let host = host();
        let request = ObserveRequest::new(JoinCondition::Any)
            .with_targets(vec![ObserveTarget::WakeKey("never-bound".into())]);
        assert!(matches!(
            host.check_condition(&request).await,
            Err(ThreadError::UnknownObservationTarget { .. })
        ));
        let unknown_task = ObserveRequest::new(JoinCondition::Any)
            .with_targets(vec![ObserveTarget::Program("task:never".into())]);
        assert!(matches!(
            host.check_condition(&unknown_task).await,
            Err(ThreadError::UnknownObservationTarget { .. })
        ));
        host.close().await.unwrap();
    }

    #[tokio::test]
    async fn an_all_request_waits_for_every_target() {
        let host = host();
        host.bind_wake_key("a".into()).await.unwrap();
        host.bind_wake_key("b".into()).await.unwrap();
        let all = ObserveRequest::new(JoinCondition::All).with_targets(vec![
            ObserveTarget::WakeKey("a".into()),
            ObserveTarget::WakeKey("b".into()),
        ]);
        host.settle_wake_key("a".into(), task::TaskStatus::Succeeded, None)
            .await
            .unwrap();
        assert_eq!(
            host.check_condition(&all).await.unwrap(),
            ConditionStatus::Pending
        );
        host.settle_wake_key("b".into(), task::TaskStatus::Succeeded, None)
            .await
            .unwrap();
        let ConditionStatus::Satisfied(settled) = host.check_condition(&all).await.unwrap() else {
            panic!("every settled target satisfies an all join");
        };
        assert_eq!(settled.len(), 2);
        host.close().await.unwrap();
    }

    #[tokio::test]
    async fn a_failed_target_breaks_an_all_join() {
        let host = host();
        host.bind_wake_key("a".into()).await.unwrap();
        host.bind_wake_key("b".into()).await.unwrap();
        let all = ObserveRequest::new(JoinCondition::All).with_targets(vec![
            ObserveTarget::WakeKey("a".into()),
            ObserveTarget::WakeKey("b".into()),
        ]);
        host.settle_wake_key("a".into(), task::TaskStatus::Failed, None)
            .await
            .unwrap();
        let observation = host.initial_observation(&all).await.unwrap();
        assert_eq!(observation.reason, ObservationReason::Actionable);
        assert!(!observation.satisfied);
        host.close().await.unwrap();
    }

    #[tokio::test]
    async fn an_all_request_without_targets_is_refused() {
        let host = host();
        assert!(matches!(
            host.check_condition(&ObserveRequest::new(JoinCondition::All))
                .await,
            Err(ThreadError::InvalidJoinCondition)
        ));
        host.close().await.unwrap();
    }

    #[tokio::test]
    async fn a_condition_check_leaves_no_offered_batch() {
        let host = host();
        host.bind_wake_key("pending".into()).await.unwrap();
        host.send_message(message("m-1")).await.unwrap();
        let request = ObserveRequest::new(JoinCondition::Any)
            .with_targets(vec![ObserveTarget::WakeKey("pending".into())]);
        assert_eq!(
            host.check_condition(&request).await.unwrap(),
            ConditionStatus::Pending
        );
        // The check created no batch, so the message is still offered by the next read.
        let batch = host
            .observe_next_event(
                None,
                Instant::now() + Duration::from_secs(5),
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert_eq!(batch.events.len(), 1);
        assert_eq!(batch.events[0]["messageId"], "m-1");
        host.close().await.unwrap();
    }

    #[tokio::test]
    async fn an_offered_batch_is_replayed_before_the_condition() {
        let host = host();
        host.send_message(message("m-2")).await.unwrap();
        let request = ObserveRequest::new(JoinCondition::Any);
        let first = host.initial_observation(&request).await.unwrap();
        assert_eq!(first.batch.events.len(), 1);
        let second = host.initial_observation(&request).await.unwrap();
        assert_eq!(second.batch.cursor, first.batch.cursor);
        assert_eq!(second.batch.events, first.batch.events);
        assert_eq!(second.reason, ObservationReason::Replay);
        host.close().await.unwrap();
    }

    #[tokio::test]
    async fn an_observation_without_a_source_is_idle_instead_of_waiting() {
        let host = host();
        let observation = host
            .initial_observation(&ObserveRequest::new(JoinCondition::Any))
            .await
            .unwrap();
        assert_eq!(observation.reason, ObservationReason::Idle);
        host.close().await.unwrap();
    }

    #[tokio::test]
    async fn a_repeated_check_does_not_acknowledge_the_same_cursor_twice() {
        let host = host();
        host.send_message(message("m-3")).await.unwrap();
        let first = host
            .initial_observation(&ObserveRequest::new(JoinCondition::Any))
            .await
            .unwrap();
        assert_eq!(first.batch.events.len(), 1);
        let carried =
            ObserveRequest::new(JoinCondition::Any).with_cursor(Some(first.batch.cursor.clone()));
        // The carried cursor acknowledges the offered batch, so it is consumed and the
        // confirmed batch is never generated again.
        let second = host.initial_observation(&carried).await.unwrap();
        assert!(second.batch.events.is_empty());
        assert_eq!(second.batch.cursor, first.batch.cursor);
        // The same cursor again is an idempotent repeat, not a second acknowledgement.
        let third = host.initial_observation(&carried).await.unwrap();
        assert!(third.batch.events.is_empty());
        assert_eq!(third.batch.cursor, first.batch.cursor);
        host.close().await.unwrap();
    }

    #[tokio::test]
    async fn an_observation_waits_for_its_target_and_wakes_once() {
        let host = host();
        host.bind_wake_key("run".into()).await.unwrap();
        let request = ObserveRequest::new(JoinCondition::Any)
            .with_targets(vec![ObserveTarget::WakeKey("run".into())]);
        let waiting = {
            let host = host.clone();
            let request = request.clone();
            tokio::spawn(async move { host.observe_join(request, CancellationToken::new()).await })
        };
        host.settle_wake_key("run".into(), task::TaskStatus::Succeeded, None)
            .await
            .unwrap();
        let observation = waiting.await.unwrap().unwrap();
        assert!(observation.satisfied);
        assert_eq!(observation.settled.len(), 1);
        assert_eq!(observation.reason, ObservationReason::Condition);
        host.close().await.unwrap();
    }

    #[tokio::test]
    async fn an_ordinary_report_accumulates_and_an_actionable_one_breaks_the_gate() {
        let host = host();
        host.bind_wake_key("target".into()).await.unwrap();
        let request = ObserveRequest::new(JoinCondition::All)
            .with_targets(vec![ObserveTarget::WakeKey("target".into())]);
        // A report that asks for no decision only accumulates.
        host.publish_external_report(message("report-1"), Vec::new(), false)
            .await
            .unwrap();
        let observation = host.initial_observation(&request).await.unwrap();
        assert_eq!(observation.reason, ObservationReason::Pending);
        assert!(observation.batch.events.is_empty());
        // A report that asks for a decision breaks the gate.
        host.publish_external_report(message("report-2"), Vec::new(), true)
            .await
            .unwrap();
        let observation = host.initial_observation(&request).await.unwrap();
        assert_eq!(observation.reason, ObservationReason::Actionable);
        host.close().await.unwrap();
    }

    #[tokio::test]
    async fn a_report_may_settle_a_key_before_the_host_binds_it() {
        let host = host();
        let settlement = SettledTarget {
            target: ObserveTarget::WakeKey("fast".into()),
            status: task::TaskStatus::Succeeded,
            reference: Some("report-fast".into()),
        };
        host.publish_external_report(message("report-3"), vec![settlement], false)
            .await
            .unwrap();
        // The report alone does not authorize the key.
        let request = ObserveRequest::new(JoinCondition::Any)
            .with_targets(vec![ObserveTarget::WakeKey("fast".into())]);
        assert!(matches!(
            host.check_condition(&request).await,
            Err(ThreadError::UnknownObservationTarget { .. })
        ));
        // The binding adopts the settlement that arrived first.
        host.bind_wake_key("fast".into()).await.unwrap();
        let ConditionStatus::Satisfied(settled) = host.check_condition(&request).await.unwrap()
        else {
            panic!("the binding adopts the earlier settlement");
        };
        assert_eq!(settled[0].reference.as_deref(), Some("report-fast"));
        host.close().await.unwrap();
    }

    #[tokio::test]
    async fn a_publication_without_a_new_fact_does_not_move_the_frontier() {
        let host = host();
        let before = host.subscribe_delivery().version();
        host.send_message(message("quiet")).await.unwrap();
        let after_admission = host.subscribe_delivery().version();
        assert!(
            after_admission > before,
            "a reliable Inbox fact moves the delivery frontier"
        );
        // Ten thousand further publications carry no new fact, so the frontier stays where the
        // admission left it and no observer is woken by them.
        for _ in 0..10_000 {
            host.send_message(message("quiet")).await.unwrap();
        }
        assert_eq!(host.subscribe_delivery().version(), after_admission);
        host.close().await.unwrap();
    }
}
