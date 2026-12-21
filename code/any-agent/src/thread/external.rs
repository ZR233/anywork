//! Host-driven Program admission and acknowledged observation of the Thread inbox.
use super::*;
use crate::control::api::{ApiInput, discover};
use crate::tool::{ToolOutput, opaque::BindingExecution};
use serde::Serialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
#[cfg(test)]
use tokio::time::Instant;

const MAX_PENDING_EVENTS: usize = 512;
const MAX_PROGRAMS: usize = 64;
const MAX_REQUEST_KEYS: usize = 4096;
pub(super) const MAX_PAGE_BYTES: usize = 32 * 1024;
pub(super) const MAX_PAGE_EVENTS: usize = 32;
const MAX_INLINE_MESSAGE_BYTES: usize = 8 * 1024;

/// A trusted host submits original Program input under its current prompt scope.
#[derive(Debug)]
pub struct ExternalProgram {
    pub input: OpaquePayload,
    pub client_request_id: Option<String>,
    pub prompt_id: Option<String>,
}

/// A trusted host's admission receipt plus the waterline confirmed by that same cut.
#[derive(Debug, Clone)]
pub struct ExternalReceipt {
    pub task: task::TaskReceipt,
    pub confirmed_cursor: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EventBatch {
    pub events: Vec<Value>,
    pub timed_out: bool,
    pub cursor: String,
    pub has_more: bool,
}

#[derive(Debug)]
pub(super) enum Admission {
    Receipt(task::TaskReceipt),
    ReadOriginal {
        id: String,
        reader: task_access::TaskReader,
    },
}

pub(super) enum DriverMode {
    Native,
    External(ExternalDriver),
}

impl DriverMode {
    pub(super) fn is_external(&self) -> bool {
        matches!(self, Self::External(_))
    }
}

#[derive(Default)]
pub(super) struct ExternalDriver {
    requests: BTreeMap<String, ([u8; 32], String)>,
    offered: Option<OfferedBatch>,
    confirmed_cursor: Option<String>,
    stopped_scopes: BTreeSet<String>,
}

pub(super) struct OfferedBatch {
    pub(super) through: u64,
    pub(super) cursor: String,
    pub(super) sequences: Vec<u64>,
    pub(super) has_more: bool,
}

#[derive(Debug)]
pub(super) enum EventOriginal {
    Live(inbox::ThreadMessage),
    Stored(Arc<dyn history_sink::HistoryColdReader>, String),
}

impl AgentHost {
    /// Cancelling the observer can prevent admission. Accepted Programs use the owner lifetime.
    pub async fn submit_external(
        &self,
        call: ExternalProgram,
        observer: CancellationToken,
    ) -> Result<task::TaskReceipt, ThreadError> {
        self.submit_external_with_ack(call, None, observer).await
    }

    /// Submits one Program and acknowledges the batch the caller last received in the same cut.
    ///
    /// The acknowledgement is an observation parameter, not part of the request identity: the
    /// same key with the same input still returns the original task. A cursor that does not match
    /// this owner's frontier is refused before the Program runs, so a mismatched cursor never
    /// produces a side effect first and an error afterwards.
    pub async fn submit_external_with_ack(
        &self,
        call: ExternalProgram,
        cursor: Option<String>,
        observer: CancellationToken,
    ) -> Result<task::TaskReceipt, ThreadError> {
        self.admit_external_program(call, cursor, observer)
            .await
            .map(|admission| admission.task)
    }

    /// Returns the exact confirmed waterline from the admission cut, so the host
    /// can report a detached task without another mailbox operation.
    pub async fn admit_external_program(
        &self,
        call: ExternalProgram,
        cursor: Option<String>,
        observer: CancellationToken,
    ) -> Result<ExternalReceipt, ThreadError> {
        let admission = observer.child_token();
        let _cancel_when_dropped = admission.clone().drop_guard();
        let (reply, response) = oneshot::channel();
        let submit = async {
            if observer.is_cancelled() {
                return Err(ThreadError::Cancelled);
            }
            self.commands
                .send((UserCommand::SubmitExternal(call, cursor, admission, reply)).into())
                .map_err(|_| ThreadError::Closed)?;
            let (admission, confirmed_cursor) =
                response.await.map_err(|_| ThreadError::Closed)??;
            let task = match admission {
                Admission::Receipt(receipt) => Ok(receipt),
                Admission::ReadOriginal { id, reader } => reader
                    .durable(&id, &observer, || std::future::ready(Ok(())))
                    .await?
                    .filter(|fact| fact.task.external_epoch == Some(self.runtime_epoch))
                    .map(|fact| (&fact.task).into())
                    .ok_or(ThreadError::TaskNotFound { task_id: id }),
            }?;
            Ok(ExternalReceipt {
                task,
                confirmed_cursor,
            })
        };
        tokio::select! {
            biased;
            _ = observer.cancelled() => Err(ThreadError::Cancelled),
            result = submit => result,
        }
    }

    pub async fn discover_external(&self, input: ApiInput) -> Result<ToolOutput, ThreadError> {
        let (reply, response) = oneshot::channel();
        self.commands
            .send((UserCommand::DiscoverExternal(input, reply)).into())
            .map_err(|_| ThreadError::Closed)?;
        response.await.map_err(|_| ThreadError::Closed)?
    }

