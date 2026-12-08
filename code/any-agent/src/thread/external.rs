//! Host-driven Program admission and acknowledged observation of the Thread inbox.
use super::*;
use crate::control::discover_tools::{DiscoveryInput, discover};
use crate::tool::{ToolOutput, opaque::BindingExecution};
use serde::Serialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use tokio::time::Instant;

const MAX_PENDING_EVENTS: usize = 512;
const MAX_PROGRAMS: usize = 64;
const MAX_REQUEST_KEYS: usize = 4096;
const MAX_PAGE_BYTES: usize = 32 * 1024;
const MAX_PAGE_EVENTS: usize = 32;
const MAX_INLINE_MESSAGE_BYTES: usize = 8 * 1024;

/// A trusted host submits original Program input under its current prompt scope.
#[derive(Debug)]
pub struct ExternalProgram {
    pub input: OpaquePayload,
    pub client_request_id: Option<String>,
    pub prompt_id: Option<String>,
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
pub(in crate::thread) struct EventObservation {
    cursor: Option<String>,
    deadline: Instant,
    cancellation: CancellationToken,
}

impl EventObservation {
    fn check(&self) -> Result<(), ThreadError> {
        if self.cancellation.is_cancelled() {
            return Err(ThreadError::Cancelled);
        }
        if Instant::now() >= self.deadline {
            return Err(ThreadError::EventObservationTimeout);
        }
        Ok(())
    }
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

struct OfferedBatch {
    through: u64,
    cursor: String,
    sequences: Vec<u64>,
    has_more: bool,
}

#[derive(Debug)]
pub(super) enum EventOriginal {
    Live(inbox::ThreadMessage),
    Stored(cold::StorageHandle, String),
}

impl AgentHost {
    /// Cancelling the observer can prevent admission. Accepted Programs use the owner lifetime.
    pub async fn submit_external(
        &self,
        call: ExternalProgram,
        observer: CancellationToken,
    ) -> Result<task::TaskReceipt, ThreadError> {
        let admission = observer.child_token();
        let _cancel_when_dropped = admission.clone().drop_guard();
        let (reply, response) = oneshot::channel();
        let submit = async {
            self.user_commands
                .send(UserCommand::SubmitExternal(call, admission, reply))
                .await
                .map_err(|_| ThreadError::Closed)?;
            match response.await.map_err(|_| ThreadError::Closed)?? {
                Admission::Receipt(receipt) => Ok(receipt),
                Admission::ReadOriginal { id, reader } => reader
                    .durable(&id, &observer, || std::future::ready(Ok(())))
                    .await?
                    .filter(|fact| fact.task.external_epoch == Some(self.runtime_epoch))
                    .map(|fact| (&fact.task).into())
                    .ok_or(ThreadError::TaskNotFound { task_id: id }),
            }
        };
        tokio::select! {
            biased;
            _ = observer.cancelled() => Err(ThreadError::Cancelled),
            result = submit => result,
        }
    }

