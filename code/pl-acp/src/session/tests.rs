//! Unit tests for the ACP session state machine.

use super::*;
use crate::auth::{AsyncRead, AsyncWrite, CleanupBudget};
use agent_client_protocol::schema::ProtocolVersion;
use agent_client_protocol::v1::Responder;
use agent_client_protocol::{ByteStreams, Client};
use sha2::{Digest, Sha256};
use tokio_util::compat::{TokioAsyncReadCompatExt, TokioAsyncWriteCompatExt};

impl Driver {
    async fn run_isolated<W, R>(self, outgoing: W, incoming: R) -> Exit
    where
        W: AsyncWrite + Unpin + Send + 'static,
        R: AsyncRead + Unpin + Send + 'static,
    {
        let (connection, driver) = crate::connection::channel(None, self.request.cleanup.clone());
        struct CancelOnDrop(crate::connection::Connection);
        impl Drop for CancelOnDrop {
            fn drop(&mut self) {
                self.0.cancel();
            }
        }
        let _cancel = CancelOnDrop(connection.clone());
        let sdk = tokio::spawn(driver.run(outgoing, incoming));
        let mut exit = self.run(connection.clone()).await;
        connection.cancel();
        let sdk = sdk.await.expect("SDK joined");
        exit.sdk_finished = sdk.sdk_finished;
        exit.cleanup_timed_out |= sdk.cleanup_timed_out;
        if let Err(Error::Rpc(error)) = sdk.result {
            exit.sdk_error = Some(error);
        }
        exit
    }
}

use std::time::Duration;

use agent_client_protocol::Error as RpcError;

#[derive(Clone)]
struct Scenario {
    capabilities: AgentCapabilities,
    config: Option<Vec<SessionConfigOption>>,
    modes: Option<SessionModeState>,
    load_replay: bool,
    close_failure: bool,
    close_hangs: bool,
    auth_required: bool,
    server_info: Option<Implementation>,
    expected_server_version: Option<String>,
    prepare: Option<PrepareOpen>,
}

impl Default for Scenario {
    fn default() -> Self {
        Self {
            capabilities: AgentCapabilities::new()
                .load_session(true)
                .session_capabilities(
                    SessionCapabilities::new()
                        .resume(SessionResumeCapabilities::new())
                        .list(SessionListCapabilities::new())
                        .close(SessionCloseCapabilities::new()),
                ),
            config: Some(configs("a")),
            modes: None,
            load_replay: false,
            close_failure: false,
            close_hangs: false,
            auth_required: false,
            server_info: None,
            expected_server_version: None,
            prepare: None,
        }
    }
}

fn configs(value: &str) -> Vec<SessionConfigOption> {
    vec![
        SessionConfigOption::new(
            "model",
            "Model",
            SessionConfigKind::Select(SessionConfigSelect::new(
                value.to_owned(),
                SessionConfigSelectOptions::Grouped(vec![SessionConfigSelectGroup::new(
                    "vendor-x",
                    "Vendor X",
                    vec![
                        SessionConfigSelectOption::new("a", "Alpha").description("First"),
                        SessionConfigSelectOption::new("b", "Beta"),
                    ],
                )]),
            )),
        )
        .category(SessionConfigOptionCategory::Model)
        .description("Model choice"),
        SessionConfigOption::new(
            "effort",
            "Thinking",
            SessionConfigKind::Select(SessionConfigSelect::new(
                "deep",
                SessionConfigSelectOptions::Ungrouped(vec![
                    SessionConfigSelectOption::new("deep", "Deep"),
                    SessionConfigSelectOption::new("fast", "Fast"),
                ]),
            )),
        )
        .category(SessionConfigOptionCategory::Other("vendor/effort".into())),
        SessionConfigOption::new(
            "safe",
            "Safe",
            SessionConfigKind::Boolean(SessionConfigBoolean::new(true)),
        )
        .category(SessionConfigOptionCategory::Other("vendor/safety".into())),
    ]
}

#[derive(Default)]
struct PeerState {
    opens: Vec<&'static str>,
    setups: Vec<(Vec<McpServer>, Option<SystemPrompt>)>,
    setup_requests: Vec<serde_json::Value>,
    prompt_requests: Vec<PromptRequest>,
    prompts: Vec<Responder<PromptResponse>>,
    config_requests: Vec<SetSessionConfigOptionRequest>,
    configs: Vec<Responder<SetSessionConfigOptionResponse>>,
    permission_results: Vec<RequestPermissionOutcome>,
    cancels: usize,
    closes: usize,
    lists: usize,
    modes: Vec<SessionModeId>,
    boolean_advertised: bool,
    initialize_request: Option<InitializeRequest>,
    held_closes: Vec<Responder<CloseSessionResponse>>,
    held_load: Option<(Responder<LoadSessionResponse>, LoadSessionResponse)>,
}

type PeerShared = Arc<Mutex<PeerState>>;

enum PeerCommand {
    Updates(Vec<SessionNotification>, oneshot::Sender<()>),
    Complete(StopReason, oneshot::Sender<()>),
    FailPrompt(RpcError),
    Config {
        before: Option<Vec<SessionConfigOption>>,
        result: Result<Vec<SessionConfigOption>, RpcError>,
        after: Option<Vec<SessionConfigOption>>,
    },
    Permission,
    PermissionOptions(Vec<PermissionOption>),
    PermissionToolCall(Box<ToolCallUpdate>, Vec<PermissionOption>),
    ReleaseLoad,
    FailLoad(RpcError),
    Eof,
}

struct Harness {
    session: Session,
    observer: Observer,
    initialized: bool,
    page: VecDeque<SessionNotification>,
    driver: tokio::task::JoinHandle<Exit>,
    peer: tokio::task::JoinHandle<Result<(), RpcError>>,
    state: PeerShared,
    changed: Arc<Notify>,
    control: mpsc::Sender<PeerCommand>,
}

fn peer_lock(state: &PeerShared) -> MutexGuard<'_, PeerState> {
    state.lock().unwrap()
}

impl Harness {
    fn new(intent: Open, scenario: Scenario) -> Self {
        Self::with_cleanup(intent, scenario, CleanupBudget::new(Duration::from_secs(2)))
    }

    fn with_cleanup(intent: Open, scenario: Scenario, cleanup: CleanupBudget) -> Self {
        Self::with_hooks(intent, scenario, cleanup, None, None)
    }

    fn with_hooks(
        intent: Open,
        scenario: Scenario,
        cleanup: CleanupBudget,
        on_text_performance: Option<OnTextPerformance>,
        statistics: Option<Arc<dyn AcpStatisticsPort>>,
    ) -> Self {
        let state = Arc::new(Mutex::new(PeerState::default()));
        let changed = Arc::new(Notify::new());
        let (control, mut controls) = mpsc::channel(16);
        let (client_writer, agent_reader) = tokio::io::duplex(64 * 1024);
        let (agent_writer, client_reader) = tokio::io::duplex(64 * 1024);
        let (session, observer, driver) = channel(OpenRequest {
            cwd: "/workspace/real-business".into(),
            intent,
            cleanup,
            on_text_performance,
            statistics,
            expected_server_version: scenario.expected_server_version.clone(),
            prepare: scenario.prepare.clone(),
        });
        let driver = tokio::spawn(driver.run_isolated(client_writer, client_reader));
        let peer_state = state.clone();
        let peer_changed = changed.clone();
        let init_scenario = scenario.clone();
        let new_scenario = scenario.clone();
        let load_scenario = scenario.clone();
        let resume_scenario = scenario.clone();
        let peer = tokio::spawn(async move {
            let init_state = peer_state.clone();
            let new_state = peer_state.clone();
            let load_state = peer_state.clone();
            let resume_state = peer_state.clone();
            let prompt_state = peer_state.clone();
            let config_state = peer_state.clone();
            let cancel_state = peer_state.clone();
            let close_state = peer_state.clone();
            let list_state = peer_state.clone();
            let mode_state = peer_state.clone();
            let prompt_changed = peer_changed.clone();
            let load_changed = peer_changed.clone();
            let config_changed = peer_changed.clone();
            let cancel_changed = peer_changed.clone();
            Agent.v1()
                .on_receive_request(async move |request: InitializeRequest, responder: Responder<InitializeResponse>, _: ConnectionTo<Client>| {
                    peer_lock(&init_state).initialize_request = Some(request.clone());
                    peer_lock(&init_state).boolean_advertised = request.client_capabilities.session.and_then(|session| session.config_options)
                        .is_some_and(|config| config.boolean.is_some());
                    responder.respond(InitializeResponse::new(ProtocolVersion::V1)
                        .auth_methods(vec![
                            AuthMethod::Agent(AuthMethodAgent::new("agent-login", "Agent sign in").description("Use the server login")),
                            AuthMethod::Terminal(AuthMethodTerminal::new("terminal-login", "Terminal sign in")),
                        ])
                        .agent_info(init_scenario.server_info.clone())
                        .agent_capabilities(init_scenario.capabilities.clone()))
                }, agent_client_protocol::on_receive_request!())
                .on_receive_request(async move |request: NewSessionRequest, responder: Responder<NewSessionResponse>, connection: ConnectionTo<Client>| {
                    assert_eq!(request.cwd.to_str(), Some("/workspace/real-business"));
                    peer_lock(&new_state).opens.push("new");
                    peer_lock(&new_state).setup_requests.push(serde_json::to_value(&request).unwrap());
                    peer_lock(&new_state).setups.push((request.mcp_servers, request.system_prompt));
                    if new_scenario.auth_required { return responder.respond_with_error(RpcError::auth_required()); }
                    connection.send_notification(update("business", text("unbound must not be claimed")))?;
                    connection.send_notification(title_update("business", SessionInfoUpdate::new().title("unbound title must not be claimed")))?;
                    responder.respond(NewSessionResponse::new("business")
                        .config_options(new_scenario.config.clone()).modes(new_scenario.modes.clone()))
                }, agent_client_protocol::on_receive_request!())
                .on_receive_request(async move |request: LoadSessionRequest, responder: Responder<LoadSessionResponse>, connection: ConnectionTo<Client>| {
                    assert_eq!(request.session_id.to_string(), "business");
                    peer_lock(&load_state).opens.push("load");
                    peer_lock(&load_state).setup_requests.push(serde_json::to_value(&request).unwrap());
                    peer_lock(&load_state).setups.push((request.mcp_servers, request.system_prompt));
                    if load_scenario.load_replay {
                        connection.send_notification(update("foreign", text("must not bind")))?;
                        connection.send_notification(update("business", text("replayed before response")))?;
                        connection.send_notification(config_update(configs("b")))?;
                        peer_lock(&load_state).held_load = Some((responder,
                            LoadSessionResponse::new().config_options(load_scenario.config.clone())
                                .modes(load_scenario.modes.clone())));
                        load_changed.notify_one();
                        return Ok(());
                    }
                    responder.respond(LoadSessionResponse::new().config_options(load_scenario.config.clone())
                        .modes(load_scenario.modes.clone()))
                }, agent_client_protocol::on_receive_request!())
                .on_receive_request(async move |request: ResumeSessionRequest, responder: Responder<ResumeSessionResponse>, _: ConnectionTo<Client>| {
                    peer_lock(&resume_state).opens.push("resume");
                    peer_lock(&resume_state).setup_requests.push(serde_json::to_value(&request).unwrap());
                    peer_lock(&resume_state).setups.push((request.mcp_servers, request.system_prompt));
                    responder.respond(ResumeSessionResponse::new().config_options(resume_scenario.config.clone())
                        .modes(resume_scenario.modes.clone()))
                }, agent_client_protocol::on_receive_request!())
                .on_receive_request(async move |request: PromptRequest, responder: Responder<PromptResponse>, _: ConnectionTo<Client>| {
                    let mut state = peer_lock(&prompt_state);
                    state.prompt_requests.push(request);
                    state.prompts.push(responder);
                    prompt_changed.notify_one();
                    Ok(())
                }, agent_client_protocol::on_receive_request!())
                .on_receive_request(async move |request: SetSessionConfigOptionRequest, responder: Responder<SetSessionConfigOptionResponse>, _: ConnectionTo<Client>| {
                    let mut state = peer_lock(&config_state);
                    state.config_requests.push(request);
                    state.configs.push(responder);
                    config_changed.notify_one();
                    Ok(())
                }, agent_client_protocol::on_receive_request!())
                .on_receive_request(async move |request: SetSessionModeRequest, responder: Responder<SetSessionModeResponse>, _: ConnectionTo<Client>| {
                    peer_lock(&mode_state).modes.push(request.mode_id);
                    responder.respond(SetSessionModeResponse::new())
                }, agent_client_protocol::on_receive_request!())
                .on_receive_notification(async move |_: CancelNotification, _: ConnectionTo<Client>| {
                    peer_lock(&cancel_state).cancels += 1;
                    cancel_changed.notify_one();
                    Ok(())
                }, agent_client_protocol::on_receive_notification!())
                .on_receive_request(async move |_: CloseSessionRequest, responder: Responder<CloseSessionResponse>, _: ConnectionTo<Client>| {
                    peer_lock(&close_state).closes += 1;
                    if scenario.close_hangs { peer_lock(&close_state).held_closes.push(responder); Ok(()) }
                    else if scenario.close_failure { responder.respond_with_error(RpcError::method_not_found()) }
                    else { responder.respond(CloseSessionResponse::new()) }
                }, agent_client_protocol::on_receive_request!())
                .on_receive_request(async move |_: ListSessionsRequest, responder: Responder<ListSessionsResponse>, _: ConnectionTo<Client>| {
                    peer_lock(&list_state).lists += 1;
                    responder.respond(ListSessionsResponse::new(vec![]))
                }, agent_client_protocol::on_receive_request!())
                .connect_with(ByteStreams::new(agent_writer.compat_write(), agent_reader.compat()), async move |connection| {
                    loop {
                        tokio::select! {
                            () = connection.incoming_closed() => break,
                            command = controls.recv() => match command {
                                Some(PeerCommand::Updates(updates, reply)) => {
                                    for update in updates { connection.send_notification(update)?; }
                                    let _ = reply.send(());
                                }
                                Some(PeerCommand::Complete(reason, reply)) => {
                                    peer_lock(&peer_state).prompts.remove(0).respond(PromptResponse::new(reason))?;
                                    let _ = reply.send(());
                                }
                                Some(PeerCommand::FailPrompt(error)) => {
                                    peer_lock(&peer_state).prompts.remove(0).respond_with_error(error)?;
                                }
                                Some(PeerCommand::Config { before, result, after }) => {
                                    if let Some(before) = before { connection.send_notification(config_update(before))?; }
                                    let responder = peer_lock(&peer_state).configs.remove(0);
                                    match result {
                                        Ok(options) => responder.respond(SetSessionConfigOptionResponse::new(options))?,
                                        Err(error) => responder.respond_with_error(error)?,
                                    }
                                    if let Some(after) = after { connection.send_notification(config_update(after))?; }
                                }
                                Some(PeerCommand::Permission) => {
                                    send_permission(&connection, peer_state.clone(), peer_changed.clone(),
                                        vec![PermissionOption::new("allow", "Allow", PermissionOptionKind::AllowOnce)])?;
                                }
                                Some(PeerCommand::PermissionOptions(options)) => {
                                    send_permission(&connection, peer_state.clone(), peer_changed.clone(), options)?;
                                }
                                Some(PeerCommand::PermissionToolCall(tool_call, options)) => {
                                    send_permission_tool_call(&connection, peer_state.clone(), peer_changed.clone(), *tool_call, options)?;
                                }
                                Some(PeerCommand::ReleaseLoad) => {
                                    let (responder, response) = peer_lock(&peer_state).held_load.take().unwrap();
                                    responder.respond(response)?;
                                }
                                Some(PeerCommand::FailLoad(error)) => {
                                    let (responder, _) = peer_lock(&peer_state).held_load.take().unwrap();
                                    responder.respond_with_error(error)?;
                                }
                                Some(PeerCommand::Eof) | None => break,
                            }
                        }
                    }
                    Ok(())
                }).await
        });
        Self {
            session,
            observer,
            initialized: false,
            page: VecDeque::new(),
            driver,
            peer,
            state,
            changed,
            control,
        }
    }

    async fn wait(&self, predicate: impl Fn(&PeerState) -> bool) {
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let notified = self.changed.notified();
                if predicate(&peer_lock(&self.state)) {
                    break;
                }
                notified.await;
            }
        })
        .await
        .expect("peer received expected real SDK request");
    }

    async fn frame(&mut self) -> Event {
        let event = receive(&mut self.observer).await;
        if matches!(event, Event::Initialized { .. }) {
            assert!(
                !self.initialized,
                "initialize must be published exactly once"
            );
            self.initialized = true;
        }
        event
    }

    async fn event(&mut self) -> Event {
        loop {
            let event = self.event_including_samples().await;
            if !matches!(event, Event::TextPerformance(_) | Event::RunStopping { .. }) {
                return event;
            }
        }
    }

    // Existing protocol-control tests read individual remote text/tool changes.
    // Tests of the entry contract use frame() and assert the actual positions.
    async fn event_including_samples(&mut self) -> Event {
        while self.page.is_empty() {
            match self.frame().await {
                Event::EntryPage { changes } => self.page.extend(remote_display_updates(changes)),
                event => return event,
            }
        }
        Event::Update(self.page.pop_front().expect("nonempty content page"), None)
    }

    async fn ready(&mut self) -> NewSessionResponse {
        let event = self.event().await;
        let event = if matches!(event, Event::Initialized { .. }) {
            self.event().await
        } else {
            event
        };
        assert!(self.initialized, "Ready must follow initialize");
        match event {
            Event::Ready(response) => response,
            event => panic!("{event:?}"),
        }
    }

    async fn updates(&self, updates: Vec<SessionNotification>) {
        let (tx, rx) = oneshot::channel();
        self.control
            .send(PeerCommand::Updates(updates, tx))
            .await
            .unwrap();
        rx.await.unwrap();
    }

    async fn complete(&self, reason: StopReason) {
        let (tx, rx) = oneshot::channel();
        self.control
            .send(PeerCommand::Complete(reason, tx))
            .await
            .unwrap();
        rx.await.unwrap();
    }

    async fn finish(self) -> Exit {
        self.session.close().await.unwrap();
        self.join().await
    }

    async fn join(self) -> Exit {
        let exit = tokio::time::timeout(Duration::from_secs(5), self.driver)
            .await
            .unwrap()
            .unwrap();
        tokio::time::timeout(Duration::from_secs(5), self.peer)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        exit
    }
}

async fn receive(observer: &mut Observer) -> Event {
    tokio::time::timeout(Duration::from_secs(5), observer.recv())
        .await
        .expect("observer must produce a frame")
        .expect("observer must still be active")
}

fn remote_display_updates(changes: Vec<EntryChange>) -> Vec<SessionNotification> {
    let mut result = Vec::new();
    for change in changes {
        match change {
            EntryChange::FinalText { .. } => {}
            EntryChange::Message {
                kind: EntryKind::User,
                ..
            } => {}
            EntryChange::Message { kind, chunks, .. } => {
                result.extend(chunks.into_iter().map(|chunk| {
                    update(
                        "business",
                        if kind == EntryKind::Text {
                            SessionUpdate::AgentMessageChunk(chunk)
                        } else {
                            SessionUpdate::AgentThoughtChunk(chunk)
                        },
                    )
                }))
            }
            EntryChange::Tool { call, .. } => {
                result.push(update("business", SessionUpdate::ToolCall(call)))
            }
            EntryChange::Other { update: note, .. } => result.push(update("business", note)),
        }
    }
    result
}

async fn entry_page(observer: &mut Observer) -> Vec<EntryChange> {
    let Event::EntryPage { changes } = receive(observer).await else {
        panic!("expected an entry page");
    };
    assert!(!changes.is_empty());
    changes
}

fn message_entry(index: u64, part: u64, kind: EntryKind, chunks: Vec<ContentChunk>) -> EntryChange {
    EntryChange::Message {
        index,
        part,
        kind,
        client_input_id: None,
        chunks,
    }
}

fn chunk(text: &str) -> ContentChunk {
    ContentChunk::new(ContentBlock::Text(TextContent::new(text)))
}

fn send_permission(
    connection: &ConnectionTo<Client>,
    state: PeerShared,
    changed: Arc<Notify>,
    options: Vec<PermissionOption>,
) -> Result<(), RpcError> {
    send_permission_tool_call(
        connection,
        state,
        changed,
        ToolCallUpdate::new("tool-1", ToolCallUpdateFields::new()),
        options,
    )
}

fn send_permission_tool_call(
    connection: &ConnectionTo<Client>,
    state: PeerShared,
    changed: Arc<Notify>,
    tool_call: ToolCallUpdate,
    options: Vec<PermissionOption>,
) -> Result<(), RpcError> {
    connection
        .prepare_request(RequestPermissionRequest::new(
            "business", tool_call, options,
        ))
        .on_receiving_result(async move |result| {
            peer_lock(&state).permission_results.push(result?.outcome);
            changed.notify_one();
            Ok(())
        })
}

fn text(value: &str) -> SessionUpdate {
    SessionUpdate::AgentMessageChunk(ContentChunk::new(ContentBlock::Text(TextContent::new(
        value,
    ))))
}

fn update(id: &str, update: SessionUpdate) -> SessionNotification {
    SessionNotification::new(id.to_owned(), update)
}

fn config_update(options: Vec<SessionConfigOption>) -> SessionNotification {
    update(
        "business",
        SessionUpdate::ConfigOptionUpdate(ConfigOptionUpdate::new(options)),
    )
}

fn title_update(id: &str, info: SessionInfoUpdate) -> SessionNotification {
    update(id, SessionUpdate::SessionInfoUpdate(info))
}

fn input(value: &str) -> Vec<ContentBlock> {
    vec![ContentBlock::Text(TextContent::new(value))]
}

fn http_server() -> McpServer {
    McpServer::Http(
        McpServerHttp::new("host-tools", "http://127.0.0.1:43129/mcp")
            .headers(vec![HttpHeader::new("Authorization", "Bearer test-secret")]),
    )
}

async fn completion_changed(
    changes: &mut watch::Receiver<u64>,
) -> Result<(), watch::error::RecvError> {
    tokio::time::timeout(Duration::from_secs(5), changes.changed())
        .await
        .expect("completion or driver closure must wake waiter")
}

#[tokio::test]
async fn title_updates_preserve_typed_values_and_original_observer_order() {
    let mut harness = Harness::new(Open::New, Scenario::default());
    harness.ready().await;
    let mut titles = harness.session.title_changes();
    assert_eq!(*titles.borrow_and_update(), None);
    let full_title = format!("  {}\n\t", "服务端标题".repeat(100));
    let cases = [
        (
            SessionInfoUpdate::new().updated_at("2026-01-01T00:00:00Z"),
            None,
        ),
        (
            SessionInfoUpdate::new().title(full_title.clone()),
            Some(SessionTitleUpdate::Set(full_title.clone())),
        ),
        (
            SessionInfoUpdate::new(),
            Some(SessionTitleUpdate::Set(full_title)),
        ),
        (
            SessionInfoUpdate::new().title(""),
            Some(SessionTitleUpdate::Set(String::new())),
        ),
        (
            SessionInfoUpdate::new().title(None),
            Some(SessionTitleUpdate::Clear),
        ),
        (SessionInfoUpdate::new(), Some(SessionTitleUpdate::Clear)),
        (
            SessionInfoUpdate::new().title("renamed"),
            Some(SessionTitleUpdate::Set("renamed".into())),
        ),
    ];
    for (info, expected) in cases {
        let explicit = !info.title.is_undefined();
        let before = update("business", text("before title"));
        let notification = title_update("business", info);
        let after = update("business", text("after title"));
        harness
            .updates(vec![
                title_update("foreign", SessionInfoUpdate::new().title("wrong session")),
                before.clone(),
                notification.clone(),
                after.clone(),
            ])
            .await;
        if explicit {
            // The title is projected before the UI consumes any Observer event.
            tokio::time::timeout(Duration::from_secs(5), titles.changed())
                .await
                .unwrap()
                .unwrap();
            assert_eq!(*titles.borrow_and_update(), expected);
        }
        for expected_event in [before, notification, after] {
            match harness.event().await {
                Event::Update(actual, None) => assert_eq!(actual, expected_event),
                event => panic!("original ordered update expected: {event:?}"),
            }
        }
        assert_eq!(*titles.borrow_and_update(), expected);
        assert!(
            !titles.has_changed().unwrap(),
            "omitted and foreign titles must not notify"
        );
        // A new subscriber reads the latest value without replaying intermediate updates.
        assert_eq!(*harness.session.title_changes().borrow(), expected);
    }
    let session = harness.session.clone();
    harness.finish().await;
    assert_eq!(
        *session.title_changes().borrow(),
        Some(SessionTitleUpdate::Set("renamed".into()))
    );
}

#[tokio::test]
async fn title_projection_survives_slow_observation_and_late_subscription() {
    let mut harness = Harness::new(Open::New, Scenario::default());
    harness.ready().await;
    let mut updates: Vec<_> = (0..70)
        .map(|_| update("business", text("unconsumed")))
        .collect();
    updates.push(title_update(
        "business",
        SessionInfoUpdate::new().title("after unread content"),
    ));
    harness.updates(updates).await;
    let mut titles = harness.session.title_changes();
    tokio::time::timeout(
        Duration::from_secs(5),
        titles.wait_for(|value| value.is_some()),
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(
        *titles.borrow_and_update(),
        Some(SessionTitleUpdate::Set("after unread content".into()))
    );
    assert!(harness.session.has_observation());
    harness
        .updates(vec![title_update(
            "business",
            SessionInfoUpdate::new().title(None),
        )])
        .await;
    tokio::time::timeout(Duration::from_secs(5), titles.changed())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(*titles.borrow_and_update(), Some(SessionTitleUpdate::Clear));
    assert_eq!(
        *harness.session.title_changes().borrow(),
        Some(SessionTitleUpdate::Clear)
    );
    harness.finish().await;
}

#[tokio::test(start_paused = true)]
async fn snapshot_reads_original_completion_after_driver_exit_before_join() {
    for ending in ["close", "eof", "driver-drop", "close-timeout"] {
        let mut harness = Harness::with_cleanup(
            Open::New,
            Scenario {
                close_hangs: ending == "close-timeout",
                ..Scenario::default()
            },
            CleanupBudget::new(Duration::from_millis(50)),
        );
        harness.ready().await;
        let session = harness.session.clone();
        let mut changes = session.completion_changes();
        let mut titles = session.title_changes();
        harness
            .updates(vec![title_update(
                "business",
                SessionInfoUpdate::new().title("retained"),
            )])
            .await;
        tokio::time::timeout(Duration::from_secs(5), titles.changed())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            *titles.borrow_and_update(),
            Some(SessionTitleUpdate::Set("retained".into()))
        );
        let run = session
            .submit(input("complete before shutdown"))
            .await
            .unwrap();
        harness.wait(|peer| !peer.prompts.is_empty()).await;
        harness
            .updates(vec![update("business", text("original completed summary"))])
            .await;
        harness.complete(StopReason::EndTurn).await;
        completion_changed(&mut changes).await.unwrap();
        changes.borrow_and_update();
        let before = session.snapshot().await.unwrap().last_completed.unwrap();
        assert_eq!(before.run, run);
        assert_eq!(before.summary, "original completed summary");
        match ending {
            "close" | "close-timeout" => session.close().await.unwrap(),
            "eof" => harness.control.send(PeerCommand::Eof).await.unwrap(),
            "driver-drop" => harness.driver.abort(),
            _ => unreachable!(),
        }
        // Observe closure and read the source before the resource owner receives Exit.
        assert!(completion_changed(&mut changes).await.is_err());
        assert!(
            tokio::time::timeout(Duration::from_secs(5), titles.changed())
                .await
                .unwrap()
                .is_err()
        );
        // A retained original State cannot accept a late notification after driver teardown.
        lock(&session.state).update(title_update(
            "business",
            SessionInfoUpdate::new().title("too late"),
        ));
        assert_eq!(
            *session.title_changes().borrow(),
            Some(SessionTitleUpdate::Set("retained".into()))
        );
        let after = session.snapshot().await.unwrap();
        assert!(after.closing, "{ending}");
        assert!(!after.ready, "{ending}");
        assert!(after.active_run.is_none());
        let completed = after.last_completed.unwrap();
        assert_eq!(completed.run, before.run);
        assert_eq!(completed.completion_sequence, before.completion_sequence);
        assert_eq!(completed.result, before.result);
        assert_eq!(completed.summary, before.summary);
        assert_eq!(completed.truncated, before.truncated);
        let mut ui_completions = 0;
        while let Some(event) =
            tokio::time::timeout(Duration::from_secs(5), harness.observer.recv())
                .await
                .unwrap()
        {
            if matches!(event, Event::Completed(value) if value.run == run) {
                ui_completions += 1;
            }
        }
        assert_eq!(ui_completions, 1, "original observer must drain and close");
        if ending == "driver-drop" {
            assert!(harness.driver.await.unwrap_err().is_cancelled());
            tokio::time::timeout(Duration::from_secs(5), harness.peer)
                .await
                .unwrap()
                .unwrap()
                .unwrap();
        } else {
            let exit = harness.join().await;
            assert_eq!(exit.cleanup_timed_out, ending == "close-timeout");
            let terminal = exit.last_completed.unwrap();
            assert_eq!(completed.run, terminal.run);
            assert_eq!(completed.completion_sequence, terminal.completion_sequence);
            assert_eq!(completed.result, terminal.result);
            assert_eq!(completed.summary, terminal.summary);
            assert_eq!(completed.truncated, terminal.truncated);
        }
        assert!(matches!(
            session.submit(input("after exit")).await,
            Err(Error::Closed)
        ));
    }
}