    /// Reads original committed tool material for the trusted host's live presentation.
    /// Nested tool identities remain unavailable to MCP Program management.
    pub async fn external_tool_delivery(
        &self,
        id: &str,
        observer: CancellationToken,
    ) -> Result<Option<ToolDelivery>, ThreadError> {
        let (reader, _) = self.external_task_reader(None).await?;
        Ok(reader
            .durable(id, &observer, || std::future::ready(Ok(())))
            .await?
            .filter(|fact| {
                fact.task.id == id && fact.task.external_epoch == Some(self.runtime_epoch)
            })
            .and_then(|fact| fact.delivery))
    }

    /// Stops the Programs of a specific external prompt and closes that scope's admission.
    pub async fn stop_external_scope(&self, scope: String) -> Result<(), ThreadError> {
        let mut snapshots = self.subscribe();
        let (reply, response) = oneshot::channel();
        self.commands
            .send((UserCommand::StopExternalScope(scope.clone(), reply)).into())
            .map_err(|_| ThreadError::Closed)?;
        response.await.map_err(|_| ThreadError::Closed)??;
        // Cancellation admission closes this scope atomically. Wait for the original tasks'
        // terminal records, not just delivery of the cancellation signal.
        while let Some(snapshot) = snapshots.next_shared().await {
            if !snapshot
                .tasks
                .values()
                .any(|task| task.turn_id == scope && !task.status.is_terminal())
            {
                return Ok(());
            }
        }
        Err(ThreadError::Closed)
    }

    pub(crate) async fn external_task_reader(
        &self,
        key: Option<String>,
    ) -> Result<(task_access::TaskReader, Option<String>), ThreadError> {
        let (reply, response) = oneshot::channel();
        self.commands
            .send((UserCommand::ExternalTaskReader(key, reply)).into())
            .map_err(|_| ThreadError::Closed)?;
        response.await.map_err(|_| ThreadError::Closed)?
    }

    pub(crate) fn owns_external_program(&self, id: &str) -> bool {
        id.strip_prefix(&format!("task:external:{}:", self.runtime_epoch))
            .is_some_and(|suffix| uuid::Uuid::parse_str(suffix).is_ok())
    }

    /// Reads the original of an offered ordinary Inbox message, including after ACK.
    pub async fn read_external_event(
        &self,
        reference: &str,
        observer: CancellationToken,
    ) -> Result<inbox::ThreadMessage, ThreadError> {
        let sequence = reference
            .split_once(':')
            .filter(|(epoch, _)| {
                epoch.parse::<current::RuntimeEpoch>().ok() == Some(self.runtime_epoch)
            })
            .and_then(|(_, sequence)| sequence.parse::<u64>().ok())
            .filter(|&sequence| sequence != 0)
            .ok_or(ThreadError::InvalidEventReference)?;
        let (reply, response) = oneshot::channel();
        let read = async {
            if observer.is_cancelled() {
                return Err(ThreadError::Cancelled);
            }
            self.commands
                .send((UserCommand::ExternalEventOriginal(sequence, reply)).into())
                .map_err(|_| ThreadError::Closed)?;
            match response.await.map_err(|_| ThreadError::Closed)?? {
                EventOriginal::Live(message) => Ok(message),
                EventOriginal::Stored(reader, thread) => reader
                    .read_saved_inbox_message(&thread, self.runtime_epoch, sequence)
                    .await
                    .map_err(|error| ThreadError::Storage(Arc::new(error)))?
                    .filter(|record| {
                        record.sequence == sequence
                            && !record.is_task_completion()
                            && !record.is_program_tick()
                    })
                    .map(|record| record.message)
                    .ok_or(ThreadError::EventOriginalUnavailable),
            }
        };
        tokio::select! {
            biased;
            _ = observer.cancelled() => Err(ThreadError::Cancelled),
            result = read => result,
        }
    }
}

impl Owner {
    pub(super) fn check_external_open(&self) -> Result<(), ThreadError> {
        if !self.driver_mode.is_external() {
            return Err(ThreadError::InvalidDriver);
        }
        if self.state.lifecycle != ThreadLifecycle::Open || self.interrupt.is_closing() {
            return Err(ThreadError::Closed);
        }
        Ok(())
    }

    pub(super) fn external_event_original(
        &self,
        sequence: u64,
    ) -> Result<EventOriginal, ThreadError> {
        self.check_external_open()?;
        let DriverMode::External(driver) = &self.driver_mode else {
            unreachable!()
        };
        if sequence > self.state.consumed_messages
            && !driver
                .offered
                .as_ref()
                .is_some_and(|offer| offer.sequences.contains(&sequence))
        {
            return Err(ThreadError::InvalidEventReference);
        }
        let batches = self.effect_window.retained();
        if let Some(record) = self
            .state
            .inbox
            .iter()
            .chain(batches.iter().flat_map(|batch| batch.inbox.iter()))
            .find(|record| record.sequence == sequence)
        {
            if record.is_task_completion() || record.is_program_tick() {
                return Err(ThreadError::InvalidEventReference);
            }
            return Ok(EventOriginal::Live(record.message.clone()));
        }
        self.cold
            .as_ref()
            .and_then(|link| link.cold_reader.clone())
            .map(|reader| EventOriginal::Stored(reader, self.id.clone()))
            .ok_or(ThreadError::EventOriginalUnavailable)
    }

