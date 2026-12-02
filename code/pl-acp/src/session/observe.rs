//! Pull-based delivery from the original session's in-memory content.
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::sync::{Arc, Mutex, MutexGuard};

use tokio::sync::{OwnedSemaphorePermit, watch};
use tokio_util::sync::CancellationToken;

use super::{Completed, Error, PermissionId, TimedTextPerformance, message_size, schema::*};

const PAGE_UPDATES: usize = 32;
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
    /// Ordered protocol updates. The first empty page starts replacement history
    /// on reattachment. Other empty pages preserve message boundaries.
    ContentPage {
        updates: Vec<SessionNotification>,
    },
    Update(SessionNotification, Option<TimedTextPerformance>),
    Ready(NewSessionResponse),
    Failed(Error),
    Permission {
        id: PermissionId,
        request: RequestPermissionRequest,
    },
    Configured(SetSessionConfigOptionResponse),
    ModeSet(SessionModeId),
    /// A real prompt terminal. On reattachment, a completion before Ready
    /// describes the snapshot cut and is already included in its counters.
    Completed(Completed),
    Gap(Gap),
}

type Position = usize;
type Content = Arc<SessionNotification>;

// Only differences from the retained content need a delivery record. In particular,
// message bodies have one position and one allocation regardless of reader progress.
enum Change {
    Tool {
        id: ToolCallId,
        content: Content,
        last: Position,
        status: Option<ToolCallStatus>,
    },
    ToolMarker {
        id: ToolCallId,
        session: SessionId,
        status: Option<ToolCallStatus>,
    },
    Measured(TimedTextPerformance),
    Control {
        event: Box<Event>,
        _permission_bytes: Option<OwnedSemaphorePermit>,
    },
}

struct Replay {
    next: Position,
    end: Position,
    previous_message: bool,
    // Capture the old value only if a live patch changes a tool the replay has yet to read.
    tools: HashMap<Position, Content>,
}

enum ReplayRead {
    Page,
    MessageBoundary,
    End,
}

// The short authentication/quota session has no history or reattachment. Keep
// its own bounded, reusable receive budget even if the peer sends unrelated updates.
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
}

#[derive(Default)]
struct Feed {
    next: Position,
    cursor: Position,
    previous_message: bool,
    closed: bool,
    open_ready: Option<Position>,
    history: BTreeMap<Position, Content>,
    tools: HashMap<ToolCallId, Position>,
    pending_tools: HashMap<ToolCallId, Position>,
    changes: BTreeMap<Position, Change>,
    replay: Option<Replay>,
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

    fn update(
        &mut self,
        notification: SessionNotification,
        performance: Option<TimedTextPerformance>,
        attached: bool,
    ) {
        let position = self.position();
        if self.probe.is_some() {
            self.record_content(position, notification, performance);
            return;
        }
        let (tool_id, status) = match &notification.update {
            SessionUpdate::ToolCall(call) => (&call.tool_call_id, Some(call.status)),
            SessionUpdate::ToolCallUpdate(patch) => (&patch.tool_call_id, patch.fields.status),
            _ => {
                self.record_content(position, notification, performance.filter(|_| attached));
                return;
            }
        };
        let id = tool_id.clone();
        let first = *self.tools.entry(id.clone()).or_insert(position);
        let previous = self
            .pending_tools
            .remove(&id)
            .filter(|previous| self.open_ready.is_none_or(|ready| *previous > ready));
        let (delivery, previous_status) = previous.map_or((position, None), |previous| {
            self.compact_tool(previous, position, first)
        });
        let raw_patch = (attached
            && previous.is_none()
            && first != position
            && matches!(notification.update, SessionUpdate::ToolCallUpdate(_)))
        .then(|| Arc::new(notification.clone()));
        let content = self.fold_tool(first, notification);
        if attached {
            self.changes.insert(
                delivery,
                Change::Tool {
                    id: id.clone(),
                    content: raw_patch.unwrap_or(content),
                    last: position,
                    status: status.or(previous_status),
                },
            );
            self.pending_tools.insert(id, delivery);
        }
    }