    pub async fn discover_external(
        &self,
        input: DiscoveryInput,
    ) -> Result<ToolOutput, ThreadError> {
        let (reply, response) = oneshot::channel();
        self.user_commands
            .send(UserCommand::DiscoverExternal(input, reply))
            .await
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
        self.user_commands
            .send(UserCommand::StopExternalScope(scope.clone(), reply))
            .await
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
        self.user_commands
            .send(UserCommand::ExternalTaskReader(key, reply))
            .await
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
            self.user_commands
                .send(UserCommand::ExternalEventOriginal(sequence, reply))
                .await
                .map_err(|_| ThreadError::Closed)?;
            match response.await.map_err(|_| ThreadError::Closed)?? {
                EventOriginal::Live(message) => Ok(message),
                EventOriginal::Stored(store, thread) => store
                    .0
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

    /// Each read is serialized with publication and ACK. The mailbox never waits for an event.
    pub async fn observe_next_event(
        &self,
        cursor: Option<String>,
        deadline: Instant,
        observer: CancellationToken,
    ) -> Result<EventBatch, ThreadError> {
        let mut updates = self.snapshots.clone();
        let cancellation = observer.child_token();
        let _cancel_on_drop = cancellation.clone().drop_guard();
        let mut confirmed = None;
        loop {
            if Instant::now() >= deadline {
                return confirmed.ok_or(ThreadError::EventObservationTimeout);
            }
            updates.mark_unchanged();
            let (reply, response) = oneshot::channel();
            let observation = EventObservation {
                cursor: cursor.clone(),
                deadline,
                cancellation: cancellation.clone(),
            };
            let read = async {
                self.user_commands
                    .send(UserCommand::ReadExternalEvents(observation, reply))
                    .await
                    .map_err(|_| ThreadError::Closed)?;
                response.await.map_err(|_| ThreadError::Closed)?
            };
            let batch = tokio::select! {
                biased;
                _ = observer.cancelled() => return Err(ThreadError::Cancelled),
                result = read => match result {
                    Err(ThreadError::EventObservationTimeout) => {
                        return confirmed.ok_or(ThreadError::EventObservationTimeout);
                    }
                    result => result?,
                },
                _ = tokio::time::sleep_until(deadline) => {
                    return confirmed.ok_or(ThreadError::EventObservationTimeout);
                }
            };
            if !batch.events.is_empty() {
                return Ok(batch);
            }
            confirmed = Some(batch);
            tokio::select! {
                biased;
                _ = observer.cancelled() => return Err(ThreadError::Cancelled),
                change = updates.changed() => change.map_err(|_| ThreadError::Closed)?,
                _ = tokio::time::sleep_until(deadline) => return confirmed.ok_or(ThreadError::EventObservationTimeout),
            }
        }
    }
}

impl Owner {
    fn check_external_open(&self) -> Result<(), ThreadError> {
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
            .clone()
            .map(|store| EventOriginal::Stored(store, self.id.clone()))
            .ok_or(ThreadError::EventOriginalUnavailable)
    }

    pub(super) fn discover_external(
        &self,
        input: DiscoveryInput,
    ) -> Result<ToolOutput, ThreadError> {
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
        observer: CancellationToken,
    ) -> Result<Admission, ThreadError> {
        self.check_external_open()?;
        if observer.is_cancelled() {
            return Err(ThreadError::Cancelled);
        }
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
                return Ok(self.external_receipt(id).map_or_else(
                    || Admission::ReadOriginal {
                        id: id.clone(),
                        reader: task_access::TaskReader::new(self),
                    },
                    Admission::Receipt,
                ));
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
            || !self.storage_admission_ready()
        {
            return Err(ThreadError::StoragePressure);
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
                return Err(error.into_thread_error());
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
        Ok(Admission::Receipt(task::TaskReceipt {
            id: task_id,
            status: task::TaskStatus::Running,
        }))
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

    pub(super) fn read_external_events(
        &mut self,
        observation: EventObservation,
    ) -> Result<EventBatch, ThreadError> {
        observation.check()?;
        self.check_external_open()?;
        self.prepare_inbox_delivery()?;
        observation.check()?;
        let cursor = observation.cursor;
        let mut confirmed = self.state.consumed_messages;
        let epoch = self.runtime_epoch;
        let initial = format!("{epoch}:0");
        let DriverMode::External(driver) = &mut self.driver_mode else {
            unreachable!()
        };
        let mut confirmed_cursor = driver.confirmed_cursor.clone().unwrap_or(initial);
        if cursor.as_ref().is_some_and(|cursor| cursor.len() > 100) {
            return Err(ThreadError::InvalidEventCursor);
        }
        if let Some(cursor) = cursor
            && cursor != confirmed_cursor
        {
            if let Some(offered) = &driver.offered
                && offered.cursor == cursor
            {
                confirmed = offered.through;
                let prior = self.state.clone();
                inbox::consume_through(&mut self.state, confirmed)?;
                if let Err(error) = self.publish_primary() {
                    self.state = prior;
                    return Err(error);
                }
                let DriverMode::External(driver) = &mut self.driver_mode else {
                    unreachable!()
                };
                driver.offered = None;
                driver.confirmed_cursor = Some(cursor.clone());
                confirmed_cursor = cursor;
                self.publish_snapshot();
            } else {
                let old = cursor.split(':').collect::<Vec<_>>();
                return Err(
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
                    },
                );
            }
        }
        let DriverMode::External(driver) = &mut self.driver_mode else {
            unreachable!()
        };
        if let Some(offered) = &driver.offered {
            let mut events = Vec::with_capacity(offered.sequences.len());
            for sequence in &offered.sequences {
                let index = self
                    .state
                    .inbox
                    .binary_search_by_key(sequence, |record| record.sequence)
                    .map_err(|_| ThreadError::InvalidIdentity)?;
                events.push(project_event(epoch, &self.state.inbox[index]));
            }
            return Ok(EventBatch {
                events,
                timed_out: false,
                cursor: offered.cursor.clone(),
                has_more: offered.has_more,
            });
        }
        let mut batch = EventBatch {
            events: Vec::new(),
            cursor: confirmed_cursor,
            timed_out: true,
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
            batch.timed_out = false;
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
}

fn project_event(epoch: current::RuntimeEpoch, record: &inbox::InboxRecord) -> Value {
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

    #[tokio::test(start_paused = true)]
    async fn event_deadline_includes_a_full_mailbox_and_an_unanswered_command() {
        for mailbox_full in [true, false] {
            let mut owner = AgentHost::start_external("deadline-fixture".into()).unwrap();
            let (sender, mut receiver) = tokio::sync::mpsc::channel(1);
            owner.user_commands = sender;
            if mailbox_full {
                let (reply, _) = oneshot::channel();
                owner
                    .user_commands
                    .send(UserCommand::StopExternalScope("buffer".into(), reply))
                    .await
                    .unwrap();
            }

            let started = Instant::now();
            let deadline = started + std::time::Duration::from_millis(50);
            let observation = tokio::spawn(async move {
                owner
                    .observe_next_event(Some("original".into()), deadline, CancellationToken::new())
                    .await
            });
            let command = if mailbox_full {
                None
            } else {
                receiver.recv().await
            };
            assert!(matches!(
                observation.await.unwrap(),
                Err(ThreadError::EventObservationTimeout)
            ));
            assert_eq!(Instant::now(), deadline);
            if let Some(UserCommand::ReadExternalEvents(observation, reply)) = command {
                assert!(reply.is_closed());
                assert!(observation.cancellation.is_cancelled());
            } else {
                assert!(mailbox_full);
                assert!(matches!(
                    receiver.try_recv(),
                    Ok(UserCommand::StopExternalScope(_, _))
                ));
                assert!(receiver.try_recv().is_err());
            }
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
        let (sender, mut receiver) = tokio::sync::mpsc::channel(1);
        owner.user_commands = sender;
        let deadline = Instant::now() + std::time::Duration::from_millis(50);
        let read = tokio::spawn(async move {
            owner
                .observe_next_event(None, deadline, CancellationToken::new())
                .await
        });
        let Some(UserCommand::ReadExternalEvents(_, reply)) = receiver.recv().await else {
            panic!("expected original mailbox read");
        };
        reply
            .send(Ok(EventBatch {
                events: vec![],
                timed_out: true,
                cursor: "confirmed".into(),
                has_more: false,
            }))
            .unwrap();

        let result = read.await.unwrap().unwrap();
        assert!(result.timed_out);
        assert_eq!(result.cursor, "confirmed");
        assert_eq!(Instant::now(), deadline);
        assert!(receiver.try_recv().is_err());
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