    pub(super) fn discover_external(&self, input: ApiInput) -> Result<ToolOutput, ThreadError> {
        self.check_external_open()?;
        let catalog = self
            .tools
            .freeze()
            .discovery()
            .map_or_else(|| Arc::from([]), |plan| plan.catalog(&self.tools));
        discover(input, &catalog)
            .map_err(|error| ThreadError::InvalidToolArguments(Arc::new(error)))
    }

    pub(super) fn admit_external(
        &mut self,
        request: ExternalProgram,
        cursor: Option<String>,
        observer: CancellationToken,
    ) -> Result<(Admission, String), ThreadError> {
        self.check_external_open()?;
        if self.interrupt.execution_is_sealed() {
            return Err(ThreadError::Closed);
        }
        if observer.is_cancelled() {
            return Err(ThreadError::Cancelled);
        }
        // The carried cursor is validated before any new side effect, so a cursor that does not
        // match this owner's frontier refuses the request instead of running it first.
        self.validate_observation_cursor(cursor.as_deref())?;
        let DriverMode::External(driver) = &self.driver_mode else {
            unreachable!()
        };
        if request
            .prompt_id
            .as_ref()
            .is_some_and(|scope| driver.stopped_scopes.contains(scope))
        {
            return Err(ThreadError::Cancelled);
        }
        let request_key = if let Some(key) = request.client_request_id {
            if key.is_empty()
                || key.len() > 128
                || !key
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || b"._:-".contains(&byte))
            {
                return Err(ThreadError::InvalidExternalRequestId);
            }
            let mut digest = Sha256::new();
            digest.update(request.input.format().as_bytes());
            digest.update([0]);
            digest.update(request.input.version().to_be_bytes());
            digest.update(request.input.content().as_bytes());
            let digest: [u8; 32] = digest.finalize().into();
            if let Some((previous, id)) = driver.requests.get(&key) {
                if previous != &digest {
                    return Err(ThreadError::InvalidExternalRequestId);
                }
                let admission = self.external_receipt(id).map_or_else(
                    || Admission::ReadOriginal {
                        id: id.clone(),
                        reader: task_access::TaskReader::new(self),
                    },
                    Admission::Receipt,
                );
                // The acknowledgement and the repeated submission are one cut.
                let confirmed = self.acknowledge_observation_cursor(cursor.as_deref())?;
                return Ok((admission, confirmed));
            }
            if driver.requests.len() >= MAX_REQUEST_KEYS {
                return Err(ThreadError::ExternalRequestCapacity);
            }
            Some((key, digest))
        } else {
            None
        };
        if self.state.inbox.len() >= MAX_PENDING_EVENTS
            || self
                .state
                .tasks
                .values()
                .filter(|task| task.kind == task::TaskKind::Program && !task.status.is_terminal())
                .count()
                >= MAX_PROGRAMS
        {
            return Err(ThreadError::ExternalRequestCapacity);
        }
        if !self.storage_admission_ready() {
            return Err(self.storage_fault_error());
        }
        let plan = self.tools.freeze();
        let executor = plan
            .get("run_code")
            .ok_or(ThreadError::MissingNativeControls)?;
        if !matches!(executor.execution(), BindingExecution::Program(_)) {
            return Err(ThreadError::InvalidExecutionMode);
        }
        let call_id = format!("external:{}:{}", self.runtime_epoch, uuid::Uuid::new_v4());
        let task_id = format!("task:{call_id}");
        let turn_id = request
            .prompt_id
            .unwrap_or_else(|| format!("external:{}", self.runtime_epoch));
        let call = crate::model::ModelToolCall {
            call_id: call_id.clone(),
            tool_id: "run_code".into(),
            arguments: request.input,
            presentation_contract: executor.declaration().presentation_contract.clone(),
            rejection: None,
        };
        self.stage_top_level_call(&plan, call, turn_id, self.state.context.clone(), None)?;
        let execution = match self.begin_tool_execution(call_id.clone(), observer) {
            Ok(execution) => execution,
            Err(error) => {
                self.pending.remove(&call_id);
                return Err(error);
            }
        };
        self.background.push(execution);
        if let Some((key, digest)) = request_key {
            let DriverMode::External(driver) = &mut self.driver_mode else {
                unreachable!()
            };
            driver.requests.insert(key, (digest, task_id.clone()));
        }
        self.publish_snapshot();
        // The acknowledgement and the submission are one cut: the caller confirmed the previous
        // batch in the same request that started this Program.
        let confirmed = self.acknowledge_observation_cursor(cursor.as_deref())?;
        Ok((
            Admission::Receipt(task::TaskReceipt {
                id: task_id,
                status: task::TaskStatus::Running,
            }),
            confirmed,
        ))
    }

    pub(super) fn stop_external_scope(&mut self, scope: String) -> Result<(), ThreadError> {
        self.check_external_open()?;
        let DriverMode::External(driver) = &mut self.driver_mode else {
            unreachable!()
        };
        driver.stopped_scopes.insert(scope.clone());
        let tasks = self
            .state
            .tasks
            .values()
            .filter(|task| !task.status.is_terminal() && task.turn_id == scope)
            .map(|task| task.id.clone())
            .collect::<Vec<_>>();
        let mut failure = None;
        for id in tasks {
            if let Err(error) = self.cancel_task(&id) {
                failure.get_or_insert(error);
            }
        }
        failure.map_or(Ok(()), Err)
    }

