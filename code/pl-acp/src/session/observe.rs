//! Pull-based delivery from the session's ordered display entries.
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::sync::{Arc, Mutex, MutexGuard};

use tokio::sync::{OwnedSemaphorePermit, watch};
use tokio_util::sync::CancellationToken;

use super::entries::{Cursor, EntryChange, EntryKind, Item, Position, Thread};
use super::{Completed, Error, PermissionId, RunId, TimedTextPerformance, message_size, schema::*};

const PAGE_ITEMS: usize = 32;
const PAGE_BYTES: usize = 1024 * 1024;
const PROBE_UPDATES: usize = 64;
const PROBE_BYTES: usize = 8 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Gap {
    WindowExceeded,
    Disconnected,
    Encoding,
}

#[derive(Debug, Clone)]
pub enum Event {
    Initialized {
        capabilities: Box<AgentCapabilities>,
        server_info: Option<Implementation>,
    },
    /// A nonempty batch of changes to the current instance's display entries.
    EntryPage {
        changes: Vec<EntryChange>,
    },
    Update(SessionNotification, Option<TimedTextPerformance>),
    /// A live sample for text already delivered through an entry change.
    TextPerformance(TimedTextPerformance),
    Ready(NewSessionResponse),
    Failed(Error),
    Permission {
        id: PermissionId,
        request: RequestPermissionRequest,
    },
    Configured(SetSessionConfigOptionResponse),
    ModeSet(SessionModeId),
    /// A host prompt was accepted by the local session owner.
    HostPromptStarted(RunId),
    /// On reattachment, the latest completion precedes Ready and is included
    /// in the snapshot counters.
    Completed(Completed),
    Gap(Gap),
}

// Display blocks are read directly from the thread. Only controls and edits to
// tools that have already been exposed need their own delivery positions.
enum Delivery {
    Tool(usize),
    Update(Arc<SessionNotification>),
    Sample(TimedTextPerformance),
    Control {
        event: Box<Event>,
        _permission_bytes: Option<OwnedSemaphorePermit>,
    },
}

struct Cut {
    end: Position,
    tools: HashMap<usize, Arc<ToolCall>>,
}

// Authentication/quota sessions consume raw responses with their own short,
// bounded lifetime, and do not allocate a business thread history.
#[derive(Default)]
struct Probe {
    sizes: VecDeque<usize>,
    bytes: usize,
    gap: Option<Gap>,
}

impl Probe {
    fn charge(&mut self, notification: &SessionNotification) -> Result<(), Gap> {
        let size = message_size(notification)
            .map_err(|_| Gap::Encoding)?
            .saturating_add(std::mem::size_of::<SessionNotification>());
        if self.sizes.len() >= PROBE_UPDATES || self.bytes.saturating_add(size) > PROBE_BYTES {
            return Err(Gap::WindowExceeded);
        }
        self.sizes.push_back(size);
        self.bytes += size;
        Ok(())
    }

    fn received(&mut self) {
        self.bytes -= self.sizes.pop_front().expect("charged probe update");
    }
}

#[derive(Default)]
struct Feed {
    next: Position,
    cursor: Cursor,
    closed: bool,
    thread: Thread,
    deliveries: BTreeMap<Position, Delivery>,
    dirty_tools: HashMap<usize, Position>,
    sample: Option<Position>,
    cut: Option<Cut>,
    plan: Option<(Position, Arc<SessionNotification>)>,
    commands: Option<(Position, Arc<SessionNotification>)>,
    probe: Option<Probe>,
}

type Shared = Arc<Mutex<Feed>>;

fn lock(feed: &Shared) -> MutexGuard<'_, Feed> {
    feed.lock().expect("ACP content feed panicked")
}

impl Feed {
    fn position(&mut self) -> Position {
        let position = self.next;
        self.next += 1;
        position
    }

    fn freeze(&mut self, end: Position) {
        self.cut = Some(Cut {
            end,
            tools: HashMap::new(),
        });
    }

