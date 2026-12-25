//! One typed observation primitive: a join condition over precise targets, and a
//! notification-only delivery frontier that only moves on facts another observer can see.
//!
//! The owner keeps every observation fact. A host observes by naming precise targets, never by
//! parsing a report body and never by guessing a member identity. A target is a task this owner
//! admitted and may observe on its own, or an opaque key the host bound to one precise fact.
use super::*;
use serde::{Deserialize, Serialize};
use tokio::time::Instant;

/// The largest number of host-bound wake keys this owner keeps.
///
/// The registry rotates: a settled or not yet bound key is released before a live one, so a long
/// session keeps running instead of filling up with the keys of already finished runs.
const MAX_WAKE_KEYS: usize = 1024;
/// The largest number of actionable Inbox sequences this owner remembers.
const MAX_ACTIONABLE_SEQUENCES: usize = 1024;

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
    /// A task of this owner that the host may observe on its own.
    ///
    /// The owner resolves the kind itself: only a top-level Program and an independently
    /// observable Process qualify, and only for this owner's own incarnation. A host therefore
    /// never has to read a snapshot to learn the kind of a task it already named.
    Task(String),
    /// An opaque key the host bound to one precise external fact.
    WakeKey(String),
}

impl ObserveTarget {
    /// The owner's internal identity of this target.
    pub(super) fn identity(&self) -> String {
        match self {
            Self::Task(id) => format!("task:{id}"),
            Self::WakeKey(key) => format!("key:{key}"),
        }
    }