#[tokio::test]
async fn prepared_lifecycle_mcp_and_instructions_reach_real_sdk_requests() {
    for system_prompt in [false, true] {
        for intent in [
            Open::New,
            Open::Load("business".into()),
            Open::Resume("business".into()),
            Open::Recover("business".into()),
        ] {
            let calls = Arc::new(AtomicU64::new(0));
            let callback_calls = calls.clone();
            let mut scenario = Scenario::default();
            scenario.capabilities.mcp_capabilities.http = true;
            if system_prompt {
                scenario.capabilities.session_capabilities.system_prompt =
                    Some(SessionSystemPromptCapabilities::new());
            }
            scenario.prepare = Some(Arc::new(move |capabilities| {
                assert!(capabilities.mcp_capabilities.http);
                assert_eq!(
                    capabilities.session_capabilities.system_prompt.is_some(),
                    system_prompt
                );
                callback_calls.fetch_add(1, Ordering::SeqCst);
                Box::pin(async {
                    Ok(OpenSetup {
                        mcp_servers: vec![http_server()],
                        instructions: Some("Host instructions\n保持原文".into()),
                        ..OpenSetup::default()
                    })
                })
            }));
            let mut harness = Harness::new(intent, scenario.clone());
            harness.ready().await;
            let expected_instructions = HostInstructionsSnapshot {
                text: Arc::from("Host instructions\n保持原文"),
                delivery: if system_prompt {
                    HostInstructionsDelivery::SystemPromptAppend
                } else {
                    HostInstructionsDelivery::PromptAssistantContext
                },
                sent: system_prompt,
            };
            let ready = harness.session.snapshot().await.unwrap();
            assert!(ready.ready);
            assert!(ready.active_run.is_none());
            assert!(ready.last_completed.is_none());
            assert_eq!(ready.host_instructions, Some(expected_instructions.clone()));
            {
                let peer = peer_lock(&harness.state);
                assert_eq!(peer.setups.len(), 1);
                assert_eq!(peer.setups[0].0, vec![http_server()]);
                let expected = system_prompt.then(|| {
                    SystemPrompt::new(input("Host instructions\n保持原文"))
                        .mode(SystemPromptMode::Append)
                });
                assert_eq!(peer.setups[0].1, expected);
            }
            let source = input("first user input");
            let run = harness.session.submit(source.clone()).await.unwrap();
            harness.wait(|peer| peer.prompts.len() == 1).await;
            let admitted = harness.session.snapshot().await.unwrap();
            assert_eq!(admitted.active_run, Some(run));
            assert!(admitted.last_completed.is_none());
            assert_eq!(
                admitted.host_instructions,
                Some(HostInstructionsSnapshot {
                    sent: system_prompt,
                    ..expected_instructions.clone()
                })
            );
            assert_eq!(ready.host_instructions, Some(expected_instructions));
            let session = harness.session.clone();
            let replacement_source = input("second user input");
            let replacement_content = replacement_source.clone();
            let replacement =
                tokio::spawn(async move { session.replace(run, replacement_content).await });
            harness.wait(|peer| peer.cancels == 1).await;
            let mut changes = harness.session.completion_changes();
            assert_eq!(*changes.borrow_and_update(), 0);
            assert!(
                harness
                    .session
                    .snapshot()
                    .await
                    .unwrap()
                    .last_completed
                    .is_none()
            );
            assert!(
                !changes.has_changed().unwrap(),
                "cancel is not a prompt terminal"
            );
            harness.complete(StopReason::Cancelled).await;
            completion_changed(&mut changes).await.unwrap();
            assert_eq!(*changes.borrow_and_update(), 1);
            let completed = harness
                .session
                .snapshot()
                .await
                .unwrap()
                .last_completed
                .unwrap();
            assert_eq!(completed.run, run);
            let second = replacement.await.unwrap().unwrap();
            harness.wait(|peer| peer.prompt_requests.len() == 2).await;
            {
                let peer = peer_lock(&harness.state);
                for (index, (request, original)) in peer
                    .prompt_requests
                    .iter()
                    .zip([&source, &replacement_source])
                    .enumerate()
                {
                    let mut expected = Vec::new();
                    if !system_prompt && index == 0 {
                        expected.push(ContentBlock::Text(
                            TextContent::new("Host instructions\n保持原文")
                                .annotations(Annotations::new().audience(vec![Role::Assistant])),
                        ));
                    }
                    expected.extend(original.clone());
                    assert_eq!(request.prompt, expected);
                }
            }
            assert_eq!(source, input("first user input"));
            assert_eq!(replacement_source, input("second user input"));
            harness.complete(StopReason::EndTurn).await;
            completion_changed(&mut changes).await.unwrap();
            assert_eq!(*changes.borrow_and_update(), 2);
            assert_eq!(
                harness
                    .session
                    .snapshot()
                    .await
                    .unwrap()
                    .last_completed
                    .unwrap()
                    .run,
                second
            );
            // Completion watch does not take the UI's ordered events.
            assert!(matches!(harness.event().await, Event::Completed(value) if value.run == run));
            assert!(
                matches!(harness.event().await, Event::Completed(value) if value.run == second)
            );
            assert_eq!(calls.load(Ordering::SeqCst), 1);
            let third = input("third user input");
            harness.session.submit(third.clone()).await.unwrap();
            harness.wait(|peer| peer.prompt_requests.len() == 3).await;
            assert_eq!(peer_lock(&harness.state).prompt_requests[2].prompt, third);
            harness.complete(StopReason::EndTurn).await;
            completion_changed(&mut changes).await.unwrap();
            harness.finish().await;
            assert!(completion_changed(&mut changes).await.is_err());

            // Opening the same remote session creates a fresh delivery snapshot.
            let mut reopened = Harness::new(Open::Recover("business".into()), scenario);
            reopened.ready().await;
            let source = input("first user input after reopen");
            reopened.session.submit(source.clone()).await.unwrap();
            reopened.wait(|peer| peer.prompt_requests.len() == 1).await;
            let mut expected = Vec::new();
            if !system_prompt {
                expected.push(ContentBlock::Text(
                    TextContent::new("Host instructions\n保持原文")
                        .annotations(Annotations::new().audience(vec![Role::Assistant])),
                ));
            }
            expected.extend(source);
            assert_eq!(
                peer_lock(&reopened.state).prompt_requests[0].prompt,
                expected
            );
            assert_eq!(calls.load(Ordering::SeqCst), 2);
            reopened.complete(StopReason::EndTurn).await;
            reopened.finish().await;
        }
    }
}

fn antigravity_meta(append: serde_json::Value) -> Meta {
    Meta::from_iter([(
        "antigravity".into(),
        serde_json::json!({"systemPrompt": {"append": append}}),
    )])
}

#[tokio::test]
async fn antigravity_append_negotiates_strictly_and_never_stacks_on_reopen() {
    for meta in [
        None,
        Some(Meta::new()),
        Some(Meta::from_iter([(
            "antigravity".into(),
            serde_json::json!(true),
        )])),
        Some(Meta::from_iter([(
            "antigravity".into(),
            serde_json::json!({"systemPrompt": true}),
        )])),
        Some(antigravity_meta(serde_json::Value::Null)),
        Some(antigravity_meta(serde_json::json!("true"))),
        Some(antigravity_meta(serde_json::json!(false))),
        Some(antigravity_meta(serde_json::json!(true))),
    ] {
        for standard in [false, true] {
            for intent in [
                Open::New,
                Open::Load("business".into()),
                Open::Resume("business".into()),
                Open::Recover("business".into()),
            ] {
                let private = !standard
                    && matches!(intent, Open::New)
                    && meta == Some(antigravity_meta(serde_json::json!(true)));
                let mut scenario = fallback_instruction_scenario();
                scenario.capabilities.meta = meta.clone();
                if standard {
                    scenario.capabilities.session_capabilities.system_prompt =
                        Some(SessionSystemPromptCapabilities::new());
                }
                let mut harness = Harness::new(intent, scenario);
                harness.ready().await;
                let delivery = if standard {
                    HostInstructionsDelivery::SystemPromptAppend
                } else if private {
                    HostInstructionsDelivery::AntigravitySystemPromptAppend
                } else {
                    HostInstructionsDelivery::PromptAssistantContext
                };
                let snapshot = harness.session.host_instructions().unwrap();
                assert_eq!(snapshot.delivery, delivery);
                assert_eq!(snapshot.sent, standard || private);
                {
                    let peer = peer_lock(&harness.state);
                    let request = &peer.setup_requests[0];
                    if standard {
                        assert_eq!(
                            request["systemPrompt"],
                            serde_json::json!({
                                "mode": "append",
                                "content": [{"type": "text", "text": "Host instructions"}]
                            })
                        );
                    } else {
                        assert!(request.get("systemPrompt").is_none(), "{request}");
                    }
                    if private {
                        assert_eq!(
                            request["_meta"],
                            serde_json::json!({
                                "antigravity": {"systemPrompt": {"append": "Host instructions"}}
                            })
                        );
                    } else {
                        assert!(request.get("_meta").is_none(), "{request}");
                    }
                }
                let mut changes = harness.session.completion_changes();
                for (index, text) in ["first", "second"].into_iter().enumerate() {
                    harness.session.submit(input(text)).await.unwrap();
                    harness
                        .wait(|peer| peer.prompt_requests.len() == index + 1)
                        .await;
                    {
                        let peer = peer_lock(&harness.state);
                        let request = &peer.prompt_requests[index];
                        let expected = if index == 0 && !standard && !private {
                            fallback_prompt(text)
                        } else {
                            input(text)
                        };
                        assert_eq!(request.prompt, expected);
                        assert!(request.meta.is_none());
                    }
                    harness.complete(StopReason::EndTurn).await;
                    completion_changed(&mut changes).await.unwrap();
                    assert!(harness.session.host_instructions().unwrap().sent);
                }
                harness.finish().await;
            }
        }
    }
}

#[tokio::test]
async fn host_instructions_retry_rpc_errors_but_accept_every_business_stop_reason() {
    for reason in [
        StopReason::EndTurn,
        StopReason::MaxTokens,
        StopReason::Refusal,
        StopReason::Cancelled,
    ] {
        let mut harness = Harness::new(Open::New, fallback_instruction_scenario());
        harness.ready().await;
        let mut changes = harness.session.completion_changes();
        harness.session.submit(input("rejected")).await.unwrap();
        harness.wait(|peer| peer.prompt_requests.len() == 1).await;
        assert!(!harness.session.host_instructions().unwrap().sent);
        assert!(matches!(
            harness.session.submit(input("busy")).await,
            Err(Error::Busy)
        ));
        let failure = RpcError::internal_error().data("peer rejected prompt");
        harness
            .control
            .send(PeerCommand::FailPrompt(failure.clone()))
            .await
            .unwrap();
        completion_changed(&mut changes).await.unwrap();
        let snapshot = harness.session.snapshot().await.unwrap();
        assert!(matches!(snapshot.last_completed.unwrap().result, Err(error) if error == failure));
        assert!(!snapshot.host_instructions.unwrap().sent);

        harness.session.submit(input("retry")).await.unwrap();
        harness.wait(|peer| peer.prompt_requests.len() == 2).await;
        {
            let peer = peer_lock(&harness.state);
            for (request, user) in peer.prompt_requests.iter().zip(["rejected", "retry"]) {
                assert_eq!(request.prompt, fallback_prompt(user));
            }
        }
        harness.complete(reason).await;
        completion_changed(&mut changes).await.unwrap();
        assert!(harness.session.host_instructions().unwrap().sent);
        harness
            .session
            .submit(input("after confirmation"))
            .await
            .unwrap();
        harness.wait(|peer| peer.prompt_requests.len() == 3).await;
        assert_eq!(
            peer_lock(&harness.state).prompt_requests[2].prompt,
            input("after confirmation")
        );
        harness.complete(StopReason::EndTurn).await;
        harness.finish().await;
    }
}

fn fallback_instruction_scenario() -> Scenario {
    Scenario {
        prepare: Some(Arc::new(|_| {
            Box::pin(async {
                Ok(OpenSetup {
                    instructions: Some("Host instructions".into()),
                    ..OpenSetup::default()
                })
            })
        })),
        ..Scenario::default()
    }
}

async fn observe_compaction(harness: &mut Harness, notification_update: SessionUpdate) {
    harness
        .updates(vec![update("business", notification_update.clone())])
        .await;
    loop {
        if let Event::Update(notification, _) = harness.event().await
            && notification.update == notification_update
        {
            break;
        }
    }
}

#[tokio::test]
async fn completed_compaction_resends_instructions_next_turn_once_even_during_a_prompt() {
    for delivery in ["prompt", "standard", "antigravity"] {
        let mut scenario = fallback_instruction_scenario();
        if delivery == "standard" {
            scenario.capabilities.session_capabilities.system_prompt =
                Some(SessionSystemPromptCapabilities::new());
        } else if delivery == "antigravity" {
            scenario.capabilities.meta = Some(antigravity_meta(serde_json::json!(true)));
        }
        let mut harness = Harness::new(Open::New, scenario);
        harness.ready().await;
        let mut changes = harness.session.completion_changes();
        harness.session.submit(input("first")).await.unwrap();
        harness.wait(|peer| peer.prompt_requests.len() == 1).await;
        harness.complete(StopReason::EndTurn).await;
        completion_changed(&mut changes).await.unwrap();

        for status in [
            CompactionStatus::InProgress,
            CompactionStatus::Failed,
            CompactionStatus::Cancelled,
        ] {
            observe_compaction(
                &mut harness,
                SessionUpdate::CompactionUpdate(CompactionUpdate::new("compact-1", status)),
            )
            .await;
            assert!(harness.session.host_instructions().unwrap().sent);
        }
        observe_compaction(
            &mut harness,
            SessionUpdate::CompactionSummaryChunk(CompactionSummaryChunk::new(
                "compact-1",
                ContentBlock::from("summary"),
            )),
        )
        .await;
        assert!(harness.session.host_instructions().unwrap().sent);
        let completed = |id| {
            SessionUpdate::CompactionUpdate(CompactionUpdate::new(id, CompactionStatus::Completed))
        };
        observe_compaction(&mut harness, completed("compact-1")).await;
        assert!(!harness.session.host_instructions().unwrap().sent);
        harness.session.submit(input("second")).await.unwrap();
        harness.wait(|peer| peer.prompt_requests.len() == 2).await;
        assert_eq!(
            peer_lock(&harness.state).prompt_requests[1].prompt,
            fallback_prompt("second")
        );

        // This reset must survive the response to the already dispatched prompt.
        observe_compaction(&mut harness, completed("compact-2")).await;
        assert_eq!(peer_lock(&harness.state).prompt_requests.len(), 2);
        harness.complete(StopReason::Cancelled).await;
        completion_changed(&mut changes).await.unwrap();
        assert!(!harness.session.host_instructions().unwrap().sent);
        harness.session.submit(input("third")).await.unwrap();
        harness.wait(|peer| peer.prompt_requests.len() == 3).await;
        assert_eq!(
            peer_lock(&harness.state).prompt_requests[2].prompt,
            fallback_prompt("third")
        );
        harness.complete(StopReason::EndTurn).await;
        completion_changed(&mut changes).await.unwrap();
        observe_compaction(&mut harness, completed("compact-2")).await;
        assert!(harness.session.host_instructions().unwrap().sent);
        harness.session.submit(input("fourth")).await.unwrap();
        harness.wait(|peer| peer.prompt_requests.len() == 4).await;
        assert_eq!(
            peer_lock(&harness.state).prompt_requests[3].prompt,
            input("fourth")
        );
        harness.complete(StopReason::EndTurn).await;
        harness.finish().await;
    }
}

fn fallback_prompt(user: &str) -> Vec<ContentBlock> {
    vec![
        ContentBlock::Text(
            TextContent::new("Host instructions")
                .annotations(Annotations::new().audience(vec![Role::Assistant])),
        ),
        ContentBlock::Text(TextContent::new(user)),
    ]
}

#[tokio::test]
async fn host_instructions_remain_pending_after_transport_loss_and_recover_on_reopen() {
    let mut harness = Harness::new(Open::New, fallback_instruction_scenario());
    harness.ready().await;
    let session = harness.session.clone();
    session.submit(input("response lost")).await.unwrap();
    harness.wait(|peer| peer.prompt_requests.len() == 1).await;
    assert_eq!(
        peer_lock(&harness.state).prompt_requests[0].prompt,
        fallback_prompt("response lost")
    );
    harness.control.send(PeerCommand::Eof).await.unwrap();
    harness.join().await;
    let snapshot = session.snapshot().await.unwrap();
    assert!(snapshot.last_completed.unwrap().result.is_err());
    assert!(!snapshot.host_instructions.unwrap().sent);

    let mut reopened = Harness::new(
        Open::Recover("business".into()),
        fallback_instruction_scenario(),
    );
    reopened.ready().await;
    reopened
        .session
        .submit(input("after transport loss"))
        .await
        .unwrap();
    reopened.wait(|peer| peer.prompt_requests.len() == 1).await;
    assert_eq!(
        peer_lock(&reopened.state).prompt_requests[0].prompt,
        fallback_prompt("after transport loss")
    );
    reopened.complete(StopReason::EndTurn).await;
    reopened.finish().await;
}

#[tokio::test]
async fn host_instructions_retry_after_real_sdk_publication_failure() {
    // Keep the SDK close callback open: its consumer queue still accepts
    // callbacks, but EOF makes RequestPublication reject the outgoing request.
    let (closing, closed) = oneshot::channel();
    let release = Arc::new(Notify::new());
    let gate = release.clone();
    let sdk = tokio::spawn(async move {
        Client
            .v1()
            .on_close(async move |connection| {
                closing.send(connection).unwrap();
                gate.notified().await;
                Ok(())
            })
            .connect_to(ByteStreams::new(
                tokio::io::sink().compat_write(),
                tokio::io::empty().compat(),
            ))
            .await
    });
    let closing = tokio::time::timeout(Duration::from_secs(5), closed)
        .await
        .unwrap()
        .unwrap();
    let deliveries = Arc::new(Mutex::new(Vec::new()));
    let delivered = deliveries.clone();
    let mut scenario = fallback_instruction_scenario();
    scenario.prepare = Some(Arc::new(move |_| {
        let delivered = delivered.clone();
        Box::pin(async move {
            Ok(OpenSetup {
                instructions: Some("Host instructions".into()),
                on_host_context: Some(Box::new(move |event| {
                    if let HostContextEvent::Responded { received, .. } = event {
                        delivered.lock().unwrap().push(received);
                    }
                })),
                ..OpenSetup::default()
            })
        })
    }));
    let mut harness = Harness::new(Open::New, scenario);
    harness.ready().await;
    let mut changes = harness.session.completion_changes();
    // Inject only the failing transport handle at the real session/SDK
    // boundary; the original owner and its subsequent public submit stay live.
    {
        let mut owner = lock(&harness.session.state);
        start_prompt(
            &closing,
            &mut owner,
            PromptContent {
                user: input("not enqueued"),
                host: input("unpublished host state"),
                client_input_id: None,
            },
            PromptOrigin::User(None),
            &mut Vec::new(),
        )
        .unwrap();
    }
    completion_changed(&mut changes).await.unwrap();
    let snapshot = harness.session.snapshot().await.unwrap();
    assert!(snapshot.ready);
    assert!(
        matches!(snapshot.last_completed.unwrap().result, Err(error) if agent_client_protocol::is_incoming_transport_closed(&error))
    );
    assert!(!snapshot.host_instructions.unwrap().sent);
    assert!(peer_lock(&harness.state).prompt_requests.is_empty());
    assert_eq!(
        *deliveries.lock().unwrap(),
        [false],
        "SDK publication failure must not confirm business-owned context"
    );
    harness
        .session
        .submit(input("retry after enqueue failure"))
        .await
        .unwrap();
    harness.wait(|peer| peer.prompt_requests.len() == 1).await;
    assert_eq!(
        peer_lock(&harness.state).prompt_requests[0].prompt,
        fallback_prompt("retry after enqueue failure")
    );
    harness.complete(StopReason::EndTurn).await;
    completion_changed(&mut changes).await.unwrap();
    assert!(harness.session.host_instructions().unwrap().sent);
    assert_eq!(*deliveries.lock().unwrap(), [false, true]);
    harness.finish().await;
    release.notify_one();
    tokio::time::timeout(Duration::from_secs(5), sdk)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
}

#[tokio::test]
async fn asynchronous_prepare_keeps_receiving_and_does_not_open_until_success() {
    let release = Arc::new(Notify::new());
    let gate = release.clone();
    let calls = Arc::new(AtomicU64::new(0));
    let callback_calls = calls.clone();
    let mut harness = Harness::new(
        Open::Load("business".into()),
        Scenario {
            prepare: Some(Arc::new(move |_| {
                callback_calls.fetch_add(1, Ordering::SeqCst);
                let gate = gate.clone();
                Box::pin(async move {
                    gate.notified().await;
                    Ok(OpenSetup {
                        instructions: Some(String::new()),
                        ..OpenSetup::default()
                    })
                })
            })),
            ..Scenario::default()
        },
    );
    assert!(matches!(harness.event().await, Event::Initialized { .. }));
    harness
        .updates(vec![update(
            "business",
            text("received during host preparation"),
        )])
        .await;
    assert!(matches!(harness.event().await, Event::Update(..)));
    assert!(!harness.session.snapshot().await.unwrap().ready);
    assert!(matches!(
        harness.session.submit(input("too early")).await,
        Err(Error::NotReady)
    ));
    assert!(peer_lock(&harness.state).opens.is_empty());
    release.notify_one();
    harness.ready().await;
    assert_eq!(harness.session.host_instructions(), None);
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    assert_eq!(peer_lock(&harness.state).opens, vec!["load"]);
    harness
        .session
        .submit(input("no empty instruction block"))
        .await
        .unwrap();
    harness.wait(|peer| !peer.prompts.is_empty()).await;
    assert_eq!(
        peer_lock(&harness.state).prompt_requests[0].prompt,
        input("no empty instruction block")
    );
    harness.complete(StopReason::EndTurn).await;
    assert!(matches!(harness.event().await, Event::Completed(_)));
    harness.finish().await;
}

#[tokio::test]
async fn invalid_protocol_is_rejected_before_preparation() {
    use agent_client_protocol::UntypedRole;
    let (client_writer, agent_reader) = tokio::io::duplex(64 * 1024);
    let (agent_writer, client_reader) = tokio::io::duplex(64 * 1024);
    // Agent.v1 normalizes initialize responses; the SDK raw role preserves an invalid version.
    let peer = tokio::spawn(
        UntypedRole
            .builder()
            .on_receive_request(
                async |_: InitializeRequest,
                       responder: agent_client_protocol::Responder<InitializeResponse>,
                       _: agent_client_protocol::ConnectionTo<UntypedRole>| {
                    responder.respond(InitializeResponse::new(ProtocolVersion::V0))
                },
                agent_client_protocol::on_receive_request!(),
            )
            .on_receive_request(
                async |_: NewSessionRequest,
                       _: agent_client_protocol::Responder<NewSessionResponse>,
                       _: agent_client_protocol::ConnectionTo<UntypedRole>|
                       -> Result<(), RpcError> {
                    panic!("invalid protocol must not send session/new")
                },
                agent_client_protocol::on_receive_request!(),
            )
            .connect_with(
                ByteStreams::new(agent_writer.compat_write(), agent_reader.compat()),
                async |connection| {
                    connection.incoming_closed().await;
                    Ok(())
                },
            ),
    );
    let (session, _observer, driver) = channel(OpenRequest {
        cwd: "/unused".into(),
        intent: Open::New,
        cleanup: CleanupBudget::new(Duration::from_secs(2)),
        on_text_performance: None,
        statistics: None,
        expected_server_version: None,
        prepare: Some(Arc::new(|_| {
            panic!("invalid protocol must not invoke prepare")
        })),
    });
    let driver = tokio::spawn(driver.run_isolated(client_writer, client_reader));
    // The official client rejects V0 before producing a typed InitializeResponse.
    match opened(&session).await {
        Err(Error::Rpc(error)) => assert_eq!(
            error.code,
            agent_client_protocol::ErrorCode::INVALID_REQUEST
        ),
        result => panic!("invalid protocol must fail at initialize: {result:?}"),
    }
    let exit = tokio::time::timeout(Duration::from_secs(5), driver)
        .await
        .unwrap()
        .unwrap();
    assert!(
        matches!(exit.reason, ExitReason::OpenFailed(Error::Rpc(error))
        if error.code == agent_client_protocol::ErrorCode::INVALID_REQUEST)
    );
    tokio::time::timeout(Duration::from_secs(5), peer)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
}