    pub(super) fn external_task_reader(
        &self,
        key: Option<&str>,
    ) -> Result<(task_access::TaskReader, Option<String>), ThreadError> {
        self.check_external_open()?;
        let DriverMode::External(driver) = &self.driver_mode else {
            unreachable!()
        };
        let id = key
            .and_then(|key| driver.requests.get(key))
            .map(|(_, id)| id.clone());
        Ok((task_access::TaskReader::new(self), id))
    }

    fn external_receipt(&self, id: &str) -> Option<task::TaskReceipt> {
        if let Some(task) = self
            .state
            .tasks
            .get(id)
            .or_else(|| self.state.terminal_tasks.iter().find(|task| task.id == id))
        {
            return Some(task.into());
        }
        self.completed_tasks
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(id)
            .map(|fact| (&fact.task).into())
    }

    /// The confirmed cursor of this owner's acknowledgement frontier.
    pub(super) fn confirmed_cursor(&self) -> String {
        let DriverMode::External(driver) = &self.driver_mode else {
            unreachable!()
        };
        driver
            .confirmed_cursor
            .clone()
            .unwrap_or_else(|| format!("{}:0", self.runtime_epoch))
    }

    /// The recoverable error a cursor that does not match this owner's frontier deserves.
    fn cursor_mismatch(&self, cursor: &str) -> ThreadError {
        let confirmed = self.state.consumed_messages;
        let epoch = self.runtime_epoch;
        let confirmed_cursor = self.confirmed_cursor();
        let old = cursor.split(':').collect::<Vec<_>>();
        if old.first().is_some_and(|owner| *owner == epoch.to_string())
            && old
                .get(1)
                .and_then(|sequence| sequence.parse::<u64>().ok())
                .is_some_and(|sequence| sequence < confirmed)
        {
            ThreadError::StaleEventCursor {
                confirmed: confirmed_cursor,
            }
        } else {
            ThreadError::InvalidEventCursor
        }
    }

    /// Checks a carried cursor without changing anything.
    ///
    /// A cursor this owner never issued is refused, and a cursor that is already confirmed is
    /// accepted as an idempotent repeat of the same acknowledgement.
    pub(super) fn validate_observation_cursor(
        &self,
        cursor: Option<&str>,
    ) -> Result<(), ThreadError> {
        let Some(cursor) = cursor else {
            return Ok(());
        };
        if cursor.len() > 100 {
            return Err(ThreadError::InvalidEventCursor);
        }
        if cursor == self.confirmed_cursor() {
            return Ok(());
        }
        let DriverMode::External(driver) = &self.driver_mode else {
            unreachable!()
        };
        if driver
            .offered
            .as_ref()
            .is_some_and(|offered| offered.cursor == cursor)
        {
            return Ok(());
        }
        Err(self.cursor_mismatch(cursor))
    }

    /// Commits the acknowledgement of one offered batch and returns the confirmed cursor.
    ///
    /// The acknowledgement uses the epoch and the frontier of the batch that was offered, so a
    /// confirmed batch is never re-generated and an unconfirmed one keeps its exact projection.
    pub(super) fn acknowledge_observation_cursor(
        &mut self,
        cursor: Option<&str>,
    ) -> Result<String, ThreadError> {
        let Some(cursor) = cursor else {
            return Ok(self.confirmed_cursor());
        };
        self.validate_observation_cursor(Some(cursor))?;
        let confirmed_cursor = self.confirmed_cursor();
        if cursor == confirmed_cursor {
            return Ok(confirmed_cursor);
        }
        let DriverMode::External(driver) = &self.driver_mode else {
            unreachable!()
        };
        let Some(offered) = driver.offered.as_ref() else {
            return Err(self.cursor_mismatch(cursor));
        };
        let through = offered.through;
        let prior = self.state.clone();
        inbox::consume_through(&mut self.state, through)?;
        if let Err(error) = self.publish_primary() {
            self.state = prior;
            return Err(error);
        }
        let DriverMode::External(driver) = &mut self.driver_mode else {
            unreachable!()
        };
        driver.offered = None;
        driver.confirmed_cursor = Some(cursor.to_owned());
        // The consumed messages can no longer ask for a decision.
        self.forget_consumed_actionable(through);
        self.publish_snapshot();
        // The acknowledgement changes what other observers can see, so it moves the frontier.
        self.bump_delivery();
        Ok(cursor.to_owned())
    }

    /// Replays the outstanding offered batch exactly as it was offered.
    pub(super) fn replay_offered(&self) -> Option<EventBatch> {
        let DriverMode::External(driver) = &self.driver_mode else {
            unreachable!()
        };
        let offered = driver.offered.as_ref()?;
        let mut events = Vec::with_capacity(offered.sequences.len());
        for sequence in &offered.sequences {
            let index = self
                .state
                .inbox
                .binary_search_by_key(sequence, |record| record.sequence)
                .ok()?;
            events.push(project_event(self.runtime_epoch, &self.state.inbox[index]));
        }
        Some(EventBatch {
            events,
            timed_out: false,
            cursor: offered.cursor.clone(),
            has_more: offered.has_more,
        })
    }

