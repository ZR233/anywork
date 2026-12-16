//! Linux evidence through the Native model, Lua, Thread Owner, and production command executor.
use crate::binding_host as host;
use any_agent::{
    context::{
        ContextContent, ResourceAccess, ResourceReadError, ResourceReader, ResourceReference,
    },
    model::{DynModelSession, ModelError, ModelRequest, ModelSession, PreparedModelCall},
    thread::{
        AgentHost, HistoryExport, ModelStepLimit, ThreadEffectBatch, ToolDelivery, ToolOutcome,
        UsageSummary,
        cold::{ColdStoreError, DurableToolTask, StorageIdleStatus, StoragePressure},
        history_sink::{HistorySink, HistorySinkHandle},
        task::{LifetimeOwner, TaskKind, TaskStatus},
    },
    tool::execution_policy::{ExecutionGrant, ExecutionPolicy, ExecutionPolicyHandle},
    tool::opaque::{Registration, ToolAuthorization, ToolError, ToolExposure},
};
use pl_agent_tool::ToolHandle;
use pl_tool::{
    binding::{NativeWorkspaceTool, ToolCallPolicy, prepare_json_tool, prepare_registration},
    command::{
        CommandCaptureStream, CommandOutputSnapshot, CommandProcessManager, ExecutorCommandBackend,
    },
    exec::{CommandOutputArchive, ThreadCommandQuery, ThreadExecTool},
    execution_domain::{
        ExecutionDomainId, ExecutionDomainLease, ExecutionDomainStatus, ExecutionDomainSummary,
        ThreadExecutionDomains,
    },
    lua::LuaTool,
    workspace::{AgentWorkspace, SessionFiles, ToolWorkspace},
    workspace_file::{ThreadWorkspaceFileTool, WorkspaceFileToolKind},
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeSet, VecDeque},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};
use tokio::sync::{mpsc, watch};
use tokio_util::sync::CancellationToken;

const TEST_TIMEOUT: Duration = Duration::from_secs(15);

#[derive(Clone, Debug)]
struct Archive(PathBuf);

impl CommandOutputArchive for Archive {
    async fn retain(
        &self,
        _: &str,
        snapshot: &CommandOutputSnapshot,
        stream: CommandCaptureStream,
    ) -> Result<ResourceReference, ToolError> {
        let path = match stream {
            CommandCaptureStream::Stdout => &snapshot.capture_file,
            CommandCaptureStream::Stderr => &snapshot.stderr_capture_file,
        };
        let mut bytes = tokio::fs::read(path).await.map_err(ToolError::new)?;
        let confirmed = snapshot
            .confirmed_bytes(stream)
            .ok_or_else(|| ToolError::new(std::io::Error::other("capture length is unknown")))?;
        bytes.truncate(usize::try_from(confirmed).map_err(ToolError::new)?);
        let digest = hex::encode(Sha256::digest(&bytes));
        tokio::fs::create_dir_all(&self.0)
            .await
            .map_err(ToolError::new)?;
        tokio::fs::write(self.0.join(&digest), &bytes)
            .await
            .map_err(ToolError::new)?;
        ResourceReference::new(digest.clone(), bytes.len() as u64, "text/plain".into())
            .map_err(ToolError::new)
    }
}

impl ResourceReader for Archive {
    async fn read(
        &self,
        reference: ResourceReference,
        cancellation: CancellationToken,
    ) -> Result<Arc<[u8]>, ResourceReadError> {
        tokio::select! {
            () = cancellation.cancelled() => Err(ResourceReadError::Cancelled),
            bytes = tokio::fs::read(self.0.join(reference.id())) => bytes
                .map(Arc::from)
                .map_err(|source| ResourceReadError::Unavailable { source: Box::new(source) }),
        }
    }
}

fn local_lease(backend: ExecutorCommandBackend, archive: Archive) -> ExecutionDomainLease {
    let binding = backend.binding();
    let shell = backend.environment().shell;
    ExecutionDomainLease::new(binding, "local", None).with_commands(
        Arc::new(backend),
        shell,
        Arc::new(archive),
    )
}

fn local_domains(root: &Path, archive: Archive) -> ThreadExecutionDomains {
    let backend = ExecutorCommandBackend::local(root).unwrap();
    let workspace = ToolWorkspace::new(AgentWorkspace::local(backend.binding().root()));
    ThreadExecutionDomains::single(
        workspace,
        local_lease(backend, archive),
        "Workspace",
        Some("local".into()),
    )
}

struct Processes {
    manager: Arc<CommandProcessManager<ExecutorCommandBackend>>,
    domains: Arc<ThreadExecutionDomains>,
    resources: ResourceAccess,
}

impl Processes {
    fn local(root: &Path) -> Self {
        let archive = Archive(root.join("archive"));
        Self::new(local_domains(root, archive.clone()), archive)
    }

    fn new(domains: ThreadExecutionDomains, archive: Archive) -> Self {
        Self {
            manager: Arc::new(CommandProcessManager::unbound()),
            domains: Arc::new(domains),
            resources: ResourceAccess::new(archive),
        }
    }

    async fn start(
        &self,
        id: &str,
        model: impl ModelSession,
        extra: impl IntoIterator<Item = Registration>,
    ) -> AgentHost {
        self.start_with_exec(id, model, self.exec_registration(), extra)
            .await
    }

    fn exec_registration(&self) -> Registration {
        let definition = self.domains.exec_definition();
        let prepared =
            prepare_registration("exec", &definition, ToolCallPolicy::DirectOnly).unwrap();
        ThreadExecTool::from_process_manager(self.manager.clone(), self.domains.clone(), definition)
            .registration(prepared)
    }

    fn registrations(
        &self,
        exec: Registration,
        extra: impl IntoIterator<Item = Registration>,
    ) -> Vec<Registration> {
        let lua = LuaTool::new().with_processes(
            self.manager.clone(),
            self.domains.clone(),
            self.resources.clone(),
        );
        let adapter = prepare_json_tool(|context| context.tasks, ToolError::new)
            .unwrap()
            .with_output_schema()
            .unwrap();
        let query = prepare_registration(
            "list_commands",
            adapter.definition(),
            ToolCallPolicy::DirectOnly,
        )
        .unwrap()
        .attach(ToolHandle::new(adapter.attach(ThreadCommandQuery::tool(
            self.manager.clone(),
            self.domains.clone(),
        ))))
        .with_exposure(ToolExposure::Program { parallel: true });
        host::native_tools(lua, [exec, query].into_iter().chain(extra))
    }

    async fn start_with_exec(
        &self,
        id: &str,
        model: impl ModelSession,
        exec: Registration,
        extra: impl IntoIterator<Item = Registration>,
    ) -> AgentHost {
        let thread = AgentHost::start(id.into(), DynModelSession::new(model)).unwrap();
        thread
            .register_owned_resource(self.manager.clone())
            .unwrap();
        thread.set_resources(self.resources.clone()).await.unwrap();
        thread
            .register_tools(self.registrations(exec, extra))
            .await
            .unwrap();
        thread
    }

    async fn close(&self, thread: &AgentHost) {
        thread.close().await.unwrap();
        thread.release_owned_resources().await;
    }
}

fn calls<const N: usize>(steps: [(&str, Value); N]) -> host::Calls {
    host::Calls {
        calls: steps
            .into_iter()
            .map(|(tool, args)| (tool.into(), call_payload(args)))
            .collect(),
        requests: Default::default(),
    }
}

fn call_payload(args: Value) -> String {
    match args {
        Value::String(source) => source,
        json => json.to_string(),
    }
}

fn program(code: &str, args: Value) -> (&'static str, Value) {
    (
        "run_code",
        Value::String(format!(
            "--! wake_ms=-1\n--! timeout_ms=10000\n{}",
            pl_provider_fixture::source_with_args(code, &args)
        )),
    )
}

// Later calls use the actual reported result or page cursor consumed by the model.
type NextArgs = Box<dyn FnOnce(&ModelRequest) -> Value + Send>;
struct Followup {
    model: host::Calls,
    steps: VecDeque<(&'static str, NextArgs)>,
}

impl ModelSession for Followup {
    async fn prepare(&mut self, request: ModelRequest) -> Result<PreparedModelCall, ModelError> {
        if self.model.calls.is_empty()
            && let Some((tool, args)) = self.steps.pop_front()
        {
            self.model
                .calls
                .push_back((tool.into(), call_payload(args(&request))));
        }
        self.model.prepare(request).await
    }

    async fn close(&mut self) -> Result<(), ModelError> {
        self.model.close().await
    }
}

async fn run(thread: &AgentHost, id: &str) -> anyhow::Result<()> {
    let mut turn = host::turn(id);
    turn.max_model_steps = ModelStepLimit::Unlimited;
    tokio::time::timeout(TEST_TIMEOUT, thread.run_turn(turn)).await??;
    Ok(())
}

fn deliveries(effects: &[Arc<ThreadEffectBatch>]) -> impl Iterator<Item = &ToolDelivery> + Clone {
    effects.iter().flat_map(|effect| effect.deliveries.iter())
}

fn process_delivery<'a>(effects: &'a [Arc<ThreadEffectBatch>], pid: &str) -> &'a ToolDelivery {
    let mut found = deliveries(effects).filter(|delivery| {
        delivery.tool_id == "exec"
            && delivery
                .output
                .data()
                .is_some_and(|data| data["pid"] == pid)
    });
    let delivery = found.next().expect("original process delivery");
    assert!(
        found.next().is_none(),
        "duplicate process delivery for {pid}"
    );
    delivery
}

fn result(delivery: &ToolDelivery) -> &Value {
    assert!(
        matches!(delivery.outcome, ToolOutcome::Succeeded),
        "{delivery:?}"
    );
    let body = delivery.output.data().unwrap();
    assert!(body["error"].is_null(), "{body}");
    body
}