#[tokio::test]
async fn preparation_errors_and_version_rejections_never_send_lifecycle_requests() {
    for failure in [
        "server-version",
        "prepare",
        "host-preparation",
        "http-capability",
    ] {
        let calls = Arc::new(AtomicU64::new(0));
        let callback_calls = calls.clone();
        let mut scenario = Scenario {
            prepare: Some(Arc::new(move |_| {
                callback_calls.fetch_add(1, Ordering::SeqCst);
                Box::pin(async move {
                    if failure == "prepare" {
                        Err(Error::Rpc(
                            RpcError::invalid_params().data("host preparation failed"),
                        ))
                    } else if failure == "host-preparation" {
                        Err(Error::Preparation("native helper asset is missing".into()))
                    } else {
                        Ok(OpenSetup {
                            mcp_servers: vec![http_server()],
                            ..OpenSetup::default()
                        })
                    }
                })
            })),
            ..Scenario::default()
        };
        if failure == "server-version" {
            scenario.expected_server_version = Some("required".into());
        }
        let harness = Harness::new(Open::New, scenario);
        let session = harness.session.clone();
        let state = harness.state.clone();
        let mut changes = session.completion_changes();
        let error = opened(&session).await.unwrap_err();
        match (failure, error) {
            ("server-version", Error::ServerVersionMismatch)
            | ("http-capability", Error::Unsupported) => {}
            ("prepare", Error::Rpc(error)) => assert_eq!(
                error,
                RpcError::invalid_params().data("host preparation failed")
            ),
            ("host-preparation", Error::Preparation(message)) => {
                assert_eq!(message, "native helper asset is missing");
            }
            (_, error) => panic!("unexpected {failure} result: {error:?}"),
        }
        let exit = harness.join().await;
        assert!(matches!(exit.reason, ExitReason::OpenFailed(_)));
        assert!(peer_lock(&state).opens.is_empty());
        assert_eq!(
            calls.load(Ordering::SeqCst),
            u64::from(matches!(
                failure,
                "prepare" | "host-preparation" | "http-capability"
            ))
        );
        assert!(completion_changed(&mut changes).await.is_err());
        assert_eq!(*changes.borrow(), 0);
        let snapshot = session.snapshot().await.unwrap();
        assert!(snapshot.closing);
        assert!(!snapshot.ready);
        assert!(snapshot.last_completed.is_none());
    }
}

#[tokio::test]
async fn close_eof_and_driver_cancellation_drop_pending_preparation_and_wake_waiters() {
    for ending in ["close", "eof", "driver-drop"] {
        let (dropped, cancelled) = oneshot::channel::<()>();
        let dropped = Arc::new(Mutex::new(Some(dropped)));
        let started = Arc::new(Notify::new());
        let entered = started.clone();
        let harness = Harness::new(
            Open::New,
            Scenario {
                prepare: Some(Arc::new(move |_| {
                    let guard = dropped.lock().unwrap().take().expect("prepare called once");
                    let entered = entered.clone();
                    Box::pin(async move {
                        let _guard = guard;
                        entered.notify_one();
                        std::future::pending::<Result<OpenSetup, Error>>().await
                    })
                })),
                ..Scenario::default()
            },
        );
        tokio::time::timeout(Duration::from_secs(5), started.notified())
            .await
            .unwrap();
        let session = harness.session.clone();
        let state = harness.state.clone();
        let mut changes = session.completion_changes();
        assert!(session.snapshot().await.unwrap().last_completed.is_none());
        match ending {
            "close" => session.close().await.unwrap(),
            "eof" => harness.control.send(PeerCommand::Eof).await.unwrap(),
            "driver-drop" => harness.driver.abort(),
            _ => unreachable!(),
        }
        if ending == "driver-drop" {
            assert!(harness.driver.await.unwrap_err().is_cancelled());
            tokio::time::timeout(Duration::from_secs(5), harness.peer)
                .await
                .unwrap()
                .unwrap()
                .unwrap();
        } else {
            let exit = harness.join().await;
            assert!(!exit.cleanup_timed_out);
        }
        assert!(
            tokio::time::timeout(Duration::from_secs(5), cancelled)
                .await
                .unwrap()
                .is_err()
        );
        assert!(matches!(
            opened(&session).await,
            Err(Error::Closed | Error::Rpc(_))
        ));
        assert!(peer_lock(&state).opens.is_empty());
        assert_eq!(peer_lock(&state).closes, 0);
        assert!(completion_changed(&mut changes).await.is_err());
        assert_eq!(*changes.borrow(), 0);
    }
}

#[tokio::test(start_paused = true)]
async fn text_performance_counts_only_the_active_pure_text_turn() {
    let mut harness = Harness::new(Open::New, Scenario::default());
    harness.ready().await;

    let mut previous = None;
    for (index, disqualify) in [false, true].into_iter().enumerate() {
        let run = harness.session.submit(input("text")).await.unwrap();
        if let Some(previous) = previous {
            harness.session.with_idle_completion(previous, || {
                panic!("an older completion must not publish while a newer turn is active");
            });
        }
        harness
            .wait(|state| state.prompt_requests.len() == index + 1)
            .await;
        tokio::time::advance(Duration::from_millis(300)).await;
        harness.updates(vec![update("business", text("风🌧"))]).await;
        assert!(
            matches!(harness.event_including_samples().await, Event::Update(update, None) if update.update == text("风🌧"))
        );
        let Event::TextPerformance(live) = harness.event_including_samples().await else {
            panic!("expected live sample before the prompt response");
        };
        assert_eq!(
            live.performance,
            TextPerformance {
                characters: 2,
                response_millis: 300
            }
        );

        if disqualify {
            harness.control.send(PeerCommand::Permission).await.unwrap();
            let Event::Permission { id, .. } = harness.event().await else {
                panic!("expected permission request");
            };
            harness
                .session
                .answer_permission(id, None, false)
                .await
                .unwrap();
        }
        tokio::time::advance(Duration::from_millis(200)).await;
        harness
            .updates(vec![update("business", text("云雨雪"))])
            .await;
        assert!(
            matches!(harness.event_including_samples().await, Event::Update(update, None) if update.update == text("云雨雪"))
        );
        if !disqualify {
            let Event::TextPerformance(sample) = harness.event_including_samples().await else {
                panic!("expected the second live sample");
            };
            assert_eq!(
                sample.performance,
                TextPerformance {
                    characters: 5,
                    response_millis: 500
                }
            );
        }
        tokio::time::advance(Duration::from_millis(100)).await;
        harness.complete(StopReason::EndTurn).await;
        let Event::Completed(completed) = harness.event().await else {
            panic!("expected the real prompt response");
        };
        assert_eq!(completed.run, run);
        let window = completed
            .successful_prompt_window
            .expect("successful text prompt window");
        assert_eq!(window.text.last_user_text.bytes, 4);
        assert!(window.started_at <= window.finished_at);
        let mut published = false;
        harness
            .session
            .with_idle_completion(run, || published = true);
        assert!(published);
        previous = Some(run);
        assert_eq!(
            completed.text_performance,
            (!disqualify).then_some(TextPerformance {
                characters: 5,
                response_millis: 600,
            })
        );
    }
    harness.finish().await;
}

#[test]
fn prompt_fingerprints_cover_the_terminal_text_and_complete_wire_text() {
    let host = ContentBlock::Text(
        TextContent::new("Host context\n")
            .annotations(Annotations::new().audience(vec![Role::Assistant])),
    );
    let mut content = vec![host, ContentBlock::Text(TextContent::new(" 用户输入 "))];
    let fingerprint = |text: &str| PromptTextFingerprint {
        bytes: text.len(),
        sha256: Sha256::digest(text).into(),
    };
    let text = PromptTextFingerprints::from_content(&content).unwrap();
    assert_eq!(text.last_user_text, fingerprint("用户输入"));
    assert_eq!(
        text.space_joined_text,
        Some(fingerprint("Host context\n  用户输入 "))
    );
    content.insert(
        1,
        ContentBlock::ResourceLink(schema::ResourceLink::new("asset", "file:///asset")),
    );
    let text = PromptTextFingerprints::from_content(&content).unwrap();
    assert_eq!(text.last_user_text, fingerprint("用户输入"));
    assert_eq!(text.space_joined_text, None);
}

#[tokio::test]
async fn official_new_load_resume_and_realtime_load_replay() {
    for intent in [
        Open::New,
        Open::Load("business".into()),
        Open::Resume("business".into()),
        Open::Recover("business".into()),
    ] {
        let mut harness = Harness::new(
            intent.clone(),
            Scenario {
                load_replay: true,
                ..Scenario::default()
            },
        );
        let Event::Initialized { capabilities, .. } = harness.event().await else {
            panic!("initialize must precede every setup or replay event");
        };
        assert_eq!(*capabilities, Scenario::default().capabilities);
        if matches!(intent, Open::Load(_) | Open::Recover(_)) {
            assert!(matches!(
                harness.event().await,
                Event::Update(
                    SessionNotification {
                        update: SessionUpdate::AgentMessageChunk(_),
                        ..
                    },
                    _
                )
            ));
            assert!(matches!(
                harness.event().await,
                Event::Update(
                    SessionNotification {
                        update: SessionUpdate::ConfigOptionUpdate(_),
                        ..
                    },
                    _
                )
            ));
            let replaying = harness.session.snapshot().await.unwrap();
            assert!(
                !replaying.ready,
                "history must arrive while Load response is still held"
            );
            assert_eq!(replaying.config_options, Some(configs("b")));
            harness
                .control
                .send(PeerCommand::ReleaseLoad)
                .await
                .unwrap();
        }
        let ready = harness.ready().await;
        assert_eq!(ready.session_id.to_string(), "business");
        assert_eq!(
            harness.session.opened().await.unwrap().to_string(),
            "business"
        );
        assert!(
            harness
                .session
                .snapshot()
                .await
                .unwrap()
                .server_info
                .is_none()
        );
        assert_eq!(ready.config_options, Some(configs("a")));
        let snapshot = harness.session.snapshot().await.unwrap();
        assert_eq!(
            snapshot.resumed_without_history,
            matches!(intent, Open::Resume(_))
        );
        assert_eq!(
            snapshot.config_options,
            Some(configs("a")),
            "setup response follows pre-load update"
        );
        assert!(peer_lock(&harness.state).boolean_advertised);
        let initialize = peer_lock(&harness.state)
            .initialize_request
            .as_ref()
            .unwrap()
            .to_untyped_message()
            .unwrap();
        assert!(
            initialize.params["clientCapabilities"]["session"]["compaction"]
                .as_object()
                .unwrap()
                .is_empty()
        );
        assert!(
            initialize.params["clientCapabilities"]["session"]["configOptions"]["boolean"]
                .as_object()
                .unwrap()
                .is_empty()
        );
        assert_eq!(
            peer_lock(&harness.state).opens,
            vec![match intent {
                Open::New => "new",
                Open::Load(_) => "load",
                Open::Resume(_) => "resume",
                Open::Recover(_) => "load",
            }]
        );
        let exit = harness.finish().await;
        assert!(exit.sdk_finished && !exit.cleanup_timed_out);
    }
}

#[tokio::test]
async fn recover_uses_only_the_negotiated_method_and_preserves_load_rejection() {
    let mut resume = Harness::new(
        Open::Recover("business".into()),
        Scenario {
            capabilities: Scenario::default().capabilities.load_session(false),
            ..Scenario::default()
        },
    );
    assert_eq!(resume.ready().await.session_id, SessionId::new("business"));
    assert_eq!(peer_lock(&resume.state).opens, ["resume"]);
    resume.finish().await;

    let mut unsupported = Harness::new(
        Open::Recover("business".into()),
        Scenario {
            capabilities: AgentCapabilities::new(),
            ..Scenario::default()
        },
    );
    assert!(matches!(
        unsupported.event().await,
        Event::Initialized { .. }
    ));
    assert!(matches!(
        opened(&unsupported.session).await,
        Err(Error::Unsupported)
    ));
    assert!(peer_lock(&unsupported.state).opens.is_empty());
    unsupported.join().await;

    let mut reject = Harness::new(
        Open::Recover("business".into()),
        Scenario {
            load_replay: true,
            ..Scenario::default()
        },
    );
    reject.wait(|state| state.held_load.is_some()).await;
    let failure = RpcError::invalid_params().data("retained peer detail");
    reject
        .control
        .send(PeerCommand::FailLoad(failure.clone()))
        .await
        .unwrap();
    assert!(matches!(opened(&reject.session).await, Err(Error::Rpc(error)) if error == failure));
    assert!(matches!(reject.frame().await, Event::Initialized { .. }));
    assert_eq!(
        entry_page(&mut reject.observer).await,
        [message_entry(
            0,
            0,
            EntryKind::Text,
            vec![chunk("replayed before response")]
        )]
    );
    assert!(
        matches!(reject.frame().await, Event::Update(actual, None) if actual == config_update(configs("b")))
    );
    assert!(matches!(
        reject.frame().await,
        Event::Failed(Error::Rpc(error)) if error == failure
    ));
    assert!(reject.observer.recv().await.is_none());
    assert_eq!(peer_lock(&reject.state).opens, ["load"]);
    reject.join().await;
}

async fn opened(session: &Session) -> Result<SessionId, Error> {
    tokio::time::timeout(Duration::from_secs(5), session.opened())
        .await
        .expect("open must settle")
}

#[tokio::test]
async fn initialized_capabilities_survive_a_payload_above_the_old_byte_window() {
    let mut meta = Meta::new();
    meta.insert("large".into(), "x".repeat(8 * 1024 * 1024).into());
    let mut harness = Harness::new(
        Open::New,
        Scenario {
            capabilities: Scenario::default().capabilities.meta(meta),
            ..Scenario::default()
        },
    );
    let Event::Initialized { capabilities, .. } = harness.frame().await else {
        panic!("initialize capabilities must be delivered");
    };
    assert_eq!(
        capabilities.meta.as_ref().unwrap()["large"]
            .as_str()
            .unwrap()
            .len(),
        8 * 1024 * 1024
    );
    assert!(matches!(harness.frame().await, Event::Ready(_)));
    assert_eq!(
        opened(&harness.session).await.unwrap().to_string(),
        "business"
    );
    assert_eq!(peer_lock(&harness.state).opens, vec!["new"]);
    let exit = harness.finish().await;
    assert_eq!(exit.observation_gap, None);
}

#[tokio::test]
async fn expected_server_version_is_checked_before_every_business_open() {
    for intent in [
        Open::New,
        Open::Load("business".into()),
        Open::Resume("business".into()),
    ] {
        for version in [None, Some("other"), Some("1.2.3")] {
            let mut harness = Harness::new(
                intent.clone(),
                Scenario {
                    expected_server_version: Some("1.2.3".into()),
                    server_info: version.map(|version| Implementation::new("any-agent", version)),
                    ..Scenario::default()
                },
            );
            if version == Some("1.2.3") {
                assert_eq!(
                    opened(&harness.session).await.unwrap().to_string(),
                    "business"
                );
                harness.ready().await;
                assert_eq!(peer_lock(&harness.state).opens.len(), 1);
                harness.finish().await;
            } else {
                assert!(matches!(
                    opened(&harness.session).await,
                    Err(Error::ServerVersionMismatch)
                ));
                assert!(matches!(
                    harness.event().await,
                    Event::Failed(Error::ServerVersionMismatch)
                ));
                let session = harness.session.clone();
                let state = harness.state.clone();
                let exit = harness.join().await;
                assert!(peer_lock(&state).opens.is_empty());
                assert!(matches!(
                    exit.reason,
                    ExitReason::OpenFailed(Error::ServerVersionMismatch)
                ));
                assert_eq!(
                    exit.server_info.as_ref().map(|info| info.version.as_str()),
                    version
                );
                assert!(!exit.auth_methods.is_empty());
                assert!(matches!(
                    opened(&session).await,
                    Err(Error::ServerVersionMismatch)
                ));
            }
        }
    }
}

#[tokio::test]
async fn load_replays_both_large_backlogs_before_ready_and_boundary_live() {
    for chunks in [
        (0..70)
            .map(|index| update("business", text(&format!("history {index}"))))
            .collect::<Vec<_>>(),
        ["a", "b", "c"]
            .map(|symbol| update("business", text(&symbol.repeat(3 * 1024 * 1024))))
            .to_vec(),
    ] {
        let mut harness = Harness::new(
            Open::Load("business".into()),
            Scenario {
                load_replay: true,
                ..Scenario::default()
            },
        );
        harness.wait(|state| state.held_load.is_some()).await;
        harness.updates(chunks.clone()).await;
        let replayed_tool = update(
            "business",
            SessionUpdate::ToolCall(
                ToolCall::new("tool", "Replayed tool").raw_output("before Ready"),
            ),
        );
        let title = title_update(
            "business",
            SessionInfoUpdate::new().title("load replay title"),
        );
        harness
            .updates(vec![replayed_tool.clone(), title.clone()])
            .await;
        let mut titles = harness.session.title_changes();
        tokio::time::timeout(
            Duration::from_secs(5),
            titles.wait_for(|title| title.is_some()),
        )
        .await
        .unwrap()
        .unwrap();
        assert_eq!(
            *titles.borrow_and_update(),
            Some(SessionTitleUpdate::Set("load replay title".into()))
        );
        assert!(
            !harness.session.snapshot().await.unwrap().ready,
            "Load title arrives before its held response"
        );
        harness
            .control
            .send(PeerCommand::ReleaseLoad)
            .await
            .unwrap();
        let live_tool = update(
            "business",
            SessionUpdate::ToolCallUpdate(ToolCallUpdate::new(
                "tool",
                ToolCallUpdateFields::new().raw_output("after Ready"),
            )),
        );
        let live = update("business", text("first live after the load response"));
        harness.updates(vec![live_tool.clone(), live.clone()]).await;
        assert_eq!(
            opened(&harness.session).await.unwrap().to_string(),
            "business"
        );
        harness
            .session
            .list(ListSessionsRequest::new())
            .await
            .unwrap();
        assert!(harness.session.has_observation());
        assert!(matches!(harness.frame().await, Event::Initialized { .. }));
        let expected = [
            update("business", text("replayed before response")),
            config_update(configs("b")),
        ]
        .into_iter()
        .chain(chunks)
        .chain([replayed_tool, title])
        .collect::<Vec<_>>();
        let mut received = Vec::new();
        let mut pages = 0;
        loop {
            match harness.frame().await {
                Event::EntryPage { changes } => {
                    assert!(!changes.is_empty());
                    pages += 1;
                    received.extend(remote_display_updates(changes));
                }
                Event::Update(update, None) => received.push(update),
                Event::Ready(response) => {
                    assert_eq!(response.session_id, SessionId::new("business"));
                    break;
                }
                other => panic!("unexpected frame in load replay: {other:?}"),
            }
        }
        assert!(pages > 1);
        assert!(received == expected, "replay order or payload changed");
        assert_eq!(
            entry_page(&mut harness.observer).await,
            [EntryChange::Tool {
                index: 1,
                call: ToolCall::new("tool", "Replayed tool").raw_output("after Ready"),
            }]
        );
        assert!(matches!(harness.event().await, Event::Update(actual, None) if actual == live));
        let session = harness.session.clone();
        harness.finish().await;
        assert_eq!(opened(&session).await.unwrap().to_string(), "business");
    }
}

#[tokio::test]
async fn observer_dropped_before_load_does_not_lose_replayed_history() {
    let mut harness = Harness::new(
        Open::Load("business".into()),
        Scenario {
            load_replay: true,
            ..Scenario::default()
        },
    );
    drop(std::mem::replace(
        &mut harness.observer,
        observe::channel().1,
    ));
    harness.wait(|state| state.held_load.is_some()).await;
    harness
        .control
        .send(PeerCommand::ReleaseLoad)
        .await
        .unwrap();
    assert_eq!(
        opened(&harness.session).await.unwrap(),
        SessionId::new("business")
    );
    let (mut restored, snapshot) = harness.session.reobserve().unwrap().unwrap();
    assert!(!snapshot.resumed_without_history);
    assert!(matches!(
        receive(&mut restored).await,
        Event::Initialized { .. }
    ));
    assert_eq!(
        entry_page(&mut restored).await,
        [message_entry(
            0,
            0,
            EntryKind::Text,
            vec![chunk("replayed before response")]
        )]
    );
    assert!(matches!(receive(&mut restored).await, Event::Ready(_)));
    assert_eq!(peer_lock(&harness.state).opens, ["load"]);
    harness.finish().await;
}

#[tokio::test]
async fn optimistic_user_entry_matches_structured_echoes_and_claims_compatible_ids() {
    fn echo(content: ContentBlock, id: Option<&str>) -> SessionNotification {
        update(
            "business",
            SessionUpdate::UserMessageChunk(
                ContentChunk::new(content).message_id(id.map(MessageId::new)),
            ),
        )
    }
    let mut harness = Harness::new(
        Open::New,
        Scenario {
            prepare: Some(Arc::new(|_| {
                Box::pin(async {
                    Ok(OpenSetup {
                        instructions: Some("SDK instructions".into()),
                        ..OpenSetup::default()
                    })
                })
            })),
            ..Scenario::default()
        },
    );
    harness.ready().await;
    let user = ContentBlock::Text(TextContent::new("same text"));
    let annotated = ContentBlock::Text(
        TextContent::new("same text").annotations(Annotations::new().audience(vec![Role::User])),
    );
    let host = ContentBlock::Text(
        TextContent::new("host workflow")
            .annotations(Annotations::new().audience(vec![Role::Assistant])),
    );
    harness
        .session
        .submit_with_host_context(vec![user.clone()], vec![host.clone()])
        .await
        .unwrap();
    harness.wait(|peer| peer.prompt_requests.len() == 1).await;
    assert_eq!(
        peer_lock(&harness.state).prompt_requests[0].prompt,
        [
            ContentBlock::Text(
                TextContent::new("SDK instructions")
                    .annotations(Annotations::new().audience(vec![Role::Assistant]))
            ),
            host,
            user.clone(),
        ]
    );
    assert_eq!(
        entry_page(&mut harness.observer).await,
        [message_entry(
            0,
            0,
            EntryKind::User,
            vec![ContentChunk::new(user.clone())]
        )]
    );
    harness
        .updates(vec![
            echo(user.clone(), None),
            echo(user.clone(), Some("claimed")),
            echo(annotated.clone(), Some("claimed")),
            echo(user.clone(), Some("other")),
            echo(user.clone(), Some("other")),
        ])
        .await;
    harness
        .session
        .list(ListSessionsRequest::new())
        .await
        .unwrap();
    assert_eq!(
        entry_page(&mut harness.observer).await,
        [
            message_entry(
                0,
                0,
                EntryKind::User,
                vec![ContentChunk::new(annotated).message_id("claimed")]
            ),
            message_entry(
                1,
                0,
                EntryKind::User,
                vec![ContentChunk::new(user.clone()).message_id("other"); 2]
            ),
        ]
    );
    harness.complete(StopReason::EndTurn).await;
    assert!(matches!(harness.frame().await, Event::Completed(_)));

    harness.session.submit(vec![user.clone()]).await.unwrap();
    harness.wait(|peer| peer.prompt_requests.len() == 2).await;
    assert_eq!(
        entry_page(&mut harness.observer).await,
        [message_entry(
            2,
            0,
            EntryKind::User,
            vec![ContentChunk::new(user.clone())]
        )]
    );
    let unmatched = ContentBlock::Text(TextContent::new("different text"));
    harness
        .updates(vec![
            echo(unmatched.clone(), Some("new")),
            echo(user.clone(), Some("new")),
        ])
        .await;
    harness
        .session
        .list(ListSessionsRequest::new())
        .await
        .unwrap();
    assert_eq!(
        entry_page(&mut harness.observer).await,
        [message_entry(
            3,
            0,
            EntryKind::User,
            vec![
                ContentChunk::new(unmatched).message_id("new"),
                ContentChunk::new(user).message_id("new"),
            ]
        ),]
    );
    harness.complete(StopReason::EndTurn).await;
    assert!(matches!(harness.frame().await, Event::Completed(_)));
    harness.finish().await;
}

#[tokio::test]
async fn cold_load_keeps_repeated_blocks_and_adjacent_assistant_parts() {
    let mut harness = Harness::new(
        Open::Load("business".into()),
        Scenario {
            load_replay: true,
            ..Scenario::default()
        },
    );
    harness.wait(|peer| peer.held_load.is_some()).await;
    let repeat = chunk("same old block");
    let thought = chunk("thinking").message_id("thought");
    let first = chunk("first").message_id("answer");
    let second = chunk("second");
    let third = chunk("third").message_id("new answer");
    let last = chunk("thinking again").message_id("thought");
    harness
        .updates(
            [
                SessionUpdate::UserMessageChunk(repeat.clone()),
                SessionUpdate::UserMessageChunk(repeat.clone()),
                SessionUpdate::AgentThoughtChunk(thought.clone()),
                SessionUpdate::AgentMessageChunk(first.clone()),
                SessionUpdate::AgentMessageChunk(second.clone()),
                SessionUpdate::AgentMessageChunk(third.clone()),
                SessionUpdate::AgentThoughtChunk(last.clone()),
            ]
            .into_iter()
            .map(|note| update("business", note))
            .collect(),
        )
        .await;
    harness
        .control
        .send(PeerCommand::ReleaseLoad)
        .await
        .unwrap();
    opened(&harness.session).await.unwrap();

    assert!(matches!(harness.frame().await, Event::Initialized { .. }));
    assert_eq!(
        entry_page(&mut harness.observer).await,
        [message_entry(
            0,
            0,
            EntryKind::Text,
            vec![chunk("replayed before response")]
        )]
    );
    assert!(
        matches!(harness.frame().await, Event::Update(update, None) if update == config_update(configs("b")))
    );
    assert_eq!(
        entry_page(&mut harness.observer).await,
        [
            message_entry(1, 0, EntryKind::User, vec![repeat.clone(), repeat]),
            message_entry(2, 0, EntryKind::Thought, vec![thought]),
            message_entry(2, 1, EntryKind::Text, vec![first, second]),
            message_entry(2, 2, EntryKind::Text, vec![third]),
            message_entry(2, 3, EntryKind::Thought, vec![last]),
        ]
    );
    assert!(matches!(harness.frame().await, Event::Ready(_)));
    harness.finish().await;
}

#[tokio::test]
async fn unknown_tool_patch_creates_zed_diagnostic_then_official_call_replaces_it() {
    let mut harness = Harness::new(Open::New, Scenario::default());
    harness.ready().await;
    harness
        .updates(vec![update(
            "business",
            SessionUpdate::ToolCallUpdate(ToolCallUpdate::new(
                "tool",
                ToolCallUpdateFields::new()
                    .title("ignored")
                    .status(ToolCallStatus::Completed)
                    .raw_output("must not be applied"),
            )),
        )])
        .await;
    let diagnosis = "Tool call not found";
    assert_eq!(
        entry_page(&mut harness.observer).await,
        [EntryChange::Tool {
            index: 0,
            call: ToolCall::new("tool", diagnosis)
                .kind(ToolKind::Fetch)
                .status(ToolCallStatus::Failed)
                .content(vec![diagnosis.into()]),
        }]
    );
    let actual = ToolCall::new("tool", "Actual call")
        .kind(ToolKind::Read)
        .raw_output("official result");
    harness
        .updates(vec![update(
            "business",
            SessionUpdate::ToolCall(actual.clone()),
        )])
        .await;
    assert_eq!(
        entry_page(&mut harness.observer).await,
        [EntryChange::Tool {
            index: 0,
            call: actual
        }]
    );
    harness.finish().await;
}