    fn update(&mut self, notification: SessionNotification, attached: bool, projected: bool) {
        let position = self.position();
        match notification.update {
            SessionUpdate::UserMessageChunk(chunk) => {
                self.thread.message(position, EntryKind::User, chunk)
            }
            SessionUpdate::AgentMessageChunk(chunk) => {
                self.thread.message(position, EntryKind::Text, chunk)
            }
            SessionUpdate::AgentThoughtChunk(chunk) => {
                self.thread.message(position, EntryKind::Thought, chunk)
            }
            SessionUpdate::ToolCall(call) => {
                if let Some((index, first, previous)) = self.thread.tool(&call.tool_call_id) {
                    if attached {
                        self.mark_tool_changed(index, first, position, previous.clone());
                    }
                    if projected {
                        // The projection can intentionally remove fields. Folding it
                        // as a protocol delta would retain the original values.
                        self.thread.replace_tool(index, call);
                    } else {
                        self.thread.patch_tool(index, call.into());
                    }
                } else {
                    self.thread.insert_tool(position, call);
                }
            }
            SessionUpdate::ToolCallUpdate(patch) => self.update_tool(position, patch, attached),
            SessionUpdate::Notice(_)
            | SessionUpdate::CompactionUpdate(_)
            | SessionUpdate::CompactionSummaryChunk(_) => {
                self.thread.other(position, notification.update)
            }
            _ => self.update_control(position, notification, attached),
        }
    }

    fn update_tool(&mut self, position: Position, patch: ToolCallUpdate, attached: bool) {
        let Some((index, first, call)) = self.thread.tool(&patch.tool_call_id) else {
            let diagnosis = "Tool call not found";
            self.thread.insert_tool(
                position,
                ToolCall::new(patch.tool_call_id, diagnosis)
                    .kind(ToolKind::Fetch)
                    .status(ToolCallStatus::Failed)
                    .content(vec![diagnosis.into()]),
            );
            return;
        };
        if attached {
            self.mark_tool_changed(index, first, position, call.clone());
        }
        self.thread.patch_tool(index, patch);
    }

    fn mark_tool_changed(
        &mut self,
        index: usize,
        first: Position,
        position: Position,
        call: Arc<ToolCall>,
    ) {
        if index >= self.cursor.entry {
            let Some(cut) = &mut self.cut else {
                return;
            };
            if first >= cut.end {
                return;
            }
            cut.tools.entry(index).or_insert(call);
        }
        if let Some(previous) = self.dirty_tools.insert(index, position) {
            self.deliveries.remove(&previous);
        }
        self.deliveries.insert(position, Delivery::Tool(index));
    }

    fn update_control(
        &mut self,
        position: Position,
        notification: SessionNotification,
        attached: bool,
    ) {
        let update = Arc::new(notification);
        match update.update {
            SessionUpdate::Plan(_) => self.plan = Some((position, update.clone())),
            SessionUpdate::AvailableCommandsUpdate(_) => {
                self.commands = Some((position, update.clone()))
            }
            _ => {}
        }
        if attached {
            self.deliveries.insert(position, Delivery::Update(update));
        }
    }

    fn sample(&mut self, performance: TimedTextPerformance) {
        if let Some(previous) = self.sample.take() {
            self.deliveries.remove(&previous);
        }
        let position = self.position();
        self.deliveries
            .insert(position, Delivery::Sample(performance));
        self.sample = Some(position);
    }

    fn read(&mut self, page: &mut Vec<Item>, replaying: bool) -> Option<Delivery> {
        let mut bytes = 0usize;
        while page.len() < PAGE_ITEMS {
            let next = self.thread.next(self.cursor);
            let pending = (!replaying)
                .then(|| self.deliveries.first_key_value())
                .flatten();
            if let Some((&position, delivery)) = pending
                && next.as_ref().is_none_or(|(next, _, _)| position < *next)
            {
                if let Delivery::Tool(index) = delivery {
                    let item = self.thread.tool_item(*index);
                    if !push_page(page, &mut bytes, item) {
                        break;
                    }
                    self.dirty_tools.remove(index);
                    self.deliveries.remove(&position);
                    continue;
                }
                if !page.is_empty() {
                    break;
                }
                let delivery = self.deliveries.remove(&position);
                match &delivery {
                    Some(Delivery::Sample(_)) => self.sample = None,
                    Some(Delivery::Update(_)) => {
                        if let Some(probe) = &mut self.probe {
                            probe.received();
                        }
                    }
                    Some(Delivery::Control { event, .. }) if matches!(**event, Event::Ready(_)) => {
                        self.cut = None;
                    }
                    _ => {}
                }
                return delivery;
            }
            let Some((position, item, cursor)) = next else {
                break;
            };
            if replaying && self.cut.as_ref().is_none_or(|cut| position >= cut.end) {
                break;
            }
            let tool_index = match &item {
                Item::Tool { index, .. } => Some(*index),
                _ => None,
            };
            if !push_page(page, &mut bytes, item) {
                break;
            }
            if let Some(index) = tool_index
                && let Some(call) = self.cut.as_mut().and_then(|cut| cut.tools.remove(&index))
            {
                *page.last_mut().expect("accepted tool") = Item::Tool { index, call };
            }
            self.cursor = cursor;
        }
        None
    }
}