    fn compact_tool(
        &mut self,
        previous: Position,
        next: Position,
        first: Position,
    ) -> (Position, Option<ToolCallStatus>) {
        let Some(Change::Tool {
            id,
            content,
            last,
            status,
        }) = self.changes.remove(&previous)
        else {
            unreachable!("pending tool points to an unread delivery");
        };
        if last + 1 == next {
            // No intervening update or control. Deliver the combined tool once.
            return (previous, status);
        }
        if previous == first || status.is_some() {
            // Keep the first appearance and actual status in their ordered positions.
            // The next delivery carries the combined fields, which may be large.
            self.changes.insert(
                previous,
                Change::ToolMarker {
                    id,
                    session: content.session_id.clone(),
                    status,
                },
            );
        }
        (next, None)
    }

    fn fold_tool(&mut self, position: Position, notification: SessionNotification) -> Content {
        let Some(content) = self.history.get_mut(&position) else {
            let content = Arc::new(notification);
            self.history.insert(position, content.clone());
            return content;
        };
        if let Some(replay) = &mut self.replay
            && (replay.next..replay.end).contains(&position)
        {
            replay
                .tools
                .entry(position)
                .or_insert_with(|| content.clone());
        }
        let SessionUpdate::ToolCallUpdate(patch) = notification.update else {
            *content = Arc::new(notification);
            return content.clone();
        };
        let entry = Arc::make_mut(content);
        if notification.meta.is_some() {
            entry.meta = notification.meta;
        }
        match &mut entry.update {
            SessionUpdate::ToolCall(call) => {
                call.update(patch.fields);
                if patch.meta.is_some() {
                    call.meta = patch.meta;
                }
            }
            SessionUpdate::ToolCallUpdate(current) => {
                // A provider may only have a partial update for an older call.
                // Keep its original omissions instead of inventing a ToolCall.
                let fields = &mut current.fields;
                let patch_fields = patch.fields;
                fields.kind = patch_fields.kind.or_else(|| fields.kind.take());
                fields.status = patch_fields.status.or_else(|| fields.status.take());
                fields.title = patch_fields.title.or_else(|| fields.title.take());
                fields.name = patch_fields.name.or_else(|| fields.name.take());
                fields.content = patch_fields.content.or_else(|| fields.content.take());
                fields.locations = patch_fields.locations.or_else(|| fields.locations.take());
                fields.raw_input = patch_fields.raw_input.or_else(|| fields.raw_input.take());
                fields.raw_output = patch_fields.raw_output.or_else(|| fields.raw_output.take());
                if patch.meta.is_some() {
                    current.meta = patch.meta;
                }
            }
            _ => unreachable!("tool index points to a tool entry"),
        }
        content.clone()
    }

    fn record_content(
        &mut self,
        position: Position,
        notification: SessionNotification,
        performance: Option<TimedTextPerformance>,
    ) {
        self.history.insert(position, Arc::new(notification));
        if let Some(performance) = performance {
            self.changes.insert(position, Change::Measured(performance));
        }
    }

    fn live_content(&mut self, position: Position) -> Content {
        if let Some(probe) = &mut self.probe {
            probe.bytes -= probe.sizes.pop_front().expect("charged probe update");
            self.history
                .remove(&position)
                .expect("original probe update")
        } else {
            self.history[&position].clone()
        }
    }

    fn read_replay(&mut self, page: &mut VecDeque<Content>) -> ReplayRead {
        let Some(replay) = &mut self.replay else {
            return ReplayRead::End;
        };
        for (&position, content) in self
            .history
            .range(replay.next..replay.end)
            .take(PAGE_UPDATES)
        {
            let message = is_message(content);
            if replay.previous_message && message && position > replay.next {
                // A folded tool delta or an omitted control separated these messages
                // in the original stream. The protocol may omit message IDs.
                if !page.is_empty() {
                    return ReplayRead::Page;
                }
                replay.next = position;
                replay.previous_message = false;
                return ReplayRead::MessageBoundary;
            }
            page.push_back(
                replay
                    .tools
                    .remove(&position)
                    .unwrap_or_else(|| content.clone()),
            );
            replay.next = position + 1;
            replay.previous_message = message;
        }
        if !page.is_empty() {
            return ReplayRead::Page;
        }
        // Controls and folded tool patches consume positions even when they
        // leave no replay entry. Preserve a trailing gap at the cut as well.
        let tail_boundary = replay.previous_message && replay.next < replay.end;
        self.previous_message = replay.previous_message && !tail_boundary;
        self.replay = None;
        if tail_boundary {
            ReplayRead::MessageBoundary
        } else {
            ReplayRead::End
        }
    }