#[tokio::test]
async fn reattach_reads_folded_tools_at_its_cut_then_live_updates_and_preserves_history_origin() {
    for (intent, load_supported, resumed) in [
        (Open::New, false, false),
        (Open::Resume("business".into()), true, true),
        (Open::Recover("business".into()), false, true),
    ] {
        let scenario = Scenario {
            capabilities: Scenario::default()
                .capabilities
                .load_session(load_supported),
            ..Scenario::default()
        };
        let mut harness = Harness::new(intent, scenario);
        harness.ready().await;
        let run = harness.session.submit(input("do the work")).await.unwrap();
        harness.wait(|state| !state.prompts.is_empty()).await;

        let initial = ToolCall::new("code", "Original title")
            .name("test_tool")
            .kind(ToolKind::Execute);
        harness
            .updates(vec![update(
                "business",
                SessionUpdate::ToolCall(initial.clone()),
            )])
            .await;
        assert!(
            matches!(harness.event().await, Event::Update(actual, None) if actual.update == SessionUpdate::ToolCall(initial.clone()))
        );
        harness
            .updates(vec![update(
                "business",
                SessionUpdate::ToolCallUpdate(ToolCallUpdate::new(
                    "code",
                    ToolCallUpdateFields::new().status(ToolCallStatus::InProgress),
                )),
            )])
            .await;
        assert!(
            matches!(harness.event().await, Event::Update(actual, None) if actual.update == SessionUpdate::ToolCall(initial.clone().status(ToolCallStatus::InProgress)))
        );
        drop(std::mem::replace(
            &mut harness.observer,
            observe::channel().1,
        ));

        let answer = update("business", text("answer"));
        let terminal = update(
            "business",
            SessionUpdate::ToolCallUpdate(ToolCallUpdate::new(
                "code",
                ToolCallUpdateFields::new()
                    .status(ToolCallStatus::Completed)
                    .raw_output("saved output"),
            )),
        );
        let after_tool = update("business", text("after the tool"));
        harness
            .updates(vec![answer.clone(), terminal, after_tool.clone()])
            .await;
        harness.complete(StopReason::EndTurn).await;
        harness
            .session
            .list(ListSessionsRequest::new())
            .await
            .unwrap();
        assert!(!harness.session.has_observation());
        assert!(matches!(
            harness.session.interrupt(run).await,
            Err(Error::Stale)
        ));
        let (mut restored, cut) = harness.session.reobserve().unwrap().unwrap();
        assert_eq!(cut.resumed_without_history, resumed);
        assert!(cut.active_run.is_none());
        let completed = cut.last_completed.unwrap();
        assert_eq!(completed.run, run);
        assert_eq!(completed.result.unwrap().stop_reason, StopReason::EndTurn);
        assert_eq!(completed.summary, "answerafter the tool");

        let after_cut = update(
            "business",
            SessionUpdate::ToolCallUpdate(ToolCallUpdate::new(
                "code",
                ToolCallUpdateFields::new().title("Updated title"),
            )),
        );
        harness.updates(vec![after_cut.clone()]).await;
        harness
            .session
            .list(ListSessionsRequest::new())
            .await
            .unwrap();
        assert!(matches!(
            receive(&mut restored).await,
            Event::Initialized { .. }
        ));
        assert_eq!(
            entry_page(&mut restored).await,
            [message_entry(
                0,
                0,
                EntryKind::User,
                vec![chunk("do the work")]
            )]
        );
        let folded = initial
            .status(ToolCallStatus::Completed)
            .raw_output("saved output");
        assert_eq!(
            entry_page(&mut restored).await,
            [EntryChange::Tool {
                index: 1,
                call: folded.clone()
            }]
        );
        assert_eq!(
            entry_page(&mut restored).await,
            [message_entry(
                2,
                0,
                EntryKind::Text,
                vec![chunk("answer"), chunk("after the tool")]
            )]
        );
        assert!(
            matches!(entry_page(&mut restored).await.as_slice(), [EntryChange::FinalText {index: 2, part: 0, completed_at_ms}] if *completed_at_ms > 0)
        );
        assert!(matches!(
            receive(&mut restored).await,
            Event::Completed(done) if done.run == run && done.completion_sequence == 1
        ));
        assert!(matches!(receive(&mut restored).await, Event::Ready(_)));
        let mut edited = folded;
        edited.title = "Updated title".into();
        assert_eq!(
            entry_page(&mut restored).await,
            [EntryChange::Tool {
                index: 1,
                call: edited
            }]
        );
        assert_eq!(
            peer_lock(&harness.state).opens,
            if resumed { ["resume"] } else { ["new"] }
        );
        harness.finish().await;
    }
}

#[tokio::test]
async fn cancelled_opened_waiter_preserves_same_success_or_rpc_failure() {
    for fail in [false, true] {
        let harness = Harness::new(
            Open::Load("business".into()),
            Scenario {
                load_replay: true,
                ..Scenario::default()
            },
        );
        harness.wait(|state| state.held_load.is_some()).await;
        let mut waiter = Box::pin(harness.session.opened());
        tokio::select! {
            biased;
            result = &mut waiter => panic!("open is still held: {result:?}"),
            () = std::future::ready(()) => {}
        }
        drop(waiter);
        harness
            .control
            .send(if fail {
                PeerCommand::FailLoad(RpcError::auth_required())
            } else {
                PeerCommand::ReleaseLoad
            })
            .await
            .unwrap();
        let session = harness.session.clone();
        for _ in 0..2 {
            match opened(&session).await {
                Err(Error::Rpc(error)) if fail => {
                    assert_eq!(error, RpcError::auth_required());
                }
                Ok(id) if !fail => assert_eq!(id.to_string(), "business"),
                result => panic!("unexpected open result: {result:?}"),
            }
        }
        if fail {
            let exit = harness.join().await;
            assert!(matches!(exit.reason, ExitReason::OpenFailed(Error::Rpc(_))));
            assert!(matches!(opened(&session).await, Err(Error::Rpc(_))));
        } else {
            harness.finish().await;
        }
    }
}

#[tokio::test(start_paused = true)]
async fn opened_ends_on_eof_close_or_driver_cancellation_before_ready() {
    for ending in ["eof", "close", "close-then-response", "driver-drop"] {
        let mut harness = Harness::new(
            Open::Load("business".into()),
            Scenario {
                load_replay: true,
                ..Scenario::default()
            },
        );
        harness.wait(|state| state.held_load.is_some()).await;
        let title = title_update("business", SessionInfoUpdate::new().title("before failure"));
        harness.updates(vec![title.clone()]).await;
        tokio::time::timeout(
            Duration::from_secs(5),
            harness
                .session
                .title_changes()
                .wait_for(|value| value.is_some()),
        )
        .await
        .unwrap()
        .unwrap();
        let mut observer = std::mem::replace(&mut harness.observer, observe::channel().1);
        match ending {
            "eof" => harness.control.send(PeerCommand::Eof).await.unwrap(),
            "close" | "close-then-response" => {
                harness.session.close().await.unwrap();
                assert!(matches!(opened(&harness.session).await, Err(Error::Closed)));
                if ending == "close-then-response" {
                    harness
                        .control
                        .send(PeerCommand::ReleaseLoad)
                        .await
                        .unwrap();
                }
            }
            "driver-drop" => harness.driver.abort(),
            _ => unreachable!(),
        }
        let session = harness.session.clone();
        if ending == "driver-drop" {
            assert!(harness.driver.await.unwrap_err().is_cancelled());
            tokio::time::timeout(Duration::from_secs(5), harness.peer)
                .await
                .unwrap()
                .unwrap()
                .unwrap();
        } else {
            harness.join().await;
        }
        assert!(matches!(
            receive(&mut observer).await,
            Event::Initialized { .. }
        ));
        assert_eq!(
            entry_page(&mut observer).await,
            [message_entry(
                0,
                0,
                EntryKind::Text,
                vec![chunk("replayed before response")]
            )]
        );
        for expected in [config_update(configs("b")), title] {
            assert!(
                matches!(receive(&mut observer).await, Event::Update(actual, None) if actual == expected)
            );
        }
        let Event::Failed(observed_failure) = receive(&mut observer).await else {
            panic!("unfinished Load must deliver its actual failure after the replay");
        };
        assert!(observer.recv().await.is_none());
        for _ in 0..2 {
            let result = opened(&session).await;
            if ending == "eof" {
                match (result, &observed_failure) {
                    (Err(Error::Closed), Error::Closed) => {}
                    (Err(Error::Rpc(error)), Error::Rpc(observed)) => {
                        assert_eq!(error, *observed)
                    }
                    other => panic!("observation disagrees with open result: {other:?}"),
                }
            } else {
                assert!(matches!(result, Err(Error::Closed)));
                assert!(matches!(observed_failure, Error::Closed));
            }
        }
    }
    let (session, observer, driver) = channel(OpenRequest {
        cwd: "/unused".into(),
        intent: Open::New,
        cleanup: CleanupBudget::new(Duration::from_secs(1)),
        on_text_performance: None,
        statistics: None,
        expected_server_version: None,
        prepare: None,
    });
    drop(driver);
    drop(observer);
    assert!(matches!(opened(&session).await, Err(Error::Closed)));
    let mut titles = session.title_changes();
    assert_eq!(*titles.borrow_and_update(), None);
    assert!(titles.changed().await.is_err());
}

#[tokio::test]
async fn opened_preserves_real_sdk_io_failure() {
    struct BrokenReader;
    impl tokio::io::AsyncRead for BrokenReader {
        fn poll_read(
            self: std::pin::Pin<&mut Self>,
            _: &mut std::task::Context<'_>,
            _: &mut tokio::io::ReadBuf<'_>,
        ) -> std::task::Poll<std::io::Result<()>> {
            std::task::Poll::Ready(Err(std::io::Error::other("open input failed")))
        }
    }
    let (session, _observer, driver) = channel(OpenRequest {
        cwd: "/unused".into(),
        intent: Open::New,
        cleanup: CleanupBudget::new(Duration::from_secs(1)),
        on_text_performance: None,
        statistics: None,
        expected_server_version: None,
        prepare: None,
    });
    let exit = tokio::time::timeout(
        Duration::from_secs(5),
        driver.run_isolated(tokio::io::sink(), BrokenReader),
    )
    .await
    .unwrap();
    let sdk_error = exit.sdk_error.expect("real SDK read error");
    for _ in 0..2 {
        match opened(&session).await {
            Err(Error::Rpc(error)) => assert_eq!(error, sdk_error),
            result => panic!("SDK error must remain observable: {result:?}"),
        }
    }
}

#[tokio::test]
async fn capabilities_fail_before_open_without_fallback() {
    for intent in [
        Open::Load("business".into()),
        Open::Resume("business".into()),
    ] {
        let mut harness = Harness::new(
            intent,
            Scenario {
                capabilities: AgentCapabilities::default(),
                ..Scenario::default()
            },
        );
        assert!(matches!(harness.event().await, Event::Initialized { .. }));
        assert!(matches!(
            harness.event().await,
            Event::Failed(Error::Unsupported)
        ));
        let exit = harness.driver.await.unwrap();
        harness.peer.await.unwrap().unwrap();
        assert!(matches!(
            exit.reason,
            ExitReason::OpenFailed(Error::Unsupported)
        ));
        assert!(peer_lock(&harness.state).opens.is_empty());
    }
}

#[tokio::test]
async fn configuration_full_lists_follow_wire_order_and_failure_keeps_push() {
    let mut harness = Harness::new(Open::New, Scenario::default());
    harness.ready().await;
    for (before, result, after, expected) in [
        (Some(configs("b")), Ok(configs("a")), None, configs("a")),
        (None, Ok(configs("a")), Some(configs("b")), configs("b")),
        (
            Some(configs("b")),
            Err(RpcError::invalid_params()),
            None,
            configs("b"),
        ),
    ] {
        let session = harness.session.clone();
        let call = tokio::spawn(async move {
            session
                .set_config("model".into(), SessionConfigOptionValue::value_id("b"))
                .await
        });
        harness.wait(|state| !state.configs.is_empty()).await;
        assert!(matches!(
            harness
                .session
                .set_config("effort".into(), SessionConfigOptionValue::value_id("fast"))
                .await,
            Err(Error::Busy)
        ));
        let events = usize::from(before.is_some())
            + usize::from(result.is_ok())
            + usize::from(after.is_some());
        let success = result.is_ok();
        harness
            .control
            .send(PeerCommand::Config {
                before,
                result,
                after,
            })
            .await
            .unwrap();
        assert_eq!(call.await.unwrap().is_ok(), success);
        for _ in 0..events {
            let _ = harness.event().await;
        }
        assert_eq!(
            harness.session.snapshot().await.unwrap().config_options,
            Some(expected)
        );
    }
    // Distinct typed boolean and effort IDs must survive the production request entry.
    for (id, value) in [
        ("safe", SessionConfigOptionValue::boolean(false)),
        ("effort", SessionConfigOptionValue::value_id("fast")),
    ] {
        let session = harness.session.clone();
        let expected = value.clone();
        let call = tokio::spawn(async move { session.set_config(id.into(), value).await });
        harness.wait(|state| !state.configs.is_empty()).await;
        let request = peer_lock(&harness.state)
            .config_requests
            .last()
            .unwrap()
            .clone();
        assert_eq!(request.config_id.to_string(), id);
        assert_eq!(request.value, expected);
        let wire = request.to_untyped_message().unwrap();
        assert_eq!(wire.params["configId"].as_str(), Some(id));
        if id == "safe" {
            assert_eq!(wire.params["type"].as_str(), Some("boolean"));
            assert_eq!(wire.params["value"].as_bool(), Some(false));
        } else {
            assert_eq!(wire.params["value"].as_str(), Some("fast"));
        }
        harness
            .control
            .send(PeerCommand::Config {
                before: None,
                result: Ok(configs("a")),
                after: None,
            })
            .await
            .unwrap();
        call.await.unwrap().unwrap();
        assert!(matches!(harness.event().await, Event::Configured(_)));
    }
    harness.finish().await;
}

#[tokio::test]
async fn history_and_pending_reads_leave_the_original_observer_and_permission_intact() {
    let mut harness = Harness::new(Open::New, Scenario::default());
    let remote = harness.ready().await.session_id;
    harness.session.submit(input("user text")).await.unwrap();
    harness.wait(|state| state.prompts.len() == 1).await;
    let notify = |text| {
        SessionNotification::new(
            remote.clone(),
            SessionUpdate::AgentMessageChunk(chunk(text)),
        )
    };
    harness.updates(vec![notify("before")]).await;
    harness.control.send(PeerCommand::Permission).await.unwrap();
    harness
        .session
        .activity_changes()
        .wait_for(|status| *status == Some(PromptActivity::WaitingInteraction))
        .await
        .unwrap();
    let pending = harness.session.pending_permissions();
    assert_eq!(pending.len(), 1);
    assert_eq!(pending[0].request.tool_call.tool_call_id, "tool-1".into());
    assert!(!pending[0].request.options.is_empty());
    let page = harness.session.history_page(None, None, 1).unwrap();
    assert_eq!(page.entries[0].preview, "before");
    let index = page.entries[0].index;
    harness.updates(vec![notify(" after")]).await;

    assert_eq!(
        harness
            .session
            .history_page(Some(page.cut), page.before, 1)
            .unwrap()
            .entries[0]
            .preview,
        "user text"
    );
    let HistoryEntry::Message(chunks) = harness.session.history_entry(page.cut, index).unwrap()
    else {
        panic!("expected a message entry");
    };
    assert_eq!(chunks.len(), 1);
    assert_eq!(chunks[0].1.content, chunk("before").content);

    assert!(matches!(harness.event().await, Event::Update(update, _)
            if update.update == SessionUpdate::AgentMessageChunk(chunk("before"))));
    assert!(matches!(harness.event().await, Event::Permission { id, .. } if id == pending[0].id));
    assert!(matches!(harness.event().await, Event::Update(update, _)
            if update.update == SessionUpdate::AgentMessageChunk(chunk(" after"))));
    assert_eq!(harness.session.pending_permissions()[0].id, pending[0].id);
    harness
        .session
        .answer_permission(pending[0].id, Some("allow".into()), false)
        .await
        .unwrap();
    harness
        .wait(|state| state.permission_results.len() == 1)
        .await;
    assert!(matches!(&peer_lock(&harness.state).permission_results[0],
            RequestPermissionOutcome::Selected(choice) if choice.option_id == "allow".into()));
    assert!(harness.session.pending_permissions().is_empty());
    harness.complete(StopReason::EndTurn).await;
    assert!(matches!(harness.event().await, Event::Completed(_)));
    harness.finish().await;
}

#[tokio::test]
async fn prompt_busy_permissions_cancel_tail_replacement_and_stale_interrupt() {
    let mut harness = Harness::new(Open::New, Scenario::default());
    harness.ready().await;
    let mut activity = harness.session.activity_changes();
    assert_eq!(*activity.borrow_and_update(), None);
    let first = harness.session.submit(input("first")).await.unwrap();
    assert_eq!(*activity.borrow_and_update(), Some(PromptActivity::Running));
    let mut host_input = harness.session.active_prompt_input().unwrap();
    host_input.publish_wait().unwrap();
    assert_eq!(
        *activity.borrow_and_update(),
        Some(PromptActivity::WaitingInteraction)
    );
    harness.wait(|state| state.prompts.len() == 1).await;
    assert!(matches!(
        harness
            .session
            .interrupt(RunId {
                instance: first.instance + 1,
                ..first
            })
            .await,
        Err(Error::Stale)
    ));
    assert!(matches!(
        harness
            .session
            .submit_with_admission(input("busy"), Vec::new(), None, None, |_| {
                panic!("rejected prompt received an admission")
            })
            .await,
        Err(Error::Busy)
    ));
    harness.control.send(PeerCommand::Permission).await.unwrap();
    let permission = match harness.event().await {
        Event::Permission { id, .. } => id,
        event => panic!("{event:?}"),
    };
    host_input.clear_wait();
    assert_eq!(
        *activity.borrow_and_update(),
        Some(PromptActivity::WaitingInteraction),
        "the pending SDK permission keeps the original prompt waiting"
    );
    assert!(matches!(
        harness
            .session
            .answer_permission(
                PermissionId {
                    instance: permission.instance + 1,
                    ..permission
                },
                Some("allow".into()),
                false,
            )
            .await,
        Err(Error::Stale)
    ));
    assert!(matches!(
        harness
            .session
            .answer_permission(permission, Some("wrong".into()), false)
            .await,
        Err(Error::InvalidOption)
    ));
    harness
        .session
        .answer_permission(permission, Some("allow".into()), false)
        .await
        .unwrap();
    assert_eq!(*activity.borrow_and_update(), Some(PromptActivity::Running));
    harness
        .wait(|state| state.permission_results.len() == 1)
        .await;
    assert!(matches!(
        peer_lock(&harness.state).permission_results[0],
        RequestPermissionOutcome::Selected(_)
    ));
    harness.control.send(PeerCommand::Permission).await.unwrap();
    assert!(matches!(harness.event().await, Event::Permission { .. }));
    let session = harness.session.clone();
    let (admission, mut admitted) = oneshot::channel();
    let (release_cleanup, wait_for_cleanup) = oneshot::channel();
    let replacement = tokio::spawn(async move {
        session
            .replace_with_admission(
                first,
                input("replacement"),
                Vec::new(),
                ReplaceOptions {
                    client_input_id: Some("replacement-id".into()),
                    cancel_cleanup: Some(Box::pin(async {
                        wait_for_cleanup.await.expect("test releases host cleanup");
                        Ok(())
                    })),
                    ..ReplaceOptions::default()
                },
                move |run| {
                    let _ = admission.send(run);
                },
            )
            .await
    });
    harness
        .wait(|state| state.cancels == 1 && state.permission_results.len() == 2)
        .await;
    assert_eq!(
        *activity.borrow_and_update(),
        Some(PromptActivity::Cancelling)
    );
    assert!(matches!(
        peer_lock(&harness.state).permission_results[1],
        RequestPermissionOutcome::Cancelled
    ));
    assert!(matches!(
        harness.session.replace(first, input("busy")).await,
        Err(Error::Busy)
    ));
    // The cancel notification alone cannot complete or start another prompt.
    assert_eq!(
        harness.session.snapshot().await.unwrap().active_run,
        Some(first)
    );
    assert!(matches!(
        admitted.try_recv(),
        Err(oneshot::error::TryRecvError::Empty)
    ));
    replacement.abort();
    assert!(replacement.await.unwrap_err().is_cancelled());
    harness.control.send(PeerCommand::Permission).await.unwrap();
    harness
        .wait(|state| state.permission_results.len() == 3)
        .await;
    assert!(matches!(
        peer_lock(&harness.state).permission_results[2],
        RequestPermissionOutcome::Cancelled
    ));
    harness
        .updates(vec![update("business", text("legal tail"))])
        .await;
    assert!(matches!(harness.event().await, Event::Update(..)));
    harness.complete(StopReason::Cancelled).await;
    let stopped = match harness.event().await {
        Event::Completed(completed) => completed,
        event => panic!("{event:?}"),
    };
    assert_eq!(stopped.run, first);
    assert_eq!(stopped.local_stop, Some(LocalStop::Replacement));
    assert!(
        matches!(stopped.result, Ok(response) if response.stop_reason == StopReason::Cancelled)
    );
    assert!(
        stopped.successful_prompt_window.is_none(),
        "the observed tail is not a successful reply"
    );
    assert!(matches!(
        harness
            .session
            .replace(first, input("blocked by cleanup"))
            .await,
        Err(Error::Busy)
    ));
    assert!(matches!(
        admitted.try_recv(),
        Err(oneshot::error::TryRecvError::Empty)
    ));
    release_cleanup.send(()).unwrap();
    let second = tokio::time::timeout(Duration::from_secs(5), admitted)
        .await
        .expect("accepted replacement admission")
        .unwrap();
    assert_ne!(first, second);
    assert!(matches!(host_input.publish_wait(), Err(Error::Stale)));
    assert_eq!(*activity.borrow_and_update(), Some(PromptActivity::Running));
    harness.wait(|state| state.prompt_requests.len() == 2).await;
    assert!(matches!(
        harness.session.interrupt(first).await,
        Err(Error::Stale)
    ));
    assert_eq!(peer_lock(&harness.state).cancels, 1);
    harness.complete(StopReason::EndTurn).await;
    let completed = match harness.event().await {
        Event::Completed(completed) => completed,
        event => panic!("{event:?}"),
    };
    assert_eq!(completed.run, second);
    assert_eq!(completed.completion_sequence, 2);
    assert!(completed.summary.is_empty());
    tokio::time::timeout(Duration::from_secs(5), activity.wait_for(Option::is_none))
        .await
        .unwrap()
        .unwrap();
    {
        let peer = peer_lock(&harness.state);
        let prompt = &peer.prompt_requests[1].prompt;
        assert!(
            matches!(
                prompt.first(),
                Some(ContentBlock::Text(fact))
                    if fact.annotations.as_ref().and_then(|a| a.audience.as_deref())
                        == Some(&[Role::Assistant])
                    && fact.text == "The previous prompt was stopped locally. Keep confirmed results and verify any interrupted tool effects before repeating them."
            ),
            "the stopped predecessor supplies exactly one assistant-only recovery fact before user input: {prompt:?}"
        );
        assert_eq!(&prompt[1..], input("replacement").as_slice());
    }
    let exit = harness.finish().await;
    assert_eq!(exit.last_completed.unwrap().run, second);
}

#[tokio::test]
async fn replace_after_completion_only_accepts_the_latest_run_of_this_instance() {
    let mut harness = Harness::new(Open::New, Scenario::default());
    harness.ready().await;
    let first = harness.session.submit(input("first")).await.unwrap();
    harness.wait(|peer| peer.prompt_requests.len() == 1).await;
    harness.complete(StopReason::EndTurn).await;
    assert!(matches!(harness.event().await, Event::Completed(done) if done.run == first));

    let foreign = RunId {
        instance: first.instance + 1,
        ..first
    };
    assert!(matches!(
        harness.session.replace(foreign, input("foreign")).await,
        Err(Error::Stale)
    ));
    let second = harness.session.replace(first, input("next")).await.unwrap();
    assert_eq!(second.sequence, first.sequence + 1);
    assert!(matches!(
        harness.session.replace(first, input("too late")).await,
        Err(Error::Stale)
    ));
    harness.wait(|peer| peer.prompt_requests.len() == 2).await;
    harness.complete(StopReason::EndTurn).await;
    assert!(matches!(harness.event().await, Event::Completed(done) if done.run == second));
    assert!(matches!(
        harness
            .session
            .replace(first, input("still too late"))
            .await,
        Err(Error::Stale)
    ));
    assert_eq!(peer_lock(&harness.state).cancels, 0);
    assert_eq!(
        peer_lock(&harness.state).prompt_requests[1].prompt,
        input("next")
    );
    harness.finish().await;
}

#[tokio::test]
async fn cancelled_replacement_does_not_publish_a_user_entry_or_hold_the_slot() {
    let mut harness = Harness::new(Open::New, Scenario::default());
    harness.ready().await;
    let first = harness.session.submit(input("first")).await.unwrap();
    harness.wait(|peer| peer.prompt_requests.len() == 1).await;
    let admission = UserPromptAdmission::new(CancellationToken::new());
    let session = harness.session.clone();
    let replace = session.replace_with_admission(
        first,
        input("discarded"),
        Vec::new(),
        ReplaceOptions {
            client_input_id: Some("discarded-id".into()),
            admission: Some(admission.clone()),
            ..ReplaceOptions::default()
        },
        |_| panic!("cancelled replacement must not be admitted"),
    );
    let cancel = async {
        harness.wait(|peer| peer.cancels == 1).await;
        assert!(admission.cancel());
    };
    let (result, ()) = tokio::time::timeout(Duration::from_secs(5), async {
        tokio::join!(replace, cancel)
    })
    .await
    .unwrap();
    assert!(matches!(result, Err(Error::Cancelled)));
    assert_eq!(
        harness.session.snapshot().await.unwrap().active_run,
        Some(first)
    );
    let entries = entry_page(&mut harness.observer).await;
    assert!(matches!(
        &entries[..],
        [EntryChange::Message {
            client_input_id: None,
            ..
        }]
    ));
    harness.complete(StopReason::Cancelled).await;
    assert!(matches!(harness.event().await, Event::Completed(done) if done.run == first));
    let second = harness
        .session
        .replace(first, input("retry"))
        .await
        .unwrap();
    assert_eq!(second.sequence, first.sequence + 1);
    harness.wait(|peer| peer.prompt_requests.len() == 2).await;
    assert_eq!(
        peer_lock(&harness.state).prompt_requests[1].prompt,
        input("retry")
    );
    harness.complete(StopReason::EndTurn).await;
    harness.finish().await;
}