#[derive(Debug, Clone)]
struct ProcessHistoryGate {
    directory: PathBuf,
    admitted: mpsc::UnboundedSender<Arc<HistoryExport>>,
    commits: Option<Arc<Mutex<ProcessHistoryAdmission>>>,
    cold_reads: Arc<AtomicUsize>,
}

#[derive(Debug, Default)]
struct ProcessHistoryAdmission {
    latest: u64,
    blocked: BTreeSet<u64>,
}

impl ProcessHistoryGate {
    fn path(&self, pid: &str) -> PathBuf {
        self.directory.join(hex::encode(Sha256::digest(pid)))
    }

    fn save(&self, export: &HistoryExport, pid: &str) -> anyhow::Result<()> {
        let task = export
            .effect
            .tasks
            .iter()
            .find(|task| task.id == pid)
            .expect("terminal Process Task");
        let delivery = process_delivery(std::slice::from_ref(&export.effect), pid);
        let file = std::fs::File::create(self.path(pid))?;
        serde_json::to_writer(&file, &(task, delivery))?;
        file.sync_all()?;
        std::fs::File::open(&self.directory)?.sync_all()?;
        let mut commits = self
            .commits
            .as_ref()
            .expect("write-side gate")
            .lock()
            .unwrap();
        assert!(commits.blocked.remove(&export.effect.sequence));
        Ok(())
    }
}

impl HistorySink for ProcessHistoryGate {
    fn fold_usage(&self, _: &mut UsageSummary, _: &ThreadEffectBatch) {}

    fn reserve_observed_item(&self, _: &str, _: &str, _: &str) -> Result<(), ColdStoreError> {
        Ok(())
    }

    fn reserve_operation_output(&self, _: &str, _: &str, max: u64) -> Result<u64, ColdStoreError> {
        Ok(max)
    }

    fn charge_operation_output(&self, _: &str, _: &str, _: u64) -> Result<(), ColdStoreError> {
        Ok(())
    }

    fn release_operation_output(&self, _: &str, _: &str) {}

    fn pressure(&self, _: &str) -> StoragePressure {
        StoragePressure {
            durable_sequence: self.commits.as_ref().map_or(0, |commits| {
                let commits = commits.lock().unwrap();
                commits
                    .blocked
                    .first()
                    .map_or(commits.latest, |sequence| sequence - 1)
            }),
            ..Default::default()
        }
    }

    fn idle_status(&self, thread_id: &str) -> StorageIdleStatus {
        StorageIdleStatus {
            pressure: self.pressure(thread_id),
            reclaimable_thread_bytes: None,
        }
    }

    fn subscribe_pressure(&self, _: &str) -> Option<watch::Receiver<()>> {
        None // `flush` is the Owner's storage safety point in this fixture.
    }

    fn admit(&self, _: &str, export: Arc<HistoryExport>) -> Result<(), ColdStoreError> {
        let Some(commits) = &self.commits else {
            return Ok(());
        };
        let mut commits = commits.lock().unwrap();
        commits.latest = export.effect.sequence;
        if export
            .effect
            .tasks
            .iter()
            .any(|task| task.kind == TaskKind::Process && task.status.is_terminal())
            && export
                .effect
                .deliveries
                .iter()
                .any(|delivery| delivery.tool_id == "exec")
        {
            commits.blocked.insert(export.effect.sequence);
            self.admitted
                .send(export)
                .map_err(|source| ColdStoreError {
                    source: Box::new(source),
                })?;
        }
        Ok(())
    }

    async fn read_saved_tool_task(
        &self,
        _: &str,
        pid: &str,
    ) -> Result<Option<DurableToolTask>, ColdStoreError> {
        let bytes = match tokio::fs::read(self.path(pid)).await {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(source) => {
                return Err(ColdStoreError {
                    source: Box::new(source),
                });
            }
        };
        let (task, delivery) = serde_json::from_slice(&bytes).map_err(|source| ColdStoreError {
            source: Box::new(source),
        })?;
        self.cold_reads.fetch_add(1, Ordering::Relaxed);
        Ok(Some(DurableToolTask {
            task,
            delivery: Some(delivery),
        }))
    }
}