    /// Offers the bounded unconsumed prefix and remembers it for exact replay.
    pub(super) fn offer_pending(&mut self) -> Result<EventBatch, ThreadError> {
        let epoch = self.runtime_epoch;
        let confirmed = self.state.consumed_messages;
        let confirmed_cursor = self.confirmed_cursor();
        let DriverMode::External(driver) = &mut self.driver_mode else {
            unreachable!()
        };
        let mut batch = EventBatch {
            events: Vec::new(),
            cursor: confirmed_cursor,
            timed_out: false,
            has_more: false,
        };
        let mut sequences = Vec::new();
        let mut bytes = 2;
        let mut through = confirmed;
        for (record, deliver) in inbox::pending_delivery(&self.state, None) {
            if !deliver {
                through = record.sequence;
                continue;
            }
            let event = project_event(epoch, record);
            let size = event.to_string().len() + 1;
            if batch.events.len() == MAX_PAGE_EVENTS || bytes + size > MAX_PAGE_BYTES {
                batch.has_more = true;
                break;
            }
            bytes += size;
            through = record.sequence;
            sequences.push(through);
            batch.events.push(event);
        }
        if !batch.events.is_empty() {
            batch.cursor = format!("{epoch}:{through}:{}", uuid::Uuid::new_v4());
            driver.offered = Some(OfferedBatch {
                through,
                cursor: batch.cursor.clone(),
                sequences,
                has_more: batch.has_more,
            });
        }
        Ok(batch)
    }

    /// Whether the owner holds a record the observer could receive right now.
    pub(super) fn has_deliverable_pending(&self) -> bool {
        inbox::pending_delivery(&self.state, None).any(|(_, deliver)| deliver)
    }
}