#[tokio::test]
async fn second_stop_revokes_only_the_queued_replacement_after_peer_completion() {
    let mut harness = Harness::new(Open::New, Scenario::default());
    harness.ready().await;
    let session = harness.session.clone();
    let first = session.submit(input("first")).await.unwrap();
    harness.wait(|peer| peer.prompt_requests.len() == 1).await;
    let cleanup_started = CancellationToken::new();
    let release_cleanup = CancellationToken::new();
    let replace = {
        let session = session.clone();
        let cleanup_started = cleanup_started.clone();
        let release_cleanup = release_cleanup.clone();
        tokio::spawn(async move {
            session
                .replace_with_admission(
                    first,
                    input("revoked"),
                    Vec::new(),
                    ReplaceOptions {
                        cancel_cleanup: Some(Box::pin(async move {
                            cleanup_started.cancel();
                            release_cleanup.cancelled().await;
                            Ok(())
                        })),
                        ..ReplaceOptions::default()
                    },
                    |_| panic!("revoked replacement reached the peer"),
                )
                .await
        })
    };
    tokio::time::timeout(Duration::from_secs(5), cleanup_started.cancelled())
        .await
        .unwrap();
    harness.wait(|peer| peer.cancels == 1).await;
    harness.complete(StopReason::EndTurn).await;
    assert!(matches!(harness.event().await, Event::Completed(done)
            if done.run == first
                && done.local_stop == Some(LocalStop::Replacement)
                && done.result.as_ref().is_ok_and(|result| result.stop_reason == StopReason::EndTurn)));
    let settling = session.snapshot().await.unwrap();
    assert!(settling.active_run.is_none());
    assert_eq!(settling.stopping_run, Some(first));
    session.interrupt(first).await.unwrap();
    assert!(matches!(replace.await.unwrap(), Err(Error::Cancelled)));
    assert!(matches!(
        session.submit(input("too early")).await,
        Err(Error::Busy)
    ));
    release_cleanup.cancel();
    let mut activity = session.activity_changes();
    tokio::time::timeout(Duration::from_secs(5), activity.wait_for(Option::is_none))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(peer_lock(&harness.state).prompt_requests.len(), 1);
    let next = session.submit(input("next")).await.unwrap();
    assert!(matches!(session.interrupt(first).await, Err(Error::Stale)));
    harness.wait(|peer| peer.prompt_requests.len() == 2).await;
    harness.complete(StopReason::EndTurn).await;
    assert!(matches!(harness.event().await, Event::Completed(done) if done.run == next));
    assert_eq!(peer_lock(&harness.state).cancels, 1);
    harness.finish().await;
}