    fn read_live(&mut self, page: &mut VecDeque<Content>) -> Option<Delivery> {
        let limit = if self.probe.is_some() {
            1
        } else {
            PAGE_UPDATES
        };
        while page.len() < limit {
            let history = self
                .history
                .range(self.cursor..)
                .next()
                .map(|(&key, _)| key);
            let change = self
                .changes
                .range(self.cursor..)
                .next()
                .map(|(&key, _)| key);
            let Some(position) = history.into_iter().chain(change).min() else {
                break;
            };
            let message = self
                .history
                .get(&position)
                .is_some_and(|content| is_message(content));
            if self.previous_message && message && position > self.cursor {
                if !page.is_empty() {
                    break;
                }
                self.cursor = position;
                self.previous_message = false;
                return Some(Delivery::MessageBoundary);
            }
            if !page.is_empty()
                && matches!(
                    self.changes.get(&position),
                    Some(Change::Control { .. } | Change::Measured(_))
                )
            {
                break;
            }
            self.cursor = position + 1;
            self.previous_message = message;
            match self.changes.remove(&position) {
                Some(Change::Tool {
                    id, content, last, ..
                }) => {
                    if self.pending_tools.get(&id) == Some(&position) {
                        self.pending_tools.remove(&id);
                    }
                    self.cursor = last + 1;
                    page.push_back(content);
                }
                Some(Change::ToolMarker {
                    id,
                    session,
                    status,
                }) => {
                    let mut fields = ToolCallUpdateFields::new();
                    fields.status = status;
                    page.push_back(Arc::new(SessionNotification::new(
                        session,
                        SessionUpdate::ToolCallUpdate(ToolCallUpdate::new(id, fields)),
                    )));
                }
                Some(Change::Control { event, .. }) => {
                    return Some(Delivery::Control(event));
                }
                Some(Change::Measured(performance)) => {
                    return Some(Delivery::Measured(self.live_content(position), performance));
                }
                None => page.push_back(self.live_content(position)),
            }
        }
        None
    }
}

fn is_message(content: &SessionNotification) -> bool {
    matches!(
        content.update,
        SessionUpdate::UserMessageChunk(_)
            | SessionUpdate::AgentMessageChunk(_)
            | SessionUpdate::AgentThoughtChunk(_)
    )
}

enum Delivery {
    Control(Box<Event>),
    Measured(Content, TimedTextPerformance),
    MessageBoundary,
}

pub struct Observer {
    feed: Shared,
    changed: watch::Receiver<()>,
    lifetime: CancellationToken,
    initialized: Option<Box<Event>>,
    replacement_completed: Option<Box<Completed>>,
    replacement_ready: Option<NewSessionResponse>,
    replace_history: bool,
    page: VecDeque<Content>,
    ended: bool,
}

impl Observer {
    /// Pull a bounded page or the next ordered control. Data already received by
    /// the session can be drained after termination.
    pub async fn recv(&mut self) -> Option<Event> {
        if self.ended {
            return None;
        }
        if let Some(initialized) = self.initialized.take() {
            return Some(*initialized);
        }
        if std::mem::take(&mut self.replace_history) {
            return Some(Event::ContentPage {
                updates: Vec::new(),
            });
        }
        loop {
            self.changed.borrow_and_update();
            if !self.page.is_empty() {
                return Some(self.take_page());
            }
            let delivery = {
                let mut feed = lock(&self.feed);
                if let Some(gap) = feed.probe.as_ref().and_then(|probe| probe.gap) {
                    self.ended = true;
                    return Some(Event::Gap(gap));
                }
                if self.replacement_ready.is_some() {
                    match feed.read_replay(&mut self.page) {
                        ReplayRead::Page => {}
                        ReplayRead::MessageBoundary => {
                            return Some(Event::ContentPage {
                                updates: Vec::new(),
                            });
                        }
                        ReplayRead::End => {
                            if let Some(completed) = self.replacement_completed.take() {
                                return Some(Event::Completed(*completed));
                            }
                            return self.replacement_ready.take().map(Event::Ready);
                        }
                    }
                    None
                } else {
                    let delivery = feed.read_live(&mut self.page);
                    if delivery.is_none()
                        && self.page.is_empty()
                        && (feed.closed || self.changed.has_changed().is_err())
                    {
                        // Release the retained model after the terminal suffix has been read.
                        let history = std::mem::take(&mut feed.history);
                        drop(feed);
                        drop(history);
                        self.ended = true;
                        return None;
                    }
                    delivery
                }
            };
            match delivery {
                Some(Delivery::Control(event)) => return Some(*event),
                Some(Delivery::Measured(content, performance)) => {
                    return Some(Event::Update((*content).clone(), Some(performance)));
                }
                Some(Delivery::MessageBoundary) => {
                    return Some(Event::ContentPage {
                        updates: Vec::new(),
                    });
                }
                None if !self.page.is_empty() => return Some(self.take_page()),
                None => {
                    let _ = self.changed.changed().await;
                }
            }
        }
    }