pub(super) fn project_event(epoch: current::RuntimeEpoch, record: &inbox::InboxRecord) -> Value {
    let message = &record.message;
    let event = if record.is_program_tick() {
        serde_json::from_str::<Value>(message.payload.content()).ok()
    } else if record.is_task_completion() {
        message.context.first().and_then(|content| match content {
            ContextContent::Text { text } => serde_json::from_str::<Value>(text).ok(),
            _ => None,
        })
    } else {
        None
    };
    let prefix = |text: &str| background::utf8_prefix(text, 512).to_owned();
    let mut event = event.filter(Value::is_object).unwrap_or_else(|| {
        let reference = format!("{epoch}:{}", record.sequence);
        let full = json!({
            "event": "message",
            "messageRef": reference,
            "payload": message.payload,
            "content": message.context,
        });
        if full.to_string().len() <= MAX_INLINE_MESSAGE_BYTES {
            return full;
        }
        json!({
            "event": "message",
            "messageRef": reference,
            "truncated": true,
            "content": message.context.iter().filter_map(|item| match item {
                ContextContent::Text { text } => Some(json!({"type":"text", "text": prefix(text)})),
                _ => None,
            }).take(3).collect::<Vec<_>>(),
            "payloadFormat": prefix(message.payload.format()),
            "payloadPreview": prefix(message.payload.content()),
            "payloadBytes": message.payload.content().len(),
            "contentBlocks": message.context.len(),
        })
    });
    let object = event
        .as_object_mut()
        .expect("event projection is an object");
    if let Some(kind) = object.remove("event") {
        object.insert("type".into(), kind);
    }
    if record.is_program_tick()
        && let Some(preview) = object.remove("output")
    {
        object.insert("preview".into(), preview);
    }
    object.insert("sequence".into(), json!(record.sequence));
    object.insert("messageId".into(), json!(message.id));
    object.insert("sourceId".into(), json!(message.source_id));
    object.insert("messageKind".into(), json!(message.kind));
    event
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tool::opaque::ToolError;

    fn user_command(command: OwnerCommand) -> UserCommand {
        let OwnerCommand::User(command) = command else {
            panic!("expected a host control command");
        };
        *command
    }

    /// Takes the next command the owner would see, or `None` when the shared buffer is empty.
    ///
    /// The fixture owner only ever has one command in flight, so a batch that holds more than one
    /// command fails the test instead of silently dropping the rest.
    async fn next_command(inbox: &mut command_queue::CommandInbox) -> Option<OwnerCommand> {
        inbox.wait_ready().await;
        try_next_command(inbox)
    }

    /// Reads the shared buffer without waiting, keeping the assertions non-blocking.
    ///
    /// A dropped command would hide exactly the receipts and cleanups these tests observe, so the
    /// batch length is asserted before its single command is returned in FIFO order.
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

    fn inbox_message(id: &str) -> inbox::ThreadMessage {
        inbox::ThreadMessage {
            id: id.to_owned(),
            source_id: "host".into(),
            kind: crate::context::AgentMessageKind::Report,
            payload: OpaquePayload::text("body"),
            context: Vec::new(),
        }
    }

    fn program_input(code: &str) -> OpaquePayload {
        OpaquePayload::new(
            "application/json",
            1,
            serde_json::json!({"code": code, "wakeIntervalMs": -1}).to_string(),
        )
        .unwrap()
    }

    fn external_program(code: &str, key: Option<&str>) -> ExternalProgram {
        ExternalProgram {
            input: program_input(code),
            client_request_id: key.map(str::to_owned),
            prompt_id: None,
        }
    }

    /// Installs a Program author that never finishes on its own, so admitted Programs keep
    /// occupying their slot until the host cancels them.
    async fn install_holding_program(host: &AgentHost) {
        super::super::native_tests::install(
            host,
            |_, context| async move {
                context.cancellation.cancelled().await;
                let outcome: Result<ToolOutput, ToolError> =
                    Err(ToolError::new(ThreadError::Cancelled));
                outcome
            },
            Vec::new(),
        )
        .await;
    }

    async fn wait_all_programs_terminal(host: &AgentHost) {
        let mut snapshots = host.subscribe();
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            loop {
                let snapshot = snapshots.next().await.expect("owner stays open");
                if snapshot
                    .tasks
                    .values()
                    .all(|task| task.status.is_terminal())
                {
                    break;
                }
            }
        })
        .await
        .expect("every submitted external Program reaches a terminal state");
    }

    async fn acknowledge_all_offered(host: &AgentHost) {
        let deadline = || Instant::now() + std::time::Duration::from_secs(30);
        let mut cursor = None;
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            loop {
                let batch = host
                    .observe_next_event(cursor.clone(), deadline(), CancellationToken::new())
                    .await
                    .unwrap();
                if batch.events.is_empty() {
                    break;
                }
                cursor = Some(batch.cursor);
            }
        })
        .await
        .expect("acknowledged external events drain without waiting for virtual time");
    }

    #[tokio::test(start_paused = true)]
    async fn event_deadline_covers_dispatch_and_owner_reply() {
        for expired_before_dispatch in [true, false] {
            let mut owner = AgentHost::start_external("deadline-fixture".into()).unwrap();
            let (sender, mut receiver) = command_queue::new();
            owner.commands = sender;
            let started = Instant::now();
            let deadline = started + std::time::Duration::from_millis(50);
            if expired_before_dispatch {
                tokio::time::advance(deadline - started).await;
            }
            let observation = tokio::spawn(async move {
                owner
                    .observe_next_event(Some("original".into()), deadline, CancellationToken::new())
                    .await
            });
            let command = if expired_before_dispatch {
                None
            } else {
                next_command(&mut receiver).await.map(user_command)
            };
            assert!(matches!(
                observation.await.unwrap(),
                Err(ThreadError::EventObservationTimeout)
            ));
            assert_eq!(Instant::now(), deadline);
            assert!(
                try_next_command(&mut receiver).is_none(),
                "an expired observation must not leave a ghost command behind"
            );
            if let Some(UserCommand::InspectObservation(_, _, cancellation, reply)) = command {
                assert!(reply.is_closed());
                assert!(cancellation.is_cancelled());
            } else {
                assert!(expired_before_dispatch);
                assert!(try_next_command(&mut receiver).is_none());
            }
        }
    }

    #[tokio::test(start_paused = true)]
    async fn delivery_wait_uses_only_owner_facts_not_time_or_snapshot_updates() {
        use super::super::observe::{
            JoinCondition, Observation, ObservationReason, ObserveRequest,
        };
        use super::super::subscription::OwnerPublication;
        use std::time::Duration;

        for (milestones, updates) in [(&[60, 120][..], 0), (&[60, 240, 600][..], 10_000)] {
            let mut owner = AgentHost::start_external("silent-observation".into()).unwrap();
            let snapshot = Arc::new(owner.snapshot());
            let (snapshots, receiver) = tokio::sync::watch::channel(OwnerPublication {
                snapshot: snapshot.clone(),
                binding: None,
            });
            let (frontier, deliveries) = tokio::sync::watch::channel(0);
            let (mailbox, mut commands) = command_queue::new();
            owner.snapshots = receiver;
            owner.delivery = deliveries;
            owner.commands = mailbox;
            let expected =
                serde_json::json!({"type":"task_completed","id":"fixture","status":"succeeded"});
            let answer = |finished| Observation {
                batch: EventBatch {
                    events: if finished {
                        vec![expected.clone()]
                    } else {
                        vec![]
                    },
                    timed_out: false,
                    cursor: "confirmed".into(),
                    has_more: false,
                },
                settled: vec![],
                satisfied: finished,
                reason: if finished {
                    ObservationReason::Condition
                } else {
                    ObservationReason::Pending
                },
                targets: vec![],
            };
            let observed = tokio::spawn(async move {
                owner
                    .observe_join(
                        ObserveRequest::new(JoinCondition::Any),
                        CancellationToken::new(),
                    )
                    .await
            });
            let Some(UserCommand::InspectObservation(_, _, _, reply)) =
                next_command(&mut commands).await.map(user_command)
            else {
                panic!("expected initial owner read");
            };
            reply.send(Ok(answer(false))).unwrap();

            for _ in 0..updates {
                snapshots.send_replace(OwnerPublication {
                    snapshot: snapshot.clone(),
                    binding: None,
                });
                tokio::task::yield_now().await;
                assert!(
                    try_next_command(&mut commands).is_none(),
                    "snapshot caused a new owner read"
                );
            }
            for step in milestones {
                tokio::time::advance(Duration::from_secs(*step)).await;
                tokio::task::yield_now().await;
                assert!(
                    try_next_command(&mut commands).is_none(),
                    "time caused a new owner read"
                );
                assert!(
                    !observed.is_finished(),
                    "time ended a wait with no deadline"
                );
            }

            frontier.send_replace(1);
            let last = tokio::time::timeout(Duration::from_secs(1), next_command(&mut commands))
                .await
                .unwrap();
            let Some(UserCommand::InspectObservation(_, _, _, reply)) = last.map(user_command)
            else {
                panic!("expected final owner read after delivery");
            };
            reply.send(Ok(answer(true))).unwrap();
            assert_eq!(observed.await.unwrap().unwrap().batch.events, [expected]);
            assert!(try_next_command(&mut commands).is_none());
        }
    }

    #[tokio::test(start_paused = true)]
    async fn event_deadline_returns_the_last_confirmed_empty_page() {
        let mut owner = AgentHost::start_external("confirmed-deadline".into()).unwrap();
        let (_snapshot_owner, snapshots) =
            tokio::sync::watch::channel(super::super::subscription::OwnerPublication {
                snapshot: Arc::new(owner.snapshot()),
                binding: None,
            });
        owner.snapshots = snapshots;
        // The reader waits on the delivery frontier, so the fixture keeps that notification
        // channel open exactly like the snapshot one: the owner is slow here, not closed.
        let (_delivery_owner, delivery) = tokio::sync::watch::channel(0u64);
        owner.delivery = delivery;
        let (sender, mut receiver) = command_queue::new();
        owner.commands = sender;
        let deadline = Instant::now() + std::time::Duration::from_millis(50);
        let read = tokio::spawn(async move {
            owner
                .observe_next_event(None, deadline, CancellationToken::new())
                .await
        });
        let Some(UserCommand::InspectObservation(_, _, _, reply)) =
            next_command(&mut receiver).await.map(user_command)
        else {
            panic!("expected original mailbox read");
        };
        reply
            .send(Ok(super::super::observe::Observation {
                batch: EventBatch {
                    events: vec![],
                    timed_out: true,
                    cursor: "confirmed".into(),
                    has_more: false,
                },
                settled: vec![],
                satisfied: false,
                reason: super::super::observe::ObservationReason::Pending,
                targets: vec![],
            }))
            .unwrap();

        let result = read.await.unwrap().unwrap();
        assert!(result.timed_out);
        assert_eq!(result.cursor, "confirmed");
        assert_eq!(Instant::now(), deadline);
        assert!(try_next_command(&mut receiver).is_none());
    }

    #[tokio::test(start_paused = true)]
    async fn external_program_limit_admits_the_boundary_and_releases_terminal_slots() {
        let host = AgentHost::start_external("external-program-limit".into()).unwrap();
        install_holding_program(&host).await;
        let mut ids = Vec::new();
        for _ in 0..MAX_PROGRAMS {
            let receipt = host
                .submit_external(external_program("hold", None), CancellationToken::new())
                .await
                .unwrap();
            assert_eq!(receipt.status, task::TaskStatus::Running);
            ids.push(receipt.id);
        }
        assert_eq!(
            host.snapshot()
                .tasks
                .values()
                .filter(|task| task.kind == task::TaskKind::Program && !task.status.is_terminal())
                .count(),
            MAX_PROGRAMS
        );
        // One over the boundary keeps the original capacity error.
        assert!(matches!(
            host.submit_external(external_program("hold", None), CancellationToken::new())
                .await,
            Err(ThreadError::ExternalRequestCapacity)
        ));
        // Only a terminal Program frees its slot again.
        let released = ids.remove(0);
        host.cancel_task(released.clone()).await.unwrap();
        tokio::time::timeout(
            std::time::Duration::from_secs(5),
            host.wait_task(&released, CancellationToken::new()),
        )
        .await
        .expect("cancelling releases the Program")
        .unwrap();
        let replacement = host
            .submit_external(external_program("hold", None), CancellationToken::new())
            .await
            .unwrap();
        assert_eq!(replacement.status, task::TaskStatus::Running);
        for id in ids {
            let _ = host.cancel_task(id).await;
        }
        let _ = host.cancel_task(replacement.id).await;
        tokio::time::timeout(std::time::Duration::from_secs(5), host.close())
            .await
            .expect("close settles the cancelled Programs")
            .unwrap();
    }

    #[tokio::test(start_paused = true)]
    async fn pending_event_limit_refuses_the_boundary_crossing_and_releases_through_ack() {
        let host = AgentHost::start_external("external-pending-limit".into()).unwrap();
        install_holding_program(&host).await;
        for index in 0..MAX_PENDING_EVENTS - 1 {
            host.send_message(inbox_message(&format!("pending-{index}")))
                .await
                .unwrap();
        }
        assert_eq!(host.snapshot().inbox.len(), MAX_PENDING_EVENTS - 1);
        // One below the limit still admits one Program.
        let boundary = host
            .submit_external(external_program("hold", None), CancellationToken::new())
            .await
            .unwrap();
        assert_eq!(boundary.status, task::TaskStatus::Running);
        host.send_message(inbox_message("pending-boundary"))
            .await
            .unwrap();
        assert_eq!(host.snapshot().inbox.len(), MAX_PENDING_EVENTS);
        assert!(matches!(
            host.submit_external(external_program("hold", None), CancellationToken::new())
                .await,
            Err(ThreadError::ExternalRequestCapacity)
        ));
        // Acknowledging the offered batch prunes consumed records and makes room again.
        let deadline = || Instant::now() + std::time::Duration::from_secs(30);
        let offered = host
            .observe_next_event(None, deadline(), CancellationToken::new())
            .await
            .unwrap();
        assert!(!offered.events.is_empty());
        let acked = host
            .observe_next_event(
                Some(offered.cursor.clone()),
                deadline(),
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert_ne!(acked.cursor, offered.cursor);
        assert!(host.snapshot().inbox.len() < MAX_PENDING_EVENTS);
        let after_ack = host
            .submit_external(external_program("hold", None), CancellationToken::new())
            .await
            .unwrap();
        assert_eq!(after_ack.status, task::TaskStatus::Running);
        let _ = host.cancel_task(boundary.id).await;
        let _ = host.cancel_task(after_ack.id).await;
        tokio::time::timeout(std::time::Duration::from_secs(5), host.close())
            .await
            .expect("close settles the cancelled Programs")
            .unwrap();
    }

    #[tokio::test(start_paused = true)]
    async fn request_key_limit_admits_the_boundary_and_keeps_idempotent_replay() {
        let host = AgentHost::start_external("external-request-limit".into()).unwrap();
        super::super::native_tests::install(
            &host,
            |_, _| async {
                let outcome: Result<ToolOutput, ToolError> = Ok(ToolOutput::json(
                    serde_json::json!({"output": "done", "error": null}),
                ));
                outcome
            },
            Vec::new(),
        )
        .await;
        let input = program_input("done");
        let mut last = None;
        for index in 0..MAX_REQUEST_KEYS {
            let receipt = host
                .submit_external(
                    ExternalProgram {
                        input: input.clone(),
                        client_request_id: Some(format!("request-{index}")),
                        prompt_id: None,
                    },
                    CancellationToken::new(),
                )
                .await
                .unwrap();
            last = Some(receipt);
            if (index + 1) % 48 == 0 {
                wait_all_programs_terminal(&host).await;
                acknowledge_all_offered(&host).await;
            }
        }
        wait_all_programs_terminal(&host).await;
        acknowledge_all_offered(&host).await;
        let last = last.unwrap();
        // One new key over the boundary keeps the original capacity error.
        assert!(matches!(
            host.submit_external(
                ExternalProgram {
                    input: input.clone(),
                    client_request_id: Some(format!("request-{MAX_REQUEST_KEYS}")),
                    prompt_id: None,
                },
                CancellationToken::new(),
            )
            .await,
            Err(ThreadError::ExternalRequestCapacity)
        ));
        // A repeated key is idempotent even at capacity and starts no second Program.
        let replay = host
            .submit_external(
                ExternalProgram {
                    input: input.clone(),
                    client_request_id: Some(format!("request-{}", MAX_REQUEST_KEYS - 1)),
                    prompt_id: None,
                },
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert_eq!(replay.id, last.id);
        // The same key with a different body is refused before any side effect.
        assert!(matches!(
            host.submit_external(
                ExternalProgram {
                    input: program_input("different"),
                    client_request_id: Some(format!("request-{}", MAX_REQUEST_KEYS - 1)),
                    prompt_id: None,
                },
                CancellationToken::new(),
            )
            .await,
            Err(ThreadError::InvalidExternalRequestId)
        ));
        // Key validation keeps its own error instead of reporting the capacity rule.
        assert!(matches!(
            host.submit_external(
                ExternalProgram {
                    input: input.clone(),
                    client_request_id: Some("bad key!".into()),
                    prompt_id: None,
                },
                CancellationToken::new(),
            )
            .await,
            Err(ThreadError::InvalidExternalRequestId)
        ));
        host.close().await.unwrap();
    }
}

#[cfg(test)]
#[tokio::test]
async fn event_batches_cross_both_count_and_byte_limits_without_losing_the_prefix() {
    let owner = AgentHost::start_external("paged-events".into()).unwrap();
    let ids = (0..45)
        .map(|index| format!("message-{index}"))
        .collect::<Vec<_>>();
    for (index, id) in ids.iter().enumerate() {
        let text = if index >= 39 {
            "原".repeat(2300)
        } else {
            "短".into()
        };
        owner
            .send_message(inbox::ThreadMessage {
                id: id.clone(),
                source_id: "agent-origin".into(),
                kind: crate::context::AgentMessageKind::Report,
                payload: OpaquePayload::text(text),
                context: vec![],
            })
            .await
            .unwrap();
    }
    let mut cursor = None;
    let mut found = Vec::new();
    let mut sizes = Vec::new();
    loop {
        let deadline = || Instant::now() + std::time::Duration::from_secs(2);
        let batch = owner
            .observe_next_event(cursor.clone(), deadline(), CancellationToken::new())
            .await
            .unwrap();
        assert!(!batch.events.is_empty());
        assert!(serde_json::to_vec(&batch.events).unwrap().len() <= MAX_PAGE_BYTES);
        assert!(batch.events.len() <= MAX_PAGE_EVENTS);
        let replay = owner
            .observe_next_event(cursor, deadline(), CancellationToken::new())
            .await
            .unwrap();
        assert_eq!(batch.cursor, replay.cursor);
        assert_eq!(batch.events, replay.events);
        sizes.push(batch.events.len());
        found.extend(
            batch
                .events
                .iter()
                .map(|item| item["messageId"].as_str().unwrap().to_owned()),
        );
        cursor = Some(batch.cursor);
        if !batch.has_more {
            break;
        }
    }
    assert_eq!(sizes[0], MAX_PAGE_EVENTS);
    assert_eq!(
        sizes.len(),
        3,
        "the larger originals also cross the byte budget"
    );
    assert_eq!(found, ids);
    assert!(owner.snapshot().tasks.is_empty());
    owner.close().await.unwrap();
}