    fn is_valid(&self) -> bool {
        match self {
            Self::Task(id) => !id.is_empty() && id.len() <= 512,
            Self::WakeKey(key) => !key.is_empty() && key.len() <= 512,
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
    /// An actionable event ended the observation: a real interaction, a failure or an explicit
    /// wake source.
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

/// The outcome of one observation.
#[derive(Debug)]
pub struct Observation {
    /// The bounded batch this observation delivered. It is empty when nothing was deliverable.
    pub batch: external::EventBatch,
    /// The settled targets of the requested set, in request order.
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

    /// Hands the underlying receiver to a host that already owns one notification channel.
    ///
    /// A single park driver can then wait on the owner's frontier without a bridging task and
    /// without a second subscription.
    pub fn into_watch(self) -> watch::Receiver<u64> {
        self.updates
    }
}

/// One host-bound opaque wake key.
#[derive(Debug, Clone)]
pub(super) struct WakeKeyState {
    /// Whether the host bound this key to this owner.
    pub(super) bound: bool,
    /// The host's precise settlement, once it reported one.
    pub(super) settled: Option<(task::TaskStatus, Option<String>)>,
    /// The registration order, so the registry can release the oldest evictable key.
    pub(super) order: u64,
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
        if let Some(sequence) = previous {
            // The same body was already published. It settles nothing twice, marks nothing
            // again and moves no frontier, so a repeated report is a no-op receipt.
            return Ok(sequence);
        }
        let wake_update = (!settlements.is_empty())
            .then(|| self.prepare_wake_settlements(settlements))
            .transpose()?;
        let mut candidate = self.state.clone();
        let sequence = inbox::admit_message(&mut candidate, message)?;
        let original = std::mem::replace(&mut self.state, candidate);
        // Publish only this mutation's effect. Repairs to old output are not
        // part of this transaction and cannot retroactively fail its receipt.
        if let Err(error) = self.publish_primary() {
            self.state = original;
            return Err(error);
        }
        if let Some((keys, order)) = wake_update {
            self.wake_keys = keys;
            self.wake_key_order = order;
        }
        if actionable {
            self.remember_actionable(sequence);
        }
        self.publish_snapshot();
        // A reliable Inbox fact is published, so the delivery frontier moves.
        self.bump_delivery();
        Ok(sequence)
    }

    /// Remembers that one Inbox message asks for an immediate decision.
    fn remember_actionable(&mut self, sequence: u64) {
        self.actionable_sequences.insert(sequence);
        while self.actionable_sequences.len() > MAX_ACTIONABLE_SEQUENCES {
            let oldest = self
                .actionable_sequences
                .iter()
                .next()
                .copied()
                .expect("the set is not empty");
            self.actionable_sequences.remove(&oldest);
        }
    }

    /// Drops the actionable sequences of messages the owner already consumed.
    pub(super) fn forget_consumed_actionable(&mut self, consumed: u64) {
        self.actionable_sequences
            .retain(|sequence| *sequence > consumed);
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
        if let Some(state) = self.wake_keys.get_mut(key) {
            if state.bound {
                return Ok(());
            }
            state.bound = true;
            self.bump_delivery();
            return Ok(());
        }
        if !self.evict_wake_key() {
            return Err(ThreadError::WakeKeyCapacity);
        }
        let order = self.next_wake_key_order();
        self.wake_keys.insert(
            key.to_owned(),
            WakeKeyState {
                bound: true,
                settled: None,
                order,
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

    /// The registration order of the next wake key.
    fn next_wake_key_order(&mut self) -> u64 {
        self.wake_key_order += 1;
        self.wake_key_order
    }

    /// Makes room for one more wake key without dropping a live one.
    ///
    /// A settled key or a key the host has not bound yet is released first, so a long session
    /// keeps running instead of filling up with the keys of already finished runs. When every
    /// key is live, the registry refuses the new one instead of growing without bound.
    fn evict_wake_key(&mut self) -> bool {
        if self.wake_keys.len() < MAX_WAKE_KEYS {
            return true;
        }
        let evictable = self
            .wake_keys
            .iter()
            .filter(|(_, state)| !state.bound || state.settled.is_some())
            .min_by_key(|(_, state)| state.order)
            .map(|(key, _)| key.clone());
        match evictable {
            Some(key) => {
                self.wake_keys.remove(&key);
                true
            }
            None => false,
        }
    }

    /// Stages the bounded key changes without exposing a partial settlement.
    fn prepare_wake_settlements(
        &self,
        settlements: Vec<SettledTarget>,
    ) -> Result<(std::collections::BTreeMap<String, WakeKeyState>, u64), ThreadError> {
        let mut protecting = std::collections::BTreeSet::new();
        for settlement in &settlements {
            let ObserveTarget::WakeKey(key) = &settlement.target else {
                return Err(ThreadError::InvalidIdentity);
            };
            if !settlement.target.is_valid()
                || !settlement.status.is_terminal()
                || settlement
                    .reference
                    .as_ref()
                    .is_some_and(|value| value.len() > 512)
                || !protecting.insert(key.clone())
            {
                return Err(ThreadError::InvalidIdentity);
            }
        }
        let mut keys = self.wake_keys.clone();
        let mut order = self.wake_key_order;
        for settlement in settlements {
            let ObserveTarget::WakeKey(key) = settlement.target else {
                unreachable!("targets were checked before staging");
            };
            if !keys.contains_key(&key) && keys.len() == MAX_WAKE_KEYS {
                let evicted = keys
                    .iter()
                    .filter(|(key, state)| {
                        !protecting.contains(*key) && (!state.bound || state.settled.is_some())
                    })
                    .min_by_key(|(_, state)| state.order)
                    .map(|(key, _)| key.clone())
                    .ok_or(ThreadError::WakeKeyCapacity)?;
                keys.remove(&evicted);
            }
            let state = keys.entry(key).or_insert_with(|| {
                order = order.saturating_add(1);
                WakeKeyState {
                    bound: false,
                    settled: None,
                    order,
                }
            });
            if state.settled.is_none() {
                state.settled = Some((settlement.status, settlement.reference));
            }
        }
        Ok((keys, order))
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

    /// The owner's own record for one task, when it still holds one.
    fn task_record(&self, id: &str) -> Option<task::TaskRecord> {
        if let Some(record) = self.state.tasks.get(id) {
            return Some(record.clone());
        }
        if let Some(record) = self
            .state
            .terminal_tasks
            .iter()
            .find(|record| record.id == id)
        {
            return Some(record.clone());
        }
        self.completed_tasks
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(id)
            .map(|fact| fact.task)
    }

    /// Whether the host may observe one task of this owner on its own.
    ///
    /// Only a task of this owner's own incarnation qualifies, and only when it is a top-level
    /// Program or an independently observable Process. A nested tool task, a task that a Program
    /// owns and a task of an earlier incarnation are not the host's to observe.
    fn is_observable_task(&self, record: &task::TaskRecord) -> bool {
        record.external_epoch == Some(self.runtime_epoch)
            && match record.kind {
                task::TaskKind::Program => record.origin_program_id.is_none(),
                // A spawned Process is independently owned by the Thread. Its
                // origin Program is attribution, not an ownership boundary.
                task::TaskKind::Process => {
                    matches!(record.lifetime_owner, task::LifetimeOwner::Thread)
                }
                _ => false,
            }
    }

    /// The owner's own settlement fact for one target, when it holds one.
    ///
    /// A task settles only when its terminal delivery was committed, so a terminal status on its
    /// own never counts as a published settlement.
    fn settled_target(&self, target: &ObserveTarget) -> Option<SettledTarget> {
        let ObserveTarget::Task(id) = target else {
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
        match target {
            ObserveTarget::Task(id) => self.task_record(id).map(|record| record.status),
            ObserveTarget::WakeKey(key) => self
                .wake_keys
                .get(key)
                .and_then(|state| state.settled.as_ref().map(|(status, _)| *status)),
        }
    }

    /// Whether the owner can still prove that one target exists.
    fn knows_target(&self, target: &ObserveTarget) -> bool {
        match target {
            ObserveTarget::WakeKey(key) => self.wake_keys.get(key).is_some_and(|state| state.bound),
            ObserveTarget::Task(id) => self
                .task_record(id)
                .is_some_and(|record| self.is_observable_task(&record)),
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
        self.validate_observation_targets(request)?;
        let mut settled = Vec::new();
        let mut states = Vec::new();
        for target in &request.targets {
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

    /// Checks that every requested target is one this owner can observe.
    fn validate_observation_targets(&self, request: &ObserveRequest) -> Result<(), ThreadError> {
        if request.targets.is_empty() {
            if request.condition == JoinCondition::All {
                return Err(ThreadError::InvalidJoinCondition);
            }
            return Ok(());
        }
        for target in &request.targets {
            if !target.is_valid() {
                return Err(ThreadError::InvalidIdentity);
            }
            if !self.knows_target(target) {
                return Err(ThreadError::UnknownObservationTarget {
                    target: target.identity(),
                });
            }
        }
        Ok(())
    }

    /// Whether one pending Inbox record must break a join that waits for specific targets.
    ///
    /// A target's own terminal record is the condition, not a break, and an unrelated Program
    /// only accumulates: it never interrupts another observation. An explicit wake source and
    /// the messages the host marked actionable do break the gate. The implicit idle reminder
    /// remains observable, but it is not an explicit wake request for an All join.
    fn breaks_gate(&self, condition: JoinCondition) -> bool {
        for (record, deliver) in inbox::pending_delivery(&self.state, None) {
            if !deliver {
                continue;
            }
            if record.is_task_completion() {
                // A completion is the condition of its own target; any other completion only
                // accumulates until the gate opens.
                continue;
            }
            if record.is_program_tick() {
                if condition == JoinCondition::Any
                    || self
                        .program_clocks
                        .get(&record.message.source_id)
                        .is_some_and(|clock| {
                            matches!(
                                clock.wake,
                                crate::control::ProgramWake::Idle(_)
                                    | crate::control::ProgramWake::Periodic(_)
                            )
                        })
                {
                    return true;
                }
                continue;
            }
            if self.actionable_sequences.contains(&record.sequence) {
                return true;
            }
        }
        false
    }

    /// Whether the owner still holds a source this observation could wait for.
    fn has_relevant_source(&self) -> bool {
        if self.has_deliverable_pending() {
            return true;
        }
        // A Program whose terminal status is committed but whose terminal delivery is not
        // published yet still owes the observer an event.
        if self.state.tasks.values().any(|task| {
            task.kind == task::TaskKind::Program
                && (!task.status.is_terminal() || !self.published_settlement(&task.id))
        }) {
            return true;
        }
        self.ephemeral_wake_timer.is_some()
            || self.wake_registry.has_active()
            || self
                .wake_keys
                .values()
                .any(|state| state.bound && state.settled.is_none())
    }

    /// Whether the owner already published the terminal delivery of one task.
    fn published_settlement(&self, id: &str) -> bool {
        self.completed_tasks
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(id)
            .is_some_and(|fact| fact.delivery.is_some())
    }

    /// Answers one observation request in a single owner cut.
    ///
    /// `query` decides whether the answer may create an offered batch. A condition check never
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
        // batch, so it never advances the watermark either.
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
        // The request is judged before anything moves: an illegal target or cursor never
        // publishes a pending tick, never consumes an offered batch and never acknowledges
        // anything.
        self.validate_observation_targets(request)?;
        self.validate_observation_cursor(request.cursor.as_deref())?;
        // Only now may the owner publish the facts it already holds.
        self.prepare_inbox_delivery()?;
        let (settled, targets) = self.condition_status(request)?;
        let confirmed = self.acknowledge_observation_cursor(request.cursor.as_deref())?;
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
        let gate = !request.targets.is_empty() && self.breaks_gate(request.condition);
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
        if query == ObservationQuery::Condition || reason == ObservationReason::Pending {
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

impl AgentHost {
    /// Subscribes to the notification-only delivery frontier.
    ///
    /// A fresh subscription starts at the current frontier, not at the cursor of the
    /// shared handle. Subscribe before reading the owner's facts: the initial read covers
    /// past changes, and any newer change remains pending even if it arrives during the read.
    pub fn subscribe_delivery(&self) -> DeliverySubscription {
        let mut updates = self.delivery.clone();
        let _ = updates.borrow_and_update();
        DeliverySubscription { updates }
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
        self.commands
            .send(
                (UserCommand::PublishExternalReport(message, settlements, actionable, reply))
                    .into(),
            )
            .map_err(|_| ThreadError::Closed)?;
        response.await.map_err(|_| ThreadError::Closed)?
    }

    /// Binds one opaque wake key to this owner.
    pub async fn bind_wake_key(&self, key: String) -> Result<(), ThreadError> {
        let (reply, response) = oneshot::channel();
        self.commands
            .send((UserCommand::BindWakeKey(key, reply)).into())
            .map_err(|_| ThreadError::Closed)?;
        response.await.map_err(|_| ThreadError::Closed)?
    }

    /// Releases one wake key the host no longer observes.
    pub async fn release_wake_key(&self, key: String) -> Result<(), ThreadError> {
        let (reply, response) = oneshot::channel();
        self.commands
            .send((UserCommand::ReleaseWakeKey(key, reply)).into())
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
        self.commands
            .send((UserCommand::SettleWakeKey(key, status, reference, reply)).into())
            .map_err(|_| ThreadError::Closed)?;
        response.await.map_err(|_| ThreadError::Closed)?
    }

    /// Runs one observation round against the owner.
    ///
    /// This is the single entry every observation goes through. It acknowledges the carried
    /// cursor, judges the join condition and reports the real status of every requested target.
    /// The caller can cancel it while the owner's mailbox is busy: the command carries the
    /// cancellation, so the owner refuses it instead of acknowledging anything.
    pub async fn observe_once(
        &self,
        request: ObserveRequest,
        query: ObservationQuery,
        observer: CancellationToken,
    ) -> Result<Observation, ThreadError> {
        let cancellation = observer.child_token();
        let _cancel_on_drop = cancellation.clone().drop_guard();
        let (reply, response) = oneshot::channel();
        let send = async {
            if observer.is_cancelled() {
                return Err(ThreadError::Cancelled);
            }
            if request
                .deadline
                .is_some_and(|deadline| deadline <= tokio::time::Instant::now())
            {
                return Err(ThreadError::EventObservationTimeout);
            }
            self.commands
                .send(
                    (UserCommand::InspectObservation(
                        request.clone(),
                        query,
                        cancellation.clone(),
                        reply,
                    ))
                    .into(),
                )
                .map_err(|_| ThreadError::Closed)?;
            response.await.map_err(|_| ThreadError::Closed)?
        };
        let deadline = request.deadline;
        match deadline {
            Some(deadline) => {
                tokio::select! {
                    biased;
                    _ = observer.cancelled() => {
                        cancellation.cancel();
                        Err(ThreadError::Cancelled)
                    }
                    result = send => result,
                    _ = tokio::time::sleep_until(deadline) => {
                        // The deadline reached the owner's mailbox before it answered, so this
                        // observation holds no confirmed watermark of its own.
                        cancellation.cancel();
                        Err(ThreadError::EventObservationTimeout)
                    }
                }
            }
            None => {
                tokio::select! {
                    biased;
                    _ = observer.cancelled() => {
                        cancellation.cancel();
                        Err(ThreadError::Cancelled)
                    }
                    result = send => result,
                }
            }
        }
    }

    /// Inspects the observation state without waiting.
    ///
    /// This is the non-blocking initial check a detached Program or a host-driven park runs
    /// first. It is a thin delegate to [`AgentHost::observe_once`].
    pub async fn initial_observation(
        &self,
        request: &ObserveRequest,
    ) -> Result<Observation, ThreadError> {
        self.observe_once(
            request.clone(),
            ObservationQuery::Batch,
            CancellationToken::new(),
        )
        .await
    }

    /// Answers the join condition without waiting.
    ///
    /// The answer carries the reason, so a park sees an actionable event or a replayed batch
    /// instead of a bare "still pending". It is a thin delegate to
    /// [`AgentHost::observe_once`].
    pub async fn check_condition(
        &self,
        request: &ObserveRequest,
    ) -> Result<Observation, ThreadError> {
        self.observe_once(
            request.clone(),
            ObservationQuery::Condition,
            CancellationToken::new(),
        )
        .await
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
        self.observation_loop(request, observer).await
    }

    /// Waits for the next deliverable batch.
    ///
    /// This is the legacy entry point and a thin delegate to the shared observation loop: it
    /// carries the same cursor, deadline and cancellation contract, so the owner keeps exactly
    /// one observation implementation.
    pub async fn observe_next_event(
        &self,
        cursor: Option<String>,
        deadline: Instant,
        observer: CancellationToken,
    ) -> Result<external::EventBatch, ThreadError> {
        let request = ObserveRequest::new(JoinCondition::Any)
            .with_cursor(cursor)
            .with_deadline(Some(deadline));
        let observation = self.observation_loop(request, observer).await?;
        let mut batch = observation.batch;
        // The legacy contract reports "this read delivered no events", so an empty page keeps
        // its timed-out marker whether the observation concluded idle or ran out of time.
        if batch.events.is_empty() {
            batch.events.clear();
            batch.timed_out = true;
        }
        Ok(batch)
    }

    /// The shared observation loop: one owner round, then a wait for the next delivery fact.
    async fn observation_loop(
        &self,
        mut request: ObserveRequest,
        observer: CancellationToken,
    ) -> Result<Observation, ThreadError> {
        let mut updates = self.delivery.clone();
        let mut confirmed = None;
        loop {
            // Subscribe before the check: a fact published between the check and the wait still
            // moves the version, so the observation never loses a wakeup.
            let _ = updates.borrow_and_update();
            // An observation whose deadline already passed holds no confirmed watermark of its
            // own, so it never reaches the owner's mailbox: it reports the timeout instead of
            // inventing one. A cancelled observer still ends the observation as cancelled.
            if confirmed.is_none()
                && !observer.is_cancelled()
                && request
                    .deadline
                    .is_some_and(|deadline| Instant::now() >= deadline)
            {
                return Err(ThreadError::EventObservationTimeout);
            }
            let observation = self
                .observe_once(
                    request.clone(),
                    ObservationQuery::Batch,
                    observer.child_token(),
                )
                .await;
            match observation {
                Err(ThreadError::EventObservationTimeout)
                | Ok(Observation {
                    reason: ObservationReason::Deadline,
                    ..
                }) if confirmed.is_some() => {
                    return Ok(as_deadline(confirmed.expect("confirmed owner cut")));
                }
                Ok(observation) if observation.reason == ObservationReason::Pending => {
                    confirmed = Some(observation);
                    // This call's ACK has already linearized. A future check observes the
                    // shared frontier without resubmitting an older ACK.
                    request.cursor = None;
                }
                result => return result,
            }
            tokio::select! {
                biased;
                () = observer.cancelled() => return Err(ThreadError::Cancelled),
                changed = updates.changed() => {
                    if changed.is_err() {
                        return Err(ThreadError::Closed);
                    }
                }
                () = async {
                    match request.deadline {
                        Some(deadline) => tokio::time::sleep_until(deadline).await,
                        None => std::future::pending().await,
                    }
                } => return Ok(as_deadline(confirmed.expect("confirmed owner cut"))),
            }
        }
    }
}

fn as_deadline(mut observation: Observation) -> Observation {
    // Preserve the last authoritative cut, not a guessed cursor or status.
    observation.reason = ObservationReason::Deadline;
    observation.batch.timed_out = true;
    observation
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

    fn user_command(command: OwnerCommand) -> UserCommand {
        let OwnerCommand::User(command) = command else {
            panic!("expected a host control command");
        };
        *command
    }

    async fn next_command(inbox: &mut command_queue::CommandInbox) -> Option<OwnerCommand> {
        inbox.wait_ready().await;
        try_next_command(inbox)
    }

    /// Takes the pending batch and returns its command in FIFO order.
    ///
    /// The fixture owner only ever has one command in flight, so a batch that holds more than one
    /// command fails the test instead of silently dropping the rest: a dropped command would hide
    /// exactly the receipts and resource cleanups these tests exist to observe.
    fn try_next_command(inbox: &mut command_queue::CommandInbox) -> Option<OwnerCommand> {
        let mut taken = Vec::new();
        inbox.take_all(&mut taken);
        assert!(
            taken.len() <= 1,
            "the fixture owner must see one command at a time, but {} are pending",
            taken.len()
        );
        taken.pop()
    }

    /// Builds a host whose owner mailbox, snapshot publication and delivery frontier are driven
    /// manually, so a test can observe every request the observation loop sends without any
    /// scheduling guess.
    fn detached_host(
        name: &str,
    ) -> (
        AgentHost,
        Arc<ThreadSnapshot>,
        tokio::sync::watch::Sender<super::super::subscription::OwnerPublication>,
        tokio::sync::watch::Sender<u64>,
        command_queue::CommandInbox,
    ) {
        let mut host = AgentHost::start_external(name.into()).unwrap();
        let snapshot = Arc::new(host.snapshot());
        let (publications, snapshots) =
            tokio::sync::watch::channel(super::super::subscription::OwnerPublication {
                snapshot: snapshot.clone(),
                binding: None,
            });
        let (deliveries, delivery) = tokio::sync::watch::channel(0u64);
        let (sender, commands) = command_queue::new();
        host.snapshots = snapshots;
        host.delivery = delivery;
        host.commands = sender;
        (host, snapshot, publications, deliveries, commands)
    }

    fn mock_observation(
        reason: ObservationReason,
        satisfied: bool,
        events: Vec<serde_json::Value>,
    ) -> Observation {
        Observation {
            batch: external::EventBatch {
                events,
                timed_out: false,
                cursor: "confirmed".into(),
                has_more: false,
            },
            settled: Vec::new(),
            satisfied,
            reason,
            targets: Vec::new(),
        }
    }

    #[tokio::test]
    async fn a_wake_key_settles_only_when_the_host_settles_it() {
        let host = host();
        host.bind_wake_key("run-a".into()).await.unwrap();
        let request = ObserveRequest::new(JoinCondition::Any)
            .with_targets(vec![ObserveTarget::WakeKey("run-a".into())]);
        assert_eq!(
            host.check_condition(&request).await.unwrap().reason,
            ObservationReason::Pending
        );
        host.settle_wake_key(
            "run-a".into(),
            task::TaskStatus::Succeeded,
            Some("report-1".into()),
        )
        .await
        .unwrap();
        let observation = host.check_condition(&request).await.unwrap();
        assert!(observation.satisfied);
        assert_eq!(observation.settled.len(), 1);
        assert_eq!(observation.settled[0].status, task::TaskStatus::Succeeded);
        assert_eq!(
            observation.settled[0].reference.as_deref(),
            Some("report-1")
        );

        // A repeated settlement settles nothing twice, so a late terminal record cannot
        // release the target a second time.
        host.settle_wake_key("run-a".into(), task::TaskStatus::Failed, None)
            .await
            .unwrap();
        let observation = host.check_condition(&request).await.unwrap();
        assert_eq!(observation.settled[0].status, task::TaskStatus::Succeeded);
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
            .with_targets(vec![ObserveTarget::Task("task:never".into())]);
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
            host.check_condition(&all).await.unwrap().reason,
            ObservationReason::Pending
        );
        host.settle_wake_key("b".into(), task::TaskStatus::Succeeded, None)
            .await
            .unwrap();
        let observation = host.check_condition(&all).await.unwrap();
        assert!(observation.satisfied);
        assert_eq!(observation.settled.len(), 2);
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
            host.check_condition(&request).await.unwrap().reason,
            ObservationReason::Pending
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
        let observation = host.check_condition(&request).await.unwrap();
        assert!(observation.satisfied);
        assert_eq!(
            observation.settled[0].reference.as_deref(),
            Some("report-fast")
        );
        host.close().await.unwrap();
    }

    #[tokio::test]
    async fn an_illegal_target_never_consumes_an_offered_batch() {
        let host = host();
        host.send_message(message("m-4")).await.unwrap();
        let offered = host
            .initial_observation(&ObserveRequest::new(JoinCondition::Any))
            .await
            .unwrap();
        assert_eq!(offered.batch.events.len(), 1);
        // A request the owner cannot admit is refused before it acknowledges anything, so the
        // offered batch stays untouched for the caller that may read it.
        let illegal = ObserveRequest::new(JoinCondition::Any)
            .with_targets(vec![ObserveTarget::Task("task:never-admitted".into())])
            .with_cursor(Some(offered.batch.cursor.clone()));
        assert!(matches!(
            host.initial_observation(&illegal).await,
            Err(ThreadError::UnknownObservationTarget { .. })
        ));
        let before = host.subscribe_delivery().version();
        let invalid_cursor =
            ObserveRequest::new(JoinCondition::Any).with_cursor(Some("not-a-real-cursor".into()));
        assert!(host.initial_observation(&invalid_cursor).await.is_err());
        assert_eq!(host.subscribe_delivery().version(), before);
        let replay = host
            .initial_observation(&ObserveRequest::new(JoinCondition::Any))
            .await
            .unwrap();
        assert_eq!(replay.batch.cursor, offered.batch.cursor);
        assert_eq!(replay.batch.events, offered.batch.events);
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
    async fn a_publication_without_a_new_fact_does_not_move_the_frontier() {
        let host = host();
        let before = host.subscribe_delivery().version();
        host.send_message(message("quiet")).await.unwrap();
        let after_admission = host.subscribe_delivery().version();
        assert!(
            after_admission > before,
            "a reliable Inbox fact moves the delivery frontier"
        );
        // Further publications carry no new fact, so the frontier stays where the
        // admission left it and no observer is woken by them.
        for _ in 0..3 {
            host.send_message(message("quiet")).await.unwrap();
        }
        assert_eq!(host.subscribe_delivery().version(), after_admission);
        host.close().await.unwrap();
    }

    #[tokio::test]
    async fn a_full_wake_key_registry_refuses_a_new_key_instead_of_growing() {
        let host = host();
        for index in 0..1024 {
            host.bind_wake_key(format!("key-{index}")).await.unwrap();
        }
        let settlement = || SettledTarget {
            target: ObserveTarget::WakeKey("overflow".into()),
            status: task::TaskStatus::Succeeded,
            reference: None,
        };
        // Even if an early settlement is valid, overflow later in the same
        // report cannot leave that earlier target settled or wake observers.
        let before = host.subscribe_delivery().version();
        let existing = ObserveTarget::WakeKey("key-1".into());
        let valid = SettledTarget {
            target: existing.clone(),
            status: task::TaskStatus::Succeeded,
            reference: None,
        };
        assert!(matches!(
            host.publish_external_report(message("overflow"), vec![valid, settlement()], true)
                .await,
            Err(ThreadError::WakeKeyCapacity)
        ));
        assert_eq!(host.subscribe_delivery().version(), before);
        let check = host
            .check_condition(&ObserveRequest::new(JoinCondition::All).with_targets(vec![existing]))
            .await
            .unwrap();
        assert_eq!(check.reason, ObservationReason::Pending);
        // Releasing a key the host no longer observes makes room again.
        host.release_wake_key("key-0".into()).await.unwrap();
        host.publish_external_report(message("overflow"), vec![settlement()], false)
            .await
            .unwrap();
        host.close().await.unwrap();
    }

    #[tokio::test]
    async fn a_conflicting_or_replayed_report_cannot_smuggle_a_new_settlement() {
        let host = host();
        host.bind_wake_key("waiting".into()).await.unwrap();
        let original = message("identity");
        host.publish_external_report(original.clone(), Vec::new(), false)
            .await
            .unwrap();
        let before = host.subscribe_delivery().version();
        let settlement = SettledTarget {
            target: ObserveTarget::WakeKey("waiting".into()),
            status: task::TaskStatus::Succeeded,
            reference: Some("identity".into()),
        };
        let mut conflict = original.clone();
        conflict.payload = OpaquePayload::text("other body");
        assert!(
            host.publish_external_report(conflict, vec![settlement.clone()], true)
                .await
                .is_err()
        );
        host.publish_external_report(original, vec![settlement], true)
            .await
            .unwrap();
        let check = host
            .check_condition(
                &ObserveRequest::new(JoinCondition::All)
                    .with_targets(vec![ObserveTarget::WakeKey("waiting".into())]),
            )
            .await
            .unwrap();
        assert_eq!(check.reason, ObservationReason::Pending);
        assert_eq!(host.subscribe_delivery().version(), before);
        host.close().await.unwrap();
    }

    #[tokio::test]
    async fn a_repeated_settlement_does_not_move_the_frontier() {
        let host = host();
        host.bind_wake_key("once".into()).await.unwrap();
        host.settle_wake_key("once".into(), task::TaskStatus::Succeeded, None)
            .await
            .unwrap();
        let after = host.subscribe_delivery().version();
        host.settle_wake_key("once".into(), task::TaskStatus::Failed, None)
            .await
            .unwrap();
        assert_eq!(host.subscribe_delivery().version(), after);
        host.close().await.unwrap();
    }

    #[tokio::test]
    async fn repeated_pending_checks_only_wake_for_a_new_owner_fact() {
        let host = host();
        host.bind_wake_key("park-target".into()).await.unwrap();
        let request = ObserveRequest::new(JoinCondition::All)
            .with_targets(vec![ObserveTarget::WakeKey("park-target".into())]);
        let observer = CancellationToken::new();
        // Recreate the reaction subscription exactly as an idle park does after a
        // real, but irrelevant, Inbox change. The Pending read cannot wake itself.
        for round in 0..2 {
            let mut receiver = host.subscribe_delivery().into_watch();
            let before = *receiver.borrow();
            assert!(before > 0, "the shared handle predates owner facts");
            let observation = host
                .observe_once(
                    request.clone(),
                    ObservationQuery::Condition,
                    observer.clone(),
                )
                .await
                .unwrap();
            assert_eq!(observation.reason, ObservationReason::Pending);
            assert!(
                !receiver.has_changed().unwrap(),
                "Pending replayed an old owner version"
            );
            if round == 0 {
                host.send_message(message("ordinary")).await.unwrap();
            } else {
                host.settle_wake_key("park-target".into(), task::TaskStatus::Succeeded, None)
                    .await
                    .unwrap();
            }
            // The owner commits before this observer begins waiting. Neither
            // a fresh receiver nor a prior Pending read may lose that edge.
            assert!(receiver.has_changed().unwrap());
            receiver.changed().await.unwrap();
            assert!(*receiver.borrow() > before);
        }
        let observed = host
            .observe_once(request, ObservationQuery::Batch, observer)
            .await
            .unwrap();
        assert_eq!(observed.reason, ObservationReason::Condition);
        assert_eq!(
            observed.settled[0].target,
            ObserveTarget::WakeKey("park-target".into())
        );
        assert_eq!(observed.settled[0].status, task::TaskStatus::Succeeded);
        host.close().await.unwrap();
    }

    #[tokio::test]
    async fn a_cancelled_observation_does_not_acknowledge_an_offered_batch() {
        let host = host();
        host.send_message(message("m-cancel")).await.unwrap();
        let offered = host
            .initial_observation(&ObserveRequest::new(JoinCondition::Any))
            .await
            .unwrap();
        assert_eq!(offered.batch.events.len(), 1);
        let observer = CancellationToken::new();
        observer.cancel();
        let carried =
            ObserveRequest::new(JoinCondition::Any).with_cursor(Some(offered.batch.cursor.clone()));
        assert!(matches!(
            host.observe_once(carried, ObservationQuery::Batch, observer)
                .await,
            Err(ThreadError::Cancelled)
        ));
        assert_eq!(host.snapshot().consumed_messages, 0);
        // The outstanding offer was never acknowledged, so it replays unchanged.
        let replay = host
            .initial_observation(&ObserveRequest::new(JoinCondition::Any))
            .await
            .unwrap();
        assert_eq!(replay.reason, ObservationReason::Replay);
        assert_eq!(replay.batch.cursor, offered.batch.cursor);
        assert_eq!(replay.batch.events, offered.batch.events);
        host.close().await.unwrap();
    }

    #[tokio::test(start_paused = true)]
    async fn cancelled_observations_send_no_ghost_request_and_cancel_the_dispatched_token() {
        let (host, _snapshot, _publications, _deliveries, mut commands) =
            detached_host("observe-cancel");
        let request = ObserveRequest::new(JoinCondition::Any)
            .with_targets(vec![ObserveTarget::WakeKey("run".into())]);

        // Cancelled before it could dispatch: no request ever reaches the owner mailbox.
        let cancelled = CancellationToken::new();
        cancelled.cancel();
        assert!(matches!(
            host.observe_join(request.clone(), cancelled).await,
            Err(ThreadError::Cancelled)
        ));
        assert!(try_next_command(&mut commands).is_none());

        // Cancelled while the owner has not replied: the dispatched command carries a cancelled
        // token so the owner refuses it instead of acknowledging anything.
        let observer = CancellationToken::new();
        let observed = {
            let host = host.clone();
            let request = request.clone();
            let observer = observer.clone();
            tokio::spawn(async move { host.observe_join(request, observer).await })
        };
        let Some(UserCommand::InspectObservation(_, _, token, reply)) =
            next_command(&mut commands).await.map(user_command)
        else {
            panic!("expected the dispatched observation request");
        };
        assert!(!token.is_cancelled());
        observer.cancel();
        assert!(matches!(
            observed.await.unwrap(),
            Err(ThreadError::Cancelled)
        ));
        assert!(
            token.is_cancelled(),
            "the owner still owns a cancelled command that must be refused"
        );
        assert!(reply.is_closed());
        assert!(try_next_command(&mut commands).is_none());

        // Cancelled after the pending check while waiting for the delivery frontier.
        let observer = CancellationToken::new();
        let observed = {
            let host = host.clone();
            let request = request.clone();
            let observer = observer.clone();
            tokio::spawn(async move { host.observe_join(request, observer).await })
        };
        let Some(UserCommand::InspectObservation(_, _, _, reply)) =
            next_command(&mut commands).await.map(user_command)
        else {
            panic!("expected the initial observation request");
        };
        reply
            .send(Ok(mock_observation(
                ObservationReason::Pending,
                false,
                Vec::new(),
            )))
            .unwrap();
        tokio::time::advance(Duration::from_secs(30)).await;
        tokio::task::yield_now().await;
        assert!(try_next_command(&mut commands).is_none());
        assert!(!observed.is_finished());
        observer.cancel();
        assert!(matches!(
            observed.await.unwrap(),
            Err(ThreadError::Cancelled)
        ));
        assert!(try_next_command(&mut commands).is_none());
    }

    #[tokio::test(start_paused = true)]
    async fn an_observation_holds_one_outstanding_request_until_delivery_moves() {
        let (host, snapshot, publications, deliveries, mut commands) =
            detached_host("observe-single-request");
        let request = ObserveRequest::new(JoinCondition::Any)
            .with_targets(vec![ObserveTarget::WakeKey("run".into())]);
        let observed = {
            let host = host.clone();
            let request = request.clone();
            tokio::spawn(async move { host.observe_join(request, CancellationToken::new()).await })
        };
        let Some(UserCommand::InspectObservation(_, _, _, reply)) =
            next_command(&mut commands).await.map(user_command)
        else {
            panic!("expected the first observation request");
        };
        reply
            .send(Ok(mock_observation(
                ObservationReason::Pending,
                false,
                Vec::new(),
            )))
            .unwrap();
        // Once a request is pending, only the delivery frontier triggers the next check: neither
        // virtual time nor unrelated snapshot publications cause a new request.
        for step in [60_u64, 120, 600] {
            tokio::time::advance(Duration::from_secs(step)).await;
            for _ in 0..32 {
                publications.send_replace(super::super::subscription::OwnerPublication {
                    snapshot: snapshot.clone(),
                    binding: None,
                });
                tokio::task::yield_now().await;
                assert!(
                    try_next_command(&mut commands).is_none(),
                    "a snapshot publication caused a new owner request"
                );
            }
            assert!(
                try_next_command(&mut commands).is_none(),
                "virtual time caused a new owner request"
            );
            assert!(!observed.is_finished(), "time ended an open-ended wait");
        }
        deliveries.send_replace(1);
        let Some(UserCommand::InspectObservation(_, _, _, reply)) =
            tokio::time::timeout(Duration::from_secs(1), next_command(&mut commands))
                .await
                .unwrap()
                .map(user_command)
        else {
            panic!("expected one post-delivery request");
        };
        reply
            .send(Ok(mock_observation(
                ObservationReason::Condition,
                true,
                vec![serde_json::json!({
                    "type": "task_completed",
                    "id": "run",
                    "status": "succeeded"
                })],
            )))
            .unwrap();
        let result = observed.await.unwrap().unwrap();
        assert!(result.satisfied);
        assert_eq!(result.batch.events.len(), 1);
        assert!(
            try_next_command(&mut commands).is_none(),
            "one delivery fact triggers at most one new request"
        );
        drop(host);
    }

    #[tokio::test]
    async fn an_outstanding_offer_is_not_rewritten_and_ack_releases_the_next_one() {
        let host = host();
        host.send_message(message("m-a")).await.unwrap();
        let first = host
            .initial_observation(&ObserveRequest::new(JoinCondition::Any))
            .await
            .unwrap();
        assert_eq!(first.batch.events.len(), 1);
        assert_eq!(first.batch.events[0]["messageId"], "m-a");
        assert_eq!(first.batch.events[0]["sequence"].as_u64(), Some(1));

        host.send_message(message("m-b")).await.unwrap();
        // Re-reading without a cursor replays the outstanding offer exactly as it was offered.
        let replay = host
            .initial_observation(&ObserveRequest::new(JoinCondition::Any))
            .await
            .unwrap();
        assert_eq!(replay.reason, ObservationReason::Replay);
        assert_eq!(replay.batch.cursor, first.batch.cursor);
        assert_eq!(replay.batch.events, first.batch.events);
        // A condition check neither replaces nor acknowledges the outstanding offer.
        let checked = host
            .check_condition(&ObserveRequest::new(JoinCondition::Any))
            .await
            .unwrap();
        assert!(checked.batch.events.is_empty());
        assert_eq!(host.snapshot().consumed_messages, 0);
        let still = host
            .initial_observation(&ObserveRequest::new(JoinCondition::Any))
            .await
            .unwrap();
        assert_eq!(still.batch.cursor, first.batch.cursor);
        assert_eq!(still.batch.events, first.batch.events);

        // Acknowledging the offer consumes only its prefix and offers the remaining message.
        let acked = host
            .initial_observation(
                &ObserveRequest::new(JoinCondition::Any)
                    .with_cursor(Some(first.batch.cursor.clone())),
            )
            .await
            .unwrap();
        assert_eq!(host.snapshot().consumed_messages, 1);
        assert_eq!(acked.batch.events.len(), 1);
        assert_eq!(acked.batch.events[0]["messageId"], "m-b");
        assert_eq!(acked.batch.events[0]["sequence"].as_u64(), Some(2));
        assert_ne!(acked.batch.cursor, first.batch.cursor);
        host.close().await.unwrap();
    }

    #[tokio::test]
    async fn acknowledged_cursors_advance_without_skipping_a_record() {
        let host = host();
        for index in 1..=70 {
            host.send_message(message(&format!("m-{index}")))
                .await
                .unwrap();
        }
        let epoch = host.runtime_epoch.to_string();
        let mut cursor = None;
        let mut last_sequence = 0_u64;
        loop {
            let observation = host
                .initial_observation(
                    &ObserveRequest::new(JoinCondition::Any).with_cursor(cursor.clone()),
                )
                .await
                .unwrap();
            let batch = observation.batch;
            if batch.events.is_empty() {
                break;
            }
            let sequences = batch
                .events
                .iter()
                .map(|event| event["sequence"].as_u64().unwrap())
                .collect::<Vec<_>>();
            assert_eq!(
                sequences,
                (last_sequence + 1..=last_sequence + sequences.len() as u64).collect::<Vec<_>>(),
                "offered events keep every admitted sequence in order"
            );
            let through = *sequences.last().unwrap();
            let parts = batch.cursor.split(':').collect::<Vec<_>>();
            assert_eq!(parts.len(), 3);
            assert_eq!(parts[0], epoch.as_str());
            assert_eq!(
                parts[1].parse::<u64>().unwrap(),
                through,
                "the cursor names the exact sequence it covers"
            );
            assert!(sequences.len() <= crate::thread::external::MAX_PAGE_EVENTS);
            last_sequence = through;
            cursor = Some(batch.cursor);
        }
        assert_eq!(last_sequence, 70);
        assert_eq!(host.snapshot().consumed_messages, 70);

        // Repeating the latest cursor acknowledges nothing twice and moves nothing.
        let revision = host.subscribe_delivery().version();
        let repeat = host
            .initial_observation(
                &ObserveRequest::new(JoinCondition::Any).with_cursor(cursor.clone()),
            )
            .await
            .unwrap();
        assert!(repeat.batch.events.is_empty());
        assert_eq!(host.snapshot().consumed_messages, 70);
        assert_eq!(host.subscribe_delivery().version(), revision);
        // A cursor behind the confirmed frontier stays a stale-cursor error, never an ACK.
        let stale = host
            .initial_observation(
                &ObserveRequest::new(JoinCondition::Any)
                    .with_cursor(Some(format!("{epoch}:5:stale"))),
            )
            .await;
        assert!(matches!(stale, Err(ThreadError::StaleEventCursor { .. })));
        // A cursor this owner never issued is refused as an invalid cursor.
        let invalid = host
            .initial_observation(
                &ObserveRequest::new(JoinCondition::Any)
                    .with_cursor(Some("another-owner:1:foreign".into())),
            )
            .await;
        assert!(matches!(invalid, Err(ThreadError::InvalidEventCursor)));
        assert_eq!(host.snapshot().consumed_messages, 70);
        assert_eq!(host.subscribe_delivery().version(), revision);
        host.close().await.unwrap();
    }

    #[tokio::test]
    async fn wake_key_registry_admits_the_last_slot_and_refuses_the_next_change() {
        let host = host();
        for index in 0..MAX_WAKE_KEYS {
            host.bind_wake_key(format!("key-{index}")).await.unwrap();
        }
        // The 1024th key is admitted; the 1025th keeps the original capacity error.
        assert!(matches!(
            host.bind_wake_key("overflow".into()).await,
            Err(ThreadError::WakeKeyCapacity)
        ));
        let before = host.subscribe_delivery().version();
        assert!(matches!(
            host.publish_external_report(
                message("report-overflow"),
                vec![SettledTarget {
                    target: ObserveTarget::WakeKey("overflow-report".into()),
                    status: task::TaskStatus::Succeeded,
                    reference: None,
                }],
                false,
            )
            .await,
            Err(ThreadError::WakeKeyCapacity)
        ));
        assert_eq!(host.subscribe_delivery().version(), before);
        // A settled key becomes evictable, so the next one is admitted in its place.
        host.settle_wake_key("key-0".into(), task::TaskStatus::Succeeded, None)
            .await
            .unwrap();
        host.bind_wake_key("replacement".into()).await.unwrap();
        assert!(matches!(
            host.check_condition(
                &ObserveRequest::new(JoinCondition::Any)
                    .with_targets(vec![ObserveTarget::WakeKey("key-0".into())])
            )
            .await,
            Err(ThreadError::UnknownObservationTarget { .. })
        ));
        let replacement = host
            .check_condition(
                &ObserveRequest::new(JoinCondition::Any)
                    .with_targets(vec![ObserveTarget::WakeKey("replacement".into())]),
            )
            .await
            .unwrap();
        assert_eq!(replacement.reason, ObservationReason::Pending);
        // Releasing a bound key frees its slot explicitly.
        host.release_wake_key("replacement".into()).await.unwrap();
        host.bind_wake_key("after-release".into()).await.unwrap();
        host.close().await.unwrap();
    }

    #[tokio::test]
    async fn a_report_can_settle_a_new_key_at_the_boundary_before_binding() {
        let host = host();
        for index in 0..MAX_WAKE_KEYS - 1 {
            host.bind_wake_key(format!("key-{index}")).await.unwrap();
        }
        host.publish_external_report(
            message("report-last"),
            vec![SettledTarget {
                target: ObserveTarget::WakeKey("last".into()),
                status: task::TaskStatus::Succeeded,
                reference: Some("report-last".into()),
            }],
            false,
        )
        .await
        .unwrap();
        // The unbound settlement is adopted by the binding at the exact capacity.
        host.bind_wake_key("last".into()).await.unwrap();
        let observation = host
            .check_condition(
                &ObserveRequest::new(JoinCondition::All)
                    .with_targets(vec![ObserveTarget::WakeKey("last".into())]),
            )
            .await
            .unwrap();
        assert!(observation.satisfied);
        assert_eq!(
            observation.settled[0].reference.as_deref(),
            Some("report-last")
        );
        host.close().await.unwrap();
    }
}