#[tokio::test]
async fn replace_settles_host_cleanup_when_the_peer_disconnects_after_cancel() {
    let mut harness = Harness::new(Open::New, Scenario::default());
    harness.ready().await;
    let first = harness.session.submit(input("first")).await.unwrap();
    harness.wait(|peer| peer.prompt_requests.len() == 1).await;
    let (release, cleanup) = oneshot::channel();
    let session = harness.session.clone();
    let replacement = tokio::spawn(async move {
        session
            .replace_with_admission(
                first,
                input("never sent"),
                Vec::new(),
                ReplaceOptions {
                    cancel_cleanup: Some(Box::pin(async {
                        cleanup.await.expect("test settles cleanup");
                        Ok(())
                    })),
                    ..ReplaceOptions::default()
                },
                |_| panic!("replacement cannot be admitted on a dead connection"),
            )
            .await
    });
    harness.wait(|peer| peer.cancels == 1).await;
    harness.control.send(PeerCommand::Eof).await.unwrap();
    // Synchronize with the driver's decision to begin its terminal cleanup,
    // not just with the peer closing its end of the transport.
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if matches!(
                lock(&harness.session.state).reason,
                Some(ExitReason::IncomingClosed)
            ) {
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    release
        .send(())
        .expect("admitted host cleanup must survive EOF");
    let exit = harness.join().await;
    assert!(matches!(exit.reason, ExitReason::IncomingClosed));
    assert!(!exit.cleanup_timed_out);
    assert!(matches!(replacement.await.unwrap(), Err(Error::Closed)));
}

#[tokio::test]
async fn pending_config_does_not_block_prompt_permission_or_interrupt() {
    let mut harness = Harness::new(Open::New, Scenario::default());
    harness.ready().await;
    let session = harness.session.clone();
    let config = tokio::spawn(async move {
        session
            .set_config("effort".into(), SessionConfigOptionValue::value_id("fast"))
            .await
    });
    harness.wait(|state| !state.configs.is_empty()).await;
    let run = harness
        .session
        .submit(input("can run while config waits"))
        .await
        .unwrap();
    harness.wait(|state| !state.prompts.is_empty()).await;
    harness.control.send(PeerCommand::Permission).await.unwrap();
    let id = match harness.event().await {
        Event::Permission { id, .. } => id,
        event => panic!("{event:?}"),
    };
    harness
        .session
        .answer_permission(id, Some("allow".into()), false)
        .await
        .unwrap();
    harness
        .wait(|state| !state.permission_results.is_empty())
        .await;
    harness.session.interrupt(run).await.unwrap();
    harness.wait(|state| state.cancels == 1).await;
    harness.complete(StopReason::Cancelled).await;
    assert!(matches!(harness.event().await, Event::Completed(_)));
    harness
        .control
        .send(PeerCommand::Config {
            before: Some(configs("b")),
            result: Err(RpcError::invalid_params()),
            after: None,
        })
        .await
        .unwrap();
    assert!(matches!(config.await.unwrap(), Err(Error::Rpc(_))));
    assert!(matches!(harness.event().await, Event::Update(..)));
    assert_eq!(
        harness.session.snapshot().await.unwrap().config_options,
        Some(configs("b"))
    );
    harness.finish().await;
}

#[tokio::test]
async fn slow_observer_keeps_permission_eligibility_until_the_prompt_completes() {
    let mut harness = Harness::new(Open::New, Scenario::default());
    harness.ready().await;
    let run = harness
        .session
        .submit(input("keep the prompt active"))
        .await
        .unwrap();
    harness.wait(|state| !state.prompts.is_empty()).await;
    harness.control.send(PeerCommand::Permission).await.unwrap();
    let id = match harness.event().await {
        Event::Permission { id, .. } => id,
        event => panic!("{event:?}"),
    };
    // Delay reading a second permission until its run has already finished.
    harness
        .updates((0..64).map(|_| update("business", text("x"))).collect())
        .await;
    harness.control.send(PeerCommand::Permission).await.unwrap();
    assert_eq!(
        harness.session.snapshot().await.unwrap().active_run,
        Some(run)
    );
    harness
        .session
        .answer_permission(id, Some("allow".into()), false)
        .await
        .unwrap();
    harness.complete(StopReason::EndTurn).await;
    harness
        .wait(|state| state.permission_results.len() == 2)
        .await;
    assert!(harness.session.has_observation());
    assert_eq!(peer_lock(&harness.state).cancels, 0);
    assert!(matches!(
        &peer_lock(&harness.state).permission_results[..],
        [
            RequestPermissionOutcome::Selected(_),
            RequestPermissionOutcome::Cancelled
        ]
    ));
    let mut received = 0;
    loop {
        match harness.frame().await {
            Event::EntryPage { changes } => received += remote_display_updates(changes).len(),
            Event::TextPerformance(_) => {}
            Event::Completed(completed) => {
                assert_eq!(completed.run, run);
                assert_eq!(completed.result.unwrap().stop_reason, StopReason::EndTurn);
                break;
            }
            other => panic!("stale permission or unexpected event {other:?}"),
        }
    }
    assert_eq!(received, 64);
    assert!(matches!(
        harness.session.answer_permission(id, None, false).await,
        Err(Error::Stale)
    ));
    assert_eq!(
        harness
            .session
            .snapshot()
            .await
            .unwrap()
            .last_completed
            .unwrap()
            .run,
        run
    );
    assert_eq!(
        peer_lock(&harness.state).permission_results.len(),
        2,
        "no duplicate answers"
    );
    harness.finish().await;
}

#[tokio::test]
async fn permission_receiver_drop_cancels_pending_without_any_new_protocol_traffic() {
    let mut harness = Harness::new(Open::New, Scenario::default());
    harness.ready().await;
    let run = harness.session.submit(input("quiet prompt")).await.unwrap();
    harness.wait(|state| !state.prompts.is_empty()).await;
    harness.control.send(PeerCommand::Permission).await.unwrap();
    assert!(matches!(harness.event().await, Event::Permission { .. }));
    let (_, other) = observe::channel();
    drop(std::mem::replace(&mut harness.observer, other));
    // No notification, command or second permission is sent to make the driver notice the drop.
    harness
        .wait(|state| state.permission_results.len() == 1)
        .await;
    harness.control.send(PeerCommand::Permission).await.unwrap();
    harness
        .wait(|state| state.permission_results.len() == 2)
        .await;
    let snapshot = harness.session.snapshot().await.unwrap();
    assert_eq!(snapshot.observation_gap, Some(Gap::Disconnected));
    assert_eq!(snapshot.active_run, Some(run));
    assert_eq!(peer_lock(&harness.state).cancels, 0);
    assert!(
        peer_lock(&harness.state)
            .permission_results
            .iter()
            .all(|outcome| matches!(outcome, RequestPermissionOutcome::Cancelled))
    );
    harness.complete(StopReason::EndTurn).await;
    harness
        .session
        .list(ListSessionsRequest::new())
        .await
        .unwrap();
    assert!(
        harness
            .session
            .snapshot()
            .await
            .unwrap()
            .active_run
            .is_none()
    );
    harness.finish().await;
}

#[tokio::test]
async fn permission_pending_count_is_bounded_after_consumption_and_reusable_after_answers() {
    let mut harness = Harness::new(Open::New, Scenario::default());
    harness.ready().await;
    let run = harness
        .session
        .submit(input("many permissions"))
        .await
        .unwrap();
    harness.wait(|state| !state.prompts.is_empty()).await;
    let mut ids = Vec::new();
    for _ in 0..64 {
        harness.control.send(PeerCommand::Permission).await.unwrap();
        match harness.event().await {
            Event::Permission { id, .. } => ids.push(id),
            event => panic!("{event:?}"),
        }
    }
    harness.control.send(PeerCommand::Permission).await.unwrap();
    harness
        .wait(|state| state.permission_results.len() == 1)
        .await;
    assert!(matches!(
        peer_lock(&harness.state).permission_results[0],
        RequestPermissionOutcome::Cancelled
    ));
    assert_eq!(
        harness.session.snapshot().await.unwrap().observation_gap,
        None
    );
    harness
        .session
        .answer_permission(ids[0], Some("allow".into()), false)
        .await
        .unwrap();
    harness
        .wait(|state| state.permission_results.len() == 2)
        .await;
    assert!(matches!(
        peer_lock(&harness.state).permission_results[1],
        RequestPermissionOutcome::Selected(_)
    ));
    harness.control.send(PeerCommand::Permission).await.unwrap();
    let id = match harness.event().await {
        Event::Permission { id, .. } => id,
        event => panic!("{event:?}"),
    };
    harness
        .session
        .answer_permission(id, None, false)
        .await
        .unwrap();
    harness.session.interrupt(run).await.unwrap();
    harness
        .wait(|state| state.permission_results.len() == 66 && state.cancels == 1)
        .await;
    assert!(matches!(
        harness
            .session
            .answer_permission(ids[1], Some("allow".into()), false)
            .await,
        Err(Error::Stale)
    ));
    harness.complete(StopReason::Cancelled).await;
    assert!(matches!(harness.event().await, Event::Completed(_)));
    assert_eq!(
        peer_lock(&harness.state).permission_results.len(),
        66,
        "each request answered once"
    );
    harness.finish().await;
}

#[tokio::test]
async fn permission_pending_bytes_are_bounded_after_consumption_and_released_on_answer() {
    let cancelled = Arc::new(Mutex::new(Vec::new()));
    let mut harness = Harness::new(
        Open::New,
        Scenario {
            prepare: Some(Arc::new({
                let cancelled = cancelled.clone();
                move |_| {
                    let cancelled = cancelled.clone();
                    Box::pin(async move {
                        Ok(OpenSetup {
                            on_permission_cancelled: Some(Box::new(move |id| {
                                cancelled.lock().unwrap().push(id);
                            })),
                            ..OpenSetup::default()
                        })
                    })
                }
            })),
            ..Scenario::default()
        },
    );
    harness.ready().await;
    let run = harness
        .session
        .submit(input("large legal option IDs"))
        .await
        .unwrap();
    harness.wait(|state| !state.prompts.is_empty()).await;
    let options = vec![PermissionOption::new(
        "a".repeat(3 * 1024 * 1024),
        "Allow",
        PermissionOptionKind::AllowOnce,
    )];
    let mut ids = Vec::new();
    for _ in 0..2 {
        harness
            .control
            .send(PeerCommand::PermissionOptions(options.clone()))
            .await
            .unwrap();
        match harness.event().await {
            Event::Permission { id, request, .. } => {
                assert_eq!(request.options[0].option_id, options[0].option_id);
                ids.push(id);
            }
            event => panic!("{event:?}"),
        }
    }
    harness
        .control
        .send(PeerCommand::PermissionOptions(options.clone()))
        .await
        .unwrap();
    harness
        .wait(|state| state.permission_results.len() == 1)
        .await;
    assert_eq!(
        harness.session.snapshot().await.unwrap().observation_gap,
        None
    );
    assert!(matches!(
        peer_lock(&harness.state).permission_results[0],
        RequestPermissionOutcome::Cancelled
    ));
    assert_eq!(
        *cancelled.lock().unwrap(),
        [PermissionId {
            sequence: ids[1].sequence + 1,
            ..ids[1]
        }],
        "the over-budget manual permission has a cancelled terminal receipt"
    );
    harness
        .session
        .answer_permission(ids[0], None, false)
        .await
        .unwrap();
    harness
        .wait(|state| state.permission_results.len() == 2)
        .await;
    harness
        .control
        .send(PeerCommand::PermissionOptions(options))
        .await
        .unwrap();
    let id = match harness.event().await {
        Event::Permission { id, .. } => id,
        event => panic!("{event:?}"),
    };
    harness
        .session
        .answer_permission(id, None, false)
        .await
        .unwrap();
    harness.session.interrupt(run).await.unwrap();
    harness
        .wait(|state| state.permission_results.len() == 4 && state.cancels == 1)
        .await;
    harness.complete(StopReason::Cancelled).await;
    assert!(matches!(harness.event().await, Event::Completed(_)));
    assert!(
        peer_lock(&harness.state)
            .permission_results
            .iter()
            .all(|outcome| matches!(outcome, RequestPermissionOutcome::Cancelled))
    );
    harness.finish().await;
}

#[tokio::test]
async fn reading_permissions_releases_payload_bytes_and_keeps_responders_answerable() {
    let mut harness = Harness::new(Open::New, Scenario::default());
    harness.ready().await;
    harness
        .session
        .submit(input("large raw inputs"))
        .await
        .unwrap();
    harness.wait(|state| !state.prompts.is_empty()).await;
    let label = "x".repeat(3 * 1024 * 1024);
    let mut pending = Vec::new();
    for index in 0..3 {
        harness
            .control
            .send(PeerCommand::PermissionToolCall(
                Box::new(ToolCallUpdate::new(
                    "tool",
                    ToolCallUpdateFields::new().raw_input(label.clone()),
                )),
                vec![PermissionOption::new(
                    "allow",
                    "Allow",
                    PermissionOptionKind::AllowOnce,
                )],
            ))
            .await
            .unwrap();
        let Event::Permission { id, request, .. } = harness.event().await else {
            panic!("a previous delivered raw input must not use the remaining payload budget");
        };
        assert_eq!(
            request
                .tool_call
                .fields
                .raw_input
                .as_ref()
                .and_then(|value| value.as_str()),
            Some(label.as_str())
        );
        let projected = harness
            .session
            .pending_permissions()
            .into_iter()
            .find(|permission| permission.id == id)
            .unwrap();
        assert_eq!(
            projected
                .request
                .tool_call
                .fields
                .raw_input
                .as_ref()
                .and_then(|value| value.as_str()),
            (index == 0).then_some(label.as_str()),
            "only the first input fits in the responder table while its observation is queued"
        );
        pending.push(id);
    }
    for id in pending {
        harness
            .session
            .answer_permission(id, Some("allow".into()), false)
            .await
            .unwrap();
    }
    harness
        .wait(|state| state.permission_results.len() == 3)
        .await;
    assert!(
        peer_lock(&harness.state)
            .permission_results
            .iter()
            .all(|outcome| matches!(outcome, RequestPermissionOutcome::Selected(_)))
    );
    harness.complete(StopReason::EndTurn).await;
    assert!(matches!(harness.event().await, Event::Completed(_)));
    harness.finish().await;
}

#[tokio::test]
async fn close_cancels_permission_and_waits_for_real_prompt_tail() {
    let mut harness = Harness::new(Open::New, Scenario::default());
    harness.ready().await;
    let mut titles = harness.session.title_changes();
    let mut activity = harness.session.activity_changes();
    let run = harness.session.submit(input("active close")).await.unwrap();
    harness.wait(|state| !state.prompts.is_empty()).await;
    harness.control.send(PeerCommand::Permission).await.unwrap();
    let id = match harness.event().await {
        Event::Permission { id, .. } => id,
        event => panic!("{event:?}"),
    };
    harness.session.close().await.unwrap();
    assert_eq!(*activity.borrow_and_update(), None);
    harness
        .wait(|state| state.cancels == 1 && state.permission_results.len() == 1)
        .await;
    assert!(matches!(
        peer_lock(&harness.state).permission_results[0],
        RequestPermissionOutcome::Cancelled
    ));
    assert_eq!(
        peer_lock(&harness.state).closes,
        0,
        "close must not discard the live prompt tail"
    );
    assert!(matches!(
        harness
            .session
            .answer_permission(id, Some("allow".into()), false)
            .await,
        Err(Error::Closed)
    ));
    assert!(matches!(
        harness.session.submit(input("closed")).await,
        Err(Error::Closed)
    ));
    let late_title = title_update("business", SessionInfoUpdate::new().title("closing title"));
    harness
        .updates(vec![
            late_title.clone(),
            update("business", text("final tail")),
        ])
        .await;
    match harness.event().await {
        Event::Update(actual, None) => assert_eq!(actual, late_title),
        event => panic!("original title event must survive closing: {event:?}"),
    }
    assert!(matches!(harness.event().await, Event::Update(..)));
    assert_eq!(*titles.borrow_and_update(), None);
    assert!(
        !titles.has_changed().unwrap(),
        "closing does not end the title sender before the driver exits"
    );
    harness.complete(StopReason::Cancelled).await;
    assert!(matches!(harness.event().await, Event::Completed(_)));
    let exit = harness.driver.await.unwrap();
    harness.peer.await.unwrap().unwrap();
    assert!(titles.changed().await.is_err());
    assert!(exit.unfinished_prompt.is_none());
    assert_eq!(exit.last_completed.as_ref().unwrap().run, run);
    assert_eq!(exit.last_completed.unwrap().summary, "final tail");
    assert_eq!(peer_lock(&harness.state).closes, 1);
}

#[tokio::test]
async fn prompt_capabilities_and_list_are_checked_before_publication() {
    for image_supported in [false, true] {
        let mut harness = Harness::new(
            Open::New,
            Scenario {
                capabilities: AgentCapabilities::new()
                    .prompt_capabilities(PromptCapabilities::new().image(image_supported)),
                ..Scenario::default()
            },
        );
        harness.ready().await;
        assert_eq!(
            harness
                .session
                .snapshot()
                .await
                .unwrap()
                .capabilities
                .prompt_capabilities
                .image,
            image_supported
        );
        assert!(matches!(
            harness.session.list(ListSessionsRequest::new()).await,
            Err(Error::Unsupported)
        ));
        let content = vec![ContentBlock::Image(ImageContent::new(
            "aGVsbG8=",
            "image/png",
        ))];
        let result = harness.session.submit(content.clone()).await;
        assert_eq!(result.is_ok(), image_supported);
        if image_supported {
            harness.wait(|state| !state.prompts.is_empty()).await;
            assert_eq!(peer_lock(&harness.state).prompt_requests[0].prompt, content);
            harness.complete(StopReason::EndTurn).await;
            assert!(matches!(harness.event().await, Event::Completed(_)));
        } else {
            assert!(matches!(result, Err(Error::Unsupported)));
            assert!(peer_lock(&harness.state).prompt_requests.is_empty());
        }
        assert_eq!(peer_lock(&harness.state).lists, 0);
        harness.finish().await;
    }
}

#[tokio::test]
async fn auth_required_keeps_actual_agent_guidance_without_auth_or_usage() {
    let mut harness = Harness::new(
        Open::New,
        Scenario {
            auth_required: true,
            ..Scenario::default()
        },
    );
    assert!(matches!(harness.event().await, Event::Initialized { .. }));
    assert!(
        matches!(harness.event().await, Event::Failed(Error::Rpc(error)) if error.code == agent_client_protocol::ErrorCode::AUTH_REQUIRED)
    );
    let exit = harness.driver.await.unwrap();
    harness.peer.await.unwrap().unwrap();
    assert_eq!(
        exit.auth_methods,
        vec![crate::auth::AuthMethod {
            id: "agent-login".into(),
            name: "Agent sign in".into(),
            description: Some("Use the server login".into()),
            kind: crate::auth::AuthMethodKind::Agent,
        }]
    );
    assert!(peer_lock(&harness.state).prompt_requests.is_empty());
}

#[tokio::test]
async fn disconnected_observer_is_explicit_but_business_remains_live() {
    let mut harness = Harness::new(Open::New, Scenario::default());
    harness.ready().await;
    let run = harness.session.submit(input("no observer")).await.unwrap();
    harness.wait(|state| !state.prompts.is_empty()).await;
    let mut old_input = harness.session.active_prompt_input().unwrap();
    old_input.publish_wait().unwrap();
    let (_, other_observer) = observe::channel();
    drop(std::mem::replace(&mut harness.observer, other_observer));
    harness
        .updates(vec![update("business", text("still driven"))])
        .await;
    harness
        .session
        .list(ListSessionsRequest::new())
        .await
        .unwrap();
    let snapshot = harness.session.snapshot().await.unwrap();
    assert_eq!(snapshot.observation_gap, Some(Gap::Disconnected));
    assert_eq!(snapshot.active_run, Some(run));
    let (mut restored, current) = harness.session.reobserve().unwrap().unwrap();
    assert_eq!(current.active_run, Some(run));
    assert!(harness.session.reobserve().unwrap().is_none());
    assert!(matches!(
        restored.recv().await,
        Some(Event::Initialized { .. })
    ));
    assert_eq!(
        entry_page(&mut restored).await,
        [
            message_entry(0, 0, EntryKind::User, vec![chunk("no observer")]),
            message_entry(1, 0, EntryKind::Text, vec![chunk("still driven")]),
        ]
    );
    assert!(
        matches!(restored.recv().await, Some(Event::Ready(response)) if response.session_id == SessionId::new("business"))
    );
    assert!(old_input.cancellation().is_cancelled());
    let mut fresh_input = harness.session.active_prompt_input().unwrap();
    fresh_input.publish_wait().unwrap();
    drop(old_input);
    assert_eq!(
        *harness.session.activity_changes().borrow(),
        Some(PromptActivity::WaitingInteraction),
        "late cleanup of the original interaction must leave the new interaction waiting"
    );
    drop(fresh_input);
    let mut changes = harness.session.completion_changes();
    assert!(
        harness
            .session
            .snapshot()
            .await
            .unwrap()
            .last_completed
            .is_none()
    );
    harness
        .control
        .send(PeerCommand::FailPrompt(RpcError::invalid_params()))
        .await
        .unwrap();
    completion_changed(&mut changes).await.unwrap();
    assert_eq!(*changes.borrow_and_update(), 1);
    assert_eq!(
        harness
            .session
            .snapshot()
            .await
            .unwrap()
            .last_completed
            .unwrap()
            .result
            .unwrap_err(),
        RpcError::invalid_params()
    );
    harness
        .session
        .list(ListSessionsRequest::new())
        .await
        .unwrap();
    assert_eq!(
        harness
            .session
            .snapshot()
            .await
            .unwrap()
            .last_completed
            .unwrap()
            .summary,
        "still driven"
    );
    assert!(
        matches!(restored.recv().await, Some(Event::Completed(completed)) if completed.run == run)
    );
    assert_eq!(peer_lock(&harness.state).cancels, 0);
    harness.finish().await;
    assert!(completion_changed(&mut changes).await.is_err());
}

#[tokio::test]
async fn reattach_recovers_a_completion_after_a_lost_submit_reply_before_ready() {
    for newer_active_at_cut in [false, true] {
        let mut harness = Harness::new(Open::New, Scenario::default());
        harness.ready().await;
        let first_input = input("first draft with a lost submit reply");
        let next_input = input("different draft");
        let mut lost_reply = Box::pin(harness.session.submit(first_input.clone()));
        tokio::select! {
            biased;
            result = &mut lost_reply => panic!("driver has not yet read the command: {result:?}"),
            () = std::future::ready(()) => {}
        }
        harness.wait(|state| state.prompt_requests.len() == 1).await;
        drop(lost_reply);
        let first_run = harness
            .session
            .snapshot()
            .await
            .unwrap()
            .active_run
            .unwrap();
        drop(std::mem::replace(
            &mut harness.observer,
            observe::channel().1,
        ));
        assert!(!harness.session.has_observation());

        let offline_text = update("business", text("output before reattachment"));
        harness.updates(vec![offline_text.clone()]).await;
        let mut completions = harness.session.completion_changes();
        let failure = RpcError::invalid_params().data("actual prompt failure");
        if newer_active_at_cut {
            harness
                .control
                .send(PeerCommand::FailPrompt(failure.clone()))
                .await
                .unwrap();
        } else {
            harness.complete(StopReason::EndTurn).await;
        }
        completion_changed(&mut completions).await.unwrap();
        assert_eq!(*completions.borrow_and_update(), 1);
        assert!(matches!(
            harness.session.interrupt(first_run).await,
            Err(Error::Stale)
        ));

        let next_started = if newer_active_at_cut {
            Some(harness.session.submit(next_input.clone()).await.unwrap())
        } else {
            None
        };
        let (mut restored, cut) = harness.session.reobserve().unwrap().unwrap();
        assert_eq!(cut.active_run, next_started);
        assert_eq!(cut.last_completed.unwrap().run, first_run);
        assert_eq!(cut.completed_turns, u64::from(!newer_active_at_cut));
        let live_text = update("business", text("output after reattachment"));
        if next_started.is_some() {
            harness.wait(|state| state.prompt_requests.len() == 2).await;
            harness.updates(vec![live_text.clone()]).await;
            harness.complete(StopReason::EndTurn).await;
            completion_changed(&mut completions).await.unwrap();
        }

        assert!(matches!(
            receive(&mut restored).await,
            Event::Initialized { .. }
        ));
        let mut history = vec![
            message_entry(
                0,
                0,
                EntryKind::User,
                vec![chunk("first draft with a lost submit reply")],
            ),
            message_entry(
                1,
                0,
                EntryKind::Text,
                vec![chunk("output before reattachment")],
            ),
        ];
        if newer_active_at_cut {
            history.push(message_entry(
                2,
                0,
                EntryKind::User,
                vec![chunk("different draft")],
            ));
        }
        assert_eq!(entry_page(&mut restored).await, history);
        if !newer_active_at_cut {
            assert!(
                matches!(entry_page(&mut restored).await.as_slice(), [EntryChange::FinalText {index: 1, part: 0, completed_at_ms}] if *completed_at_ms > 0)
            );
        }
        let Event::Completed(recovered) = receive(&mut restored).await else {
            panic!("the lost completion must be delivered before Ready");
        };
        assert_eq!(recovered.run, first_run);
        assert_eq!(recovered.completion_sequence, 1);
        assert_eq!(recovered.summary, "output before reattachment");
        if newer_active_at_cut {
            assert_eq!(recovered.result.unwrap_err(), failure);
        } else {
            assert_eq!(recovered.result.unwrap().stop_reason, StopReason::EndTurn);
        }
        assert!(matches!(receive(&mut restored).await, Event::Ready(_)));

        let next_run = match next_started {
            Some(run) => run,
            None => {
                let run = harness.session.submit(next_input.clone()).await.unwrap();
                harness.wait(|state| state.prompt_requests.len() == 2).await;
                harness.updates(vec![live_text.clone()]).await;
                harness.complete(StopReason::EndTurn).await;
                run
            }
        };
        assert_eq!(next_run.instance, first_run.instance);
        assert!(next_run.sequence > first_run.sequence);
        let mut live_entries = Vec::new();
        let live = loop {
            match receive(&mut restored).await {
                Event::EntryPage { changes } => live_entries.extend(changes),
                Event::TextPerformance(sample) => assert_eq!(sample.run, next_run),
                Event::Completed(completion) => break completion,
                event => panic!("unexpected new run event: {event:?}"),
            }
        };
        let mut expected = Vec::new();
        if !newer_active_at_cut {
            expected.push(message_entry(
                2,
                0,
                EntryKind::User,
                vec![chunk("different draft")],
            ));
        }
        expected.push(message_entry(
            3,
            0,
            EntryKind::Text,
            vec![chunk("output after reattachment")],
        ));
        assert!(
            matches!(live_entries.pop(), Some(EntryChange::FinalText {index: 3, part: 0, completed_at_ms}) if completed_at_ms > 0)
        );
        assert_eq!(live_entries, expected);
        assert_eq!(live.run, next_run);
        assert_eq!(live.completion_sequence, 2);
        assert_eq!(live.result.unwrap().stop_reason, StopReason::EndTurn);
        let request_inputs: Vec<_> = peer_lock(&harness.state)
            .prompt_requests
            .iter()
            .map(|request| request.prompt.clone())
            .collect();
        assert_eq!(request_inputs, [first_input, next_input]);
        assert_eq!(
            harness.session.snapshot().await.unwrap().completed_turns,
            cut.completed_turns + 1,
        );
        harness.finish().await;
    }
}

#[tokio::test]
async fn reattach_keeps_the_same_message_contiguous_across_ready() {
    let mut harness = Harness::new(Open::New, Scenario::default());
    harness.ready().await;
    let earlier = harness.session.submit(input("earlier run")).await.unwrap();
    harness.wait(|state| state.prompt_requests.len() == 1).await;
    harness.complete(StopReason::EndTurn).await;
    assert!(matches!(harness.event().await, Event::Completed(done) if done.run == earlier));

    let active = harness.session.submit(input("active run")).await.unwrap();
    harness.wait(|state| state.prompt_requests.len() == 2).await;
    drop(std::mem::replace(
        &mut harness.observer,
        observe::channel().1,
    ));
    let before_cut = update("business", text("same message, first chunk"));
    harness.updates(vec![before_cut.clone()]).await;
    harness
        .session
        .list(ListSessionsRequest::new())
        .await
        .unwrap();
    let (mut restored, cut) = harness.session.reobserve().unwrap().unwrap();
    assert_eq!(cut.active_run, Some(active));
    assert_eq!(cut.last_completed.unwrap().run, earlier);
    let after_cut = update("business", text("same message, second chunk"));
    harness.updates(vec![after_cut.clone()]).await;
    harness
        .session
        .list(ListSessionsRequest::new())
        .await
        .unwrap();

    assert!(matches!(
        receive(&mut restored).await,
        Event::Initialized { .. }
    ));
    assert_eq!(
        entry_page(&mut restored).await,
        [
            message_entry(0, 0, EntryKind::User, vec![chunk("earlier run")]),
            message_entry(1, 0, EntryKind::User, vec![chunk("active run")]),
            message_entry(
                2,
                0,
                EntryKind::Text,
                vec![chunk("same message, first chunk")]
            ),
        ]
    );
    assert!(matches!(receive(&mut restored).await, Event::Completed(done) if done.run == earlier));
    assert!(matches!(receive(&mut restored).await, Event::Ready(_)));
    assert_eq!(
        entry_page(&mut restored).await,
        [message_entry(
            2,
            0,
            EntryKind::Text,
            vec![chunk("same message, second chunk")]
        )]
    );
    harness.complete(StopReason::EndTurn).await;
    let completion = receive(&mut restored).await;
    let completion = if let Event::TextPerformance(sample) = completion {
        assert_eq!(sample.run, active);
        receive(&mut restored).await
    } else {
        completion
    };
    assert!(
        matches!(completion, Event::EntryPage {changes} if matches!(changes.as_slice(), [EntryChange::FinalText {index: 2, part: 0, completed_at_ms}] if *completed_at_ms > 0))
    );
    assert!(matches!(receive(&mut restored).await, Event::Completed(done) if done.run == active));
    harness.finish().await;
}

#[tokio::test]
async fn slow_observation_preserves_prompt_control_and_host_input() {
    let mut harness = Harness::new(Open::New, Scenario::default());
    harness.ready().await;
    let run = harness.session.submit(input("long")).await.unwrap();
    let mut activity = harness.session.activity_changes();
    let mut host_input = harness.session.active_prompt_input().unwrap();
    host_input.publish_wait().unwrap();
    assert_eq!(
        *activity.borrow_and_update(),
        Some(PromptActivity::WaitingInteraction)
    );
    harness.wait(|state| !state.prompts.is_empty()).await;
    harness
        .updates((0..65).map(|_| update("business", text("x"))).collect())
        .await;
    // A real list response is a wire barrier after all preceding updates.
    harness
        .session
        .list(ListSessionsRequest::new())
        .await
        .unwrap();
    assert!(!host_input.cancellation().is_cancelled());
    assert_eq!(
        *activity.borrow_and_update(),
        Some(PromptActivity::WaitingInteraction)
    );
    assert!(harness.session.has_observation());
    assert_eq!(
        harness.session.snapshot().await.unwrap().active_run,
        Some(run)
    );
    harness.session.interrupt(run).await.unwrap();
    harness.wait(|state| state.cancels == 1).await;
    assert!(host_input.cancellation().is_cancelled());
    harness.complete(StopReason::Cancelled).await;
    // Wait for the true completion via protocol-ordered list, not an idle hint.
    harness
        .session
        .list(ListSessionsRequest::new())
        .await
        .unwrap();
    let snapshot = harness.session.snapshot().await.unwrap();
    assert!(snapshot.active_run.is_none());
    assert_eq!(snapshot.last_completed.unwrap().summary, "x".repeat(65));
    for _ in 0..65 {
        assert!(
            matches!(harness.event().await, Event::Update(actual, _) if actual == update("business", text("x")))
        );
    }
    assert!(
        matches!(harness.event().await, Event::Completed(done) if done.run == run && done.result.as_ref().is_ok_and(|result| result.stop_reason == StopReason::Cancelled))
    );
    harness.finish().await;
}

#[tokio::test]
async fn an_indivisible_update_above_eight_mib_and_the_utf8_bounded_summary_are_delivered() {
    let mut harness = Harness::new(Open::New, Scenario::default());
    harness.ready().await;
    harness.session.submit(input("long")).await.unwrap();
    harness.wait(|state| !state.prompts.is_empty()).await;
    for _ in 0..3 {
        harness
            .updates(vec![update("business", text(&"界".repeat(1024 * 1024)))])
            .await;
        assert!(matches!(harness.event().await, Event::Update(..)));
    }
    let large = update("business", text(&"x".repeat(8 * 1024 * 1024 + 1)));
    harness.updates(vec![large.clone()]).await;
    harness.complete(StopReason::EndTurn).await;
    harness
        .session
        .list(ListSessionsRequest::new())
        .await
        .unwrap();
    let completed = harness
        .session
        .snapshot()
        .await
        .unwrap()
        .last_completed
        .unwrap();
    assert!(completed.truncated);
    assert!(completed.summary.len() <= SUMMARY_LIMIT);
    assert_eq!(completed.summary.chars().last(), Some('界'));
    assert!(matches!(harness.event().await, Event::Update(actual, _) if actual == large));
    assert!(matches!(harness.event().await, Event::Completed(done) if done.run == completed.run));
    assert_eq!(
        harness.session.snapshot().await.unwrap().observation_gap,
        None
    );
    harness.finish().await;
}

#[tokio::test]
async fn eof_terminates_live_prompt_without_fabricated_completion() {
    let mut harness = Harness::new(Open::New, Scenario::default());
    harness.ready().await;
    let run = harness.session.submit(input("pending")).await.unwrap();
    let mut activity = harness.session.activity_changes();
    assert_eq!(*activity.borrow_and_update(), Some(PromptActivity::Running));
    harness.wait(|state| !state.prompts.is_empty()).await;
    let mut changes = harness.session.completion_changes();
    harness.control.send(PeerCommand::Eof).await.unwrap();
    let exit = tokio::time::timeout(Duration::from_secs(5), harness.driver)
        .await
        .unwrap()
        .unwrap();
    harness.peer.await.unwrap().unwrap();
    assert_eq!(*activity.borrow_and_update(), None);
    assert!(activity.changed().await.is_err());
    assert!(matches!(exit.reason, ExitReason::IncomingClosed));
    assert!(exit.last_completed.is_none() || exit.last_completed.as_ref().unwrap().result.is_err());
    assert!(exit.unfinished_prompt == Some(run) || exit.last_completed.is_some());
    let snapshot = harness.session.snapshot().await.unwrap();
    assert!(snapshot.closing);
    assert!(!snapshot.ready);
    assert_eq!(snapshot.active_run, exit.unfinished_prompt);
    assert_eq!(
        snapshot
            .last_completed
            .as_ref()
            .map(|completed| (&completed.run, &completed.result)),
        exit.last_completed
            .as_ref()
            .map(|completed| (&completed.run, &completed.result)),
    );
    let sequence = exit
        .last_completed
        .map_or(0, |completed| completed.completion_sequence);
    // SDK EOF may settle an RPC error, but closure must never invent a completion.
    if completion_changed(&mut changes).await.is_ok() {
        assert_eq!(*changes.borrow_and_update(), sequence);
        assert!(completion_changed(&mut changes).await.is_err());
    }
    assert_eq!(*changes.borrow(), sequence);
}

#[tokio::test(start_paused = true)]
async fn close_capability_failure_and_shared_budget_report_local_facts() {
    for (capability, failure, hangs) in [
        (false, false, false),
        (true, true, false),
        (true, false, true),
        (true, false, false),
    ] {
        let capabilities = if capability {
            Scenario::default().capabilities
        } else {
            AgentCapabilities::default()
        };
        let mut harness = Harness::new(
            Open::New,
            Scenario {
                capabilities,
                close_failure: failure,
                close_hangs: hangs,
                ..Scenario::default()
            },
        );
        harness.ready().await;
        let state = harness.state.clone();
        // Command acceptance only starts shutdown. The joined exit carries the outcome.
        let exit = harness.finish().await;
        assert_eq!(peer_lock(&state).closes, usize::from(capability));
        match (capability, failure, exit.close_error) {
            (false, false, Some(Error::Unsupported)) => {}
            (true, true, Some(Error::Rpc(error))) => {
                assert_eq!(
                    error.code,
                    agent_client_protocol::ErrorCode::METHOD_NOT_FOUND
                );
            }
            (true, false, None) => {}
            outcome => panic!("unexpected close outcome: {outcome:?}"),
        }
        assert_eq!(exit.unfinished_controls, hangs);
        assert_eq!(exit.cleanup_timed_out, hangs);
        assert_eq!(exit.sdk_finished, !hangs);
    }
}

#[tokio::test(start_paused = true)]
async fn close_uses_one_deadline_across_prompt_tail_and_close_rpc() {
    let budget = CleanupBudget::new(Duration::from_secs(5));
    let mut harness = Harness::with_cleanup(
        Open::New,
        Scenario {
            close_hangs: true,
            ..Scenario::default()
        },
        budget.clone(),
    );
    harness.ready().await;
    harness
        .session
        .submit(input("tail uses cleanup time"))
        .await
        .unwrap();
    harness.wait(|state| !state.prompts.is_empty()).await;
    harness.session.close().await.unwrap();
    harness.wait(|state| state.cancels == 1).await;
    let deadline = budget.deadline();
    tokio::time::advance(Duration::from_secs(4)).await;
    harness.complete(StopReason::Cancelled).await;
    assert!(matches!(harness.event().await, Event::Completed(_)));
    let exit = harness.driver.await.unwrap();
    harness.peer.await.unwrap().unwrap();
    assert_eq!(tokio::time::Instant::now(), deadline);
    assert!(exit.cleanup_timed_out && !exit.sdk_finished);
    assert!(exit.unfinished_prompt.is_none());
    assert!(exit.unfinished_controls);
    assert!(
        exit.close_error.is_none(),
        "no fabricated protocol error for missing close response"
    );
}

#[tokio::test(start_paused = true)]
async fn close_timeout_reports_unfinished_prompt_instead_of_success() {
    let mut harness = Harness::new(Open::New, Scenario::default());
    harness.ready().await;
    let run = harness
        .session
        .submit(input("never terminal"))
        .await
        .unwrap();
    harness.wait(|state| !state.prompts.is_empty()).await;
    harness.session.close().await.unwrap();
    let exit = harness.driver.await.unwrap();
    harness.peer.await.unwrap().unwrap();
    assert!(exit.cleanup_timed_out && !exit.sdk_finished);
    assert_eq!(exit.unfinished_prompt, Some(run));
    assert!(exit.last_completed.is_none());
    assert_eq!(peer_lock(&harness.state).closes, 0);
}

#[tokio::test]
async fn only_missing_configuration_uses_real_legacy_mode() {
    for config in [None, Some(vec![])] {
        let mut harness = Harness::new(
            Open::New,
            Scenario {
                config: config.clone(),
                modes: Some(SessionModeState::new(
                    "ask",
                    vec![
                        SessionMode::new("ask", "Ask"),
                        SessionMode::new("act", "Act"),
                    ],
                )),
                ..Scenario::default()
            },
        );
        harness.ready().await;
        let result = harness.session.set_mode("act".into()).await;
        assert_eq!(result.is_ok(), config.is_none());
        if config.is_none() {
            assert!(matches!(harness.event().await, Event::ModeSet(id) if id.to_string() == "act"));
            assert_eq!(
                peer_lock(&harness.state).modes,
                vec![SessionModeId::new("act")]
            );
            harness
                .updates(vec![update(
                    "business",
                    SessionUpdate::CurrentModeUpdate(CurrentModeUpdate::new("ask")),
                )])
                .await;
            assert!(matches!(harness.event().await, Event::Update(..)));
            assert_eq!(
                harness
                    .session
                    .snapshot()
                    .await
                    .unwrap()
                    .modes
                    .unwrap()
                    .current_mode_id
                    .to_string(),
                "ask"
            );
        } else {
            assert!(matches!(result, Err(Error::Unsupported)));
            assert!(peer_lock(&harness.state).modes.is_empty());
        }
        harness.finish().await;
    }
}

#[tokio::test(start_paused = true)]
async fn snapshot_retains_latest_usage_cost_speed_server_info_and_turns() {
    let mut harness = Harness::new(
        Open::New,
        Scenario {
            server_info: Some(Implementation::new("claude-code", "1.4.5").title("Claude Code")),
            ..Scenario::default()
        },
    );
    let Event::Initialized { server_info, .. } = harness.event().await else {
        panic!("expected Initialized event");
    };
    let server_info = server_info.expect("server_info must be published on Initialized");
    assert_eq!(server_info.name, "claude-code");
    assert_eq!(server_info.version, "1.4.5");
    assert_eq!(server_info.title.as_deref(), Some("Claude Code"));
    let Event::Ready(_) = harness.event().await else {
        panic!("expected Ready event");
    };

    // Turn 1: pure text + usage with cost
    harness.session.submit(input("first")).await.unwrap();
    harness.wait(|state| state.prompt_requests.len() == 1).await;
    tokio::time::advance(Duration::from_millis(250)).await;
    harness
        .updates(vec![
            update("business", text("hello world")),
            update(
                "business",
                SessionUpdate::UsageUpdate(
                    UsageUpdate::new(1_200, 200_000).cost(Cost::new(0.42, "USD")),
                ),
            ),
        ])
        .await;
    assert!(
        matches!(harness.event_including_samples().await, Event::Update(actual, None) if actual.update == text("hello world"))
    );
    assert!(matches!(
        harness.event_including_samples().await,
        Event::TextPerformance(_)
    ));
    assert!(matches!(harness.event().await, Event::Update(_, None)));
    tokio::time::advance(Duration::from_millis(250)).await;
    harness.complete(StopReason::EndTurn).await;
    assert!(matches!(harness.event().await, Event::Completed(_)));

    let snap1 = harness.session.snapshot().await.unwrap();
    assert_eq!(snap1.completed_turns, 1);
    assert_eq!(
        snap1.latest_usage.map(|u| (u.used, u.size)),
        Some((1_200, 200_000))
    );
    assert_eq!(
        snap1
            .latest_cost
            .as_ref()
            .map(|c| (c.amount, c.currency.as_str())),
        Some((0.42, "USD"))
    );
    let perf1 = snap1.latest_text_performance.expect("retained speed");
    assert_eq!(perf1.performance.characters, 11);
    assert_eq!(perf1.performance.response_millis, 500);

    // Turn 2: permission disqualifies benchmark speed, usage omits cost -> retains previous speed & cost
    harness.session.submit(input("second")).await.unwrap();
    harness.wait(|state| state.prompt_requests.len() == 2).await;
    harness.control.send(PeerCommand::Permission).await.unwrap();
    let Event::Permission { id, .. } = harness.event().await else {
        panic!("expected permission");
    };
    harness
        .session
        .answer_permission(id, None, false)
        .await
        .unwrap();
    harness
        .updates(vec![update(
            "business",
            SessionUpdate::UsageUpdate(UsageUpdate::new(3_400, 200_000)),
        )])
        .await;
    assert!(matches!(harness.event().await, Event::Update(_, None)));
    harness.complete(StopReason::EndTurn).await;
    let Event::Completed(completed2) = harness.event().await else {
        panic!("expected second completion");
    };
    assert!(completed2.text_performance.is_none());

    let snap2 = harness.session.snapshot().await.unwrap();
    assert_eq!(snap2.completed_turns, 2);
    assert_eq!(
        snap2.latest_usage.map(|u| (u.used, u.size)),
        Some((3_400, 200_000))
    );
    assert_eq!(
        snap2
            .latest_cost
            .as_ref()
            .map(|c| (c.amount, c.currency.as_str())),
        Some((0.42, "USD")),
        "cost omitted on subsequent usage_update must keep last valid cost"
    );
    assert_eq!(
        snap2.latest_text_performance.map(|p| p.performance),
        Some(perf1.performance),
        "tool/permission turn without text_performance must retain last valid speed"
    );
    assert!(snap2.updated_at.is_some());

    harness.finish().await;
}

type StatisticsLog = Arc<Mutex<Vec<StatisticsObservation>>>;

#[derive(Debug)]
struct StatisticsRecorder {
    log: StatisticsLog,
    reject_terminal: Option<AcpAdmissionError>,
}

impl AcpStatisticsPort for StatisticsRecorder {
    fn prompt_started(&self, event: PromptStarted) {
        self.log
            .lock()
            .unwrap()
            .push(StatisticsObservation::PromptStarted(event));
    }

    fn text_progress(&self, event: TimedTextPerformance) {
        self.log
            .lock()
            .unwrap()
            .push(StatisticsObservation::TextProgress(event));
    }

    fn usage_update(&self, event: UsageObservation) {
        self.log
            .lock()
            .unwrap()
            .push(StatisticsObservation::UsageUpdate(event));
    }

    fn prompt_completed(&self, event: Box<PromptCompleted>) -> Result<(), AcpAdmissionError> {
        if let Some(error) = self.reject_terminal {
            return Err(error);
        }
        self.log
            .lock()
            .unwrap()
            .push(StatisticsObservation::PromptCompleted(event));
        Ok(())
    }

    fn session_closed(&self, event: SessionClosed) -> Result<(), AcpAdmissionError> {
        if let Some(error) = self.reject_terminal {
            return Err(error);
        }
        self.log
            .lock()
            .unwrap()
            .push(StatisticsObservation::SessionClosed(event));
        Ok(())
    }
}

fn statistics_recorder() -> (Arc<dyn AcpStatisticsPort>, StatisticsLog) {
    let log = Arc::new(Mutex::new(Vec::new()));
    (
        Arc::new(StatisticsRecorder {
            log: log.clone(),
            reject_terminal: None,
        }),
        log,
    )
}

#[tokio::test]
async fn statistics_settled_waits_for_a_terminal_claimed_before_the_driver_finished() {
    let (hook, log) = statistics_recorder();
    let (session, _observer, driver) = channel(OpenRequest {
        cwd: "/workspace/real-business".into(),
        intent: Open::New,
        cleanup: CleanupBudget::new(Duration::from_secs(2)),
        on_text_performance: None,
        statistics: Some(hook),
        expected_server_version: None,
        prepare: None,
    });
    let started = || {
        StatisticsObservation::PromptStarted(PromptStarted {
            run: RunId {
                instance: 1,
                sequence: 1,
            },
            started_at: SystemTime::UNIX_EPOCH,
            text: None,
            model: None,
            effort: None,
        })
    };
    // A claim dropped while the lock is still held must not take that lock again.
    drop(lock(&driver.state).pending(started));
    // A claim stays in flight across the driver's finish: the session is settled
    // only once the delivering task handed the observation over.
    let pending = {
        let mut owner = lock(&driver.state);
        let pending = owner.pending(started).expect("a hook is installed");
        assert!(owner.finish_driver().is_none(), "no prompt was admitted");
        pending
    };
    assert!(
        tokio::time::timeout(Duration::ZERO, session.statistics_settled())
            .await
            .is_err(),
        "the finished driver still waits for its in-flight claim"
    );
    assert!(log.lock().unwrap().is_empty());
    pending.deliver();
    tokio::time::timeout(Duration::from_secs(5), session.statistics_settled())
        .await
        .expect("the delivered claim settles the session");
    assert_eq!(log.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn statistics_rejection_settles_without_panicking() {
    let log = Arc::new(Mutex::new(Vec::new()));
    let port: Arc<dyn AcpStatisticsPort> = Arc::new(StatisticsRecorder {
        log: log.clone(),
        reject_terminal: Some(AcpAdmissionError::QueueFull),
    });
    let (session, _observer, driver) = channel(OpenRequest {
        cwd: "/workspace/real-business".into(),
        intent: Open::New,
        cleanup: CleanupBudget::new(Duration::from_secs(2)),
        on_text_performance: None,
        statistics: Some(port),
        expected_server_version: None,
        prepare: None,
    });
    let completed = || {
        StatisticsObservation::PromptCompleted(Box::new(PromptCompleted {
            run: RunId {
                instance: 1,
                sequence: 1,
            },
            started_at: SystemTime::UNIX_EPOCH,
            text: None,
            completed_at: SystemTime::UNIX_EPOCH,
            outcome: PromptOutcome::Succeeded,
            model: None,
            effort: None,
            successful_prompt_window: None,
            text_performance: None,
            usage: None,
            cost: None,
        }))
    };
    let pending = {
        let mut owner = lock(&driver.state);
        let pending = owner.pending(completed).expect("a port is installed");
        assert!(owner.finish_driver().is_none());
        pending
    };
    pending.deliver();
    tokio::time::timeout(Duration::from_secs(5), session.statistics_settled())
        .await
        .expect("rejected terminal still settles the session");
    assert!(log.lock().unwrap().is_empty());
}

/// The hook runs after the command reply and the observer frame, so tests wait
/// for the log instead of reading it once.
async fn statistics_until(
    log: &StatisticsLog,
    ready: impl Fn(&[StatisticsObservation]) -> bool,
) -> Vec<StatisticsObservation> {
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let observations = log.lock().unwrap().clone();
            if ready(&observations) {
                return observations;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("statistics hook must receive the expected observation")
}

fn completed(observation: &StatisticsObservation) -> &PromptCompleted {
    let StatisticsObservation::PromptCompleted(completed) = observation else {
        panic!("expected PromptCompleted, got {observation:?}");
    };
    completed
}

/// Model and thought-level options both carry values the hook must freeze.
fn frozen_configs(model: &str) -> Vec<SessionConfigOption> {
    vec![
        SessionConfigOption::new(
            "model",
            "Model",
            SessionConfigKind::Select(SessionConfigSelect::new(
                model.to_owned(),
                SessionConfigSelectOptions::Ungrouped(vec![
                    SessionConfigSelectOption::new("m-7", "M7"),
                    SessionConfigSelectOption::new("m-8", "M8"),
                ]),
            )),
        )
        .category(SessionConfigOptionCategory::Model),
        SessionConfigOption::new(
            "effort",
            "Thinking",
            SessionConfigKind::Select(SessionConfigSelect::new(
                "high".to_owned(),
                SessionConfigSelectOptions::Ungrouped(vec![SessionConfigSelectOption::new(
                    "high", "High",
                )]),
            )),
        )
        .category(SessionConfigOptionCategory::ThoughtLevel),
    ]
}

#[tokio::test(start_paused = true)]
async fn statistics_hook_reports_start_progress_usage_and_a_successful_terminal() {
    let (hook, log) = statistics_recorder();
    let mut harness = Harness::with_hooks(
        Open::New,
        Scenario {
            config: Some(frozen_configs("m-7")),
            ..Scenario::default()
        },
        CleanupBudget::new(Duration::from_secs(2)),
        None,
        Some(hook),
    );
    harness.ready().await;
    let run = harness.session.submit(input("first")).await.unwrap();
    let started = statistics_until(&log, |observations| !observations.is_empty()).await;
    let [StatisticsObservation::PromptStarted(started)] = started.as_slice() else {
        panic!("{started:?}");
    };
    assert_eq!(started.run, run);
    assert_eq!(
        (started.model.as_deref(), started.effort.as_deref()),
        (Some("m-7"), Some("high"))
    );
    assert!(started.started_at <= SystemTime::now());

    harness.wait(|state| state.prompt_requests.len() == 1).await;
    tokio::time::advance(Duration::from_millis(250)).await;
    harness
        .updates(vec![
            update("business", text("hello world")),
            update(
                "business",
                SessionUpdate::UsageUpdate(
                    UsageUpdate::new(1_200, 200_000).cost(Cost::new(0.42, "USD")),
                ),
            ),
        ])
        .await;
    let observations = statistics_until(&log, |observations| observations.len() == 3).await;
    let [
        _,
        StatisticsObservation::TextProgress(progress),
        StatisticsObservation::UsageUpdate(usage),
    ] = observations.as_slice()
    else {
        panic!("{observations:?}");
    };
    assert_eq!(progress.run, run);
    assert_eq!(
        progress.performance,
        TextPerformance {
            characters: 11,
            response_millis: 250,
        }
    );
    assert_eq!(usage.run, Some(run));
    assert_eq!((usage.usage.used, usage.usage.size), (1_200, 200_000));
    assert_eq!(
        usage
            .cost
            .as_ref()
            .map(|cost| (cost.amount, cost.currency.as_str())),
        Some((0.42, "USD"))
    );
    assert!(
        matches!(harness.event_including_samples().await, Event::Update(update, None) if update.update == text("hello world"))
    );
    assert!(matches!(
        harness.event_including_samples().await,
        Event::TextPerformance(_)
    ));
    assert!(matches!(harness.event().await, Event::Update(_, None)));

    // A later configuration push must not rewrite the frozen prompt values.
    harness
        .updates(vec![config_update(frozen_configs("m-8"))])
        .await;
    assert!(matches!(harness.event().await, Event::Update(..)));

    tokio::time::advance(Duration::from_millis(250)).await;
    harness.complete(StopReason::EndTurn).await;
    let Event::Completed(done) = harness.event().await else {
        panic!("expected the real prompt response");
    };
    let observations = statistics_until(&log, |observations| observations.len() == 4).await;
    let terminal = completed(&observations[3]);
    assert_eq!(terminal.run, run);
    assert_eq!(terminal.outcome, PromptOutcome::Succeeded);
    assert!(terminal.success());
    assert_eq!(
        (terminal.model.as_deref(), terminal.effort.as_deref()),
        (Some("m-7"), Some("high"))
    );
    assert_eq!(terminal.started_at, started.started_at);
    let window = terminal
        .successful_prompt_window
        .as_ref()
        .expect("successful text prompt window");
    assert_eq!(*window, done.successful_prompt_window.unwrap());
    assert_eq!(window.finished_at, terminal.completed_at);
    assert_eq!(
        terminal.text_performance,
        Some(TextPerformance {
            characters: 11,
            response_millis: 500,
        })
    );
    assert_eq!(
        terminal.usage.map(|usage| (usage.used, usage.size)),
        Some((1_200, 200_000))
    );
    assert_eq!(
        terminal
            .cost
            .as_ref()
            .map(|cost| (cost.amount, cost.currency.as_str())),
        Some((0.42, "USD"))
    );

    // The next prompt freezes the updated configuration.
    harness.session.submit(input("second")).await.unwrap();
    let observations = statistics_until(&log, |observations| observations.len() == 5).await;
    let [.., StatisticsObservation::PromptStarted(started)] = observations.as_slice() else {
        panic!("{observations:?}");
    };
    assert_eq!(
        (started.model.as_deref(), started.effort.as_deref()),
        (Some("m-8"), Some("high"))
    );
    harness.wait(|state| state.prompt_requests.len() == 2).await;
    harness.complete(StopReason::EndTurn).await;
    assert!(matches!(harness.event().await, Event::Completed(_)));
    harness.finish().await;
}

#[tokio::test(start_paused = true)]
async fn statistics_hook_completes_an_empty_success_without_the_text_hook() {
    let text_reports = Arc::new(Mutex::new(Vec::new()));
    let text_sink = text_reports.clone();
    let on_text_performance: OnTextPerformance =
        Arc::new(move |run, performance, model, effort| {
            text_sink
                .lock()
                .unwrap()
                .push((run, performance, model, effort));
        });
    let (hook, log) = statistics_recorder();
    let mut harness = Harness::with_hooks(
        Open::New,
        Scenario::default(),
        CleanupBudget::new(Duration::from_secs(2)),
        Some(on_text_performance),
        Some(hook),
    );
    harness.ready().await;

    // A text prompt whose turn produces no visible text still has a window.
    let silent = harness.session.submit(input("silent")).await.unwrap();
    harness.wait(|state| state.prompt_requests.len() == 1).await;
    harness.complete(StopReason::EndTurn).await;
    assert!(matches!(harness.event().await, Event::Completed(_)));
    let observations = statistics_until(&log, |observations| observations.len() == 2).await;
    let terminal = completed(&observations[1]);
    assert_eq!(terminal.run, silent);
    assert_eq!(terminal.outcome, PromptOutcome::Succeeded);
    assert!(terminal.success());
    assert_eq!(terminal.text_performance, None);
    assert!(terminal.successful_prompt_window.is_some());

    // A prompt without any text has neither a window nor a text sample.
    let empty = harness.session.submit(input("")).await.unwrap();
    harness.wait(|state| state.prompt_requests.len() == 2).await;
    harness.complete(StopReason::EndTurn).await;
    assert!(matches!(harness.event().await, Event::Completed(_)));
    let observations = statistics_until(&log, |observations| observations.len() == 4).await;
    let terminal = completed(&observations[3]);
    assert_eq!(terminal.run, empty);
    assert_eq!(terminal.outcome, PromptOutcome::Succeeded);
    assert_eq!(terminal.text_performance, None);
    assert_eq!(terminal.successful_prompt_window, None);
    assert!(
        text_reports.lock().unwrap().is_empty(),
        "the text hook keeps its successful-visible-text-only semantics"
    );
    harness.finish().await;
}

#[tokio::test]
async fn statistics_hook_reports_failed_and_cancelled_terminals() {
    let (hook, log) = statistics_recorder();
    let mut harness = Harness::with_hooks(
        Open::New,
        Scenario::default(),
        CleanupBudget::new(Duration::from_secs(2)),
        None,
        Some(hook),
    );
    harness.ready().await;

    // The request fails with an RPC error.
    let failed = harness.session.submit(input("fails")).await.unwrap();
    harness.wait(|state| state.prompts.len() == 1).await;
    harness
        .control
        .send(PeerCommand::FailPrompt(RpcError::internal_error()))
        .await
        .unwrap();
    assert!(matches!(harness.event().await, Event::Completed(_)));
    let observations = statistics_until(&log, |observations| observations.len() == 2).await;
    let terminal = completed(&observations[1]);
    assert_eq!(terminal.run, failed);
    assert_eq!(terminal.outcome, PromptOutcome::Failed);
    assert!(!terminal.success());
    assert_eq!(terminal.successful_prompt_window, None);
    assert_eq!(terminal.text_performance, None);

    // A local cancel wins even though the agent answers with EndTurn.
    let cancelled = harness.session.submit(input("cancelled")).await.unwrap();
    harness.wait(|state| state.prompt_requests.len() == 2).await;
    harness.session.interrupt(cancelled).await.unwrap();
    harness.wait(|state| state.cancels == 1).await;
    harness.complete(StopReason::EndTurn).await;
    assert!(matches!(harness.event().await, Event::Completed(_)));
    let observations = statistics_until(&log, |observations| observations.len() == 4).await;
    let terminal = completed(&observations[3]);
    assert_eq!(terminal.run, cancelled);
    assert_eq!(terminal.outcome, PromptOutcome::Cancelled);
    assert!(!terminal.success());
    assert_eq!(terminal.successful_prompt_window, None);

    // An agent-reported cancellation without a local cancel is still a cancel.
    let refused = harness.session.submit(input("agent cancel")).await.unwrap();
    harness.wait(|state| state.prompt_requests.len() == 3).await;
    harness.complete(StopReason::Cancelled).await;
    assert!(matches!(harness.event().await, Event::Completed(_)));
    let observations = statistics_until(&log, |observations| observations.len() == 6).await;
    let terminal = completed(&observations[5]);
    assert_eq!(terminal.run, refused);
    assert_eq!(terminal.outcome, PromptOutcome::Cancelled);
    assert!(!terminal.success());
    assert_eq!(terminal.successful_prompt_window, None);
    harness.finish().await;
}

#[tokio::test(start_paused = true)]
async fn statistics_hook_closes_an_unfinished_prompt_without_a_fabricated_terminal() {
    let (hook, log) = statistics_recorder();
    let mut harness = Harness::with_hooks(
        Open::New,
        Scenario::default(),
        CleanupBudget::new(Duration::from_millis(500)),
        None,
        Some(hook),
    );
    harness.ready().await;
    let run = harness
        .session
        .submit(input("never terminal"))
        .await
        .unwrap();
    harness.wait(|state| !state.prompts.is_empty()).await;
    harness.session.close().await.unwrap();
    let exit = harness.driver.await.unwrap();
    harness.peer.await.unwrap().unwrap();
    assert!(exit.cleanup_timed_out && !exit.sdk_finished);
    assert_eq!(exit.unfinished_prompt, Some(run));
    assert!(exit.last_completed.is_none());
    let observations = statistics_until(&log, |observations| observations.len() == 2).await;
    let [
        StatisticsObservation::PromptStarted(_),
        StatisticsObservation::SessionClosed(closed),
    ] = observations.as_slice()
    else {
        panic!("{observations:?}");
    };
    assert_eq!(closed.run, run);
    assert_eq!(closed.reason, SessionCloseReason::Closed);
    assert!(
        closed.cancel_requested,
        "close sent session/cancel before the deadline expired"
    );
    assert_eq!(
        (closed.model.as_deref(), closed.effort.as_deref()),
        (Some("a"), None)
    );
    assert!(closed.started_at <= closed.closed_at);
    // The driver and SDK tasks have joined: nothing else can arrive.
    assert_eq!(log.lock().unwrap().len(), 2);
}

#[tokio::test]
async fn statistics_hook_emits_exactly_one_non_success_terminal_on_eof() {
    let (hook, log) = statistics_recorder();
    let mut harness = Harness::with_hooks(
        Open::New,
        Scenario::default(),
        CleanupBudget::new(Duration::from_secs(2)),
        None,
        Some(hook),
    );
    harness.ready().await;
    let run = harness.session.submit(input("pending")).await.unwrap();
    harness.wait(|state| !state.prompts.is_empty()).await;
    harness.control.send(PeerCommand::Eof).await.unwrap();
    harness.driver.await.unwrap();
    harness.peer.await.unwrap().unwrap();
    fn terminal(observation: &StatisticsObservation) -> bool {
        matches!(
            observation,
            StatisticsObservation::PromptCompleted(_) | StatisticsObservation::SessionClosed(_)
        )
    }
    let observations =
        statistics_until(&log, |observations| observations.iter().any(terminal)).await;
    let terminals: Vec<_> = observations
        .iter()
        .filter(|observation| terminal(observation))
        .collect();
    assert_eq!(terminals.len(), 1, "{observations:?}");
    match terminals[0] {
        StatisticsObservation::PromptCompleted(done) => {
            assert_eq!(done.run, run);
            assert_ne!(done.outcome, PromptOutcome::Succeeded);
            assert!(!done.success());
        }
        StatisticsObservation::SessionClosed(closed) => {
            assert_eq!(closed.run, run);
            assert_eq!(closed.reason, SessionCloseReason::IncomingClosed);
        }
        other => panic!("{other:?}"),
    }
}

#[tokio::test]
async fn statistics_hook_keeps_consecutive_prompts_distinct() {
    let (hook, log) = statistics_recorder();
    let mut harness = Harness::with_hooks(
        Open::New,
        Scenario::default(),
        CleanupBudget::new(Duration::from_secs(2)),
        None,
        Some(hook),
    );
    harness.ready().await;
    let mut runs = Vec::new();
    for (index, prompt) in ["one", "two"].into_iter().enumerate() {
        runs.push(harness.session.submit(input(prompt)).await.unwrap());
        harness
            .wait(|state| state.prompt_requests.len() == index + 1)
            .await;
        harness.complete(StopReason::EndTurn).await;
        assert!(matches!(harness.event().await, Event::Completed(_)));
    }
    let observations = statistics_until(&log, |observations| observations.len() == 4).await;
    let [first_start, first_done, second_start, second_done] = observations.as_slice() else {
        panic!("{observations:?}");
    };
    assert!(matches!(
        first_start,
        StatisticsObservation::PromptStarted(_)
    ));
    assert!(matches!(
        second_start,
        StatisticsObservation::PromptStarted(_)
    ));
    assert_ne!(runs[0], runs[1]);
    for (done, run) in [(first_done, runs[0]), (second_done, runs[1])] {
        let done = completed(done);
        assert_eq!(done.run, run);
        assert_eq!(done.outcome, PromptOutcome::Succeeded);
        assert!(done.successful_prompt_window.is_some());
    }
    harness.finish().await;
}

#[tokio::test(start_paused = true)]
async fn statistics_hook_runs_after_the_result_without_holding_the_session_lock() {
    type Seen = Arc<Mutex<Vec<(StatisticsObservation, Option<RunId>, Option<RunId>)>>>;
    let session_slot: Arc<Mutex<Option<Session>>> = Default::default();
    let seen: Seen = Default::default();
    let slot = session_slot.clone();
    let sink = seen.clone();
    struct LockReentryPort {
        slot: Arc<Mutex<Option<Session>>>,
        sink: Seen,
    }

    impl std::fmt::Debug for LockReentryPort {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.debug_struct("LockReentryPort").finish_non_exhaustive()
        }
    }

    impl LockReentryPort {
        fn record(&self, observation: StatisticsObservation) {
            std::thread::sleep(Duration::from_millis(20));
            let session = self
                .slot
                .lock()
                .unwrap()
                .clone()
                .expect("session is installed before the first observation");
            let snapshot = lock(&session.state).snapshot();
            self.sink.lock().unwrap().push((
                observation,
                snapshot.active_run,
                snapshot.last_completed.as_ref().map(|done| done.run),
            ));
        }
    }

    impl AcpStatisticsPort for LockReentryPort {
        fn prompt_started(&self, event: PromptStarted) {
            self.record(StatisticsObservation::PromptStarted(event));
        }

        fn text_progress(&self, event: TimedTextPerformance) {
            self.record(StatisticsObservation::TextProgress(event));
        }

        fn usage_update(&self, event: UsageObservation) {
            self.record(StatisticsObservation::UsageUpdate(event));
        }

        fn prompt_completed(&self, event: Box<PromptCompleted>) -> Result<(), AcpAdmissionError> {
            self.record(StatisticsObservation::PromptCompleted(event));
            Ok(())
        }

        fn session_closed(&self, event: SessionClosed) -> Result<(), AcpAdmissionError> {
            self.record(StatisticsObservation::SessionClosed(event));
            Ok(())
        }
    }

    // Blocks briefly and re-enters the session lock: both would stall the
    // driver or deadlock if the port ran under the lock.
    let hook: Arc<dyn AcpStatisticsPort> = Arc::new(LockReentryPort { slot, sink });
    let mut harness = Harness::with_hooks(
        Open::New,
        Scenario::default(),
        CleanupBudget::new(Duration::from_secs(2)),
        None,
        Some(hook),
    );
    *session_slot.lock().unwrap() = Some(harness.session.clone());
    harness.ready().await;
    let run = harness.session.submit(input("slow hook")).await.unwrap();
    harness.wait(|state| !state.prompts.is_empty()).await;
    tokio::time::advance(Duration::from_millis(300)).await;
    harness.updates(vec![update("business", text("风🌧"))]).await;
    assert!(
        matches!(harness.event_including_samples().await, Event::Update(update, None) if update.update == text("风🌧"))
    );
    assert!(matches!(
        harness.event_including_samples().await,
        Event::TextPerformance(_)
    ));
    harness.complete(StopReason::EndTurn).await;
    let Event::Completed(done) = harness.event().await else {
        panic!("expected the real prompt response");
    };
    assert_eq!(done.run, run);
    assert_eq!(
        done.text_performance,
        Some(TextPerformance {
            characters: 2,
            response_millis: 300,
        })
    );
    let mut published = false;
    harness
        .session
        .with_idle_completion(run, || published = true);
    assert!(published);
    let seen = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let snapshot = seen.lock().unwrap().clone();
            if snapshot.iter().any(|(observation, _, _)| {
                matches!(observation, StatisticsObservation::PromptCompleted(_))
            }) {
                break snapshot;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("the terminal observation must be delivered");
    assert_eq!(seen.len(), 3, "{seen:?}");
    for (observation, active, last) in &seen {
        match observation {
            StatisticsObservation::PromptStarted(_) | StatisticsObservation::TextProgress(_) => {
                assert_eq!((*active, *last), (Some(run), None));
            }
            StatisticsObservation::PromptCompleted(terminal) => {
                assert_eq!(terminal.run, run);
                // The result is already recorded when the hook runs.
                assert_eq!((*active, *last), (None, Some(run)));
            }
            other => panic!("{other:?}"),
        }
    }
    harness.finish().await;
}

#[tokio::test]
async fn statistics_hook_closes_an_unfinished_prompt_when_the_driver_is_dropped() {
    let (hook, log) = statistics_recorder();
    let mut harness = Harness::with_hooks(
        Open::New,
        Scenario::default(),
        CleanupBudget::new(Duration::from_secs(2)),
        None,
        Some(hook),
    );
    harness.ready().await;
    let run = harness.session.submit(input("abandoned")).await.unwrap();
    harness.wait(|state| !state.prompts.is_empty()).await;
    // Dropping the run future settles the retained original state.
    harness.driver.abort();
    assert!(harness.driver.await.unwrap_err().is_cancelled());
    tokio::time::timeout(Duration::from_secs(5), harness.peer)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    let snapshot = harness.session.snapshot().await.unwrap();
    assert!(snapshot.closing && !snapshot.ready);
    assert_eq!(snapshot.active_run, Some(run));
    assert!(snapshot.last_completed.is_none());
    let observations = statistics_until(&log, |observations| observations.len() == 2).await;
    let [
        StatisticsObservation::PromptStarted(_),
        StatisticsObservation::SessionClosed(closed),
    ] = observations.as_slice()
    else {
        panic!("{observations:?}");
    };
    assert_eq!(closed.run, run);
    assert_eq!(closed.reason, SessionCloseReason::DriverEnded);
    assert!(!closed.cancel_requested);
}

fn permission_filter_scenario(filter: AllowOnceForTool) -> Scenario {
    Scenario {
        prepare: Some(Arc::new(move |_| {
            let filter = filter.clone();
            Box::pin(async move {
                Ok(OpenSetup {
                    permission_policy: AutomaticPermissionPolicy::AllowOnceMatching(filter),
                    ..OpenSetup::default()
                })
            })
        })),
        ..Scenario::default()
    }
}

#[tokio::test]
async fn cancellation_wins_against_a_queued_user_prompt_and_loses_after_send() {
    use std::{future::Future, task::Poll};

    let mut harness = Harness::new(
        Open::New,
        Scenario {
            prepare: Some(Arc::new(|_| {
                Box::pin(async {
                    Ok(OpenSetup {
                        instructions: Some("Host instructions".into()),
                        ..OpenSetup::default()
                    })
                })
            })),
            ..Scenario::default()
        },
    );
    harness.ready().await;
    let admission = UserPromptAdmission::new(CancellationToken::new());
    let session = harness.session.clone();
    let mut queued = std::pin::pin!(session.submit_with_admission(
        input("cancelled"),
        Vec::new(),
        Some("cancelled-id".into()),
        Some(admission.clone()),
        |_| panic!("a cancelled prompt cannot commit host state"),
    ));
    std::future::poll_fn(|cx| {
        let capacity = session.commands.capacity();
        assert!(queued.as_mut().poll(cx).is_pending());
        assert_eq!(session.commands.capacity(), capacity - 1);
        assert!(admission.cancel());
        Poll::Ready(())
    })
    .await;
    assert!(matches!(queued.await, Err(Error::Cancelled)));
    assert!(!session.host_instructions().unwrap().sent);
    assert!(peer_lock(&harness.state).prompt_requests.is_empty());

    let admission = UserPromptAdmission::new(CancellationToken::new());
    let (admitted, callback) = oneshot::channel();
    let run = session
        .submit_with_admission(
            input("sent"),
            Vec::new(),
            Some("sent-id".into()),
            Some(admission.clone()),
            move |run| {
                let _ = admitted.send(run);
            },
        )
        .await
        .unwrap();
    assert_eq!(callback.await.unwrap(), run);
    assert!(!admission.cancel());
    assert_eq!(run.sequence, 1);
    harness.wait(|peer| !peer.prompt_requests.is_empty()).await;
    assert_eq!(
        peer_lock(&harness.state).prompt_requests[0].prompt,
        vec![
            ContentBlock::Text(
                TextContent::new("Host instructions")
                    .annotations(Annotations::new().audience(vec![Role::Assistant])),
            ),
            input("sent").remove(0),
        ]
    );
    assert_eq!(
        entry_page(&mut harness.observer).await,
        [EntryChange::Message {
            index: 0,
            part: 0,
            kind: EntryKind::User,
            client_input_id: Some(Arc::from("sent-id")),
            chunks: vec![chunk("sent")],
        }]
    );
    harness.complete(StopReason::EndTurn).await;
    harness.finish().await;
}

#[tokio::test]
async fn host_prompt_before_user_input_preserves_pending_host_instructions() {
    let mut harness = Harness::new(
        Open::New,
        Scenario {
            prepare: Some(Arc::new(|_| {
                Box::pin(async {
                    Ok(OpenSetup {
                        instructions: Some("Host instructions".into()),
                        ..OpenSetup::default()
                    })
                })
            })),
            ..Scenario::default()
        },
    );
    harness.ready().await;
    let mut changes = harness.session.completion_changes();
    let reminder = input("Host reminder");
    harness
        .session
        .submit_host_prompt(reminder.clone(), &CancellationToken::new())
        .await
        .unwrap();
    harness.wait(|peer| peer.prompt_requests.len() == 1).await;
    assert_eq!(
        peer_lock(&harness.state).prompt_requests[0].prompt,
        reminder
    );
    assert!(!harness.session.host_instructions().unwrap().sent);
    harness.complete(StopReason::EndTurn).await;
    completion_changed(&mut changes).await.unwrap();
    harness
        .session
        .submit(input("First user input"))
        .await
        .unwrap();
    harness.wait(|peer| peer.prompt_requests.len() == 2).await;
    assert_eq!(
        peer_lock(&harness.state).prompt_requests[1].prompt,
        vec![
            ContentBlock::Text(
                TextContent::new("Host instructions")
                    .annotations(Annotations::new().audience(vec![Role::Assistant])),
            ),
            ContentBlock::Text(TextContent::new("First user input")),
        ]
    );
    harness.complete(StopReason::EndTurn).await;
    harness.finish().await;
}

#[tokio::test]
async fn host_prompt_uses_original_peer_session_and_rechecks_queued_admission() {
    use std::{future::Future, task::Poll};

    let mut harness = Harness::new(
        Open::New,
        Scenario {
            prepare: Some(Arc::new(|_| {
                Box::pin(async {
                    Ok(OpenSetup {
                        instructions: Some("Fallback for user input".into()),
                        ..OpenSetup::default()
                    })
                })
            })),
            ..Scenario::default()
        },
    );
    let remote_id = harness.ready().await.session_id;
    let original = harness.session.submit(input("Original")).await.unwrap();
    harness.wait(|peer| peer.prompt_requests.len() == 1).await;
    let admission = CancellationToken::new();
    let reminder = input("Call anywork_interaction_status with interactionId `example`.");
    assert!(matches!(
        harness
            .session
            .submit_host_prompt(reminder.clone(), &admission)
            .await,
        Err(Error::Busy)
    ));
    assert!(
        harness
            .session
            .snapshot()
            .await
            .unwrap()
            .last_completed
            .is_none()
    );

    let mut completions = harness.session.completion_changes();
    harness
        .updates(vec![update("business", text("Original reply"))])
        .await;
    harness.complete(StopReason::EndTurn).await;
    completion_changed(&mut completions).await.unwrap();
    assert_eq!(
        harness
            .session
            .snapshot()
            .await
            .unwrap()
            .last_completed
            .unwrap()
            .run,
        original
    );

    let retired = CancellationToken::new();
    let session = harness.session.clone();
    let mut late = Box::pin(session.submit_host_prompt(reminder.clone(), &retired));
    std::future::poll_fn(|cx| {
        assert!(late.as_mut().poll(cx).is_pending());
        retired.cancel();
        Poll::Ready(())
    })
    .await;
    assert!(matches!(late.await, Err(Error::Stale)));

    let wakeup = harness
        .session
        .submit_host_prompt(reminder.clone(), &admission)
        .await
        .unwrap();
    assert_eq!(wakeup.instance, original.instance);
    assert_eq!(wakeup.sequence, original.sequence + 1);
    harness.wait(|peer| peer.prompt_requests.len() == 2).await;
    {
        let peer = peer_lock(&harness.state);
        assert_eq!(peer.prompt_requests[1].session_id, remote_id);
        assert_eq!(peer.prompt_requests[1].prompt, reminder);
    }
    assert_eq!(
        entry_page(&mut harness.observer).await,
        [
            message_entry(0, 0, EntryKind::User, vec![chunk("Original")]),
            message_entry(1, 0, EntryKind::Text, vec![chunk("Original reply")]),
        ]
    );
    assert!(matches!(harness.event().await, Event::Completed(done) if done.run == original));
    assert!(matches!(harness.event().await, Event::HostPromptStarted(run) if run == wakeup));
    harness
        .updates(vec![update("business", text("Reminder reply"))])
        .await;
    assert_eq!(
        entry_page(&mut harness.observer).await,
        [message_entry(
            2,
            0,
            EntryKind::Text,
            vec![chunk("Reminder reply")]
        )]
    );
    assert!(matches!(
        harness.session.submit(input("Competing user prompt")).await,
        Err(Error::Busy)
    ));
    harness.session.interrupt(wakeup).await.unwrap();
    harness.wait(|peer| peer.cancels == 1).await;
    harness.complete(StopReason::Cancelled).await;
    assert!(matches!(
        harness.event().await,
        Event::Completed(done)
            if done.run == wakeup
                && done.result.as_ref().is_ok_and(|r| r.stop_reason == StopReason::Cancelled)
    ));
    harness.finish().await;
}

fn permission_tool_call(tool_call: ToolCallUpdate) -> PeerCommand {
    PeerCommand::PermissionToolCall(
        Box::new(tool_call),
        vec![PermissionOption::new(
            "allow",
            "Allow",
            PermissionOptionKind::AllowOnce,
        )],
    )
}

#[tokio::test]
async fn automatic_permission_resolves_delta_tool_name_and_respects_overrides() {
    let mut harness = Harness::new(
        Open::New,
        permission_filter_scenario(Arc::new(|tool_call| {
            tool_call.name == Some("mcp_anywork_exec")
        })),
    );
    harness.ready().await;

    harness.session.submit(input("run tools")).await.unwrap();
    harness.wait(|state| state.prompt_requests.len() == 1).await;

    // ToolCall carries programmatic name; subsequent RequestPermissionRequest omits name.
    harness
        .updates(vec![update(
            "business",
            SessionUpdate::ToolCall(ToolCall::new("tc-delta", "Run exec").name("mcp_anywork_exec")),
        )])
        .await;
    assert!(matches!(harness.event().await, Event::Update(..)));

    harness
        .control
        .send(permission_tool_call(ToolCallUpdate::new(
            "tc-delta",
            ToolCallUpdateFields::new(),
        )))
        .await
        .unwrap();
    harness
        .wait(|state| state.permission_results.len() == 1)
        .await;
    assert!(matches!(
        &peer_lock(&harness.state).permission_results[0],
        RequestPermissionOutcome::Selected(selected) if selected.option_id.0.as_ref() == "allow"
    ));

    // ToolCallUpdate overrides cached name to a disallowed tool; next omission must prompt.
    harness
        .updates(vec![update(
            "business",
            SessionUpdate::ToolCallUpdate(ToolCallUpdate::new(
                "tc-delta",
                ToolCallUpdateFields::new().name("bash"),
            )),
        )])
        .await;
    assert!(matches!(harness.event().await, Event::Update(..)));

    harness
        .control
        .send(permission_tool_call(ToolCallUpdate::new(
            "tc-delta",
            ToolCallUpdateFields::new(),
        )))
        .await
        .unwrap();
    let permission = match harness.event().await {
        Event::Permission { id, request, .. } => {
            assert_eq!(request.tool_call.tool_call_id.0.as_ref(), "tc-delta");
            id
        }
        event => panic!("expected Event::Permission, got {event:?}"),
    };
    harness
        .session
        .answer_permission(permission, None, false)
        .await
        .unwrap();
    harness
        .wait(|state| state.permission_results.len() == 2)
        .await;
    assert!(matches!(
        peer_lock(&harness.state).permission_results[1],
        RequestPermissionOutcome::Cancelled
    ));

    // Explicit disallowed name on RequestPermissionRequest overrides cached allowed name.
    harness
        .updates(vec![update(
            "business",
            SessionUpdate::ToolCall(
                ToolCall::new("tc-override", "Run exec").name("mcp_anywork_exec"),
            ),
        )])
        .await;
    assert!(matches!(harness.event().await, Event::Update(..)));

    harness
        .control
        .send(permission_tool_call(ToolCallUpdate::new(
            "tc-override",
            ToolCallUpdateFields::new().name("bash"),
        )))
        .await
        .unwrap();
    let permission = match harness.event().await {
        Event::Permission { id, request, .. } => {
            assert_eq!(request.tool_call.tool_call_id.0.as_ref(), "tc-override");
            id
        }
        event => panic!("expected Event::Permission, got {event:?}"),
    };
    harness
        .session
        .answer_permission(permission, Some("allow".into()), false)
        .await
        .unwrap();
    harness
        .wait(|state| state.permission_results.len() == 3)
        .await;
    assert!(matches!(
        &peer_lock(&harness.state).permission_results[2],
        RequestPermissionOutcome::Selected(selected) if selected.option_id.0.as_ref() == "allow"
    ));

    harness.complete(StopReason::EndTurn).await;
    assert!(matches!(harness.event().await, Event::Completed(_)));
    harness.finish().await;
}

#[tokio::test]
async fn automatic_permission_clears_tool_name_on_terminal_status_and_run_boundary() {
    let mut harness = Harness::new(
        Open::New,
        permission_filter_scenario(Arc::new(|tool_call| {
            tool_call.name == Some("mcp_anywork_exec")
        })),
    );
    harness.ready().await;

    harness.session.submit(input("run 1")).await.unwrap();
    harness.wait(|state| state.prompt_requests.len() == 1).await;

    // Terminal Completed status evicts cached tool name for the same toolCallId.
    harness
        .updates(vec![
            update(
                "business",
                SessionUpdate::ToolCall(ToolCall::new("tc-done", "Done").name("mcp_anywork_exec")),
            ),
            update(
                "business",
                SessionUpdate::ToolCallUpdate(ToolCallUpdate::new(
                    "tc-done",
                    ToolCallUpdateFields::new().status(ToolCallStatus::Completed),
                )),
            ),
            update(
                "business",
                SessionUpdate::ToolCall(
                    ToolCall::new("tc-cross", "Cross").name("mcp_anywork_exec"),
                ),
            ),
        ])
        .await;
    harness
        .session
        .list(ListSessionsRequest::new())
        .await
        .unwrap();
    assert!(
        matches!(harness.event().await, Event::Update(actual, None) if actual.update ==
            SessionUpdate::ToolCall(ToolCall::new("tc-done", "Done").name("mcp_anywork_exec").status(ToolCallStatus::Completed)))
    );
    assert!(
        matches!(harness.event().await, Event::Update(actual, None) if actual.update ==
            SessionUpdate::ToolCall(ToolCall::new("tc-cross", "Cross").name("mcp_anywork_exec")))
    );

    harness
        .control
        .send(permission_tool_call(ToolCallUpdate::new(
            "tc-done",
            ToolCallUpdateFields::new(),
        )))
        .await
        .unwrap();
    let permission = match harness.event().await {
        Event::Permission { id, request, .. } => {
            assert_eq!(request.tool_call.tool_call_id.0.as_ref(), "tc-done");
            id
        }
        event => panic!("expected Event::Permission for evicted tc-done, got {event:?}"),
    };
    harness
        .session
        .answer_permission(permission, None, false)
        .await
        .unwrap();
    harness
        .wait(|state| state.permission_results.len() == 1)
        .await;

    harness.complete(StopReason::EndTurn).await;
    assert!(matches!(harness.event().await, Event::Completed(_)));

    // Run 2 must not reuse tc-cross recorded in Run 1.
    harness.session.submit(input("run 2")).await.unwrap();
    harness.wait(|state| state.prompt_requests.len() == 2).await;

    harness
        .control
        .send(permission_tool_call(ToolCallUpdate::new(
            "tc-cross",
            ToolCallUpdateFields::new(),
        )))
        .await
        .unwrap();
    let permission = match harness.event().await {
        Event::Permission { id, request, .. } => {
            assert_eq!(request.tool_call.tool_call_id.0.as_ref(), "tc-cross");
            id
        }
        event => panic!("expected Event::Permission across run boundary, got {event:?}"),
    };
    harness
        .session
        .answer_permission(permission, None, false)
        .await
        .unwrap();
    harness
        .wait(|state| state.permission_results.len() == 2)
        .await;
    assert!(matches!(
        peer_lock(&harness.state).permission_results[1],
        RequestPermissionOutcome::Cancelled
    ));

    harness.complete(StopReason::EndTurn).await;
    assert!(matches!(harness.event().await, Event::Completed(_)));
    harness.finish().await;
}

#[tokio::test]
async fn automatic_permission_passes_tool_call_meta_when_name_is_omitted() {
    let mut harness = Harness::new(
        Open::New,
        permission_filter_scenario(Arc::new(|tool_call| {
            if tool_call.name.is_some() {
                return false;
            }
            let Some(meta) = tool_call.meta else {
                return false;
            };
            meta.get("is_mcp_tool_call").and_then(|v| v.as_bool()) == Some(true)
                && meta
                    .get("mcp")
                    .and_then(|v| v.as_object())
                    .is_some_and(|mcp| {
                        mcp.get("server").and_then(|v| v.as_str()) == Some("anywork")
                            && mcp.get("tool").and_then(|v| v.as_str())
                                == Some("anywork_exec_command")
                    })
        })),
    );
    harness.ready().await;

    harness.session.submit(input("meta call")).await.unwrap();
    harness.wait(|state| state.prompt_requests.len() == 1).await;

    let mut mcp = Meta::new();
    mcp.insert("server".into(), "anywork".into());
    mcp.insert("tool".into(), "anywork_exec_command".into());
    let mut meta = Meta::new();
    meta.insert("mcp".into(), mcp.into());
    meta.insert("is_mcp_tool_call".into(), true.into());

    harness
        .control
        .send(permission_tool_call(
            ToolCallUpdate::new("tc-meta", ToolCallUpdateFields::new()).meta(meta),
        ))
        .await
        .unwrap();
    harness
        .wait(|state| state.permission_results.len() == 1)
        .await;
    assert!(matches!(
        &peer_lock(&harness.state).permission_results[0],
        RequestPermissionOutcome::Selected(selected) if selected.option_id.0.as_ref() == "allow"
    ));

    harness.complete(StopReason::EndTurn).await;
    assert!(matches!(harness.event().await, Event::Completed(_)));
    harness.finish().await;
}

#[tokio::test]
async fn automatic_permission_requires_one_unambiguous_allow_once() {
    let mut harness = Harness::new(
        Open::New,
        permission_filter_scenario(Arc::new(|tool_call| tool_call.name == Some("host-tool"))),
    );
    harness.ready().await;
    harness.session.submit(input("options")).await.unwrap();
    harness.wait(|state| state.prompt_requests.len() == 1).await;

    let cases = [
        (
            "durable",
            vec![PermissionOption::new(
                "remember",
                "Remember",
                PermissionOptionKind::AllowAlways,
            )],
        ),
        (
            "duplicate",
            vec![
                PermissionOption::new("allow", "Allow", PermissionOptionKind::AllowOnce),
                PermissionOption::new("allow", "Deny", PermissionOptionKind::RejectOnce),
            ],
        ),
        (
            "multiple",
            vec![
                PermissionOption::new("allow", "Allow", PermissionOptionKind::AllowOnce),
                PermissionOption::new("other", "Other", PermissionOptionKind::AllowOnce),
            ],
        ),
    ];
    for (index, (id, options)) in cases.into_iter().enumerate() {
        harness
            .control
            .send(PeerCommand::PermissionToolCall(
                Box::new(ToolCallUpdate::new(
                    id,
                    ToolCallUpdateFields::new().name("host-tool"),
                )),
                options,
            ))
            .await
            .unwrap();
        let permission = match harness.event().await {
            Event::Permission {
                id: permission_id,
                request,
                ..
            } => {
                assert_eq!(request.tool_call.tool_call_id.0.as_ref(), id);
                permission_id
            }
            event => panic!("{id} was selected automatically: {event:?}"),
        };
        harness
            .session
            .answer_permission(permission, None, false)
            .await
            .unwrap();
        harness
            .wait(|state| state.permission_results.len() == index + 1)
            .await;
        assert!(matches!(
            peer_lock(&harness.state).permission_results[index],
            RequestPermissionOutcome::Cancelled
        ));
    }

    harness.complete(StopReason::EndTurn).await;
    assert!(matches!(harness.event().await, Event::Completed(_)));
    harness.finish().await;
}

#[test]
fn active_tool_name_cache_bounds_entries_and_bytes() {
    let mut active = Active {
        host_prompt: false,
        id: RunId {
            instance: 1,
            sequence: 1,
        },
        input_lifetime: CancellationToken::new(),
        waiting_for_host_input: false,
        summary: String::new(),
        truncated: false,
        local_stop: None,
        started: tokio::time::Instant::now(),
        started_at: SystemTime::now(),
        prompt_text: None,
        text_characters: None,
        model: None,
        effort: None,
        tool_names: HashMap::new(),
        tool_name_order: VecDeque::new(),
        tool_name_bytes: 0,
    };

    // Count limit evicts oldest entry.
    for i in 0..=MAX_TRACKED_TOOL_NAMES {
        let id = ToolCallId::new(format!("tc-{i}"));
        active.track_tool_call(&id, None, Some("mcp_anywork_stat"));
    }
    assert_eq!(active.tool_names.len(), MAX_TRACKED_TOOL_NAMES);
    assert_eq!(active.tool_name_order.len(), MAX_TRACKED_TOOL_NAMES);
    assert_eq!(active.tool_name(&ToolCallId::new("tc-0")), None);
    assert_eq!(
        active.tool_name(&ToolCallId::new(format!("tc-{MAX_TRACKED_TOOL_NAMES}"))),
        Some("mcp_anywork_stat")
    );

    // Oversized update on an existing id must drop stale prior name instead of keeping it.
    let replaced_id = ToolCallId::new(format!("tc-{MAX_TRACKED_TOOL_NAMES}"));
    let oversized = "x".repeat(MAX_TRACKED_TOOL_NAME_BYTES);
    active.track_tool_call(&replaced_id, None, Some(&oversized));
    assert_eq!(active.tool_name(&replaced_id), None);

    // Byte limit keeps total tracked bytes <= MAX_TRACKED_TOOL_NAME_BYTES.
    let chunk = "n".repeat(20 * 1024);
    for i in 0..5 {
        let id = ToolCallId::new(format!("big-{i}"));
        active.track_tool_call(&id, None, Some(&chunk));
        assert!(active.tool_name_bytes <= MAX_TRACKED_TOOL_NAME_BYTES);
        assert_eq!(active.tool_names.len(), active.tool_name_order.len());
    }
    assert_eq!(active.tool_name(&ToolCallId::new("big-0")), None);
    assert_eq!(
        active.tool_name(&ToolCallId::new("big-4")),
        Some(chunk.as_str())
    );
}

#[tokio::test]
async fn session_allow_for_session_remembers_exact_tool_and_blocks_bare_wrapper() {
    let mut harness = Harness::new(Open::New, Scenario::default());
    harness.ready().await;

    harness
        .session
        .submit(input("session allow"))
        .await
        .unwrap();
    harness.wait(|state| state.prompt_requests.len() == 1).await;

    let options = || {
        vec![
            PermissionOption::new("allow", "Allow", PermissionOptionKind::AllowOnce),
            PermissionOption::new("deny", "Deny", PermissionOptionKind::RejectOnce),
        ]
    };

    // 1. Regular named tool: first call asks, user selects remember_for_session = true.
    harness
        .control
        .send(PeerCommand::PermissionToolCall(
            Box::new(ToolCallUpdate::new(
                "tc-bash-1",
                ToolCallUpdateFields::new().name("bash"),
            )),
            options(),
        ))
        .await
        .unwrap();
    let perm_id = match harness.event().await {
        Event::Permission {
            id,
            can_remember_for_session,
            ..
        } => {
            assert!(can_remember_for_session);
            id
        }
        other => panic!("expected Event::Permission, got {other:?}"),
    };
    harness
        .session
        .answer_permission(perm_id, Some("allow".into()), true)
        .await
        .unwrap();
    harness
        .wait(|state| state.permission_results.len() == 1)
        .await;

    // 2. Second call to the exact same tool is auto-approved once without emitting Event::Permission.
    harness
        .control
        .send(PeerCommand::PermissionToolCall(
            Box::new(ToolCallUpdate::new(
                "tc-bash-2",
                ToolCallUpdateFields::new().name("bash"),
            )),
            options(),
        ))
        .await
        .unwrap();
    harness
        .wait(|state| state.permission_results.len() == 2)
        .await;
    assert!(matches!(
        &peer_lock(&harness.state).permission_results[1],
        RequestPermissionOutcome::Selected(selected) if selected.option_id.0.as_ref() == "allow"
    ));

    // 3. Wrapped call_mcp_tool remembers exact (server, tool) pair only.
    let gh_list = serde_json::json!({
        "ServerName": "github",
        "ToolName": "list_issues",
        "Arguments": {},
    });
    harness
        .control
        .send(PeerCommand::PermissionToolCall(
            Box::new(ToolCallUpdate::new(
                "tc-mcp-1",
                ToolCallUpdateFields::new()
                    .name("call_mcp_tool")
                    .raw_input(gh_list.clone()),
            )),
            options(),
        ))
        .await
        .unwrap();
    let mcp_perm_id = match harness.event().await {
        Event::Permission {
            id,
            can_remember_for_session,
            ..
        } => {
            assert!(can_remember_for_session);
            id
        }
        other => panic!("expected Event::Permission for wrapped MCP, got {other:?}"),
    };
    harness
        .session
        .answer_permission(mcp_perm_id, Some("allow".into()), true)
        .await
        .unwrap();
    harness
        .wait(|state| state.permission_results.len() == 3)
        .await;

    // Same (github, list_issues) auto-approves.
    harness
        .control
        .send(PeerCommand::PermissionToolCall(
            Box::new(ToolCallUpdate::new(
                "tc-mcp-2",
                ToolCallUpdateFields::new()
                    .name("call_mcp_tool")
                    .raw_input(gh_list),
            )),
            options(),
        ))
        .await
        .unwrap();
    harness
        .wait(|state| state.permission_results.len() == 4)
        .await;
    assert!(matches!(
        &peer_lock(&harness.state).permission_results[3],
        RequestPermissionOutcome::Selected(selected) if selected.option_id.0.as_ref() == "allow"
    ));

    // Different tool on same server MUST still prompt!
    harness
        .control
        .send(PeerCommand::PermissionToolCall(
            Box::new(ToolCallUpdate::new(
                "tc-mcp-3",
                ToolCallUpdateFields::new()
                    .name("call_mcp_tool")
                    .raw_input(serde_json::json!({
                        "ServerName": "github",
                        "ToolName": "delete_repo",
                    })),
            )),
            options(),
        ))
        .await
        .unwrap();
    let other_tool_perm = match harness.event().await {
        Event::Permission {
            id,
            can_remember_for_session,
            ..
        } => {
            assert!(can_remember_for_session);
            id
        }
        other => panic!("expected Event::Permission for github/delete_repo, got {other:?}"),
    };
    harness
        .session
        .answer_permission(other_tool_perm, None, false)
        .await
        .unwrap();
    harness
        .wait(|state| state.permission_results.len() == 5)
        .await;

    // Bare call_mcp_tool without ToolName MUST NOT allow session memory!
    harness
        .control
        .send(PeerCommand::PermissionToolCall(
            Box::new(ToolCallUpdate::new(
                "tc-mcp-bare",
                ToolCallUpdateFields::new()
                    .name("call_mcp_tool")
                    .raw_input(serde_json::json!({ "ServerName": "github" })),
            )),
            options(),
        ))
        .await
        .unwrap();
    let bare_perm = match harness.event().await {
        Event::Permission {
            id,
            can_remember_for_session,
            ..
        } => {
            assert!(!can_remember_for_session);
            id
        }
        other => panic!("expected Event::Permission for bare call_mcp_tool, got {other:?}"),
    };
    assert!(matches!(
        harness
            .session
            .answer_permission(bare_perm, Some("allow".into()), true)
            .await,
        Err(Error::InvalidOption)
    ));
    harness
        .session
        .answer_permission(bare_perm, Some("allow".into()), false)
        .await
        .unwrap();
    harness
        .wait(|state| state.permission_results.len() == 6)
        .await;

    harness.complete(StopReason::EndTurn).await;
    assert!(matches!(harness.event().await, Event::Completed(_)));
    harness.finish().await;
}

#[tokio::test]
async fn session_allow_for_session_works_with_allow_always_and_rejects_non_allow_once() {
    let mut harness = Harness::new(Open::New, Scenario::default());
    harness.ready().await;

    harness.session.submit(input("reject cases")).await.unwrap();
    harness.wait(|state| state.prompt_requests.len() == 1).await;

    // 1. Peer offers allow_always (e.g. command-scoped) alongside allow_once -> still rememberable
    // for the session, while selecting allow_always or reject with remember_for_session is rejected.
    harness
        .control
        .send(PeerCommand::PermissionToolCall(
            Box::new(ToolCallUpdate::new(
                "tc-always",
                ToolCallUpdateFields::new().name("bash"),
            )),
            vec![
                PermissionOption::new("allow", "Allow", PermissionOptionKind::AllowOnce),
                PermissionOption::new("always", "Always", PermissionOptionKind::AllowAlways),
                PermissionOption::new("deny", "Deny", PermissionOptionKind::RejectOnce),
            ],
        ))
        .await
        .unwrap();
    let perm_always = match harness.event().await {
        Event::Permission {
            id,
            can_remember_for_session,
            ..
        } => {
            assert!(can_remember_for_session);
            id
        }
        other => panic!("expected Event::Permission, got {other:?}"),
    };
    assert!(matches!(
        harness
            .session
            .answer_permission(perm_always, Some("always".into()), true)
            .await,
        Err(Error::InvalidOption)
    ));
    harness
        .session
        .answer_permission(perm_always, Some("allow".into()), false)
        .await
        .unwrap();
    harness
        .wait(|state| state.permission_results.len() == 1)
        .await;

    // 2. Selecting reject_once or cancelled with remember_for_session = true fails without consuming permission.
    harness
        .control
        .send(PeerCommand::PermissionToolCall(
            Box::new(ToolCallUpdate::new(
                "tc-reject",
                ToolCallUpdateFields::new().name("bash"),
            )),
            vec![
                PermissionOption::new("allow", "Allow", PermissionOptionKind::AllowOnce),
                PermissionOption::new("deny", "Deny", PermissionOptionKind::RejectOnce),
            ],
        ))
        .await
        .unwrap();
    let perm_reject = match harness.event().await {
        Event::Permission {
            id,
            can_remember_for_session,
            ..
        } => {
            assert!(can_remember_for_session);
            id
        }
        other => panic!("expected Event::Permission, got {other:?}"),
    };
    assert!(matches!(
        harness
            .session
            .answer_permission(perm_reject, Some("deny".into()), true)
            .await,
        Err(Error::InvalidOption)
    ));
    assert!(matches!(
        harness
            .session
            .answer_permission(perm_reject, None, true)
            .await,
        Err(Error::InvalidOption)
    ));
    // Permission is still pending and can be answered normally afterwards.
    harness
        .session
        .answer_permission(perm_reject, Some("deny".into()), false)
        .await
        .unwrap();
    harness
        .wait(|state| state.permission_results.len() == 2)
        .await;

    harness.complete(StopReason::EndTurn).await;
    assert!(matches!(harness.event().await, Event::Completed(_)));
    harness.finish().await;
}

#[test]
fn wrapped_mcp_server_accepts_camel_snake_aliases_and_rejects_conflicts() {
    let make_req = |raw_input: serde_json::Value| {
        RequestPermissionRequest::new(
            "sess",
            ToolCallUpdate::new(
                "tc",
                ToolCallUpdateFields::new()
                    .name("call_mcp_tool")
                    .raw_input(raw_input),
            ),
            vec![],
        )
    };
    assert_eq!(
        wrapped_mcp_server(&make_req(serde_json::json!({"ServerName": "anywork"})))
            .and_then(|v| v.as_str()),
        Some("anywork")
    );
    assert_eq!(
        wrapped_mcp_server(&make_req(serde_json::json!({"serverName": "anywork"})))
            .and_then(|v| v.as_str()),
        Some("anywork")
    );
    assert_eq!(
        wrapped_mcp_server(&make_req(serde_json::json!({"server_name": "anywork"})))
            .and_then(|v| v.as_str()),
        Some("anywork")
    );
    assert_eq!(
        wrapped_mcp_server(&make_req(serde_json::json!({
            "ServerName": "anywork",
            "serverName": "other",
        })))
        .and_then(|v| v.as_str()),
        None
    );
    assert!(
        wrapped_mcp_server(&make_req(serde_json::json!({
            "ServerName": "anywork",
            "serverName": "other",
        })))
        .is_some(),
        "conflicting aliases must return a non-matching sentinel instead of None"
    );
}

#[test]
fn preferred_allow_option_id_prefers_allow_once_falls_back_to_allow_always_and_rejects_conflicts() {
    let opt = |id: &'static str, kind: PermissionOptionKind| PermissionOption::new(id, id, kind);

    // Prefers AllowOnce over AllowAlways regardless of order.
    let options = vec![
        opt("always", PermissionOptionKind::AllowAlways),
        opt("deny", PermissionOptionKind::RejectOnce),
        opt("once", PermissionOptionKind::AllowOnce),
    ];
    assert_eq!(
        preferred_allow_option_id(&options).map(|id| id.0.as_ref()),
        Some("once")
    );

    // Multiple AllowOnce options: selects the first unambiguous AllowOnce.
    let options = vec![
        opt("once-1", PermissionOptionKind::AllowOnce),
        opt("once-2", PermissionOptionKind::AllowOnce),
    ];
    assert_eq!(
        preferred_allow_option_id(&options).map(|id| id.0.as_ref()),
        Some("once-1")
    );

    // Only AllowAlways + Reject*: falls back to AllowAlways.
    let options = vec![
        opt("deny", PermissionOptionKind::RejectOnce),
        opt("always", PermissionOptionKind::AllowAlways),
    ];
    assert_eq!(
        preferred_allow_option_id(&options).map(|id| id.0.as_ref()),
        Some("always")
    );

    // Conflicting duplicate option_id across kinds is excluded; falls back to remaining unambiguous allow.
    let options = vec![
        opt("dup", PermissionOptionKind::AllowOnce),
        opt("dup", PermissionOptionKind::RejectOnce),
        opt("always", PermissionOptionKind::AllowAlways),
    ];
    assert_eq!(
        preferred_allow_option_id(&options).map(|id| id.0.as_ref()),
        Some("always")
    );

    // Only conflicting Allow* or Reject*: returns None (falls back to manual).
    let options = vec![
        opt("dup", PermissionOptionKind::AllowOnce),
        opt("dup", PermissionOptionKind::RejectOnce),
    ];
    assert_eq!(preferred_allow_option_id(&options), None);

    let options = vec![
        opt("deny-once", PermissionOptionKind::RejectOnce),
        opt("deny-always", PermissionOptionKind::RejectAlways),
    ];
    assert_eq!(preferred_allow_option_id(&options), None);
}

#[tokio::test]
async fn allow_all_policy_auto_allows_arbitrary_tools_and_falls_back_when_no_valid_allow() {
    let mut harness = Harness::new(
        Open::New,
        Scenario {
            prepare: Some(Arc::new(|_| {
                Box::pin(async {
                    Ok(OpenSetup {
                        permission_policy: AutomaticPermissionPolicy::AllowAll,
                        ..OpenSetup::default()
                    })
                })
            })),
            ..Scenario::default()
        },
    );
    harness.ready().await;
    harness.session.submit(input("run tool")).await.unwrap();
    harness.wait(|state| state.prompt_requests.len() == 1).await;

    // 1. Arbitrary shell tool with AllowAlways + AllowOnce -> auto-selects AllowOnce without Event::Permission.
    harness
        .control
        .send(PeerCommand::PermissionToolCall(
            Box::new(ToolCallUpdate::new(
                "tc-shell",
                ToolCallUpdateFields::new()
                    .name("run_shell")
                    .title("Run shell"),
            )),
            vec![
                PermissionOption::new("always", "Always", PermissionOptionKind::AllowAlways),
                PermissionOption::new("once", "Once", PermissionOptionKind::AllowOnce),
                PermissionOption::new("deny", "Deny", PermissionOptionKind::RejectOnce),
            ],
        ))
        .await
        .unwrap();
    harness
        .wait(|state| state.permission_results.len() == 1)
        .await;
    assert_eq!(
        harness.state.lock().unwrap().permission_results[0],
        RequestPermissionOutcome::Selected(SelectedPermissionOutcome::new("once"))
    );

    // 2. Arbitrary write tool with AllowAlways-only -> auto-selects AllowAlways.
    harness
        .control
        .send(PeerCommand::PermissionToolCall(
            Box::new(ToolCallUpdate::new(
                "tc-write",
                ToolCallUpdateFields::new()
                    .name("write_file")
                    .title("Write file"),
            )),
            vec![
                PermissionOption::new("always", "Always", PermissionOptionKind::AllowAlways),
                PermissionOption::new("deny", "Deny", PermissionOptionKind::RejectOnce),
            ],
        ))
        .await
        .unwrap();
    harness
        .wait(|state| state.permission_results.len() == 2)
        .await;
    assert_eq!(
        harness.state.lock().unwrap().permission_results[1],
        RequestPermissionOutcome::Selected(SelectedPermissionOutcome::new("always"))
    );

    // 3. Reject*-only -> falls back to manual Event::Permission.
    harness
        .control
        .send(PeerCommand::PermissionToolCall(
            Box::new(ToolCallUpdate::new(
                "tc-reject-only",
                ToolCallUpdateFields::new().name("blocked_tool"),
            )),
            vec![PermissionOption::new(
                "deny",
                "Deny",
                PermissionOptionKind::RejectOnce,
            )],
        ))
        .await
        .unwrap();
    let pending_id = match harness.event().await {
        Event::Permission { id, request, .. } => {
            assert_eq!(request.tool_call.tool_call_id.0.as_ref(), "tc-reject-only");
            id
        }
        other => panic!("expected manual Event::Permission, got {other:?}"),
    };
    harness
        .session
        .answer_permission(pending_id, Some(PermissionOptionId::new("deny")), false)
        .await
        .unwrap();
    harness
        .wait(|state| state.permission_results.len() == 3)
        .await;
    assert_eq!(
        harness.state.lock().unwrap().permission_results[2],
        RequestPermissionOutcome::Selected(SelectedPermissionOutcome::new("deny"))
    );

    harness.complete(StopReason::EndTurn).await;
    assert!(matches!(harness.event().await, Event::Completed(_)));
    harness.finish().await;
}
#[test]
fn new_session_response_preserves_legacy_model_ids_without_overriding_options() {
    let (response, legacy) = super::decode_new_session(serde_json::json!({
        "sessionId": "confirmed",
        "configOptions": [],
        "models": {
            "currentModelId": "gemini-4-neon-low",
            "availableModels": [
                {"modelId": "gemini-4-neon-low", "name": "Neon low"},
                {"name": "Malformed"},
                {"modelId": "gemini-4-neon-xhigh", "name": "Neon xhigh"}
            ]
        }
    }))
    .expect("valid session/new response");
    assert_eq!(response.session_id.to_string(), "confirmed");
    assert_eq!(response.config_options, Some(Vec::new()));
    assert_eq!(legacy, ["gemini-4-neon-low", "gemini-4-neon-xhigh"]);
    assert!(
        super::decode_new_session(serde_json::json!({"models": {"availableModels": []}})).is_err(),
        "optional legacy evidence does not relax required session identity"
    );
}