fn push_page(page: &mut Vec<Item>, bytes: &mut usize, item: Item) -> bool {
    let size = match &item {
        Item::Chunk { chunk, .. } => match &chunk.content {
            ContentBlock::Text(text) => text.text.len().max(1),
            _ => PAGE_BYTES,
        },
        _ => PAGE_BYTES,
    };
    let total = bytes.saturating_add(size);
    if !page.is_empty() && total > PAGE_BYTES {
        return false;
    }
    *bytes = total;
    page.push(item);
    true
}

fn entry_page(items: Vec<Item>) -> Event {
    let mut changes = Vec::with_capacity(items.len());
    for item in items {
        let change = match item {
            Item::Chunk {
                index,
                part,
                kind,
                client_input_id,
                chunk,
            } => {
                if let Some(EntryChange::Message {
                    index: last_index,
                    part: last_part,
                    chunks,
                    ..
                }) = changes.last_mut()
                    && (*last_index, *last_part) == (index as u64, part as u64)
                {
                    chunks.push((*chunk).clone());
                    continue;
                }
                EntryChange::Message {
                    index: index as u64,
                    part: part as u64,
                    kind,
                    client_input_id,
                    chunks: vec![(*chunk).clone()],
                }
            }
            Item::Tool { index, call } => EntryChange::Tool {
                index: index as u64,
                call: (*call).clone(),
            },
            Item::Other { index, update } => EntryChange::Other {
                index: index as u64,
                update: (*update).clone(),
            },
        };
        changes.push(change);
    }
    Event::EntryPage { changes }
}

pub struct Observer {
    feed: Shared,
    changed: watch::Receiver<()>,
    lifetime: CancellationToken,
    initialized: Option<Box<Event>>,
    replacement_completed: Option<Box<Completed>>,
    replacement_ready: Option<NewSessionResponse>,
    replacement_controls: VecDeque<Arc<SessionNotification>>,
    ended: bool,
}

impl Observer {
    /// Pull a bounded page or the next ordered control. A terminated session
    /// still yields its unread entries and controls.
    pub async fn recv(&mut self) -> Option<Event> {
        if self.ended {
            return None;
        }
        if let Some(initialized) = self.initialized.take() {
            return Some(*initialized);
        }
        loop {
            self.changed.borrow_and_update();
            let mut page = Vec::new();
            let (delivery, closed) = {
                let mut feed = lock(&self.feed);
                if let Some(gap) = feed.probe.as_ref().and_then(|probe| probe.gap) {
                    self.ended = true;
                    return Some(Event::Gap(gap));
                }
                let replaying = self.replacement_ready.is_some();
                let delivery = feed.read(&mut page, replaying);
                if replaying && page.is_empty() {
                    feed.cut = None;
                }
                (delivery, feed.closed || self.changed.has_changed().is_err())
            };
            if !page.is_empty() {
                return Some(entry_page(page));
            }
            if self.replacement_ready.is_some() {
                if let Some(update) = self.replacement_controls.pop_front() {
                    return Some(Event::Update((*update).clone(), None));
                }
                if let Some(completed) = self.replacement_completed.take() {
                    return Some(Event::Completed(*completed));
                }
                return self.replacement_ready.take().map(Event::Ready);
            }
            match delivery {
                Some(Delivery::Update(update)) => {
                    return Some(Event::Update((*update).clone(), None));
                }
                Some(Delivery::Sample(performance)) => {
                    return Some(Event::TextPerformance(performance));
                }
                Some(Delivery::Control { event, .. }) => return Some(*event),
                Some(Delivery::Tool(_)) => {
                    unreachable!("tool deliveries are part of an entry page")
                }
                None if closed => {
                    let thread = std::mem::take(&mut lock(&self.feed).thread);
                    drop(thread);
                    self.ended = true;
                    return None;
                }
                None => {
                    let _ = self.changed.changed().await;
                }
            }
        }
    }
}

impl Drop for Observer {
    fn drop(&mut self) {
        let mut feed = lock(&self.feed);
        let deliveries = std::mem::take(&mut feed.deliveries);
        let cut = feed.cut.take();
        feed.dirty_tools.clear();
        feed.sample = None;
        let thread = feed.closed.then(|| std::mem::take(&mut feed.thread));
        self.lifetime.cancel();
        drop(feed);
        drop((deliveries, cut, thread));
    }
}

