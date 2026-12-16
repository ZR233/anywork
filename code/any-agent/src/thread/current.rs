//! Complete, history-independent logical current data and local restart reducers.
//!
//! The host supplies recovered originals when available. Current never opens or replays history.

use std::{
    collections::{BTreeMap, BTreeSet},
    fmt,
    str::FromStr,
    sync::Arc,
};

use serde::{Deserialize, Serialize};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use super::{
    ActiveExecution, ContinuationPoint, ModelUsageOrigin, RuntimeFact, ThreadLifecycle,
    ThreadSnapshot, ToolDelivery, ToolDeliveryTarget, UsageSummary, extensions, inbox, input,
    interactions, permissions, task,
};
use crate::context::{
    ContextContent, ContextRecord, ContextSnapshot, ContextSource, OpaquePayload,
};
use crate::model::{CacheScopeId, ModelError, ModelToolDeclaration, ToolCallMode};

mod capture;
mod process_observation;
mod serde_views;
pub(crate) use capture::CurrentPublication;
pub(super) use process_observation::ProcessReceiver;
pub use process_observation::{ExecutionPersistence, ProcessObservationSave};

pub const CURRENT_SCHEMA_VERSION: u32 = 4;

/// Historic wait checkpoint. Only local recovery reads this record.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct LegacyPlanWait {
    call_id: String,
    until_ms: i64,
    interrupted_output: Option<crate::tool::ToolOutput>,
}

/// Releasing these calls was durably authorized after the named wait. A recovered process
/// must only use known results for them, since the executor may have acted after capture.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PlanTailDispatch {
    pub(super) wait_call_id: String,
    pub(super) call_ids: Vec<String>,
}

pub(super) fn wall_clock_ms() -> Result<i64, CurrentError> {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_err(|_| CurrentError::ClockRange)?
        .as_millis()
        .try_into()
        .map_err(|_| CurrentError::ClockRange)
}

/// Authorization generation of one live owner, not a cursor into execution history.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct RuntimeEpoch(Uuid);

impl RuntimeEpoch {
    pub fn new() -> Self {
        Self(Uuid::new_v4())
    }
}

impl Default for RuntimeEpoch {
    fn default() -> Self {
        Self::new()
    }
}

impl fmt::Display for RuntimeEpoch {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

impl FromStr for RuntimeEpoch {
    type Err = CurrentError;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        let uuid = Uuid::parse_str(value).map_err(|_| CurrentError::InvalidEpoch)?;
        if uuid.get_version_num() != 4
            || uuid.get_variant() != uuid::Variant::RFC4122
            || uuid.to_string() != value
        {
            return Err(CurrentError::InvalidEpoch);
        }
        Ok(Self(uuid))
    }
}