    fn take_page(&mut self) -> Event {
        let mut updates = Vec::with_capacity(self.page.len());
        let mut bytes = 0usize;
        while let Some(next) = self.page.front() {
            // Size the output outside the state lock. A single protocol update is
            // indivisible and may exceed the page target.
            let size = if self.page.len() > 1 || !updates.is_empty() {
                message_size(&**next).unwrap_or(PAGE_BYTES)
            } else {
                0
            };
            bytes = bytes.saturating_add(size);
            if !updates.is_empty() && bytes > PAGE_BYTES {
                break;
            }
            let next = self.page.pop_front().expect("peeked update");
            updates.push((*next).clone());
        }
        Event::ContentPage { updates }
    }
}

impl Drop for Observer {
    fn drop(&mut self) {
        let mut feed = lock(&self.feed);
        let changes = std::mem::take(&mut feed.changes);
        feed.pending_tools.clear();
        let replay = feed.replay.take();
        let history =
            (feed.closed || feed.probe.is_some()).then(|| std::mem::take(&mut feed.history));
        self.lifetime.cancel();
        drop(feed);
        drop((changes, replay, history));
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
            replace_history: false,
            page: VecDeque::new(),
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
        feed.cursor = end;
        feed.previous_message = false;
        feed.open_ready = None;
        feed.replay = Some(Replay {
            next: 0,
            end,
            previous_message: false,
            tools: HashMap::new(),
        });
        drop(feed);
        let mut observer = self.observer();
        observer.initialized = Some(Box::new(initialized));
        observer.replace_history = true;
        observer.replacement_completed = completed.map(Box::new);
        observer.replacement_ready = Some(ready);
        observer
    }