pub(super) struct Sender {
    feed: Shared,
    changed: watch::Sender<()>,
    lifetime: CancellationToken,
}

pub(super) fn channel() -> (Sender, Observer) {
    make_channel(Feed::default())
}

pub(super) fn probe_channel() -> (Sender, Observer) {
    make_channel(Feed {
        probe: Some(Probe::default()),
        ..Feed::default()
    })
}

fn make_channel(feed: Feed) -> (Sender, Observer) {
    let sender = Sender {
        feed: Arc::new(Mutex::new(feed)),
        changed: watch::channel(()).0,
        lifetime: CancellationToken::new(),
    };
    let observer = sender.observer();
    (sender, observer)
}

impl Sender {
    fn observer(&self) -> Observer {
        Observer {
            feed: self.feed.clone(),
            changed: self.changed.subscribe(),
            lifetime: self.lifetime.clone(),
            initialized: None,
            replacement_completed: None,
            replacement_ready: None,
            replacement_controls: VecDeque::new(),
            ended: false,
        }
    }

    pub(super) fn reobserve(
        &mut self,
        initialized: Event,
        completed: Option<Completed>,
        ready: NewSessionResponse,
    ) -> Observer {
        self.lifetime = CancellationToken::new();
        let mut feed = lock(&self.feed);
        let end = feed.next;
        feed.cursor = Cursor::default();
        feed.freeze(end);
        let mut controls: Vec<_> = [feed.plan.clone(), feed.commands.clone()]
            .into_iter()
            .flatten()
            .collect();
        controls.sort_by_key(|(position, _)| *position);
        drop(feed);
        let mut observer = self.observer();
        observer.initialized = Some(Box::new(initialized));
        observer.replacement_completed = completed.map(Box::new);
        observer.replacement_ready = Some(ready);
        observer.replacement_controls = controls.into_iter().map(|(_, update)| update).collect();
        observer
    }

    pub(super) fn close(&mut self) {
        let mut feed = lock(&self.feed);
        feed.closed = true;
        feed.plan = None;
        feed.commands = None;
        let retired = self
            .lifetime
            .is_cancelled()
            .then(|| std::mem::take(&mut feed.thread));
        drop(feed);
        self.changed.send_replace(());
        drop(retired);
    }