#[tokio::test]
async fn durable_process_handoff_releases_each_entry_and_preserves_original_cold_pages()
-> anyhow::Result<()> {
    const OWNER: &str = "process-handoff";
    const COMMANDS: usize = 9;
    let root = tempfile::tempdir()?;
    let original_grant = ToolAuthorization::new("workspace");
    let archive = Archive(root.path().join("archive"));
    let backend = ExecutorCommandBackend::local(root.path())?;
    let domains = ThreadExecutionDomains::single(
        ToolWorkspace::new(AgentWorkspace::local(backend.binding().root())),
        local_lease(backend, archive.clone()).with_authorization(original_grant.clone()),
        "Workspace",
        None,
    );
    let processes = Processes::new(domains, archive.clone());
    let (admitted, mut pending) = mpsc::unbounded_channel();
    let history = ProcessHistoryGate {
        directory: root.path().join("history"),
        admitted,
        commits: Some(Arc::default()),
        cold_reads: Arc::default(),
    };
    std::fs::create_dir(&history.directory)?;
    let thread = processes
        .start(
            OWNER,
            calls([program(
                r#"
        for i=1,args.count do
          local cmd = ({"cat; printf stdout; printf stderr >&2",
                        "cat; printf stderr >&2", "cat; printf stdout"})[(i-1)%3+1]
          if i == args.count then cmd = "cat" end
          local pid = tools.exec({command=cmd,interactive=true})
          assert(proc.close(pid, 0).closed)
          assert(proc.wait(pid).code==0)
        end
        return 'commands complete'
        "#,
                json!({"count":COMMANDS}),
            )]),
            [],
        )
        .await;
    thread
        .attach_history(HistorySinkHandle::new(history.clone()))
        .await?;
    let exercise = async {
        let mut pids = Vec::new();
        for _ in 0..COMMANDS {
            let export = pending
                .recv()
                .await
                .expect("original terminal export awaiting save");
            let task = export
                .effect
                .tasks
                .iter()
                .find(|task| task.kind == TaskKind::Process && task.status.is_terminal())
                .expect("expected original Process Task");
            let pid = &task.id;
            assert!(
                processes.manager.process_metadata(pid).await.is_some(),
                "{pid} released before History acknowledgement"
            );
            history.save(&export, pid)?;
            thread.flush().await?;
            assert!(
                processes.manager.process_metadata(pid).await.is_none(),
                "{pid} survived History acknowledgement"
            );
            // The terminal owner can still confirm the same explicitly closed stdin.
            assert!(
                processes
                    .manager
                    .close_stdin(pid, 0, Some("workspace"), CancellationToken::new())
                    .await?
                    .closed
            );
            pids.push(pid.clone());
        }
        Ok::<_, anyhow::Error>(pids)
    };
    let completed = tokio::time::timeout(TEST_TIMEOUT, async {
        tokio::try_join!(run(&thread, OWNER), exercise).map(|(_, pids)| pids)
    })
    .await;
    let closed = thread.close().await;
    let pids = completed??;
    closed?;
    for pid in &pids {
        assert!(processes.manager.process_metadata(pid).await.is_none());
    }
    processes
        .domains
        .lease("workspace")?
        .executor()
        .close()
        .await?;
    let pipe_error = processes
        .manager
        .write(
            &pids[0],
            0,
            b"late stdin",
            Some("workspace"),
            CancellationToken::new(),
        )
        .await
        .expect_err("retired process must still report its original executor's close");
    assert_eq!(
        pipe_error.code,
        pl_tool::command::ProcessErrorCode::DomainUnavailable
    );

    // A fresh owner has no hot Task/Delivery cache and can only answer from saved History.
    let cold = processes
        .start(
            OWNER,
            calls([program(
                r#"
        for i,pid in ipairs(args.pids) do
          local info = proc.ps({pid=pid})
          assert(info.pid==pid and info.domain=='workspace' and info.status=='exited')
          assert(proc.wait(pid).code==0)
          local stdout = (i-1)%3==1 and '' or 'stdout'
          local stderr = (i-1)%3==2 and '' or 'stderr'
          if i == #args.pids then stdout, stderr = '', '' end
          for fd, expected in ipairs({stdout,stderr}) do
            local first = proc.read(pid, fd, {limit=2})
            assert(first.data==expected:sub(1,2))
            assert(first.eof == (#expected==0))
            local rest = proc.read(pid, fd, {cursor=first.nextCursor})
            assert(first.data..rest.data==expected and rest.nextCursor==#expected and rest.eof)
            if expected == '' then
              assert(not first.truncated and first.nextCursor == 0)
              local ok, err = pcall(proc.read, pid, fd, {cursor=1})
              assert(not ok and err.code == 'stale_cursor')
            end
          end
          assert(proc.close(pid, 0).closed)
        end
        return 'original streams'
        "#,
                json!({"pids":pids}),
            )]),
            [],
        )
        .await;
    cold.attach_history(HistorySinkHandle::new(ProcessHistoryGate {
        commits: None,
        ..history.clone()
    }))
    .await?;
    let read = run(&cold, "cold-read").await;
    let effects = cold.effects().await?;
    cold.close().await?;
    read?;
    let delivery = deliveries(&effects)
        .find(|delivery| delivery.tool_id == "run_code")
        .expect("cold Lua delivery");
    assert_eq!(result(delivery)["output"], "original streams");
    assert!(history.cold_reads.load(Ordering::Relaxed) >= COMMANDS);

    // Inject a write-side capture fault into one fd of the last saved command.
    // The reopened reader must use each descriptor's own evidence.
    let empty_pid = pids.last().expect("both descriptors are empty");
    let path = history.path(empty_pid);
    let (task, mut delivery): (any_agent::thread::task::TaskRecord, ToolDelivery) =
        serde_json::from_slice(&std::fs::read(&path)?)?;
    let mut details = delivery.output.details().expect("command details").clone();
    let command = &mut details["command"];
    assert_eq!(command["capture"]["stdout"]["confirmedBytes"], 0);
    assert_eq!(command["capture"]["stderr"]["state"], "complete");
    command["capture"]["stdout"]["state"] = "ioFailed".into();
    command["capture"]["stdout"]["error"] = json!({"kind":"Other", "rawOsError":null});
    command["captureStatus"] = "partial".into();
    delivery.output =
        any_agent::tool::ToolOutput::new(delivery.output.result().clone().with_details(details));
    std::fs::write(&path, serde_json::to_vec(&(task, delivery))?)?;
    let faulted = processes
        .start(
            OWNER,
            calls([program(
                r#"
        local ok, err = pcall(proc.read, args.pid, 1)
        assert(not ok and err.code == 'not_available')
        local sibling = proc.read(args.pid, 2)
        assert(sibling.data == '' and sibling.eof and not sibling.truncated)
        assert(sibling.cursor == 0 and sibling.nextCursor == 0)
        return 'isolated capture fault'
        "#,
                json!({"pid":empty_pid}),
            )]),
            [],
        )
        .await;
    faulted
        .attach_history(HistorySinkHandle::new(ProcessHistoryGate {
            commits: None,
            ..history.clone()
        }))
        .await?;
    let read = run(&faulted, "cold-read-partial").await;
    let effects = faulted.effects().await?;
    faulted.close().await?;
    read?;
    let delivery = deliveries(&effects)
        .find(|delivery| delivery.tool_id == "run_code")
        .expect("cold Lua delivery with one failed descriptor");
    assert_eq!(result(delivery)["output"], "isolated capture fault");
    original_grant.revoke();
    let replacement = Processes {
        manager: processes.manager.clone(),
        domains: Arc::new(local_domains(root.path(), archive)),
        resources: processes.resources.clone(),
    };
    let denied = replacement
        .start(
            OWNER,
            calls([program(
                "local ok,err=pcall(proc.wait,args.pid); return ok and 'disclosed' or err.code",
                json!({"pid":pids[0]}),
            )]),
            [],
        )
        .await;
    denied
        .attach_history(HistorySinkHandle::new(ProcessHistoryGate {
            commits: None,
            ..history
        }))
        .await?;
    run(&denied, "retired-authority").await?;
    let effects = denied.effects().await?;
    replacement.close(&denied).await;
    assert_eq!(
        result(
            deliveries(&effects)
                .find(|d| d.tool_id == "run_code")
                .unwrap()
        )["output"],
        "permission_denied"
    );
    Ok(())
}

#[derive(Debug)]
struct HoldingApproval {
    entered: CancellationToken,
    release: CancellationToken,
}

impl ExecutionPolicy for HoldingApproval {
    async fn authorize(
        &self,
        _: &any_agent::context::OpaquePayload,
        context: &any_agent::tool::opaque::CallContext,
    ) -> Result<ExecutionGrant, ToolError> {
        self.entered.cancel();
        tokio::select! {
            () = context.cancellation.cancelled() => {
                Err(ToolError::new(any_agent::thread::ThreadError::Cancelled))
            }
            () = self.release.cancelled() => Ok(ExecutionGrant::default()),
        }
    }
}

#[tokio::test]
async fn accepted_pid_reads_empty_streams_while_approval_blocks_physical_start() {
    let root = tempfile::tempdir().unwrap();
    let processes = Processes::local(root.path());
    let entered = CancellationToken::new();
    let release = CancellationToken::new();
    let exec = processes
        .exec_registration()
        .with_execution_policy(ExecutionPolicyHandle::new(HoldingApproval {
            entered: entered.clone(),
            release: release.clone(),
        }));
    let model = calls([program(
        r#"
        local pid = tools.exec({command="touch started", cwd="."})
        local starting = proc.ps({pid=pid})
        assert(starting.status=='starting' and starting.pid==pid)
        assert(starting.command=='touch started' and starting.interactive==false)
        assert(starting.cwd==nil, "must not report a requested but unresolved cwd")
        for fd=1,2 do
            local options = fd==2 and {cursor=0, encoding='base64'} or nil
            local ok, page = pcall(proc.read, pid, fd, options)
            assert(ok, json.encode(page))
            assert(page.pid==pid and page.fd==fd)
            assert(page.data=='' and page.cursor==0 and page.nextCursor==0)
            assert(page.eof==false and page.truncated==false)
            local ok, err = pcall(proc.read, pid, fd, {cursor=1})
            assert(not ok and err.code=='stale_cursor', json.encode(err))
        end
        local ok, err = pcall(proc.read, pid, 0)
        assert(not ok and err.code=='invalid_argument', json.encode(err))
        local ok, err = pcall(proc.read, pid, 1, {domain='host'})
        assert(not ok and err.code=='domain_mismatch', json.encode(err))
        return pid
        "#,
        json!({}),
    )]);
    let thread = processes
        .start_with_exec("starting-read", model, exec, [])
        .await;
    let mut snapshots = thread.subscribe();
    let running = tokio::spawn({
        let thread = thread.clone();
        async move { run(&thread, "starting-read").await }
    });
    tokio::time::timeout(TEST_TIMEOUT, entered.cancelled())
        .await
        .expect("exec must reach the approval barrier");
    let at_barrier = tokio::time::timeout(TEST_TIMEOUT, async {
        loop {
            let snapshot = snapshots.next().await.unwrap();
            if let Some(task) = snapshot
                .terminal_tasks
                .iter()
                .find(|task| task.kind == TaskKind::Program)
            {
                break task.id.clone();
            }
        }
    })
    .await
    .expect("Lua must complete while physical startup is blocked");
    let pid = thread
        .snapshot()
        .tasks
        .values()
        .find(|task| task.kind == TaskKind::Process)
        .unwrap()
        .id
        .clone();
    assert!(processes.manager.process_metadata(&pid).await.is_none());
    assert!(!root.path().join("started").exists());
    let foreign = Processes::local(root.path())
        .start(
            "foreign-starting",
            calls([program(
                r#"
                local ok, err = pcall(proc.read, args.pid, 1)
                assert(not ok and err.code=='not_found', json.encode(err))
                return true
                "#,
                json!({"pid":pid}),
            )]),
            [],
        )
        .await;
    run(&foreign, "foreign-starting").await.unwrap();
    let foreign_effects = foreign.effects().await.unwrap();
    foreign.close().await.unwrap();
    release.cancel();
    let run_result = running.await.unwrap();
    let effects = thread.effects().await.unwrap();
    processes.close(&thread).await;
    run_result.unwrap();
    let program = deliveries(&effects)
        .find(|delivery| format!("task:{}", delivery.call_id) == at_barrier)
        .unwrap();
    assert_eq!(result(program)["output"], pid);
    let foreign_program = deliveries(&foreign_effects)
        .find(|delivery| delivery.tool_id == "run_code")
        .unwrap();
    assert_eq!(result(foreign_program)["output"], "true");
}

#[tokio::test]
async fn cross_vm_pid_preserves_live_streams_and_verified_archive_pages() {
    let root = tempfile::tempdir().unwrap();
    let processes = Processes::local(root.path());
    const COMMAND: &str = "printf 'once\\n' >> invocation-count; printf 'A中Z'; printf ready >&2; cat; printf done >&2";
    let cwd = root.path().canonicalize().unwrap();
    let second = r#"
        local all = tools.list_commands({domain='workspace', activeOnly=true}).commands
        assert(#all == 1 and all[1].pid == args.pid, json.encode(all))
        local pid = all[1].pid
        local info = proc.ps({pid=pid})
        assert(info.pid == pid and info.domain == 'workspace')
        local timeout = proc.wait(pid, {timeoutMs=20})
        assert(timeout.timedOut and timeout.pid==pid and not timeout.cancelRequested)
        for _ = 1, 350 do
            info = proc.ps({pid=pid})
            if info.status~='starting' then break end
            sleep(5)
        end
        assert(info.status=='running', 'process did not start: '..info.status)
        local listed = tools.list_commands({pid=pid}).commands[1]
        for _, item in ipairs({info, listed, proc.ps({domain='workspace', activeOnly=true})[1]}) do
            assert(item.pid==pid and item.status=='running' and item.domain=='workspace')
            assert(item.command==args.command and item.cwd==args.cwd and item.interactive==true, json.encode(item))
            assert(item.originProgramId==args.origin and item.startedAtMs and not item.finishedAtMs)
        end
        local function read_ready(fd, expected)
            local page
            for _ = 1, 350 do
                page = proc.read(pid, fd)
                assert(not page.eof, 'unexpected EOF on fd '..fd)
                if #page.data >= #expected then
                    assert(page.data==expected, 'unexpected live bytes on fd '..fd..': '..page.data)
                    local tail = proc.read(pid, fd, {cursor=page.nextCursor})
                    assert(tail.data=='' and tail.nextCursor==page.nextCursor and not tail.eof)
                    return page.nextCursor
                end
                sleep(5)
            end
            error('missing live output on fd '..fd..': '..json.encode(page))
        end
        local stdout_end = read_ready(1, 'A中Z')
        local stderr_end = read_ready(2, 'ready')
        assert(stdout_end==5 and stderr_end==5)
        local sent, err = pcall(proc.write, pid, 1, 'bad fd')
        assert(not sent and err.code=='invalid_argument')
        local bytes = 'hello\n'
        assert(proc.write(pid, 0, bytes).writtenBytes==#bytes)
        assert(proc.close(pid, 0).closed)
        local finished = proc.wait(pid, {timeoutMs=5000})
        assert(finished.status=='exited' and finished.code==0 and finished.pid==pid)
        assert(finished.stdout=='A中Zhello\n' and finished.stderr=='readydone')
        assert(not finished.command and not finished.originProgramId)
        assert(#tools.list_commands({pid=pid, activeOnly=true}).commands == 0)
        assert(#proc.ps({activeOnly=true}) == 0)
        local terminal = tools.list_commands({pid=pid}).commands[1]
        assert(terminal.command==args.command and terminal.cwd==args.cwd and terminal.interactive)
        assert(terminal.originProgramId==args.origin and terminal.status=='exited' and terminal.finishedAtMs)
        assert(type(finished.stdoutRef)=='string' and type(finished.stderrRef)=='string')
        local first = proc.read(pid, 1, {limit=2})
        assert(first.data=='A' and first.nextCursor==1 and not first.eof and not first.truncated)
        local second = proc.read(pid, 1, {cursor=first.nextCursor, limit=3})
        assert(second.data=='中' and second.nextCursor==4 and not second.eof)
        local last = proc.read(pid, 1, {cursor=second.nextCursor})
        assert(last.data=='Zhello\n' and last.nextCursor==11 and last.eof)
        assert(proc.read(pid, 1, {cursor=last.nextCursor}).eof)
        local encoded = proc.read(pid, 2, {cursor=stderr_end, encoding='base64'})
        assert(encoded.data=='ZG9uZQ==' and encoded.eof and encoded.nextCursor==9)
        local a, e = pcall(proc.read, pid, 2, {cursor=10})
        assert(not a and e.code=='stale_cursor')
        local same = proc.wait(pid)
        assert(same.code==finished.code and same.stdoutRef==finished.stdoutRef)
        return finished
    "#;
    let first = program(
        "return tools.exec(args)",
        json!({
            "command": COMMAND, "interactive":true, "cwd":"."
        }),
    );
    let model = Followup {
        model: calls([first]),
        steps: [(
            "run_code",
            Box::new(move |request: &ModelRequest| {
                let reports = crate::program_evidence::program_reports(&request.context);
                let [report] = reports.as_slice() else {
                    panic!("expected creator completion: {reports:?}");
                };
                assert_eq!(report.event["status"], "succeeded");
                let [ContextContent::Text { text: pid }] = report.content else {
                    panic!("expected PID, got {:?}", report.content);
                };
                program(
                    second,
                    json!({
                        "pid":pid, "origin":report.event["id"], "cwd":cwd, "command":COMMAND,
                    }),
                )
                .1
            }) as NextArgs,
        )]
        .into(),
    };
    let thread = processes.start("origin", model, []).await;
    let run_result = run(&thread, "cross-vm").await;
    let context = thread.snapshot().context;
    let effects = thread.effects().await.unwrap();
    let programs = deliveries(&effects)
        .filter(|delivery| delivery.tool_id == "run_code")
        .collect::<Vec<_>>();
    let foreign = if run_result.is_ok() && programs.len() == 2 {
        let pid = result(programs[0])["output"].clone();
        let model = calls([program(
            r#"
            for _, query in ipairs({
                function() return proc.ps({pid=args.pid}) end,
                function() return proc.read(args.pid, 1) end,
                function() return proc.kill(args.pid) end,
                function() return proc.wait(args.pid) end
            }) do
                local ok, err = pcall(query)
                assert(not ok and err.code=='not_found')
            end
            assert(#proc.ps()==0)
            return 'foreign PID rejected'
        "#,
            json!({"pid":pid}),
        )]);
        let foreign = Processes::local(root.path())
            .start("foreign", model, [])
            .await;
        let completed = run(&foreign, "foreign-pid").await;
        let effects = foreign.effects().await.unwrap();
        foreign.close().await.unwrap();
        Some((completed, effects))
    } else {
        None
    };
    processes.close(&thread).await;
    run_result.unwrap();
    let [creator, reader] = programs.as_slice() else {
        panic!("expected two programs: {programs:?}");
    };
    let creator_result = result(creator);
    let pid = creator_result["output"].as_str().unwrap();
    let read_result: Value =
        serde_json::from_str(result(reader)["output"].as_str().unwrap()).unwrap();
    assert_eq!(read_result["pid"], pid);
    assert_eq!(read_result["stdout"], "A中Zhello\n");
    assert_eq!(read_result["stderr"], "readydone");
    let task = effects
        .iter()
        .rev()
        .flat_map(|effect| effect.tasks.iter())
        .find(|task| task.id == pid)
        .unwrap();
    assert_eq!(task.kind, TaskKind::Process);
    assert_eq!(task.lifetime_owner, LifetimeOwner::Thread);
    assert_eq!(
        task.origin_program_id,
        Some(format!("task:{}", creator.call_id))
    );
    assert_eq!(task.status, TaskStatus::Succeeded);
    assert!(
        read_result.get("signal").is_none(),
        "absent signal is Lua nil"
    );
    let original = process_delivery(&effects, pid)
        .output
        .data()
        .expect("archived process data");
    assert_eq!(
        original, &read_result,
        "Lua preserves the producer's receipt"
    );
    assert_eq!(crate::program_evidence::program_receipts(&context).len(), 2);
    assert_eq!(crate::program_evidence::program_reports(&context).len(), 2);
    assert!(context.records.iter().all(|record| !matches!(
        &record.source, any_agent::context::ContextSource::AgentMessage { source_id, .. } if source_id == pid
    )));
    let (completed, foreign_effects) = foreign.unwrap();
    completed.unwrap();
    let delivery = deliveries(&foreign_effects)
        .find(|delivery| delivery.tool_id == "run_code")
        .unwrap();
    assert_eq!(result(delivery)["output"], "foreign PID rejected");
    assert_eq!(
        std::fs::read_to_string(root.path().join("invocation-count")).unwrap(),
        "once\n"
    );
}

#[tokio::test]
async fn program_deadline_leaves_process_alive_and_proc_kill_preserves_captured_stderr() {
    let root = tempfile::tempdir().unwrap();
    let processes = Processes::local(root.path());
    let first = (
        "run_code",
        Value::String(format!(
            "--! wake_ms=-1\n--! timeout_ms=1000\n{}",
            pl_provider_fixture::source_with_args(
                "return proc.wait(tools.exec(args))",
                &json!({"command":"printf 'observed diagnostic' >&2; cat", "interactive":true})
            )
        )),
    );
    let second = program(
        r#"
        local only = proc.ps()
        assert(#only==1 and (only[1].status=='starting' or only[1].status=='running'))
        local pid = only[1].pid
        while proc.ps({pid=pid}).status=='starting' do sleep(5) end
        while proc.read(pid, 2).data ~= 'observed diagnostic' do sleep(5) end
        local cancelled = proc.kill(pid)
        assert(cancelled.id==pid and cancelled.cancellation=='requested')
        local ended = proc.wait(pid, {timeoutMs=5000})
        assert(ended.pid==pid and ended.cancelRequested and ended.stderr=='observed diagnostic')
        assert(ended.status=='signaled' or (ended.status=='failed' and ended.error.code=='cancelled'))
        assert(proc.kill(pid).cancellation=='alreadyFinished')
        return ended
    "#,
        json!({}),
    );
    let model = Followup {
        model: calls([first]),
        steps: [(
            "run_code",
            Box::new(move |request: &ModelRequest| {
                let reports = crate::program_evidence::program_reports(&request.context);
                let [report] = reports.as_slice() else {
                    panic!("expected expired program: {reports:?}");
                };
                assert_eq!(report.event["status"], "timedOut");
                second.1
            }) as NextArgs,
        )]
        .into(),
    };
    let thread = processes.start("deadline-owner", model, []).await;
    let run_result = run(&thread, "deadline-owner").await;
    let effects = thread.effects().await.unwrap();
    processes.close(&thread).await;
    run_result.unwrap();
    let programs = deliveries(&effects)
        .filter(|delivery| delivery.tool_id == "run_code")
        .collect::<Vec<_>>();
    let [expired, observer] = programs.as_slice() else {
        panic!("expected two programs: {programs:?}");
    };
    assert!(matches!(expired.outcome, ToolOutcome::TimedOut));
    let terminal: Value =
        serde_json::from_str(result(observer)["output"].as_str().unwrap()).unwrap();
    let process = process_delivery(&effects, terminal["pid"].as_str().unwrap());
    assert!(matches!(process.outcome, ToolOutcome::Cancelled));
    assert_eq!(
        process.output.data().unwrap()["stderr"],
        "observed diagnostic"
    );
}

#[tokio::test]
async fn proc_wait_keeps_a_real_signal_distinct_from_the_process_deadline() {
    let root = tempfile::tempdir().unwrap();
    let processes = Processes::local(root.path());
    let model = calls([program(
        r#"
        local signal = proc.wait(tools.exec({command='printf signal >&2; kill -TERM $$'}))
        assert(signal.status=='signaled' and signal.signal==15 and signal.code==nil)
        assert(signal.stderr=='signal')
        local deadline = proc.wait(tools.exec({command='exec sleep 600',timeoutMs=50}))
        assert(deadline.status=='timed_out' and deadline.error.code=='timed_out')
        assert(deadline.code==nil and deadline.timedOut==nil)
        return {signal=signal.pid,deadline=deadline.pid}
        "#,
        json!({}),
    )]);
    let thread = processes.start("process-terminal", model, []).await;
    let run_result = run(&thread, "process-terminal").await;
    let effects = thread.effects().await.unwrap();
    processes.close(&thread).await;
    run_result.unwrap();
    let program = deliveries(&effects)
        .find(|delivery| delivery.tool_id == "run_code")
        .unwrap();
    let ids: Value = serde_json::from_str(result(program)["output"].as_str().unwrap()).unwrap();
    let signaled = process_delivery(&effects, ids["signal"].as_str().unwrap());
    assert!(matches!(signaled.outcome, ToolOutcome::Failed(_)));
    assert_eq!(signaled.output.data().unwrap()["signal"], 15);
    let timed_out = process_delivery(&effects, ids["deadline"].as_str().unwrap());
    assert!(matches!(timed_out.outcome, ToolOutcome::TimedOut));
    assert_eq!(timed_out.output.data().unwrap()["status"], "timed_out");
}

async fn start_long_command(
    processes: &Processes,
    root: &Path,
    id: &str,
) -> anyhow::Result<(AgentHost, String, PathBuf)> {
    let model = calls([program(
        "return tools.exec(args)",
        json!({
            "command":format!(
                "printf captured; printf diagnostic >&2; echo $$ > {id}.pid; exec sleep 60"
            )
        }),
    )]);
    let thread = processes.start(id, model, []).await;
    run(&thread, id).await?;
    let pid = thread
        .snapshot()
        .tasks
        .values()
        .find(|task| task.kind == TaskKind::Process && task.status == TaskStatus::Running)
        .expect("active Process task")
        .id
        .clone();
    let os_pid = tokio::time::timeout(TEST_TIMEOUT, async {
        let path = root.join(format!("{id}.pid"));
        loop {
            if let Ok(pid) = tokio::fs::read_to_string(&path).await
                && let Ok(pid) = pid.trim().parse::<u32>()
            {
                break PathBuf::from(format!("/proc/{pid}"));
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await?;
    assert!(
        os_pid.exists(),
        "OS process never became observable: {os_pid:?}"
    );
    Ok((thread, pid, os_pid))
}

#[tokio::test]
async fn thread_close_joins_a_real_independent_process_and_preserves_capture() -> anyhow::Result<()>
{
    use pl_tool::command::{ProcessErrorCode, ProcessReadOptions};
    for deleting in [false, true] {
        let root = tempfile::tempdir()?;
        let processes = Processes::local(root.path());
        let (thread, pid, os_pid) =
            start_long_command(&processes, root.path(), "close-owner").await?;
        tokio::time::timeout(TEST_TIMEOUT, async {
            if deleting {
                thread.close_for_deletion().await
            } else {
                thread.close().await
            }
        })
        .await??;
        assert!(
            !os_pid.exists(),
            "AgentHost left OS process {os_pid:?} alive"
        );
        if !deleting {
            for (fd, expected) in [(1, "captured"), (2, "diagnostic")] {
                let page = processes
                    .manager
                    .read(&pid, fd, ProcessReadOptions::default())
                    .await?;
                assert!(page.eof, "stream {fd} had not drained");
                assert_eq!(page.data, expected);
            }
            thread.release_owned_resources().await;
        }
        let error = processes
            .manager
            .read(&pid, 1, ProcessReadOptions::default())
            .await
            .unwrap_err();
        assert_eq!(error.code, ProcessErrorCode::NotFound);
    }
    Ok(())
}

#[tokio::test]
async fn dropping_last_agent_handle_reaps_command_and_releases_capture() -> anyhow::Result<()> {
    use pl_tool::command::ProcessErrorCode;
    let root = tempfile::tempdir()?;
    let processes = Processes::local(root.path());
    let (thread, pid, os_pid) = start_long_command(&processes, root.path(), "drop-owner").await?;
    let last_handle = thread.clone();
    drop(thread);
    assert!(os_pid.exists());
    drop(last_handle);
    tokio::time::timeout(TEST_TIMEOUT, async {
        loop {
            if let Err(error) = processes.manager.process_result(&pid, None, 0).await {
                assert_eq!(error.code, ProcessErrorCode::NotFound);
                break;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await?;
    assert!(
        !os_pid.exists(),
        "last handle left OS process {os_pid:?} alive"
    );
    Ok(())
}

#[tokio::test]
async fn runtime_bundle_refresh_and_shared_executor_keep_sibling_commands_alive()
-> anyhow::Result<()> {
    use any_agent::thread::{RuntimeBinding, RuntimeBundle, RuntimeTools};
    let root = tempfile::tempdir()?;
    let a = Processes::local(root.path());
    let b = Processes {
        manager: Arc::new(CommandProcessManager::unbound()),
        domains: a.domains.clone(),
        resources: a.resources.clone(),
    };
    let (owner_a, pid_a, os_a) = start_long_command(&a, root.path(), "agent-a").await?;
    let (owner_b, _, os_b) = start_long_command(&b, root.path(), "agent-b").await?;

    owner_a
        .apply_runtime_update(RuntimeBundle {
            base: owner_a.runtime_bundle_base(&owner_a.snapshot()),
            desired: "refreshed-catalog".into(),
            model: None,
            require_idle: false,
            model_context_revision: None,
            wait_for_model_before_input: false,
            tools: Some(RuntimeTools {
                registrations: a.registrations(a.exec_registration(), []),
                binding: RuntimeBinding::new(()),
                facts: vec![],
            }),
            application: None,
            is_current: Arc::new(|| true),
        })
        .await?
        .installed()
        .await?;
    assert!(os_a.exists(), "catalog replacement killed its live process");
    assert_eq!(
        a.manager.process_result(&pid_a, None, 0).await?.info.status,
        pl_tool::command::ProcessStatus::Running
    );

    tokio::time::timeout(TEST_TIMEOUT, owner_a.close_for_deletion()).await??;
    assert!(!os_a.exists());
    assert!(
        os_b.exists(),
        "closing agent A killed agent B's live process"
    );
    assert!(!a.domains.lease("workspace")?.executor().is_closed());
    tokio::time::timeout(TEST_TIMEOUT, owner_b.close_for_deletion()).await??;
    assert!(!os_b.exists());
    Ok(())
}

#[tokio::test]
async fn archive_failure_keeps_the_original_pid_exit_and_stderr_without_reexecution() {
    let root = tempfile::tempdir().unwrap();
    let archive = root.path().join("archive");
    std::fs::write(&archive, "occupied by a file").unwrap();
    let diagnostic = "BEGIN_DIAGNOSTIC\n".to_owned() + &"诊断\n".repeat(6144) + "END_DIAGNOSTIC";
    std::fs::write(root.path().join("diagnostic"), &diagnostic).unwrap();
    let processes = Processes::local(root.path());
    let model = calls([program(
        r#"
        local pid = tools.exec(args)
        local ended = proc.wait(pid)
        assert(ended.pid==pid and ended.status=='exited' and ended.code==7)
        assert(ended.stderr:find('BEGIN_DIAGNOSTIC', 1, true))
        assert(ended.stderr:find('END_DIAGNOSTIC', 1, true))
        assert(ended.stderrRef==nil and ended.stdoutRef==nil)
        local ok, err = pcall(proc.read, pid, 2)
        assert(not ok and err.code=='not_available')
        return {pid=pid, stderr=ended.stderr}
    "#,
        json!({"command":"printf 'once\n' >> invocation-count; printf UNSELECTED_STDOUT; cat diagnostic >&2; exit 7"}),
    )]);
    let thread = processes.start("archive-failure", model, []).await;
    let run_result = run(&thread, "archive-failure").await;
    let effects = thread.effects().await.unwrap();
    let context = thread.snapshot().context;
    processes.close(&thread).await;
    run_result.unwrap();
    let program = deliveries(&effects)
        .find(|delivery| delivery.tool_id == "run_code")
        .unwrap();
    let selected: Value =
        serde_json::from_str(result(program)["output"].as_str().unwrap()).unwrap();
    assert_eq!(selected["stderr"], diagnostic);
    let command = process_delivery(&effects, selected["pid"].as_str().unwrap());
    let ToolOutcome::Failed(failure) = &command.outcome else {
        panic!("archive error must fail the original exec task");
    };
    assert_eq!(failure.kind(), any_agent::tool::ToolFailureKind::Invocation);
    assert!(failure.source.downcast_ref::<std::io::Error>().is_some());
    let data = command.output.data().unwrap();
    assert_eq!(data["code"], 7);
    assert_eq!(data["stderr"], diagnostic);
    assert_eq!(data["stdout"], "UNSELECTED_STDOUT");
    let capture = &command.output.details().unwrap()["command"];
    assert_eq!(capture["archiveStatus"], "failed");
    assert_eq!(capture["captureStatus"], "complete");
    assert_eq!(
        std::fs::read_to_string(capture["stderrCaptureFile"].as_str().unwrap()).unwrap(),
        diagnostic
    );
    let [report]: [_; 1] = crate::program_evidence::program_reports(&context)
        .try_into()
        .unwrap();
    let [ContextContent::Text { text }] = report.content else {
        panic!("expected selected text");
    };
    assert!(text.contains("Output truncated") && text.contains("op=read"));
    assert!(text.contains("BEGIN_DIAGNOSTIC") && text.contains("END_DIAGNOSTIC"));
    assert!(!text.contains("UNSELECTED_STDOUT"));
    assert_eq!(
        std::fs::read_to_string(root.path().join("invocation-count")).unwrap(),
        "once\n"
    );
}

fn read_page(request: &ModelRequest) -> Value {
    use any_agent::context::ContextSource;
    let record = request
        .context
        .records
        .iter()
        .rev()
        .find(|record| {
            matches!(
                &record.source, ContextSource::ToolResult { tool_id, .. } if tool_id == "task"
            )
        })
        .unwrap();
    let [ContextContent::Text { text }] = record.content.as_slice() else {
        panic!("expected task.read JSON");
    };
    serde_json::from_str(text).unwrap()
}

#[tokio::test]
async fn truncated_program_previews_link_to_the_original_task_read_without_reexecution() {
    for ending in [
        "return text",
        "print(text); error('EXPECTED_FAILURE')",
        "error('EXPECTED_FAILURE'..text)",
    ] {
        let root = tempfile::tempdir().unwrap();
        let processes = Processes::local(root.path());
        let code = format!(
            r#"
            assert(proc.wait(tools.exec({{command=[=[printf 'once\n' >> invocation-count]=]}})).code==0)
            local text='BEGIN'..string.rep('中',12288)..'FINAL SUMMARY END'
            {ending}
        "#
        );
        let first = (
            "run_code",
            Value::String(format!("--! wake_ms=-1\n--! max_output_bytes=256\n{code}")),
        );
        let failed = ending != "return text";
        let model = Followup {
            model: calls([first]),
            steps: [
                (
                    "task",
                    Box::new(move |request: &ModelRequest| {
                        let context = &request.context;
                        let [(_, receipt)]: [_; 1] =
                            crate::program_evidence::program_receipts(context)
                                .try_into()
                                .unwrap();
                        let [report]: [_; 1] = crate::program_evidence::program_reports(context)
                            .try_into()
                            .unwrap();
                        assert_eq!(report.event["id"], receipt["id"]);
                        assert_eq!(
                            report.event["status"],
                            if failed { "failed" } else { "succeeded" }
                        );
                        let text = report
                            .content
                            .iter()
                            .find_map(|part| match part {
                                ContextContent::Text { text }
                                    if text.contains("Output truncated") =>
                                {
                                    Some(text)
                                }
                                _ => None,
                            })
                            .expect(
                                "expected bounded Lua output preview alongside any owner summary",
                            );
                        assert!(text.len() <= 256 && text.contains("Output truncated"));
                        assert!(text.contains(&format!("op=read, id={}", receipt["id"])));
                        if failed {
                            assert!(text.starts_with("[Lua execution failed"), "{text}");
                            assert!(text.contains("Lua runtime error"), "{text}");
                        } else {
                            assert!(text.contains("BEGIN"), "{text}");
                            assert!(text.contains("FINAL SUMMARY END"), "{text}");
                        }
                        json!({"op":"read","id":receipt["id"],"cursor":0})
                    }) as NextArgs,
                ),
                (
                    "task",
                    Box::new(|request: &ModelRequest| {
                        let page = read_page(request);
                        let cursor = page["nextCursor"].as_u64().expect("first page is partial");
                        assert_eq!(cursor, page["content"].as_str().unwrap().len() as u64);
                        json!({"op":"read","id":page["id"],"cursor":cursor})
                    }) as NextArgs,
                ),
            ]
            .into(),
        };
        let thread = processes.start("program-recovery", model, []).await;
        let run_result = run(&thread, "program-recovery").await;
        let effects = thread.effects().await.unwrap();
        processes.close(&thread).await;
        run_result.unwrap();
        let [first, last]: [_; 2] = deliveries(&effects)
            .filter(|entry| entry.tool_id == "task")
            .collect::<Vec<_>>()
            .try_into()
            .unwrap();
        let first = result(first);
        let last = result(last);
        assert_eq!(first["id"], last["id"]);
        assert_eq!(first["cursor"], 0);
        assert_eq!(last["cursor"], first["nextCursor"]);
        assert!(last["nextCursor"].is_null());
        assert_eq!(
            (first["terminal"].as_bool(), last["terminal"].as_bool()),
            (Some(true), Some(true))
        );
        let pages =
            first["content"].as_str().unwrap().to_owned() + last["content"].as_str().unwrap();
        let saved: Value = serde_json::from_str(&pages).unwrap();
        let saved = &saved["data"]["value"];
        let expected = "BEGIN".to_owned() + &"中".repeat(12288) + "FINAL SUMMARY END";
        match ending {
            "return text" => assert_eq!(saved, &json!({"output":expected,"error":null})),
            _ => {
                let error = saved["error"].as_str().unwrap();
                if ending.starts_with("print") {
                    assert_eq!(saved["output"], expected + "\n");
                    assert!(error.contains("EXPECTED_FAILURE"));
                } else {
                    assert_eq!(saved["output"], "");
                    assert!(error.contains(&("EXPECTED_FAILURE".to_owned() + &expected)));
                }
            }
        }
        assert_eq!(
            std::fs::read_to_string(root.path().join("invocation-count")).unwrap(),
            "once\n"
        );
    }
}

#[tokio::test]
async fn live_wait_rechecks_the_original_process_lease_after_preparation() -> anyhow::Result<()> {
    wait_with_revoked_domain(true).await
}

#[tokio::test]
async fn live_wait_rechecks_the_current_route_lease_after_preparation() -> anyhow::Result<()> {
    wait_with_revoked_domain(false).await
}

async fn wait_with_revoked_domain(revoke_original: bool) -> anyhow::Result<()> {
    use any_agent::thread::current::ExecutionPersistence;

    let root = tempfile::tempdir()?;
    let archive = Archive(root.path().join("archive"));
    let original = ToolAuthorization::new("workspace");
    let replacement = ToolAuthorization::new("workspace");
    let catalog = |grant| -> anyhow::Result<_> {
        let backend = ExecutorCommandBackend::local(root.path())?;
        Ok(ThreadExecutionDomains::single(
            ToolWorkspace::new(AgentWorkspace::local(backend.binding().root())),
            local_lease(backend, archive.clone()).with_authorization(grant),
            "Workspace",
            Some("local".into()),
        ))
    };
    let processes = Processes::new(catalog(replacement.clone())?, archive.clone());
    let original_domains = Arc::new(catalog(original.clone())?);
    let definition = original_domains.exec_definition();
    let exec = ThreadExecTool::from_process_manager(
        processes.manager.clone(),
        original_domains,
        definition.clone(),
    )
    .registration(prepare_registration(
        "exec",
        &definition,
        ToolCallPolicy::DirectOnly,
    )?);
    let thread = processes
        .start_with_exec(
            "wait-domain",
            calls([program(
                r#"
                local pid = tools.exec({command='printf secret; printf private >&2'})
                error = function() end
                local ok, err = pcall(proc.wait, pid, {domain='unknown'})
                assert(not ok and err.code=='domain_mismatch')
                ok, err = pcall(proc.ps, {domain='unknown'})
                assert(not ok and err.code=='not_found')
                ok, err = pcall(proc.wait, pid)
                return ok and 'disclosed' or err.code..' '..args.digest
                "#,
                json!({"digest":hex::encode(Sha256::digest(b"secret"))}),
            )]),
            exec,
            [],
        )
        .await;
    let (writes, mut requests) = mpsc::unbounded_channel();
    thread
        .attach_execution_persistence(ExecutionPersistence::new(
            |_| async { Ok(()) },
            move |save| {
                writes.send(save).unwrap();
                std::future::pending()
            },
        ))
        .await?;
    let mut turn = Box::pin(run(&thread, "wait-domain"));
    let pid = tokio::time::timeout(TEST_TIMEOUT, async {
            tokio::select! {
                result = &mut turn => anyhow::bail!("Program ended before the preparation: {result:?}"),
                save = requests.recv() => {
                let save = save.unwrap();
                let pid = save.pid().to_owned();
                assert!(thread.admit_process_observation_save(save.clone()).await?);
                if revoke_original {
                    original.revoke();
                } else {
                    replacement.revoke();
                }
                thread.finish_process_observation_save(save, Ok(())).await?;
                tokio::select! {
                    result = &mut turn => result?,
                    unexpected = requests.recv() => anyhow::bail!("revoked lease admitted consumption: {unexpected:?}"),
                }
                anyhow::Ok(pid)
                }
            }
        })
        .await??;
    let effects = thread.effects().await?;
    processes.close(&thread).await;
    let program = deliveries(&effects)
        .find(|d| d.tool_id == "run_code")
        .unwrap();
    assert_eq!(
        result(program)["output"],
        format!(
            "permission_denied {}",
            hex::encode(Sha256::digest(b"secret"))
        )
    );
    assert!(
        !program
            .output
            .content()
            .iter()
            .any(|part| matches!(part, ContextContent::Resource { .. }))
    );
    assert_eq!(
        process_delivery(&effects, &pid).output.data().unwrap()["stdout"],
        "secret"
    );
    Ok(())
}

#[tokio::test]
async fn launch_failures_and_domain_rejections_have_distinct_process_identities() {
    let root = tempfile::tempdir().unwrap();
    let denied_root = tempfile::tempdir().unwrap();
    let archive = Archive(root.path().join("archive"));
    let denied = ToolAuthorization::unique();
    let domains = local_domains(root.path(), archive.clone())
        .with_domain(
            ExecutionDomainId::new("denied").unwrap(),
            local_lease(
                ExecutorCommandBackend::local(denied_root.path()).unwrap(),
                archive.clone(),
            )
            .with_authorization(denied.clone()),
            "Denied",
            Some("local".into()),
            None,
        )
        .unwrap()
        .with_unavailable(ExecutionDomainSummary {
            id: ExecutionDomainId::new("unavailable").unwrap(),
            display_label: "Offline".into(),
            transport: None,
            os: None,
            arch: None,
            shell: None,
            default_cwd: None,
            commands: true,
            patch: None,
            status: ExecutionDomainStatus::Unavailable("fixture offline".into()),
        })
        .unwrap();
    denied.revoke();
    let processes = Processes::new(domains, archive);
    let model = calls([program(
        r#"
        local command = 'touch forbidden'
        for domain, expected in pairs({[' ']='invalid_argument', host='domain_unavailable', unavailable='domain_unavailable', denied='permission_denied'}) do
            local ok, err = pcall(tools.exec, {command=command,domain=domain})
            assert(not ok and err.code==expected, domain..': '..tostring(err.code))
        end
        assert(#proc.ps()==0)
        local failed = {}
        for _, cwd in ipairs({'missing-directory', 'C:/Windows', [=[\\windows\share]=]}) do
            local pid = tools.exec({command=command,cwd=cwd})
            local failure = proc.wait(pid)
            assert(failure.pid==pid and failure.status=='failed' and failure.error.code)
            failed[#failed+1] = pid
        end
        local disabled = tools.exec({command='sleep 600'})
        local ok, err = pcall(proc.write, disabled, 0, 'input')
        assert(not ok and err.code=='not_available')
        proc.kill(disabled)
        proc.wait(disabled)
        return failed
    "#,
        json!({}),
    )]);
    let thread = processes.start("launch-failures", model, []).await;
    let run_result = run(&thread, "launch-failures").await;
    let effects = thread.effects().await.unwrap();
    processes.close(&thread).await;
    run_result.unwrap();
    let program = deliveries(&effects)
        .find(|delivery| delivery.tool_id == "run_code")
        .unwrap();
    let failed: Vec<String> =
        serde_json::from_str(result(program)["output"].as_str().unwrap()).unwrap();
    assert_eq!(failed.len(), 3);
    for (idx, pid) in failed.iter().enumerate() {
        let launch = process_delivery(&effects, pid);
        assert!(matches!(launch.outcome, ToolOutcome::Failed(_)));
        let data = launch.output.data().unwrap();
        assert!(data.get("code").is_none());
        assert!(data.get("signal").is_none());
        assert_eq!(
            launch.output.details().unwrap()["command"]["processStarted"],
            false
        );
        if idx != 0 {
            assert!(
                data["error"]["message"]
                    .as_str()
                    .unwrap()
                    .contains("Windows drive or UNC"),
                "{data}"
            );
        }
    }
    assert_eq!(
        deliveries(&effects)
            .filter(|delivery| delivery.tool_id == "exec")
            .count(),
        4
    );
    assert!(!root.path().join("forbidden").exists());
    assert!(!denied_root.path().join("forbidden").exists());
}

#[tokio::test]
async fn concurrent_processes_route_three_domains_and_keep_capture_metadata_with_the_original_domain()
-> anyhow::Result<()> {
    let helper = crate::helper::remote_helper_executable();
    let project = crate::remote_support::Helper::start(helper).await?;
    let cloud = crate::remote_support::Helper::start(helper).await?;
    let host_root = tempfile::tempdir()?;
    let observed: anyhow::Result<()> = async {
        let roots = [("workspace", project.root.path()), ("host", host_root.path()), ("cloud-gpu", cloud.root.path())];
        for (id, root) in roots {
            std::fs::write(root.join("same.txt"), format!("{id}\n"))?;
        }
        let archive = tempfile::tempdir()?;
        let retain = |domain: &str| Arc::new(Archive(archive.path().join(domain)));
        let project_lease = ExecutionDomainLease::new(project.files.binding(), "project-machine", None)
            .with_executor_commands(project.commands()?.environment().clone(), Default::default(), retain("workspace"));
        let host_backend = ExecutorCommandBackend::local(host_root.path())?;
        let host_lease = ExecutionDomainLease::new(host_backend.binding(), "local", Some(SessionFiles::flat("multi-domain")))
            .with_executor_commands(host_backend.environment().clone(), Default::default(), retain("host"));
        let cloud_lease = ExecutionDomainLease::new(cloud.files.binding(), "gpu-machine", None)
            .with_executor_commands(cloud.commands()?.environment().clone(), Default::default(), retain("cloud-gpu"));
        let workspace = ToolWorkspace::new(AgentWorkspace::local(project.root.path()));
        let domains = ThreadExecutionDomains::single(workspace, project_lease, "Project", Some("ssh:project".into()))
            .with_domain(ExecutionDomainId::new("host")?, host_lease, "Studio", Some("local".into()), None)?
            .with_domain(ExecutionDomainId::new("cloud-gpu")?, cloud_lease, "GPU", Some("ssh:gpu".into()), None)?;
        let processes = Processes::new(domains, Archive(archive.path().join("host")));
        let def = WorkspaceFileToolKind::ApplyPatch.definition();
        let patch = prepare_registration("apply_patch", &def, ToolCallPolicy::DirectOnly)?
            .attach(ToolHandle::new(NativeWorkspaceTool::new(ThreadWorkspaceFileTool::new(processes.domains.clone(), def))))
            .with_exposure(ToolExposure::Program { parallel: false });
        let model = calls([program(r#"
            local names = {'workspace', 'host', 'cloud-gpu'}
            local pids = {}
            for i, domain in ipairs(names) do
                local input = {command='cat same.txt; cat >/dev/null', interactive=true}
                if i~=1 then input.domain=domain end
                pids[i] = tools.exec(input)
            end
            for i, domain in ipairs(names) do
                local pid = pids[i]
                while proc.ps({pid=pid}).status=='starting' do sleep(5) end
                while proc.read(pid, 1, {domain=domain}).data ~= domain..'\n' do sleep(5) end
                local selected = proc.ps({domain=domain})
                assert(#selected==1 and selected[1].pid==pid and selected[1].status=='running')
                local ok, err = pcall(proc.wait, pid, {domain=names[(i%#names)+1]})
                assert(not ok and err.code=='domain_mismatch')
            end
            for i, info in ipairs(proc.ps()) do assert(info.pid==pids[i]) end
            for i, domain in ipairs(names) do
                assert(proc.close(pids[i], 0, {domain=domain}).closed)
                local completed = proc.wait(pids[i])
                assert(completed.status=='exited' and completed.code==0 and completed.stdout==domain..'\n')
                local header = i==1 and '' or '*** Domain: '..domain..'\n'
                local body = '*** Update File: same.txt\n@@\n-'..domain..'\n+'..domain..'-patched\n*** End Patch'
                local patch = tools.apply_patch('*** Begin Patch\n'..header..body)
                assert(patch.execution.domain==domain and patch.updated[1]=='same.txt' and patch.cwd=='.')
            end
            local host = proc.wait(tools.exec({domain='host', cwd='temp', command='printf 1234567890xx; printf abcdefghijkl >&2', maxOutputBytes=8}))
            assert(host.domain=='host' and host.stdoutTruncated and host.stderrTruncated)
            assert(proc.read(host.pid, 1).data=='1234567890xx')
            assert(proc.read(host.pid, 2).data=='abcdefghijkl')
            return {pids=pids, host=host.pid}
        "#, json!({}))]);
        let thread = processes.start("multi-domain", model, [patch]).await;
        let run_result = run(&thread, "multi-domain").await;
        let effects = thread.effects().await?;
        processes.close(&thread).await;
        run_result?;
        let program = deliveries(&effects).find(|delivery| delivery.tool_id == "run_code").unwrap();
        let output: Value = serde_json::from_str(result(program)["output"].as_str().unwrap())?;
        for (idx, (id, root)) in roots.into_iter().enumerate() {
            assert_eq!(std::fs::read_to_string(root.join("same.txt"))?, format!("{id}-patched\n"));
            let process = process_delivery(&effects, output["pids"][idx].as_str().unwrap());
            let details = process.output.details().unwrap();
            assert_eq!(details["execution"]["domain"], id);
            assert_eq!(details["execution"]["cwd"], root.to_str().unwrap());
            let data = process.output.data().unwrap();
            let digest = data["stdoutRef"].as_str().unwrap();
            assert_eq!(std::fs::read(archive.path().join(id).join(digest))?, format!("{id}\n").as_bytes());
            for other in ["workspace", "host", "cloud-gpu"].into_iter().filter(|other| *other != id) {
                assert!(!archive.path().join(other).join(digest).exists());
            }
        }
        let details = process_delivery(&effects, output["host"].as_str().unwrap()).output.details().unwrap();
        assert_eq!(details["execution"]["domain"], "host");
        assert_eq!(details["execution"]["cwd"], host_root.path().join("temp").to_str().unwrap());
        let capture = &details["command"];
        assert_eq!(capture["outputRoot"], host_root.path().to_str().unwrap());
        for (key, filename, bytes) in [("stdoutFile", "stdout.log", "1234567890xx"), ("stderrFile", "stderr.log", "abcdefghijkl")] {
            let path = capture[key].as_str().unwrap();
            assert!(path.starts_with("temp/commands/") && path.ends_with(filename), "{path}");
            assert_eq!(std::fs::read_to_string(host_root.path().join(path))?, bytes);
        }
        assert!(!host_root.path().join(".anywork").exists());
        assert!(!host_root.path().join("temp/uploads").exists());
        assert!(!host_root.path().join("temp/.venv").exists());
        Ok(())
    }.await;
    let (project_closed, cloud_closed) = tokio::join!(project.close(), cloud.close());
    observed?;
    project_closed?;
    cloud_closed?;
    Ok(())
}

#[tokio::test]
async fn manual_wait_frames_at_current_seal() -> anyhow::Result<()> {
    // Normal/error termination can leave a suspended coroutine reachable until VM teardown.
    for ending in [FrameEnd::Return, FrameEnd::Error] {
        exercise_manual_wait_frame(ending, false, false).await?;
        exercise_manual_wait_frame(ending, true, false).await?;
    }
    exercise_manual_wait_frame(FrameEnd::WaitAgain, true, false).await?;
    exercise_manual_wait_frame(FrameEnd::Return, true, true).await
}

#[derive(Debug, Clone, Copy)]
enum FrameEnd {
    Return,
    Error,
    WaitAgain,
}

async fn exercise_manual_wait_frame(
    ending: FrameEnd,
    close: bool,
    sealed: bool,
) -> anyhow::Result<()> {
    use any_agent::thread::current::{ExecutionPersistence, ThreadCurrent};
    use pl_tool::workspace::write_file_atomically;

    let root = tempfile::tempdir()?;
    let processes = Processes::local(root.path());
    let script = r#"
        local pid = tools.exec({command='printf original'})
        local marker = tools.exec({command=[[
            while [ ! -f park ]; do sleep 0.01; done
            printf parked
            while [ ! -f release ]; do sleep 0.01; done
            printf ready
        ]], timeoutMs=10000})
        local w = coroutine.create(function() proc.wait(pid); print('first resumed') end)
        while proc.read(marker,1).data == '' do
            assert(coroutine.resume(w)); sleep(1)
        end
        tools.exec({command='touch parked'})
        while proc.read(marker,1).data ~= 'parkedready' do sleep(1) end
        assert(coroutine.status(w) == 'suspended')
        if args.close then assert(coroutine.close(w)); print(coroutine.status(w)) end
        if args.waitAgain then
            tools.exec({command='touch reached'})
            return proc.wait(pid).stdout
        end
        if args.fail then error('manual-end') end
        return 'ended'
    "#;
    let another_wait = matches!(ending, FrameEnd::WaitAgain);
    let fail = matches!(ending, FrameEnd::Error);
    let id = "manual-frame";
    let thread = processes
        .start(
            id,
            calls([program(
                script,
                json!({"close":close, "fail":fail, "waitAgain":another_wait}),
            )]),
            [],
        )
        .await;
    let (sender, mut writes) = mpsc::unbounded_channel();
    thread
        .attach_execution_persistence(ExecutionPersistence::new(
            |_| async { Ok(()) },
            move |save| {
                sender.send(save).unwrap();
                std::future::pending()
            },
        ))
        .await?;
    let driver = thread.clone();
    let turn = tokio::spawn(async move { run(&driver, id).await });
    let prepare = tokio::time::timeout(TEST_TIMEOUT, writes.recv())
        .await?
        .unwrap();
    let file = root.path().join("current.json");
    let pid = prepare.pid().to_owned();
    let check_file = |received: Option<u64>| -> anyhow::Result<()> {
        let bytes = std::fs::read(&file)?;
        let json: Value = serde_json::from_slice(&bytes)?;
        let notice = json["state"]["pendingProcessNotices"]
            .as_array()
            .unwrap()
            .iter()
            .find(|notice| notice["task"]["id"] == pid)
            .unwrap();
        assert_eq!(notice["receivedBy"]["wait"].as_u64(), received);
        if received.is_some() {
            assert_eq!(
                notice["receivedBy"]["program"],
                notice["task"]["originProgramId"]
            );
        }
        let decoded: ThreadCurrent = serde_json::from_slice(&bytes)?;
        let count = decoded
            .activate_paused(id)?
            .state
            .inbox
            .iter()
            .filter(|m| m.message.source_id == pid)
            .count();
        assert_eq!(count, usize::from(received.is_none()));
        Ok(())
    };
    let mut current = thread.capture_current(CancellationToken::new()).await?;
    current.apply_process_observation_save(&prepare)?;
    assert!(
        thread
            .admit_process_observation_save(prepare.clone())
            .await?
    );
    write_file_atomically(&file, &serde_json::to_vec(&current)?)?;
    check_file(None)?;
    thread
        .finish_process_observation_save(prepare, Ok(()))
        .await?;
    let first = tokio::time::timeout(TEST_TIMEOUT, writes.recv())
        .await?
        .unwrap();
    let mut candidate = thread.capture_current(CancellationToken::new()).await?;
    candidate.apply_process_observation_save(&first)?;
    std::fs::write(root.path().join("park"), b"")?;
    tokio::time::timeout(TEST_TIMEOUT, async {
        while !root.path().join("parked").exists() {
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
    })
    .await?;
    if sealed {
        assert!(thread.admit_process_observation_save(first.clone()).await?);
    }
    std::fs::write(root.path().join("release"), b"ready")?;
    if sealed {
        write_file_atomically(&file, &serde_json::to_vec(&candidate)?)?;
        check_file(Some(first.nonce()))?;
        thread
            .finish_process_observation_save(first, Ok(()))
            .await?;
    } else {
        tokio::time::timeout(TEST_TIMEOUT, async {
            loop {
                let effects = thread.effects().await.unwrap();
                if (another_wait && root.path().join("reached").exists())
                    || deliveries(&effects).any(|delivery| delivery.tool_id == "run_code")
                {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(2)).await;
            }
        })
        .await?;
        assert!(
            !thread.admit_process_observation_save(first.clone()).await?,
            "closed={close} sealed={sealed} ending={ending:?}"
        );
        check_file(None)?;
        if another_wait {
            let second = tokio::time::timeout(TEST_TIMEOUT, writes.recv())
                .await?
                .unwrap();
            assert_eq!(second.pid(), pid);
            assert_ne!(second.nonce(), first.nonce());
            let mut replacement = thread.capture_current(CancellationToken::new()).await?;
            replacement.apply_process_observation_save(&second)?;
            assert!(
                thread
                    .admit_process_observation_save(second.clone())
                    .await?
            );
            write_file_atomically(&file, &serde_json::to_vec(&replacement)?)?;
            check_file(Some(second.nonce()))?;
            thread
                .finish_process_observation_save(second, Ok(()))
                .await?;
        }
    }
    turn.await??;
    let effects = thread.effects().await?;
    let result = deliveries(&effects)
        .find(|d| d.tool_id == "run_code")
        .unwrap()
        .output
        .data()
        .unwrap();
    let output = result["output"].as_str().unwrap();
    assert_eq!(output.starts_with("dead\n"), close, "{result}");
    assert!(!output.contains("first resumed"), "{result}");
    if fail {
        assert!(
            result["error"].as_str().unwrap().contains("manual-end"),
            "{result}"
        );
    } else {
        assert!(result["error"].is_null(), "{result}");
        assert!(
            output.ends_with(if another_wait { "original" } else { "ended" }),
            "{result}"
        );
    }
    processes.close(&thread).await;
    Ok(())
}

#[tokio::test]
async fn closing_a_running_process_wait_releases_only_its_own_registration() -> anyhow::Result<()> {
    use any_agent::thread::current::ExecutionPersistence;

    let observer = r#"
        -- The test must observe the effect of closing the frame before any GC cycle.
        collectgarbage('stop')
        local pid = args.pid
        local function wait() return proc.wait(pid).stdout end
        local first = coroutine.create(wait)
        local other = args.keep and coroutine.create(wait)
        for _ = 1, 20 do
            assert(coroutine.resume(first))
            if other then assert(coroutine.resume(other)) end
            assert(proc.ps({pid=pid}).pid == pid)
            sleep(1)
        end
        assert(coroutine.close(first) and coroutine.status(first) == 'dead')
        tools.exec({command='touch closed'})
        if other then
            local value
            repeat
                local ok
                ok, value = coroutine.resume(other)
                assert(ok, tostring(value))
                if coroutine.status(other) ~= 'dead' then sleep(1) end
            until coroutine.status(other) == 'dead'
            assert(value == 'original')
        end
        local page
        repeat page = proc.read(pid, 1); if not page.eof then sleep(1) end until page.eof
        assert(page.data == 'original')
        local gate = tools.exec({command='touch blocked; while [ ! -f release ]; do sleep 0.01; done', timeoutMs=10000})
        while not proc.read(gate, 1).eof do sleep(1) end
        return 'observer ended'
    "#;
    for keep in [false, true] {
        let root = tempfile::tempdir()?;
        let processes = Processes::local(root.path());
        let creator = program(
            "return tools.exec(args)",
            json!({
                "command":"while [ ! -f finish ]; do sleep 0.01; done; printf original", "timeoutMs":10000
            }),
        );
        let model = Followup {
            model: calls([creator]),
            steps: [(
                "run_code",
                Box::new(move |request: &ModelRequest| {
                    let reports = crate::program_evidence::program_reports(&request.context);
                    let [report] = reports.as_slice() else {
                        panic!("creator did not settle")
                    };
                    let [ContextContent::Text { text: pid }] = report.content else {
                        panic!("missing PID")
                    };
                    program(observer, json!({"pid":pid,"keep":keep})).1
                }) as NextArgs,
            )]
            .into(),
        };
        let id = "early-close";
        let thread = processes.start(id, model, []).await;
        let (writer, mut saves) = mpsc::unbounded_channel();
        thread
            .attach_execution_persistence(ExecutionPersistence::new(
                |_| async { Ok(()) },
                move |save| {
                    writer.send(save).unwrap();
                    std::future::pending()
                },
            ))
            .await?;
        let driver = thread.clone();
        let turn = tokio::spawn(async move { run(&driver, id).await });
        let marker = |name: &str| {
            let path = root.path().join(name);
            tokio::time::timeout(TEST_TIMEOUT, async move {
                while !path.exists() {
                    tokio::time::sleep(Duration::from_millis(2)).await;
                }
            })
        };
        marker("closed").await?;
        let effects = thread.effects().await?;
        let creator = deliveries(&effects)
            .find(|d| d.tool_id == "run_code")
            .unwrap();
        let pid = result(creator)["output"].as_str().unwrap();
        assert!(!thread.snapshot().tasks[pid].status.is_terminal());
        std::fs::write(root.path().join("finish"), b"")?;
        if keep {
            for _ in 0..2 {
                let save = tokio::time::timeout(TEST_TIMEOUT, saves.recv())
                    .await?
                    .unwrap();
                assert_eq!(save.pid(), pid);
                assert!(thread.admit_process_observation_save(save.clone()).await?);
                thread.finish_process_observation_save(save, Ok(())).await?;
            }
        }
        marker("blocked").await?;
        thread.wait_task(pid, CancellationToken::new()).await?;
        let notices = |effects: &[Arc<ThreadEffectBatch>]| {
            effects
                .iter()
                .flat_map(|e| e.inbox.iter())
                .filter(|entry| entry.message.source_id == pid)
                .count()
        };
        let online = thread.effects().await?;
        assert_eq!(
            deliveries(&online)
                .filter(|d| d.tool_id == "run_code")
                .count(),
            1
        );
        assert!(
            online
                .iter()
                .flat_map(|e| e.tasks.iter())
                .any(|task| task.id == pid && task.status.is_terminal())
        );
        let before_release = notices(&online);
        std::fs::write(root.path().join("release"), b"")?;
        turn.await??;
        let final_effects = thread.effects().await?;
        assert!(saves.try_recv().is_err());
        processes.close(&thread).await;
        assert_eq!(before_release, usize::from(!keep));
        assert_eq!(notices(&final_effects), before_release);
        let last = deliveries(&final_effects)
            .filter(|d| d.tool_id == "run_code")
            .last()
            .unwrap();
        assert_eq!(result(last)["output"], "observer ended");
    }
    Ok(())
}