    pub(super) fn close(&mut self) {
        let mut feed = lock(&self.feed);
        feed.closed = true;
        feed.tools.clear();
        feed.pending_tools.clear();
        let retired = if self.lifetime.is_cancelled() {
            std::mem::take(&mut feed.history)
        } else {
            let from = feed
                .replay
                .as_ref()
                .map_or(feed.cursor, |replay| replay.next);
            let unread = feed.history.split_off(&from);
            std::mem::replace(&mut feed.history, unread)
        };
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

    pub(super) fn update(
        &mut self,
        notification: SessionNotification,
        performance: Option<TimedTextPerformance>,
    ) {
        let mut feed = lock(&self.feed);
        let attached = !self.lifetime.is_cancelled();
        if let Some(probe) = &mut feed.probe {
            if !attached {
                return;
            }
            if let Err(gap) = probe.charge(&notification) {
                probe.gap = Some(gap);
                let history = std::mem::take(&mut feed.history);
                let changes = std::mem::take(&mut feed.changes);
                self.lifetime.cancel();
                drop(feed);
                self.changed.send_replace(());
                drop((history, changes));
                return;
            }
        }
        feed.update(notification, performance, attached);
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
        let position = feed.position();
        if self.lifetime.is_cancelled() {
            return None;
        }
        if matches!(event, Event::Ready(_)) {
            // Preserve the ACP v1 replay boundary even when the first live
            // patch arrives before the original observer reads Ready.
            feed.open_ready = Some(position);
        }
        feed.changes.insert(
            position,
            Change::Control {
                event: Box::new(event),
                _permission_bytes: permission_bytes,
            },
        );
        drop(feed);
        self.changed.send_replace(());
        Some(position)
    }

    pub(super) fn retire_permission(&mut self, position: Position) {
        let retired = lock(&self.feed).changes.remove(&position);
        drop(retired);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn notification(update: SessionUpdate) -> SessionNotification {
        SessionNotification::new("session", update)
    }

    fn tool_patch(fields: ToolCallUpdateFields) -> SessionNotification {
        notification(SessionUpdate::ToolCallUpdate(ToolCallUpdate::new(
            "tool", fields,
        )))
    }

    fn output(content: &SessionNotification) -> &str {
        let SessionUpdate::ToolCall(call) = &content.update else {
            panic!("expected a materialized tool call");
        };
        call.raw_output.as_ref().unwrap().as_str().unwrap()
    }

    #[test]
    fn a_thousand_unread_replacements_keep_one_payload_and_only_one_frozen_version() {
        let (mut sender, mut observer) = channel();
        sender.update(
            notification(SessionUpdate::ToolCall(ToolCall::new("tool", "Large tool"))),
            None,
        );
        let payload = "x".repeat(64 * 1024);
        for batch in 0..2 {
            if batch == 1 {
                drop(observer);
                observer = sender.reobserve(
                    Event::Initialized {
                        capabilities: Box::default(),
                        server_info: None,
                    },
                    None,
                    NewSessionResponse::new("session"),
                );
            }
            for index in 0..1000 {
                if batch == 1 && index % 250 == 0 {
                    sender.send(Event::ModeSet("mode".into()), None).unwrap();
                }
                sender.update(
                    tool_patch(
                        ToolCallUpdateFields::new()
                            .raw_output(format!("{batch}/{index}:{payload}")),
                    ),
                    None,
                );
            }
            let feed = lock(&sender.feed);
            assert_eq!(feed.history.len(), 1);
            assert_eq!(feed.changes.len(), if batch == 0 { 1 } else { 5 });
            assert_eq!(feed.pending_tools.len(), 1);
            let last = feed.history.first_key_value().unwrap().1;
            let Some((_, Change::Tool { content, .. })) = feed.changes.last_key_value() else {
                panic!("expected one pending delivery");
            };
            assert!(
                Arc::ptr_eq(last, content),
                "delivery shares the resident payload"
            );
            assert_eq!(output(last), format!("{batch}/999:{payload}"));
            if batch == 0 {
                assert!(feed.replay.is_none());
            } else {
                let frozen = &feed.replay.as_ref().unwrap().tools;
                assert_eq!(frozen.len(), 1);
                assert_eq!(
                    output(frozen.values().next().unwrap()),
                    format!("0/999:{payload}")
                );
            }
        }
        drop(observer);
        let feed = lock(&sender.feed);
        assert_eq!(feed.history.len(), 1);
        assert!(feed.changes.is_empty());
        assert!(feed.replay.is_none());
    }

    #[tokio::test]
    async fn compacted_live_tools_keep_their_position_status_and_control_boundaries() {
        fn message(text: &str) -> SessionNotification {
            notification(SessionUpdate::AgentMessageChunk(ContentChunk::new(
                ContentBlock::Text(TextContent::new(text)),
            )))
        }
        let (mut sender, mut observer) = channel();
        for update in [
            notification(SessionUpdate::ToolCall(ToolCall::new("tool", "A tool"))),
            message("before completion"),
            tool_patch(
                ToolCallUpdateFields::new()
                    .status(ToolCallStatus::Completed)
                    .raw_output("first output"),
            ),
            message("first message"),
            tool_patch(ToolCallUpdateFields::new().raw_output("superseded output")),
            message("second message"),
        ] {
            sender.update(update, None);
        }
        sender.send(Event::ModeSet("mode".into()), None).unwrap();
        sender.update(
            tool_patch(ToolCallUpdateFields::new().raw_output("latest output")),
            None,
        );
        sender.close();
        assert!(matches!(
            observer.recv().await,
            Some(Event::ContentPage { updates }) if updates == [
                tool_patch(ToolCallUpdateFields::new().status(ToolCallStatus::Pending)),
                message("before completion"),
                tool_patch(ToolCallUpdateFields::new().status(ToolCallStatus::Completed)),
                message("first message"),
            ]
        ));
        assert!(matches!(
            observer.recv().await,
            Some(Event::ContentPage { updates }) if updates.is_empty()
        ));
        assert!(matches!(
            observer.recv().await,
            Some(Event::ContentPage { updates }) if updates == [message("second message")]
        ));
        assert!(
            matches!(observer.recv().await, Some(Event::ModeSet(mode)) if mode == SessionModeId::new("mode"))
        );
        assert!(matches!(
            observer.recv().await,
            Some(Event::ContentPage { updates }) if updates == [
                notification(SessionUpdate::ToolCall(
                    ToolCall::new("tool", "A tool")
                        .status(ToolCallStatus::Completed)
                        .raw_output("latest output")
                ))
            ]
        ));
        assert!(observer.recv().await.is_none());
    }
}