impl Serialize for RuntimeEpoch {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for RuntimeEpoch {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        String::deserialize(deserializer)?
            .parse()
            .map_err(serde::de::Error::custom)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ThreadCurrent {
    pub schema_version: u32,
    pub thread_id: String,
    /// Only full-history branches can inherit a different conversation scope.
    /// Absence means local ownership, including checkpoints predating forks.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) inherited_cache_scope: Option<CacheScopeId>,
    pub saved_runtime_epoch: RuntimeEpoch,
    pub snapshot_revision: u64,
    pub saved_at: i64,
    pub state: ThreadCurrentState,
    pub model_call: Option<CurrentModelCall>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CurrentModelCall {
    pub source_run_id: RuntimeEpoch,
    pub source_execution_id: String,
    pub source_turn_id: String,
    pub source_attempt_id: String,
    pub tools: Arc<[ModelToolDeclaration]>,
    pub tool_call_mode: ToolCallMode,
    pub solo_tool_ids: Arc<[String]>,
    pub prepared_parameters: Option<OpaquePayload>,
    pub phase: SavedModelPhase,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum SavedModelPhase {
    Preparing {
        pending_step_input: Option<PendingStepInput>,
    },
    Streaming {
        stream: OpaquePayload,
    },
    Applied,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PendingStepInput {
    pub content: Vec<ContextContent>,
}

/// Persistent view of existing business facts, excluding history fences and live authority.
/// Task and usage adapters deliberately do not change the old checkpoint's serde contract.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ThreadCurrentState {
    pub lifecycle: ThreadLifecycle,
    pub execution: Option<ActiveExecution>,
    #[serde(with = "serde_views::continuation")]
    pub continuation: Option<ContinuationPoint>,
    #[serde(default)]
    pub continuation_operations: std::collections::VecDeque<super::ContinuationOperation>,
    #[serde(with = "serde_views::inputs")]
    pub inputs: Arc<[input::InputRecord]>,
    pub input_ordinal: u64,
    pub terminal_inputs: Arc<[input::InputIdentity]>,
    pub context: ContextSnapshot,
    pub private_context: Option<OpaquePayload>,
    #[serde(with = "serde_views::tasks")]
    pub tasks: BTreeMap<String, task::TaskRecord>,
    pub task_start_ordinal: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    plan_wait: Option<LegacyPlanWait>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pending_process_notices: Vec<super::process_delivery::ProcessNotice>,
    #[serde(skip)]
    process_observation_saves: BTreeMap<String, ProcessObservationSave>,
    #[serde(skip)]
    last_process_observation_revision: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plan_tail: Option<PlanTailDispatch>,
    pub tool_previews: BTreeMap<String, SavedToolProgress>,
    pub deliveries: Arc<[ToolDelivery]>,
    pub discovered_tools: Arc<[ModelToolDeclaration]>,
    pub runtime_facts: Arc<[RuntimeFact]>,
    pub extensions: BTreeMap<String, extensions::ExtensionRecord>,
    pub extension_sequence: u64,
    pub inbox: Arc<[inbox::InboxRecord]>,
    pub inbox_sequence: u64,
    pub consumed_messages: u64,
    pub wake_messages_through: u64,
    pub consumed_message_identities: Arc<[inbox::MessageIdentity]>,
    pub interactions: BTreeMap<String, interactions::InteractionRecord>,
    pub permissions: BTreeMap<String, permissions::PermissionRecord>,
    pub last_attempt_usage: Option<crate::model::ModelUsage>,
    pub last_attempt_usage_origin: Option<ModelUsageOrigin>,
    #[serde(with = "serde_views::usage")]
    pub usage_summary: UsageSummary,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SavedToolProgress {
    pub source_run_id: RuntimeEpoch,
    pub version: u64,
    pub parts: Vec<SavedToolProgressPart>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub execution: Option<crate::model::ToolExecutionMetadata>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SavedToolProgressPart {
    pub id: String,
    pub version: u64,
    pub text: String,
}

impl SavedToolProgress {
    pub fn capture(source_run_id: RuntimeEpoch, progress: &crate::model::ToolProgress) -> Self {
        Self {
            source_run_id,
            version: progress.version(),
            execution: progress.execution().cloned(),
            parts: progress
                .parts()
                .iter()
                .map(|part| SavedToolProgressPart {
                    id: part.id().into(),
                    version: part.version(),
                    text: part.text(),
                })
                .collect(),
        }
    }

    /// Rebuilds a complete observation baseline, not an executable task or an append lineage.
    pub fn restore(&self) -> Result<crate::model::ToolProgress, CurrentError> {
        self.validate()?;
        Ok(crate::model::ToolProgress::from_current(
            self.version,
            self.parts
                .iter()
                .map(|part| {
                    crate::model::ToolProgressPart::from_current(
                        part.id.clone(),
                        part.version,
                        part.text.clone(),
                    )
                })
                .collect(),
            self.execution.clone(),
        ))
    }

    fn validate(&self) -> Result<(), CurrentError> {
        let mut ids = std::collections::BTreeSet::new();
        let bytes = self.parts.iter().try_fold(0u64, |bytes, part| {
            if !ids.insert(&part.id) {
                return Err(CurrentError::InvalidToolPreview);
            }
            bytes
                .checked_add(part.text.len() as u64)
                .ok_or(CurrentError::InvalidToolPreview)
        })?;
        if bytes > crate::model::MAX_TOOL_PROGRESS_BYTES
            || self.parts.len() > crate::model::MAX_TOOL_PROGRESS_PARTS
            || self
                .execution
                .as_ref()
                .is_some_and(|execution| execution.domain.trim().is_empty())
        {
            return Err(CurrentError::InvalidToolPreview);
        }
        Ok(())
    }
}

#[derive(Debug, thiserror::Error)]
pub enum CurrentError {
    #[error("unsupported current schema {0}")]
    Schema(u32),
    #[error("current Thread identity does not match {0}")]
    ThreadIdentity(String),
    #[error("runtime epoch must be a canonical UUIDv4")]
    InvalidEpoch,
    #[error("current identity is invalid or belongs to an old owner")]
    InvalidIdentity,
    #[error("current is not paused for user-authorized resume")]
    NotPaused,
    #[error("current owner operation failed: {0}")]
    Owner(#[source] Arc<super::ThreadError>),
    #[error("current context conflicts with saved record {0}")]
    RecordConflict(String),
    #[error("current state revision exhausted")]
    RevisionExhausted,
    #[error("current capture clock is outside its supported epoch-millisecond range")]
    ClockRange,
    #[error("saved tool preview exceeds its accepted bounds or has duplicate identities")]
    InvalidToolPreview,
    #[error("active model stream has no complete producer snapshot")]
    MissingStream,
    #[error("current owner has closed")]
    Closed,
    #[error("current publication failed: {0}")]
    Final(#[source] Arc<CurrentError>),
    #[error("current operation cancelled")]
    Cancelled,
    #[error("current is paused waiting for an interaction response")]
    PendingInteraction,
    #[error("current is paused waiting for a permission response")]
    PendingPermission,
    #[error(transparent)]
    Context(#[from] crate::context::ContextError),
    #[error("model current capture or binding failed: {0}")]
    Model(#[source] Arc<ModelError>),
    #[error("current encoding failed: {0}")]
    Encoding(#[from] serde_json::Error),
    #[error("current attachment could not be verified: {0}")]
    Resource(#[from] crate::context::ResourceReadError),
}

/// Pure confirmed-result pairing shared by live acceptance and paused Current reconciliation.
/// Execution authority, interaction controls and extension CAS never enter this function.
pub(in crate::thread) fn pair_known_call_result(
    context: &mut ContextSnapshot,
    record: ContextRecord,
) -> Result<bool, CurrentError> {
    let ContextSource::ToolResult { call_id, tool_id } = &record.source else {
        return Err(CurrentError::InvalidIdentity);
    };
    if let Some(existing) = context.records.result(call_id) {
        if existing.source != record.source
            || existing.content != record.content
            || existing.tool_data != record.tool_data
        {
            return Err(CurrentError::RecordConflict(existing.id.clone()));
        }
        return Ok(false);
    }
    if context.records.contains_id(&record.id) {
        return Err(CurrentError::RecordConflict(record.id));
    }
    let (step, ordinal) = context
        .records
        .call_rank(call_id)
        .ok_or(CurrentError::InvalidIdentity)?;
    let calls = &context.records[step].tool_calls;
    if &calls[ordinal].tool_id != tool_id {
        return Err(CurrentError::InvalidIdentity);
    }
    // Results arrive independently. Only later slots in this response can precede insertion.
    let insertion = calls[ordinal + 1..]
        .iter()
        .find_map(|later| context.records.result_position(&later.call_id))
        .unwrap_or(context.records.len());
    let revision = context
        .revision
        .checked_add(1)
        .ok_or(CurrentError::RevisionExhausted)?;
    context.records.insert(insertion, record);
    context.revision = revision;
    Ok(true)
}

impl ThreadCurrentState {
    /// Moves no live capability across owners. Source execution and lifecycle are retained by the
    /// caller as observations; the new physical owner starts open, without an active execution.
    pub fn to_paused_snapshot(&self) -> ThreadSnapshot {
        ThreadSnapshot {
            lifecycle: ThreadLifecycle::Open,
            continuation: self.continuation.clone(),
            continuation_operations: self.continuation_operations.clone(),
            inputs: self.inputs.clone(),
            input_ordinal: self.input_ordinal,
            terminal_inputs: self.terminal_inputs.clone(),
            context: self.context.clone(),
            private_context: self.private_context.clone(),
            tasks: self.tasks.clone(),
            deliveries: self.deliveries.clone(),
            discovered_tools: self.discovered_tools.clone(),
            runtime_facts: self.runtime_facts.clone(),
            extensions: self.extensions.clone(),
            extension_sequence: self.extension_sequence,
            inbox: self.inbox.clone(),
            inbox_sequence: self.inbox_sequence,
            consumed_messages: self.consumed_messages,
            wake_messages_through: self.wake_messages_through,
            consumed_message_identities: self.consumed_message_identities.clone(),
            interactions: self.interactions.clone(),
            permissions: self.permissions.clone(),
            last_attempt_usage: self.last_attempt_usage.clone(),
            last_attempt_usage_origin: self.last_attempt_usage_origin.clone(),
            usage_summary: {
                let mut summary = self.usage_summary.clone();
                summary.applied_sequence = 0;
                summary
            },
            ..Default::default()
        }
    }

    /// Explicit old-state conversion. Legacy start sequences become relative local start order;
    /// the old record and its checkpoint encoding remain untouched for existing consumers.
    pub fn from_snapshot(
        state: &ThreadSnapshot,
        epoch: RuntimeEpoch,
    ) -> Result<Self, CurrentError> {
        let mut current = Self::from_live(state, epoch, state.tasks.len() as u64)?;
        let mut ordered = current.tasks.values_mut().collect::<Vec<_>>();
        ordered.sort_by(|left, right| {
            left.started_sequence
                .cmp(&right.started_sequence)
                .then_with(|| left.id.cmp(&right.id))
        });
        for (index, task) in ordered.into_iter().enumerate() {
            task.started_sequence = Some(index as u64 + 1);
        }
        Ok(current)
    }

    fn from_live(
        state: &ThreadSnapshot,
        epoch: RuntimeEpoch,
        task_start_ordinal: u64,
    ) -> Result<Self, CurrentError> {
        let tasks = state.tasks.clone();
        let mut tool_previews = BTreeMap::new();
        for (id, task) in &tasks {
            let Some(progress) = state.tool_progress.get(id) else {
                continue;
            };
            let saved = SavedToolProgress::capture(epoch, progress);
            saved.validate()?;
            tool_previews.insert(task.call_id.clone(), saved);
        }
        let continuation = state.continuation.clone();
        let mut usage_summary = state.usage_summary.clone();
        usage_summary.applied_sequence = 0;
        Ok(Self {
            lifecycle: state.lifecycle,
            execution: state.execution.clone(),
            continuation,
            continuation_operations: state.continuation_operations.clone(),
            inputs: state.inputs.clone(),
            input_ordinal: state.input_ordinal,
            terminal_inputs: state.terminal_inputs.clone(),
            context: state.context.clone(),
            private_context: state.private_context.clone(),
            tasks,
            task_start_ordinal,
            plan_wait: None,
            pending_process_notices: Vec::new(),
            process_observation_saves: BTreeMap::new(),
            last_process_observation_revision: None,
            plan_tail: None,
            tool_previews,
            deliveries: state.deliveries.clone(),
            discovered_tools: state.discovered_tools.clone(),
            runtime_facts: state.runtime_facts.clone(),
            extensions: state.extensions.clone(),
            extension_sequence: state.extension_sequence,
            inbox: state.inbox.clone(),
            inbox_sequence: state.inbox_sequence,
            consumed_messages: state.consumed_messages,
            wake_messages_through: state.wake_messages_through,
            consumed_message_identities: state.consumed_message_identities.clone(),
            interactions: state.interactions.clone(),
            permissions: state.permissions.clone(),
            last_attempt_usage: state.last_attempt_usage.clone(),
            last_attempt_usage_origin: state.last_attempt_usage_origin.clone(),
            usage_summary,
        })
    }

    /// New-current task start uses the same business field as a local ordinal, not a history fence.
    pub fn start_task(&mut self, mut record: task::TaskRecord) -> Result<(), CurrentError> {
        if self.tasks.contains_key(&record.id) {
            return Err(CurrentError::InvalidIdentity);
        }
        let order = self
            .task_start_ordinal
            .checked_add(1)
            .ok_or(CurrentError::RevisionExhausted)?;
        record.started_sequence = Some(order);
        self.tasks.insert(record.id.clone(), record);
        self.task_start_ordinal = order;
        Ok(())
    }
}

/// Which conversation cache a host-authorized full-history branch uses.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ForkCachePolicy {
    Inherit,
    Independent,
}

impl ThreadCurrent {
    pub fn cache_scope_id(&self) -> CacheScopeId {
        self.inherited_cache_scope
            .clone()
            .unwrap_or_else(|| CacheScopeId::for_thread(&self.thread_id))
    }

    /// Branch the complete committed conversation, never an in-flight tool batch or private
    /// transport state. The host authorizes access to the history and its resource references,
    /// allocates a fresh thread ID and binds the new owner's resources independently.
    pub fn fork_conversation(
        &self,
        thread_id: String,
        policy: ForkCachePolicy,
    ) -> Result<Self, CurrentError> {
        self.validate(&self.thread_id)?;
        let source = self.cache_scope_id();
        if thread_id.trim().is_empty()
            || thread_id == self.thread_id
            || thread_id == source.as_str()
        {
            return Err(CurrentError::InvalidIdentity);
        }
        self.state.context.validate_complete()?;
        let mut branch = Self::new(thread_id, RuntimeEpoch::new());
        branch.state.context = self.state.context.clone();
        if policy == ForkCachePolicy::Inherit {
            branch.inherited_cache_scope = Some(source);
        }
        Ok(branch)
    }

    pub fn from_json(bytes: &[u8], thread_id: &str) -> Result<Self, CurrentError> {
        let mut current: Self = serde_json::from_slice(bytes)?;
        // Older saves can contain previews after their tasks left Current.
        let task_calls = current
            .state
            .tasks
            .values()
            .map(|task| task.call_id.as_str())
            .collect::<BTreeSet<_>>();
        current
            .state
            .tool_previews
            .retain(|call_id, _| task_calls.contains(call_id.as_str()));
        current.validate(thread_id)?;
        Ok(current)
    }

    pub fn new(thread_id: String, epoch: RuntimeEpoch) -> Self {
        Self {
            schema_version: CURRENT_SCHEMA_VERSION,
            thread_id,
            inherited_cache_scope: None,
            saved_runtime_epoch: epoch,
            snapshot_revision: 0,
            saved_at: 0,
            state: ThreadCurrentState::default(),
            model_call: None,
        }
    }

    pub fn validate(&self, thread_id: &str) -> Result<(), CurrentError> {
        if self.schema_version != CURRENT_SCHEMA_VERSION {
            return Err(CurrentError::Schema(self.schema_version));
        }
        if thread_id.is_empty() || self.thread_id != thread_id {
            return Err(CurrentError::ThreadIdentity(thread_id.into()));
        }
        if self
            .inherited_cache_scope
            .as_ref()
            .is_some_and(|scope| scope.as_str().trim().is_empty() || scope.as_str() == thread_id)
        {
            return Err(CurrentError::InvalidIdentity);
        }
        if self.state.continuation_operations.len() > 64 {
            return Err(CurrentError::InvalidIdentity);
        }
        let mut operations = std::collections::BTreeSet::new();
        for operation in &self.state.continuation_operations {
            if operation.request.operation_id.is_empty()
                || operation.request.expected_continuation_token.is_empty()
                || operation.execution_id.is_empty()
                || operation.turn_id.is_empty()
                || !operations.insert(&operation.request.operation_id)
            {
                return Err(CurrentError::InvalidIdentity);
            }
        }
        let pending_calls = self.state.context.pending_calls()?;
        if let Some(wait) = &self.state.plan_wait
            && (wait.until_ms <= 0
                || !pending_calls
                    .iter()
                    .any(|call| call.call_id == wait.call_id)
                || !self.state.tasks.values().any(|task| {
                    task.call_id == wait.call_id
                        && !task.status.is_terminal()
                        && task.parent_call_id.is_none()
                }))
        {
            return Err(CurrentError::InvalidIdentity);
        }
        if let Some(tail) = &self.state.plan_tail {
            let matches_declared_tail = self.state.context.records.iter().any(|record| {
                record
                    .tool_calls
                    .iter()
                    .position(|call| call.call_id == tail.wait_call_id)
                    .is_some_and(|index| {
                        record.tool_calls[index + 1..]
                            .iter()
                            .map(|call| &call.call_id)
                            .eq(&tail.call_ids)
                    })
            });
            if tail.call_ids.is_empty() || !matches_declared_tail {
                return Err(CurrentError::InvalidIdentity);
            }
        }
        let mut notice_ids = BTreeSet::new();
        for notice in &self.state.pending_process_notices {
            let task = &notice.task;
            if task.kind != task::TaskKind::Process
                || !task.status.is_terminal()
                || task.id != format!("task:{}", task.call_id)
                || !notice_ids.insert(&task.id)
                || notice.received_by.as_ref().is_some_and(|receiver| {
                    receiver.wait == 0
                        || receiver.program == task.id
                        || receiver
                            .program
                            .strip_prefix("task:")
                            .is_none_or(str::is_empty)
                })
            {
                return Err(CurrentError::InvalidIdentity);
            }
        }
        for preview in self.state.tool_previews.values() {
            preview.validate()?;
        }
        if let Some(call) = &self.model_call
            && (call.source_execution_id.is_empty()
                || call.source_attempt_id.is_empty()
                || call.source_turn_id.is_empty())
        {
            return Err(CurrentError::InvalidIdentity);
        }
        Ok(())
    }

    /// The continuation basis visible from this exact saved checkpoint, without activation.
    pub fn recovery_continuation(&self) -> Option<ContinuationPoint> {
        self.state.continuation.clone().or_else(|| {
            // A clean close can retain the last applied call as historical checkpoint
            // metadata. The call alone does not make that closed thread resumable.
            let unfinished_call = self.model_call.as_ref().is_some_and(|call| {
                self.state.lifecycle != ThreadLifecycle::Closed
                    || !matches!(call.phase, SavedModelPhase::Applied)
            });
            (self.state.execution.is_some()
                || unfinished_call
                || self.state.inputs.iter().any(|input| {
                    input.input.purpose.is_message()
                        && input.state == super::input::InputState::Pending
                }))
            .then(|| {
                let mut point = ContinuationPoint::new(
                    self.snapshot_revision,
                    &self.saved_runtime_epoch.to_string(),
                    self.state
                        .execution
                        .as_ref()
                        .and_then(|e| e.turn_id.clone()),
                    Some(super::ContinuationReason::ProcessInterrupted),
                );
                point.created_at = self.saved_at;
                point
            })
        })
    }

    /// Activates a *paused* logical object. Source identities and old observations remain unchanged.
    /// This does not construct a session, task, executor, permission lease or model request.
    pub fn activate_paused(mut self, thread_id: &str) -> Result<Self, CurrentError> {
        self.validate(thread_id)?;
        self.reconcile_saved_local_state()?;
        self.state.continuation = self.recovery_continuation();
        self.state.process_observation_saves.clear();
        self.state.last_process_observation_revision = None;
        self.saved_runtime_epoch = RuntimeEpoch::new();
        self.snapshot_revision = 0;
        self.state.inputs = self
            .state
            .inputs
            .iter()
            .filter(|record| record.input.purpose.is_message())
            .cloned()
            .collect::<Vec<_>>()
            .into();
        self.state.terminal_inputs = self
            .state
            .terminal_inputs
            .iter()
            .filter(|identity| identity.purpose.is_message())
            .cloned()
            .collect::<Vec<_>>()
            .into();

        for operation in &mut self.state.continuation_operations {
            if operation.disposition == super::ContinuationDisposition::Scheduled {
                operation.disposition = super::ContinuationDisposition::NotExecuted(
                    super::ContinuationNotExecuted::RestoredPaused,
                );
            }
        }

        if let Some(point) = &mut self.state.continuation {
            point.id = uuid::Uuid::new_v4().to_string();
        }
        Ok(self)
    }

    /// Contents required to resume this current, including producer-owned opaque projections.
    /// Producers decode only their own formats; Core never interprets unknown opaque payloads.
    pub fn recovery_contents(&self) -> Vec<&ContextContent> {
        let mut content = self
            .state
            .context
            .records
            .iter()
            .flat_map(|record| &record.content)
            .collect::<Vec<_>>();
        content.extend(
            self.state
                .inputs
                .iter()
                .flat_map(|record| &record.input.context),
        );
        content.extend(
            self.state
                .inbox
                .iter()
                .flat_map(|record| &record.message.context),
        );
        content.extend(self.state.deliveries.iter().flat_map(|delivery| {
            delivery
                .output
                .content()
                .iter()
                .chain(&delivery.delivered_context)
        }));
        content.extend(
            self.state
                .pending_process_notices
                .iter()
                .flat_map(|notice| &notice.context),
        );
        if let Some(output) = self
            .state
            .plan_wait
            .as_ref()
            .and_then(|wait| wait.interrupted_output.as_ref())
        {
            content.extend(output.content());
        }
        content.extend(
            self.state
                .runtime_facts
                .iter()
                .flat_map(|fact| &fact.content),
        );
        if let Some(CurrentModelCall {
            phase:
                SavedModelPhase::Preparing {
                    pending_step_input: Some(input),
                },
            ..
        }) = &self.model_call
        {
            content.extend(&input.content);
        }
        content
    }

    /// Validates direct resource references through the existing service, without history lookup.
    /// The owning producer additionally validates resource references inside its opaque formats.
    pub async fn validate_resources(
        &self,
        resources: &crate::context::ResourceAccess,
        cancellation: CancellationToken,
    ) -> Result<(), CurrentError> {
        for item in self.recovery_contents() {
            if let ContextContent::Resource { reference } = item {
                resources.read(reference, cancellation.clone()).await?;
            }
        }
        Ok(())
    }

    /// Calls with a recorded dispatch intent and no formal result or locally saved delivery.
    /// The host may look up these identities in its reliable store during cold activation.
    pub fn pending_plan_tail_results(&self) -> Result<Vec<String>, CurrentError> {
        let Some(tail) = &self.state.plan_tail else {
            return Ok(Vec::new());
        };
        let mut pending: BTreeSet<_> = self
            .state
            .context
            .pending_calls()?
            .into_iter()
            .map(|call| call.call_id)
            .collect();
        for delivery in self.state.deliveries.iter() {
            pending.remove(&delivery.call_id);
        }
        Ok(tail
            .call_ids
            .iter()
            .filter_map(|id| pending.take(id))
            .collect())
    }

    /// Validate all originals against the same Current before adding any deliveries.
    /// Missing results remain pending. Inbox deliveries require their saved scheduling receipt.
    pub fn add_plan_tail_results(
        &mut self,
        originals: Vec<super::cold::DurableToolTask>,
    ) -> Result<(), CurrentError> {
        if originals.is_empty() {
            return Ok(());
        }
        let mut pending: BTreeSet<_> = self.pending_plan_tail_results()?.into_iter().collect();
        let mut recovered = Vec::new();
        for original in originals {
            let Some(delivery) = original.delivery else {
                continue;
            };
            let task = original.task;
            if !matches!(delivery.target, ToolDeliveryTarget::CallResult)
                || !pending.remove(&task.call_id)
            {
                continue;
            }
            let records = &self.state.context.records;
            if task.call_id != delivery.call_id
                || task.tool_id != delivery.tool_id
                || task.status != task::TaskStatus::from_outcome(&delivery.outcome)
                || task.parent_call_id.is_some()
                || records
                    .call_record(&task.call_id)
                    .and_then(|r| r.turn_id.as_ref())
                    != Some(&task.turn_id)
                || !records
                    .call(&task.call_id)
                    .is_some_and(|call| task.invocation.as_ref() == Some(call))
            {
                return Err(CurrentError::InvalidIdentity);
            }
            recovered.push(delivery);
        }
        if !recovered.is_empty() {
            let mut deliveries = self.state.deliveries.to_vec();
            deliveries.extend(recovered);
            self.state.deliveries = deliveries.into();
        }
        Ok(())
    }

    /// Known local results are applied before unknown-call pairing. A paired result moves into
    /// context. A pending inbox report retains its original delivery until the report is consumed.
    pub fn apply_saved_local_deliveries_once(&mut self) -> Result<(), CurrentError> {
        let mut next = self.state.clone();
        let mut pending_reports = Vec::new();
        for delivery in self.state.deliveries.iter() {
            match &delivery.target {
                ToolDeliveryTarget::CallResult => {
                    let turn_id = next
                        .context
                        .records
                        .call_record(&delivery.call_id)
                        .and_then(|record| record.turn_id.clone());
                    pair_known_call_result(
                        &mut next.context,
                        ContextRecord {
                            id: format!("current:result:{}", delivery.call_id),
                            turn_id,
                            source: ContextSource::ToolResult {
                                call_id: delivery.call_id.clone(),
                                tool_id: delivery.tool_id.clone(),
                            },
                            content: delivery.delivered_context.clone(),
                            tool_data: delivery.output.result().tool_data().clone(),
                            tool_calls: Vec::new(),
                        },
                    )?;
                }
                ToolDeliveryTarget::Inbox { message_id } => {
                    let source = next
                        .tasks
                        .values()
                        .find(|task| task.call_id == delivery.call_id)
                        .map_or_else(
                            || format!("task:{}", delivery.call_id),
                            |task| task.id.clone(),
                        );
                    if deliver_message(&mut next, message_id, delivery, source)? {
                        pending_reports.push(delivery.clone());
                    }
                }
                ToolDeliveryTarget::Nested { .. } => {
                    // Nested results are retained as child facts. A Program or an independent
                    // Process carries its own Inbox result; the child's call is never replayed.
                }
            }
            if let Some(task) = next
                .tasks
                .values_mut()
                .find(|task| task.call_id == delivery.call_id)
            {
                task.status = task::TaskStatus::from_outcome(&delivery.outcome);
            }
        }
        next.deliveries = pending_reports.into();
        self.state = next;
        Ok(())
    }

    /// Pairs pending protocol calls and settles unrestorable task records without executing them.
    pub fn normalize_unpaired_old_calls_as_unknown(&mut self) -> Result<(), CurrentError> {
        self.normalize_unpaired_old_calls_with_nested_deliveries(&[])
    }

    fn normalize_unpaired_old_calls_with_nested_deliveries(
        &mut self,
        nested_deliveries: &[ToolDelivery],
    ) -> Result<(), CurrentError> {
        let pending = self.state.context.pending_calls()?;
        let mut next = self.state.clone();
        for call in pending {
            let turn_id = next
                .context
                .records
                .call_record(&call.call_id)
                .and_then(|record| record.turn_id.clone());
            pair_known_call_result(
                &mut next.context,
                ContextRecord {
                    id: format!("current:unknown:{}", call.call_id),
                    turn_id,
                    source: ContextSource::ToolResult {
                        call_id: call.call_id,
                        tool_id: call.tool_id,
                    },
                    content: vec![ContextContent::Text {
                        text: Arc::from(
                            "上次运行的结果未知；恢复未重新执行该操作；继续前须核验实际状态。",
                        ),
                    }],
                    tool_data: Default::default(),
                    tool_calls: Vec::new(),
                },
            )?;
        }
        let unsettled = next
            .tasks
            .values()
            .filter(|task| !task.status.is_terminal())
            .cloned()
            .collect::<Vec<_>>();
        let inferred_interrupted_ids: BTreeSet<String> =
            unsettled.iter().map(|task| task.id.clone()).collect();
        let pre_recovery_deliveries = next.deliveries.clone();
        let mut deliveries = next.deliveries.to_vec();
        let mut settled = Vec::with_capacity(unsettled.len());
        // A live request cannot survive the RPC that was waiting for it.
        // Reopening a checkpoint never transfers its authority to another call.
        for interaction in next.interactions.values_mut() {
            if interaction.request.id.starts_with("live-interaction:")
                && interaction.state == interactions::InteractionState::Pending
            {
                interaction.revision = interaction
                    .revision
                    .checked_add(1)
                    .ok_or(CurrentError::RevisionExhausted)?;
                interaction.state = interactions::InteractionState::Cancelled;
            }
        }
        for mut task in unsettled {
            task.status = task::TaskStatus::Interrupted;
            task.revision = task
                .revision
                .checked_add(1)
                .ok_or(CurrentError::RevisionExhausted)?;
            task.finished_at_ms = Some(task::now_ms());
            if let Some(permission) = next
                .permissions
                .get_mut(&format!("permission:{}", task.call_id))
                && permission.state == permissions::PermissionState::Pending
            {
                permission.revision = permission
                    .revision
                    .checked_add(1)
                    .ok_or(CurrentError::RevisionExhausted)?;
                permission.state = permissions::PermissionState::Cancelled;
            }
            if let Some(interaction) = next
                .interactions
                .get_mut(&crate::tool::opaque::tool_interaction_id(&task.call_id))
                && interaction.state == interactions::InteractionState::Pending
            {
                interaction.revision = interaction
                    .revision
                    .checked_add(1)
                    .ok_or(CurrentError::RevisionExhausted)?;
                interaction.state = interactions::InteractionState::Cancelled;
            }
            next.tasks.insert(task.id.clone(), task.clone());
            settled.push(task);
        }
        for task in settled {
            if (task.acknowledgement.is_some() || task.kind == task::TaskKind::Process)
                && !next.inbox.iter().any(|message| message.message.source_id == task.id)
                && !next.context.records.iter().any(|record| matches!(&record.source, ContextSource::AgentMessage { source_id, .. } if source_id == &task.id)) {
                let mut output = crate::tool::ToolOutput::json(serde_json::json!({"output": "", "error": "execution interrupted"}));
                if task.kind == task::TaskKind::Program {
                    let nested_by_call: BTreeMap<&str, &ToolDelivery> = nested_deliveries
                        .iter()
                        .map(|delivery| (delivery.call_id.as_str(), delivery))
                        .collect();
                    let mut authoritative_records: BTreeMap<String, task::TaskRecord> = next
                        .tasks
                        .values()
                        .filter(|child| child.origin_program_id.as_deref() == Some(task.id.as_str()))
                        .map(|child| (child.id.clone(), child.clone()))
                        .collect();
                    for notice in &next.pending_process_notices {
                        if notice.task.origin_program_id.as_deref() == Some(task.id.as_str()) {
                            authoritative_records
                                .entry(notice.task.id.clone())
                                .or_insert_with(|| notice.task.clone());
                        }
                    }
                    let mut seen_ids = BTreeSet::new();
                    let mut confirmed = Vec::new();
                    let mut unconfirmed = Vec::new();
                    for delivery in nested_deliveries {
                        if matches!(
                            &delivery.target,
                            ToolDeliveryTarget::Nested { parent_call_id }
                                if parent_call_id == &task.call_id
                        ) {
                            let child_id = format!("task:{}", delivery.call_id);
                            let entry = if let Some(record) = authoritative_records.get(&child_id) {
                                super::tool_execution::NestedSummaryEntry::from_task(
                                    record,
                                    Some(delivery.clone()),
                                )
                            } else {
                                super::tool_execution::NestedSummaryEntry::from_nested_delivery(
                                    delivery,
                                )
                            };
                            if seen_ids.insert(entry.id.clone()) {
                                confirmed.push(entry);
                            }
                        }
                    }
                    for notice in &next.pending_process_notices {
                        if notice.task.origin_program_id.as_deref() == Some(task.id.as_str())
                            && seen_ids.insert(notice.task.id.clone())
                        {
                            let delivery = nested_by_call
                                .get(notice.task.call_id.as_str())
                                .copied()
                                .or_else(|| {
                                    pre_recovery_deliveries
                                        .iter()
                                        .find(|d| d.call_id == notice.task.call_id)
                                })
                                .cloned();
                            confirmed.push(super::tool_execution::NestedSummaryEntry::from_task(
                                &notice.task,
                                delivery,
                            ));
                        }
                    }
                    let mut children: Vec<_> = next
                        .tasks
                        .values()
                        .filter(|child| child.origin_program_id.as_deref() == Some(task.id.as_str()))
                        .cloned()
                        .collect();
                    children.sort_by(|left, right| {
                        left.started_at_ms
                            .cmp(&right.started_at_ms)
                            .then_with(|| left.id.cmp(&right.id))
                    });
                    for child in children {
                        if seen_ids.insert(child.id.clone()) {
                            let delivery = nested_by_call
                                .get(child.call_id.as_str())
                                .copied()
                                .or_else(|| {
                                    pre_recovery_deliveries
                                        .iter()
                                        .find(|d| d.call_id == child.call_id)
                                })
                                .cloned();
                            let mut entry = super::tool_execution::NestedSummaryEntry::from_task(
                                &child,
                                delivery,
                            );
                            if entry.delivery.is_none()
                                && inferred_interrupted_ids.contains(&child.id)
                            {
                                entry.inferred_interrupted = true;
                                unconfirmed.push(entry);
                            } else {
                                confirmed.push(entry);
                            }
                        }
                    }
                    let mut resolved = unconfirmed;
                    resolved.extend(confirmed);
                    let external =
                        task.external_epoch.is_some() || task.id.starts_with("task:external:");
                    let raw_args =
                        super::tool_execution::program_uses_raw_args(task.invocation.as_ref());
                    if let Some(mut summary) =
                        super::tool_execution::format_nested_failure_summary(
                            &resolved,
                            &[],
                            super::tool_execution::NestedSummaryOptions {
                                external,
                                raw_args,
                                cold_recovery: true,
                            },
                        )
                    {
                        if !output.content().is_empty() {
                            summary.push_str("\n\n");
                        }
                        output = output.with_prepended_content(ContextContent::Text {
                            text: summary.into(),
                        });
                    }
                }
                let id = format!("task-result:{}", task.id);
                let context = super::background::result_context(&task, task.status, output.content().to_vec());
                let delivery = ToolDelivery {
                    target: ToolDeliveryTarget::Inbox { message_id: id.clone() },
                    call_id: task.call_id.clone(), tool_id: task.tool_id.clone(), output,
                    delivered_context: context, outcome: super::ToolOutcome::Interrupted, cancellation_cause: None,
                };
                deliver_message(&mut next, &id, &delivery, task.id.clone())?;
                deliveries.push(delivery);
            }
        }
        for notice in std::mem::take(&mut next.pending_process_notices) {
            if notice.received_by.is_some() {
                continue;
            }
            let id = format!("task-result:{}", notice.task.id);
            let message = inbox::ThreadMessage {
                id,
                source_id: notice.task.id.clone(),
                kind: crate::context::AgentMessageKind::Report,
                payload: super::background::result_message_reference(&notice.task.call_id)
                    .map_err(|_| CurrentError::InvalidIdentity)?,
                context: notice.context,
            };
            let mut snapshot = next.to_paused_snapshot();
            let seq = inbox::admit_message(&mut snapshot, message)
                .map_err(|_| CurrentError::RevisionExhausted)?;
            next.inbox = snapshot.inbox;
            next.inbox_sequence = seq;
            next.wake_messages_through = seq;
            next.tasks
                .entry(notice.task.id.clone())
                .or_insert(notice.task);
        }
        next.deliveries = deliveries.into();
        next.context.validate_complete()?;
        next.plan_wait = None;
        next.plan_tail = None;
        self.state = next;
        Ok(())
    }

    /// Local recovery precedes model compatibility and request creation. No external work or
    /// historical terminal publication occurs; an unavailable provider cannot undo these facts.
    pub fn reconcile_saved_local_state(&mut self) -> Result<(), CurrentError> {
        let nested_deliveries: Vec<ToolDelivery> = self
            .state
            .deliveries
            .iter()
            .filter(|delivery| matches!(delivery.target, ToolDeliveryTarget::Nested { .. }))
            .cloned()
            .collect();
        self.apply_saved_local_deliveries_once()?;
        self.normalize_unpaired_old_calls_with_nested_deliveries(&nested_deliveries)
    }

    pub(crate) fn check_model_waits(&self) -> Result<(), CurrentError> {
        if self
            .state
            .interactions
            .values()
            .any(|record| record.state == interactions::InteractionState::Pending)
        {
            return Err(CurrentError::PendingInteraction);
        }
        if self
            .state
            .permissions
            .values()
            .any(|record| record.state == permissions::PermissionState::Pending)
        {
            return Err(CurrentError::PendingPermission);
        }
        Ok(())
    }
}

pub(super) fn recovered_nested_report_id(call_id: &str) -> String {
    format!("current:nested:{call_id}")
}

/// Returns whether the corresponding report is still waiting in the inbox.
fn deliver_message(
    state: &mut ThreadCurrentState,
    id: &str,
    delivery: &ToolDelivery,
    source_id: String,
) -> Result<bool, CurrentError> {
    let context = delivery.delivered_context.clone();
    let message = inbox::ThreadMessage {
        id: id.into(),
        source_id,
        kind: crate::context::AgentMessageKind::Report,
        payload: super::background::result_message_reference(&delivery.call_id)
            .map_err(|_| CurrentError::InvalidIdentity)?,
        context,
    };
    if let Some(existing) = state.inbox.iter().find(|record| record.message.id == id) {
        if existing.message != message {
            return Err(CurrentError::RecordConflict(id.into()));
        }
        return Ok(true);
    }
    if let Some(existing) = state
        .consumed_message_identities
        .iter()
        .find(|identity| identity.id == id)
    {
        return if existing.digest == message.digest() {
            Ok(false)
        } else {
            Err(CurrentError::RecordConflict(id.into()))
        };
    }
    let sequence = state
        .inbox_sequence
        .checked_add(1)
        .ok_or(CurrentError::RevisionExhausted)?;
    let mut records = state.inbox.to_vec();
    records.push(inbox::InboxRecord { sequence, message });
    state.inbox = records.into();
    state.inbox_sequence = sequence;
    state.wake_messages_through = sequence;
    Ok(true)
}