    pub(super) fn invalidated(&self) -> impl Future<Output = ()> + Send + 'static {
        self.lifetime.clone().cancelled_owned()
    }

    pub(super) fn gap(&self) -> Option<Gap> {
        self.lifetime.is_cancelled().then(|| {
            lock(&self.feed)
                .probe
                .as_ref()
                .and_then(|probe| probe.gap)
                .unwrap_or(Gap::Disconnected)
        })
    }

    pub(super) fn publish_prompt(
        &mut self,
        content: Vec<ContentBlock>,
        client_input_id: Option<Arc<str>>,
        send: impl FnOnce() -> Result<(), agent_client_protocol::Error>,
    ) -> Result<(), agent_client_protocol::Error> {
        let mut feed = lock(&self.feed);
        if feed.probe.is_some() {
            drop(feed);
            return send();
        }
        if content.is_empty() {
            send()?;
            feed.thread.start_prompt_without_user_entry();
            return Ok(());
        }
        // Publish into the thread before dispatch. Readers cannot observe the
        // staged entry if the SDK fails to enqueue the request synchronously.
        let position = feed.next;
        feed.thread.prompt(position, content, client_input_id);
        if let Err(error) = send() {
            feed.thread.discard_unsent_prompt();
            return Err(error);
        }
        feed.next += 1;
        drop(feed);
        self.changed.send_replace(());
        Ok(())
    }

    pub(super) fn update(
        &mut self,
        notification: SessionNotification,
        performance: Option<TimedTextPerformance>,
        projected: bool,
    ) {
        let mut feed = lock(&self.feed);
        let attached = !self.lifetime.is_cancelled();
        if let Some(probe) = &mut feed.probe {
            if !attached {
                return;
            }
            if let Err(gap) = probe.charge(&notification) {
                probe.gap = Some(gap);
                let deliveries = std::mem::take(&mut feed.deliveries);
                self.lifetime.cancel();
                drop(feed);
                self.changed.send_replace(());
                drop(deliveries);
                return;
            }
            let position = feed.position();
            feed.deliveries
                .insert(position, Delivery::Update(Arc::new(notification)));
        } else {
            feed.update(notification, attached, projected);
            if let Some(performance) = performance.filter(|_| attached) {
                feed.sample(performance);
            }
        }
        drop(feed);
        if attached {
            self.changed.send_replace(());
        }
    }

    pub(super) fn send(
        &mut self,
        event: Event,
        permission_bytes: Option<OwnedSemaphorePermit>,
    ) -> Option<Position> {
        let mut feed = lock(&self.feed);
        if self.lifetime.is_cancelled() {
            return None;
        }
        let position = feed.position();
        if matches!(event, Event::Ready(_)) {
            feed.freeze(position);
        }
        feed.deliveries.insert(
            position,
            Delivery::Control {
                event: Box::new(event),
                _permission_bytes: permission_bytes,
            },
        );
        drop(feed);
        self.changed.send_replace(());
        Some(position)
    }

    pub(super) fn retire_permission(&mut self, position: Position) {
        let retired = lock(&self.feed).deliveries.remove(&position);
        drop(retired);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn notification(update: SessionUpdate) -> SessionNotification {
        SessionNotification::new("session", update)
    }

    fn tool(call: ToolCall) -> SessionNotification {
        notification(SessionUpdate::ToolCall(call))
    }

    fn result(title: &str, output: String) -> ToolCall {
        ToolCall::new("tool", title).raw_output(output)
    }

    #[tokio::test]
    async fn replacing_a_tool_a_thousand_times_keeps_only_current_and_cut_payloads() {
        let (mut sender, observer) = channel();
        sender.update(tool(ToolCall::new("tool", "first")), None, false);
        let bulky = "x".repeat(64 * 1024);
        for index in 0..1000 {
            sender.update(
                tool(result("before cut", format!("{index}:{bulky}"))),
                None,
                false,
            );
        }
        {
            let feed = lock(&sender.feed);
            let (index, _, call) = feed.thread.tool(&ToolCallId::new("tool")).unwrap();
            assert_eq!(index, 0);
            assert_eq!(Arc::strong_count(call), 1);
            assert_eq!(
                call.raw_output.as_ref().unwrap().as_str().unwrap(),
                format!("999:{bulky}")
            );
            assert!(feed.deliveries.is_empty());
        }
        drop(observer);
        let mut observer = sender.reobserve(
            Event::Initialized {
                capabilities: Box::default(),
                server_info: None,
            },
            None,
            NewSessionResponse::new("session"),
        );
        for index in 0..1000 {
            sender.update(
                tool(result("after cut", format!("{index}:{bulky}"))),
                None,
                false,
            );
            if index == 700 {
                sender.send(Event::ModeSet("mode".into()), None).unwrap();
                sender.update(
                    notification(SessionUpdate::AgentMessageChunk(ContentChunk::new(
                        ContentBlock::Text(TextContent::new("other entry")),
                    ))),
                    None,
                    false,
                );
            }
        }
        {
            let feed = lock(&sender.feed);
            let (_, _, call) = feed.thread.tool(&ToolCallId::new("tool")).unwrap();
            assert_eq!(Arc::strong_count(call), 1);
            assert_eq!(feed.cut.as_ref().unwrap().tools.len(), 1);
            assert_eq!(feed.dirty_tools.len(), 1);
            assert_eq!(
                feed.deliveries.len(),
                2,
                "only the control and one tool position are queued"
            );
        }
        assert!(matches!(
            observer.recv().await,
            Some(Event::Initialized { .. })
        ));
        assert!(
            matches!(observer.recv().await, Some(Event::EntryPage { changes }) if changes == [
                EntryChange::Tool { index: 0, call: result("before cut", format!("999:{bulky}")) },
            ])
        );
        assert!(matches!(observer.recv().await, Some(Event::Ready(_))));
        assert!(
            matches!(observer.recv().await, Some(Event::ModeSet(id)) if id == SessionModeId::new("mode"))
        );
        assert!(
            matches!(observer.recv().await, Some(Event::EntryPage { changes }) if changes == [
                EntryChange::Message { index: 1, part: 0, kind: EntryKind::Text,
                    client_input_id: None,
                    chunks: vec![ContentChunk::new(ContentBlock::Text(TextContent::new("other entry")))] },
            ])
        );
        assert!(
            matches!(observer.recv().await, Some(Event::EntryPage { changes }) if changes == [
                EntryChange::Tool { index: 0, call: result("after cut", format!("999:{bulky}")) },
            ])
        );
        sender.close();
        assert!(observer.recv().await.is_none());
    }
}
