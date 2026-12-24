use super::*;
use crate::{McpEffectiveSource, McpExecutionLocation};
use pl_tool::mcp::McpConnector;
use pl_tool::mcp::config::{
    EffectiveMcpServerConfig, McpExecutionContext, McpServerConfig, McpServerMutationPolicy,
    McpServerSourceKind, McpServerStatusKind, McpServerTransport,
};

/// Supplies a failed join handle at the watcher's existing task boundary.
pub(crate) async fn install_failed_watcher(
    owner: &ThreadMcpOwner,
    message: &'static str,
) -> Result<()> {
    let previous = owner.watcher.lock().unwrap().take();
    if let Some(previous) = previous {
        previous.abort();
        if let Err(error) = previous.await
            && !error.is_cancelled()
        {
            return Err(error.into());
        }
    }
    let failed = tokio::spawn(async move { panic!("{message}") });
    tokio::time::timeout(std::time::Duration::from_secs(2), async {
        while !failed.is_finished() {
            tokio::task::yield_now().await;
        }
    })
    .await?;
    *owner.watcher.lock().unwrap() = Some(failed);
    Ok(())
}

#[cfg(unix)]
pub(crate) async fn attach_retryable_mcp_close_failure(
    factory: &StudioThreadFactory,
    id: &str,
    scope: &Arc<crate::session::NativeResources>,
) -> Result<(McpRuntime, Arc<ThreadMcpOwner>)> {
    let binding = scope.binding().ok_or(ThreadAssemblyError::Closed)?;
    let runtime = McpRuntime::new(McpConnector::default());
    let owner = ThreadMcpOwner::new(
        OwnerMembership::native(
            id.into(),
            binding.lifetime,
            factory.mcp_index.observation(id),
        ),
        McpScope::Host,
        binding.workspace.root().to_owned(),
        None,
        runtime.handle(),
        BTreeMap::new(),
    );
    factory.mcp_index.register(&owner);
    scope.mcp.attach(&owner);
    install_failed_watcher(&owner, "LSP separation must not mask an MCP join failure").await?;
    Ok((runtime, owner))
}

pub(crate) fn sample_resolved_server(id: &str, url: &str) -> ResolvedThreadMcpServer {
    let config = McpServerConfig {
        enabled: true,
        required: false,
        transport: McpServerTransport::StreamableHttp,
        startup_mode: Default::default(),
        command: None,
        args: Vec::new(),
        env: BTreeMap::new(),
        cwd: None,
        url: Some(url.to_owned()),
        bearer_token_env_var: None,
        headers: BTreeMap::new(),
        startup_timeout_secs: Some(1),
        tool_timeout_secs: Some(1),
        enabled_tools: None,
        disabled_tools: Vec::new(),
    };
    ResolvedThreadMcpServer {
        id: id.to_owned(),
        effective_source: McpEffectiveSource::HostServer,
        execution_location: McpExecutionLocation::HostRemoteStreamableHttp,
        built_in: false,
        server: EffectiveMcpServerConfig {
            id: id.to_owned(),
            config,
            source_kind: McpServerSourceKind::User,
            source_label: "User".to_owned(),
            source_detail: None,
            status_kind: McpServerStatusKind::Enabled,
            status_message: None,
            mutation_policy: McpServerMutationPolicy::UserEditable,
            bearer_token: None,
            tool_effect: None,
            execution_context: McpExecutionContext::Host,
        },
    }
}

// Called from lifecycle's tests so the trigger is the actual early native fence, not
// request_member_mcp_shutdown or execute_shutdown invoked directly by the fixture.
pub(crate) async fn exercise_member_mcp_exit_fence(
    runtime: &crate::studio::StudioRuntime,
    factory: &StudioThreadFactory,
    session: &crate::session::SessionRuntime,
    root: &std::path::Path,
    fail_watcher: bool,
) -> Result<()> {
    use super::super::tool_bindings::ToolBinding;
    use crate::session::session_close_tests::member;
    use crate::studio::worktree::worktree_lease::WorkspaceEndpoint;
    use pl_provider_fixture::{FixtureServer, MCP_KEY, MCP_PATH};

    let peer = FixtureServer::start(Vec::new()).await?;
    let mcp = McpRuntime::new(McpConnector::default());
    let mut server = sample_resolved_server(
        "early-close",
        &format!("http://{}{MCP_PATH}", peer.address()),
    );
    server.server.bearer_token = Some(MCP_KEY.to_owned());
    let servers = BTreeMap::from([(server.id.clone(), server)]);
    let lifetime = Arc::new(ThreadToolLifetime::default());
    let id = "early-close-member";
    let owner = ThreadMcpOwner::new(
        OwnerMembership::native(
            id.into(),
            lifetime.clone(),
            factory.mcp_index.observation(id),
        ),
        McpScope::Host,
        root.to_owned(),
        None,
        mcp.handle(),
        servers.clone(),
    );
    factory.mcp_index.register(&owner);
    owner
        .runtime
        .reconcile(
            servers
                .into_iter()
                .map(|(id, entry)| (id, entry.server))
                .collect(),
        )
        .await?;
    owner.refresh_snapshot().await;
    assert_eq!(
        owner.read_snapshot().servers[0].lifecycle,
        ThreadMcpLifecycleKind::Available
    );
    assert_eq!(
        owner.runtime.acquire_turn_lease().await?.server_ids(),
        &["early-close"]
    );

    // 该局部资源 fixture 没有产品目录，但仍显式提供同一工作区的稳定会话所有者。
    let _conversation = factory
        .services
        .store
        .conversation_store_for("early-close-project", &owner.thread_id)
        .await?;
    member(session, &owner.thread_id, None, root).await?;
    let member = session
        .observed_thread(&owner.thread_id)
        .expect("assembled member");
    let scope = session.native_resources(&member)?;
    let incarnation = Arc::new(());
    let usage = factory
        .services
        .worktrees
        .reserve_workspace(&owner.thread_id, WorkspaceEndpoint::Local)?;
    scope
        .tool_binding
        .prepare_binding(any_agent::thread::RuntimeBinding::new(ToolBinding {
            assignment: None,
            workspace_usage: usage.downgrade(),
            lifetime: lifetime.clone(),
            incarnation: incarnation.clone(),
            authorization: any_agent::tool::opaque::ToolAuthorization::unique(),
            catalog: None,
            added_skills: Default::default(),
            policy_key: String::new(),
            policies: BTreeMap::new(),
            project: WorkspaceRecord {
                id: "early-close-project".into(),
                kind: crate::WorkspaceKind::Project,
                name: "early-close-project".into(),
                path: root.to_string_lossy().into_owned(),
                ssh_alias: None,
                updated_at: 0,
            },
            workspace: ToolWorkspace::new(pl_tool::workspace::AgentWorkspace::local(root)),
            execution_facts: Vec::new(),
            workspace_unavailable: false,
            workspace_authorization: any_agent::tool::opaque::ToolAuthorization::unique(),
            remote: None,
            ssh_profile: None,
            lsp_lease: None,
            lsp_binding_id: None,
            mcp_owner: None,
        }))?;
    scope.mcp.attach(&owner);
    factory.bind_resource_scope(&owner.thread_id, &scope)?;
    if fail_watcher {
        install_failed_watcher(&owner, "member MCP watcher regression failure").await?;
    } else {
        owner.start_watcher(factory.clone());
    }

    // Hold the real MCP command boundary, not a parallel close model. Releasing it lets
    // the early MCP task advance only after session close has entered its shared run.
    let command_gate = owner.command_lock.lock().await;
    let mut updates = factory
        .subscribe_thread_mcp(owner.thread_id.clone())
        .expect("bus open");
    assert!(runtime.fence_exit_admission().await.is_empty());
    assert!(lifetime.cancellation.is_cancelled());
    let first = owner
        .shutdown
        .lock()
        .unwrap()
        .clone()
        .expect("fence starts owned stop");
    assert!(runtime.fence_exit_admission().await.is_empty());
    assert!(first.ptr_eq(owner.shutdown.lock().unwrap().as_ref().unwrap()));
    let final_close = Box::pin(session.close_session());
    drop(command_gate);

    if fail_watcher {
        // The real JoinError is retained by the original owner; an early broadcast is
        // not allowed to fabricate a successful close or silently remove the binding.
        let report = final_close.await;
        let failed = report
            .members
            .iter()
            .find(|member| member.thread_id == owner.thread_id)
            .expect("original member close report");
        assert_ne!(
            failed.close.release,
            crate::ReleaseState::Released,
            "{report:?}"
        );
        assert!(failed.errors.iter().any(|error| {
            format!("{error:?}").contains("member MCP watcher regression failure")
        }));
        let retained = first.peek().expect("final join records the real result");
        assert!(
            retained
                .as_ref()
                .unwrap_err()
                .to_string()
                .contains("join MCP watcher")
        );
        assert!(owner.runtime.health_snapshot().await.is_ok());
        assert!(
            scope
                .mcp
                .current()
                .is_some_and(|current| Arc::ptr_eq(&current, &owner))
        );
        assert!(scope.binding().is_some());
        assert!(session.observed_thread(&owner.thread_id).is_some());
        assert_eq!(session.phase(), crate::session::SessionPhase::Closing);
        // Explicit retry after the error has been observed uses the retained owner.
        let report = session.close_session().await;
        assert!(report.succeeded(), "{report:?}");
        assert!(!first.ptr_eq(owner.shutdown.lock().unwrap().as_ref().unwrap()));
    } else {
        // No completion future is polled here. Only the dropped early request can
        // advance the actual connector/service shutdown and publish its successful ACK.
        loop {
            if !owner.read_snapshot().active {
                break;
            }
            updates.changed().await?;
        }
        assert!(owner.runtime.health_snapshot().await.is_err());
        assert!(
            first.clone().await.is_ok(),
            "member MCP shutdown publishes its real completion ACK"
        );
        let closed_generation = owner.read_snapshot().generation;
        assert!(runtime.fence_exit_admission().await.is_empty());
        assert!(first.ptr_eq(owner.shutdown.lock().unwrap().as_ref().unwrap()));
        let report = final_close.await;
        assert!(report.succeeded(), "{report:?}");
        assert!(session.close_session().await.is_empty());
        assert_eq!(owner.read_snapshot().generation, closed_generation);
        assert!(matches!(first.peek(), Some(Ok(()))));
    }
    assert!(scope.mcp.current().is_none());
    assert!(scope.binding().is_none());
    assert!(!scope.has_obligations());
    assert_eq!(session.phase(), crate::session::SessionPhase::Closed);
    assert!(session.observed_thread(&owner.thread_id).is_none());
    assert!(owner.runtime.health_snapshot().await.is_err());
    peer.finish().await?;
    Ok(())
}

#[tokio::test]
async fn thread_mcp_owners_are_isolated_per_thread_and_emit_connecting_and_shutdown_states()
-> Result<()> {
    let temp = tempfile::tempdir()?;
    let connector = McpConnector::default();
    let runtime_a = McpRuntime::new(connector.clone());
    let runtime_b = McpRuntime::new(connector);

    let mut servers_a = BTreeMap::new();
    servers_a.insert(
        "srv_a".to_owned(),
        sample_resolved_server("srv_a", "http://127.0.0.1:9/mcp"),
    );
    let mut servers_b = BTreeMap::new();
    servers_b.insert(
        "srv_b".to_owned(),
        sample_resolved_server("srv_b", "http://127.0.0.1:9/mcp"),
    );

    let owner_a = standalone_mcp_owner(
        "thread-a".to_owned(),
        ProducerLifetime::native(Arc::new(ThreadToolLifetime::default())),
        McpScope::Host,
        temp.path().to_path_buf(),
        None,
        runtime_a.handle(),
        servers_a.clone(),
    );
    let owner_b = standalone_mcp_owner(
        "thread-b".to_owned(),
        ProducerLifetime::native(Arc::new(ThreadToolLifetime::default())),
        McpScope::Host,
        temp.path().to_path_buf(),
        None,
        runtime_b.handle(),
        servers_b.clone(),
    );

    // Initial snapshot starts in `Connecting` state.
    let snap_a0 = owner_a.read_snapshot();
    // An owner that never published sits on the logical observation watermark; the first
    // published frame is the next revision.
    assert_eq!(snap_a0.generation, 0);
    assert_eq!(
        snap_a0.servers[0].lifecycle,
        ThreadMcpLifecycleKind::Connecting
    );

    // Reconcile both runtimes independently.
    owner_a
        .runtime
        .reconcile(
            servers_a
                .iter()
                .map(|(k, v)| (k.clone(), v.server.clone()))
                .collect(),
        )
        .await?;
    owner_a.refresh_snapshot().await;

    owner_b
        .runtime
        .reconcile(
            servers_b
                .iter()
                .map(|(k, v)| (k.clone(), v.server.clone()))
                .collect(),
        )
        .await?;
    owner_b.refresh_snapshot().await;

    let snap_a1 = owner_a.read_snapshot();
    assert_eq!(
        snap_a1.servers[0].lifecycle,
        ThreadMcpLifecycleKind::Unavailable
    );
    let snap_b1 = owner_b.read_snapshot();
    assert_eq!(
        snap_b1.servers[0].lifecycle,
        ThreadMcpLifecycleKind::Unavailable
    );

    // Reconnecting `srv_a` on `thread-a` transitions `srv_a` to `Connecting` without touching `thread-b`.
    owner_a.publish_connecting(Some("srv_a"));
    assert_eq!(
        owner_a.read_snapshot().servers[0].lifecycle,
        ThreadMcpLifecycleKind::Connecting
    );
    assert_eq!(owner_b.read_snapshot().generation, snap_b1.generation);

    // Closing `thread-a` transitions `thread-a` through `ShuttingDown` -> `servers: []` while `thread-b` stays intact.
    owner_a.publish_shutting_down();
    assert_eq!(
        owner_a.read_snapshot().servers[0].lifecycle,
        ThreadMcpLifecycleKind::ShuttingDown
    );
    owner_a.runtime.shutdown().await?;
    owner_a.publish_closed();
    assert!(owner_a.read_snapshot().servers.is_empty());

    // `thread-b` is still alive and independent.
    assert_eq!(owner_b.read_snapshot().servers.len(), 1);
    owner_b.runtime.shutdown().await?;
    Ok(())
}

/// One incarnation of `thread_id` sharing `index`'s observation lineage, with no configured
/// server: a live member that owns zero servers.
fn index_owner(
    index: &crate::studio::thread_factory::mcp_index::ThreadMcpIndex,
    thread_id: &str,
) -> Arc<ThreadMcpOwner> {
    ThreadMcpOwner::new(
        OwnerMembership::instance(thread_id.to_owned(), index.observation(thread_id)),
        McpScope::Host,
        std::env::temp_dir(),
        None,
        McpRuntime::new(McpConnector::default()).handle(),
        BTreeMap::new(),
    )
}

/// The published frames of one logical Thread stay ordered across close and reopen, and an
/// owner with zero servers is reported as active rather than as a missing owner.
#[tokio::test]
async fn published_frames_are_monotonic_across_close_and_reopen() -> Result<()> {
    let index = crate::studio::thread_factory::mcp_index::ThreadMcpIndex::default();

    let first = index_owner(&index, "reopen-frames");
    index.register(&first);
    let opened = first.read_snapshot();
    assert!(
        opened.active,
        "a live owner without configured servers is active, not a cold Thread"
    );
    assert!(opened.servers.is_empty());
    assert!(
        opened.generation > 0,
        "the first frame is newer than the baseline read before registration"
    );

    // Construct the replacement before the previous owner advances. Its construction-time
    // revision cannot become visible after the previous owner publishes later frames.
    let reopened = index_owner(&index, "reopen-frames");
    first.publish_shutting_down();
    assert!(
        first.read_snapshot().generation > opened.generation,
        "the shutdown frame is newer than the open frame"
    );
    first.publish_closed();
    let closed = first.read_snapshot();
    assert!(!closed.active, "the close frame states no owner is active");
    assert!(closed.servers.is_empty());
    assert!(closed.generation > opened.generation);

    index.remove(&first);
    let (owner, watermark) = index.owner_or_watermark("reopen-frames");
    assert!(owner.is_none());
    assert_eq!(
        watermark, closed.generation,
        "a cold read after close reports exactly the closed watermark"
    );
    drop(first);

    index.register(&reopened);
    let (current, watermark) = index.owner_or_watermark("reopen-frames");
    let reopened_snapshot = current.expect("replacement is visible").read_snapshot();
    assert_eq!(reopened_snapshot.generation, watermark);
    assert!(reopened_snapshot.active);
    assert!(
        reopened_snapshot.generation > closed.generation,
        "a same-id reopen publishes higher than the closed watermark, so a monotonic client \
         clock never drops it"
    );
    Ok(())
}

/// The installer subscribes before the first catalog build and starts from `borrow()`; a
/// catalog announced during that build must still wake its first wait.
#[tokio::test]
async fn a_catalog_announced_after_subscribing_wakes_the_first_wait() -> Result<()> {
    let index = crate::studio::thread_factory::mcp_index::ThreadMcpIndex::default();
    let owner = index_owner(&index, "catalog-window");
    // A baseline read must not mark a catalog change as seen.
    let mut changes = owner.catalog_changes();
    assert!(
        !changes.has_changed()?,
        "a fresh subscription has seen the current value"
    );

    index.register(&owner);
    let observed = *changes.borrow();
    assert!(
        changes.has_changed()?,
        "the installer's `borrow()` must not consume the announced target"
    );
    changes
        .changed()
        .await
        .expect("the announced target is ready without another publish");
    assert_eq!(*changes.borrow_and_update(), observed);
    assert!(!changes.has_changed()?);
    Ok(())
}
#[cfg(test)]
mod refresh_tests {
    //! Narrow owner/lifecycle proofs complement the real model/Thread integration test.
    use super::*;
    use crate::session::NativeResources;
    use crate::studio::StudioStore;
    use crate::test_support::storage::close_factory;
    use std::time::Duration;

    fn owner(
        factory: &StudioThreadFactory,
        resources: &Arc<NativeResources>,
        id: &str,
        scope: McpScope,
        root: &std::path::Path,
    ) -> Result<Arc<ThreadMcpOwner>> {
        factory.bind_resource_scope(id, resources)?;
        let connector = factory.services.mcp_connector.clone();
        let runtime = McpRuntime::new(connector);
        let owner = ThreadMcpOwner::new(
            OwnerMembership::native(
                id.into(),
                Arc::new(ThreadToolLifetime::default()),
                factory.mcp_index.observation(id),
            ),
            scope,
            root.into(),
            None,
            runtime.handle(),
            BTreeMap::new(),
        );
        factory.mcp_index.register(&owner);
        resources.mcp.attach(&owner);
        Ok(owner)
    }

    #[tokio::test(flavor = "current_thread")]
    async fn pause_discards_an_in_flight_snapshot_even_after_resume() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let store = StudioStore::open(temp.path().join("data/studio.sqlite")).await?;
        let fixture = close_factory(&store)?;
        let resources = Arc::new(NativeResources::default());
        let owner = owner(
            &fixture.factory,
            &resources,
            "projection-pause",
            McpScope::Host,
            temp.path(),
        )?;
        let mut updates = fixture
            .factory
            .subscribe_thread_mcp(owner.thread_id.clone())
            .expect("bus open");
        let generation = owner.read_snapshot().generation;
        let refresh = owner.update_snapshot(true);
        tokio::pin!(refresh);
        // The current-thread runtime cannot poll the MCP worker while this poll captures the
        // revision and sends its snapshot request. The reply is the real async boundary.
        assert!(
            futures::poll!(&mut refresh).is_pending(),
            "refresh must wait for its snapshot reply"
        );
        owner.pause_projection();
        owner.resume_projection();
        tokio::time::timeout(Duration::from_secs(2), refresh).await?;
        assert_eq!(owner.read_snapshot().generation, generation);
        assert!(futures::FutureExt::now_or_never(updates.changed()).is_none());

        tokio::time::timeout(Duration::from_secs(2), owner.update_snapshot(true)).await?;
        tokio::time::timeout(Duration::from_secs(2), updates.changed()).await??;
        let snapshot = owner.read_snapshot();
        assert_eq!(snapshot.thread_id, owner.thread_id);
        assert_eq!(snapshot.generation, generation + 1);
        assert_eq!(owner.read_snapshot().generation, snapshot.generation);
        fixture.factory.shutdown_scope_mcp(&resources).await?;
        Ok(())
    }

    #[tokio::test]
    async fn refresh_rejects_replaced_owner_and_cancellation_releases_command_lock() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let store = StudioStore::open(temp.path().join("data/studio.sqlite")).await?;
        let fixture = close_factory(&store)?;
        let factory = &fixture.factory;
        let resources = Arc::new(NativeResources::default());
        let old = owner(factory, &resources, "same-id", McpScope::Host, temp.path())?;
        let current = owner(factory, &resources, "same-id", McpScope::Host, temp.path())?;
        assert!(
            factory
                .refresh_mcp_for_owner(&old, CancellationToken::new())
                .await
                .is_err()
        );
        assert!(current.runtime.snapshots().await.is_empty());

        let command = current.command_lock.lock().await;
        tokio::time::timeout(
            Duration::from_secs(2),
            factory.reconcile_open_threads_for_scopes(&[McpScope::Host]),
        )
        .await?;
        let cancellation = CancellationToken::new();
        let refresh = factory.refresh_mcp_for_owner(&current, cancellation.clone());
        tokio::pin!(refresh);
        assert!(futures::poll!(&mut refresh).is_pending());
        cancellation.cancel();
        assert!(
            tokio::time::timeout(Duration::from_secs(2), &mut refresh)
                .await?
                .is_err()
        );
        drop(command);

        fixture.config.create_mcp_document(&crate::CreateMcpDocumentRequest {
        scope: McpScope::Host,
        id: "slow".into(),
        raw_toml: "schema_version = 1\nid = 'slow'\nkind = 'server'\nenabled = true\ntransport = 'stdio'\ncommand = 'python3'\nargs = ['-c', 'import time; time.sleep(60)']\nstartup_timeout_secs = 30\n".into(),
    })?;
        // Refresh now owns the lock while its accepted runtime command is pending.
        // Closing must cancel it before trying to acquire that same lock.
        let refresh = factory.refresh_mcp_for_owner(&current, CancellationToken::new());
        tokio::pin!(refresh);
        assert!(futures::poll!(&mut refresh).is_pending());
        assert!(current.command_lock.try_lock().is_err());
        let closing = current.close();
        tokio::pin!(closing);
        assert!(futures::poll!(&mut closing).is_pending());
        assert!(
            tokio::time::timeout(Duration::from_secs(2), &mut refresh)
                .await?
                .is_err()
        );
        tokio::time::timeout(Duration::from_secs(2), closing).await??;
        assert!(
            factory
                .refresh_mcp_for_owner(&current, CancellationToken::new())
                .await
                .is_err()
        );
        old.close().await?;
        Ok(())
    }

    #[tokio::test]
    async fn ssh_refresh_reloads_host_inheritance_without_commanding_unrelated_owners() -> Result<()>
    {
        use crate::config::ConfigPaths;
        let temp = tempfile::tempdir()?;
        let store = StudioStore::open(temp.path().join("data/studio.sqlite")).await?;
        let fixture = close_factory(&store)?;
        let factory = &fixture.factory;
        let ssh_scope = McpScope::Ssh {
            ssh_alias: "selected".into(),
        };
        let other_scope = McpScope::Ssh {
            ssh_alias: "other".into(),
        };
        let ssh_resources = Arc::new(NativeResources::default());
        let host_resources = Arc::new(NativeResources::default());
        let other_resources = Arc::new(NativeResources::default());
        let ssh = owner(
            factory,
            &ssh_resources,
            "ssh",
            ssh_scope.clone(),
            temp.path(),
        )?;
        let host = owner(
            factory,
            &host_resources,
            "host",
            McpScope::Host,
            temp.path(),
        )?;
        let other = owner(
            factory,
            &other_resources,
            "other",
            other_scope.clone(),
            temp.path(),
        )?;
        let before = fixture.config.mcp_catalog_snapshot(&ssh_scope)?;
        let other_before = fixture.config.mcp_catalog_snapshot(&other_scope)?;
        let host_state = host.read_snapshot();
        let other_state = other.read_snapshot();
        let paths = ConfigPaths::from_config_dir(
            store.product().paths().home().join("isolated-test-config"),
        );
        std::fs::create_dir_all(paths.mcp_host_dir())?;
        let peer = temp.path().join("peer.py");
        std::fs::write(&peer, mcp_stdio::STDIO_MCP_SCRIPT)?;
        // Host-inherited servers execute on Host even for SSH owners. No invented SSH
        // transport is necessary to prove actual connection/discovery and scope isolation.
        std::fs::write(
            paths.mcp_host_dir().join("shared.toml"),
            format!(
                "schema_version = 1\nid = 'shared'\nkind = 'server'\nenabled = true\ntransport = 'stdio'\ncommand = 'python3'\nargs = {}\nstartup_timeout_secs = 5\n[env]\nMCP_NO_RESOURCES = '1'\n",
                serde_json::to_string(&["-u".to_owned(), peer.display().to_string()])?
            ),
        )?;
        let receipt = factory
            .refresh_mcp_for_owner(&ssh, CancellationToken::new())
            .await?;
        assert!(receipt.catalog_revision > before.revision);
        assert!(
            receipt
                .state
                .servers
                .iter()
                .any(|server| server.id == "shared"
                    && server.lifecycle == ThreadMcpLifecycleKind::Available
                    && server.tool_count == Some(1)),
            "actual state: {:?}",
            receipt.state
        );
        assert!(
            receipt
                .discovery
                .servers
                .iter()
                .any(|server| server.server_id == "shared"
                    && server.status == pl_tool::mcp::McpToolRefreshStatus::Unchanged)
        );
        let selected = fixture.config.mcp_catalog_snapshot(&ssh_scope)?;
        assert!(
            selected
                .entries
                .iter()
                .any(|entry| entry.id == "shared" && entry.inherited_from_host)
        );
        assert!(
            fixture
                .config
                .mcp_catalog_snapshot(&McpScope::Host)?
                .entries
                .iter()
                .any(|entry| entry.id == "shared")
        );
        // Inherited catalogs reflect committed Host changes without commanding
        // the Host or any other Thread runtime to reconcile.
        let other_catalog = fixture.config.mcp_catalog_snapshot(&other_scope)?;
        assert_eq!(other_catalog.revision, other_before.revision + 1);
        assert!(
            other_catalog
                .entries
                .iter()
                .any(|entry| { entry.id == "shared" && entry.inherited_from_host })
        );
        assert_eq!(host.read_snapshot(), host_state);
        assert_eq!(other.read_snapshot(), other_state);

        let reconnected = factory.reconnect_thread_mcp("ssh", Some("shared")).await?;
        assert!(
            reconnected
                .servers
                .iter()
                .any(|server| server.id == "shared"
                    && server.lifecycle == ThreadMcpLifecycleKind::Available)
        );

        // Settings publications (including account/credential edits) are a different source:
        // unlike the scope-only tool refresh above, they must still schedule reconciliation.
        let settings = fixture.config.read()?;
        host.mark_settings_revision(settings.revision);
        let mut updates = host.runtime.subscribe();
        host.start_watcher(factory.clone());
        let committed = fixture.config.update(settings.revision, |desired| {
            let mut next = desired.clone();
            next.instructions.user = "Reconcile after a settings change".into();
            Ok(next)
        })?;
        assert!(committed.revision > settings.revision);
        host.request_settings_reconcile(committed.revision);
        tokio::time::timeout(Duration::from_secs(5), async {
            updates.recv().await?;
            let _command = host.command_lock.lock().await;
            anyhow::ensure!(
                host.read_snapshot()
                    .servers
                    .iter()
                    .any(|server| server.id == "shared"
                        && server.lifecycle == ThreadMcpLifecycleKind::Available)
            );
            Ok::<_, anyhow::Error>(())
        })
        .await??;
        ssh.close().await?;
        host.close().await?;
        other.close().await?;
        Ok(())
    }

    #[tokio::test]
    async fn explicit_ssh_reload_reconciles_open_owner_after_host_reverts() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let store = StudioStore::open(temp.path().join("data/studio.sqlite")).await?;
        let fixture = close_factory(&store)?;
        let factory = &fixture.factory;
        let paths = crate::config::ConfigPaths::from_config_dir(
            store.product().paths().home().join("isolated-test-config"),
        );
        let directory = paths.mcp_host_dir();
        let saved_directory = directory.with_extension("saved");
        std::fs::create_dir_all(&directory)?;
        let document = directory.join("shared.toml");
        let peer = temp.path().join("peer.py");
        std::fs::write(&peer, mcp_stdio::STDIO_MCP_SCRIPT)?;
        let original = format!(
            "schema_version = 1\nid = 'shared'\nkind = 'server'\ntransport = 'stdio'\ncommand = 'python3'\nargs = {}\nstartup_timeout_secs = 5\n[env]\nMCP_NO_RESOURCES = '1'\n",
            serde_json::to_string(&["-u".to_owned(), peer.display().to_string()])?,
        );
        std::fs::write(&document, &original)?;

        let scope = |alias: &str| McpScope::Ssh {
            ssh_alias: alias.into(),
        };
        let a = scope("a");
        let b = scope("b");
        let resources_a = Arc::new(NativeResources::default());
        let resources_b = Arc::new(NativeResources::default());
        let owner_a = owner(factory, &resources_a, "a", a.clone(), temp.path())?;
        let owner_b = owner(factory, &resources_b, "b", b.clone(), temp.path())?;
        let config = &fixture.config;
        config.reload_thread_mcp_catalog(&a)?;
        factory.reconcile_mcp_owner(&owner_a).await?;
        factory.reconcile_mcp_owner(&owner_b).await?;
        owner_b.start_watcher(factory.clone());
        let mut catalog_updates = config.watch_mcp_catalog(&b)?;

        for host_unreadable in [false, true] {
            let baseline = config.mcp_catalog_snapshot(&b)?;
            let previous = owner_b.runtime.acquire_turn_lease().await?.authorization();
            assert!(previous.is_active());
            if host_unreadable {
                std::fs::rename(&directory, &saved_directory)?;
                std::fs::write(&directory, "not a directory")?;
            } else {
                std::fs::write(&document, format!("{original}EXTERNAL_REVISION = 'H1'\n"))?;
            }
            // Thread-only reload coordinates A, but revokes B's old authority immediately.
            config.reload_thread_mcp_catalog(&a)?;
            factory.reconcile_mcp_owner(&owner_a).await?;
            assert!(!previous.is_active());
            let inherited = config.mcp_catalog_snapshot(&b)?;
            if host_unreadable {
                assert_eq!(inherited.revision, baseline.revision + 1);
                assert!(!inherited.entries.iter().any(|entry| entry.id == "shared"));
                assert!(inherited.diagnostics.iter().any(|diagnostic| {
                    diagnostic.document.scope == McpScope::Host
                        && diagnostic.code == "scope_read_error"
                }));
                assert!(catalog_updates.has_changed()?);
                std::fs::remove_file(&directory)?;
                std::fs::rename(&saved_directory, &directory)?;
            } else {
                // A private environment change revokes authority but does not
                // publish a new directory revision for an uncommanded scope.
                assert_eq!(inherited, baseline);
                assert!(!catalog_updates.has_changed()?);
                std::fs::write(&document, &original)?;
            }
            catalog_updates.borrow_and_update();
            let (catalog, affected) = config.reload_mcp_catalog(&b)?;
            assert_eq!(catalog.scope, baseline.scope);
            assert_eq!(catalog.entries, baseline.entries);
            assert_eq!(catalog.diagnostics, baseline.diagnostics);
            assert_eq!(catalog.revision, inherited.revision + 1);
            assert!(catalog_updates.has_changed()?);
            assert_eq!(*catalog_updates.borrow_and_update(), catalog.revision);
            assert_eq!(affected.as_slice(), std::slice::from_ref(&b));
            factory.reconcile_open_threads_for_scopes(&affected).await;
            // Inspect the real actor directly. This lease request cannot schedule reconciliation.
            tokio::time::timeout(Duration::from_secs(10), async {
                let mut tick = tokio::time::interval(Duration::from_millis(20));
                loop {
                    if let Ok(lease) = owner_b.runtime.acquire_turn_lease().await
                        && lease.authorization().is_active()
                        && lease.authorization() != previous
                        && lease.server_ids().iter().any(|id| id == "shared")
                    {
                        break;
                    }
                    tick.tick().await;
                }
            })
            .await?;
            assert!(!catalog_updates.has_changed()?);

            // Restore the Host scan before the next scenario so H0→failure revokes again.
            config.reload_thread_mcp_catalog(&a)?;
        }
        owner_a.close().await?;
        owner_b.close().await?;
        Ok(())
    }

    mod barrier_tests {
        //! Configuration-commit/discovery interleaving with an actual stdio peer and Thread.
        use super::{binding_host, mcp_stdio, owner};
        use crate::session::NativeResources;
        use crate::studio::StudioStore;
        use crate::test_support::storage::close_factory;
        use crate::{
            CreateMcpDocumentRequest, DeleteMcpDocumentRequest, McpScope, UpdateMcpDocumentRequest,
        };
        use any_agent::{
            model::DynModelSession,
            thread::{AgentHost, ThreadError},
            tool::opaque::ToolError,
        };
        use pl_agent_tool::Tool;
        use pl_tool::{
            binding::{ToolCallPolicy, prepare_registration},
            mcp::thread::ThreadMcpTool,
            media::{RetainedToolMedia, ToolMedia, ToolMediaHost},
        };
        use std::{sync::Arc, time::Duration};
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio_util::sync::CancellationToken;

        #[derive(Debug)]
        struct NoMedia;
        impl ToolMediaHost for NoMedia {
            async fn retain(&self, _: ToolMedia) -> Result<RetainedToolMedia, ToolError> {
                Err(ToolError::new(std::io::Error::other(
                    "the barrier peer returns text only",
                )))
            }
        }

        #[tokio::test]
        async fn late_refresh_or_reconnect_cannot_restore_a_revoked_grant() -> anyhow::Result<()> {
            use anyhow::Context;
            for disable in [false, true] {
                for reconnect in [false, true] {
                    revoked_refresh(disable, reconnect)
                        .await
                        .with_context(|| format!("disable={disable}, reconnect={reconnect}"))?;
                }
            }
            Ok(())
        }

        async fn revoked_refresh(disable: bool, reconnect: bool) -> anyhow::Result<()> {
            let temp = tempfile::tempdir()?;
            let store = StudioStore::open(temp.path().join("data/studio.sqlite")).await?;
            let fixture = close_factory(&store)?;
            let factory = fixture.factory.clone();
            let resources = Arc::new(NativeResources::default());
            let owner = owner(&factory, &resources, "barrier", McpScope::Host, temp.path())?;
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
            let flag = temp.path().join("block-list");
            let log = temp.path().join("requests.jsonl");
            let peer = temp.path().join("peer.py");
            // Extend the shared peer only with a transport barrier, not with refresh semantics.
            let script = mcp_stdio::STDIO_MCP_SCRIPT
        .replace("import json, os, signal, sys, time", "import json, os, signal, socket, sys, time")
        .replace(
            "    elif method == \"tools/list\":",
            "    elif method == \"tools/list\":\n\
             \x20       late_discovery = os.path.exists(os.environ['MCP_LIST_FLAG'])\n\
             \x20       if late_discovery:\n\
             \x20           with socket.create_connection(('127.0.0.1', int(os.environ['MCP_LIST_PORT']))) as barrier:\n\
             \x20               barrier.sendall(b'1')\n\
             \x20               barrier.recv(1)",
        )
        .replace(
            "        schema = {\"type\": \"object\", \"properties\": {}}",
            "        schema = {\"type\": \"object\", \"properties\": {}}\n\
             \x20       schema['description'] = 'late candidate' if late_discovery else 'initial'",
        );
            std::fs::write(&peer, script)?;
            let raw = format!(
                "schema_version = 1\nid = 'barrier'\nkind = 'server'\nenabled = true\n\
         transport = 'stdio'\ncommand = 'python3'\nargs = {}\n\
         startup_timeout_secs = 10\n[env]\nMCP_NO_RESOURCES = '1'\n\
         MCP_LIST_PORT = '{}'\nMCP_LIST_FLAG = {}\nMCP_REQUEST_LOG = {}\n",
                serde_json::to_string(&["-u".to_owned(), peer.display().to_string()])?,
                listener.local_addr()?.port(),
                serde_json::to_string(&flag.display().to_string())?,
                serde_json::to_string(&log.display().to_string())?,
            );
            let mut running_refresh = None;
            let mut thread: Option<AgentHost> = None;
            let result = tokio::time::timeout(Duration::from_secs(30), async {
                let (created, _) =
                    fixture
                        .config
                        .create_mcp_document(&CreateMcpDocumentRequest {
                            scope: McpScope::Host,
                            id: "barrier".into(),
                            raw_toml: raw.clone(),
                        })?;
                {
                    let _command = owner.command_lock.lock().await;
                    factory.reconcile_mcp_owner(&owner).await?;
                }
                // Keep a legitimately captured original lease for the delayed-installation proof.
                let initial = owner.runtime.acquire_turn_lease().await?;
                anyhow::ensure!(
                    initial.tools().len() == 1,
                    "actual initial state: {:?}",
                    owner.read_snapshot()
                );
                let original_authorization = initial.authorization();
                anyhow::ensure!(original_authorization.is_active());
                owner.start_watcher(factory.clone());
                std::fs::write(&flag, "block explicit tools/list")?;
                running_refresh = Some({
                    let factory = factory.clone();
                    let owner = owner.clone();
                    tokio::spawn(async move {
                        if reconnect {
                            factory
                                .reconnect_mcp_for_owner(
                                    &owner,
                                    Some("barrier"),
                                    CancellationToken::new(),
                                )
                                .await
                                .map(|(revision, _, _)| revision)
                        } else {
                            factory
                                .refresh_mcp_for_owner(&owner, CancellationToken::new())
                                .await
                                .map(|receipt| receipt.catalog_revision)
                        }
                    })
                });
                let (mut barrier, _) = listener.accept().await?;
                let mut entered = [0];
                barrier.read_exact(&mut entered).await?;
                anyhow::ensure!(entered == [b'1']);
                let before_discovery = owner.runtime.health_snapshot().await?.generation;

                // Queue directory preparation before the configuration watcher, as in the original
                // counterexample. A revoked runtime must reject this acquisition, not return empty success.
                let preparation = async {
                    let command = owner.command_lock.lock().await;
                    let lease = owner.runtime.acquire_turn_lease().await;
                    (command, lease)
                };
                tokio::pin!(preparation);
                anyhow::ensure!(
                    futures::poll!(&mut preparation).is_pending(),
                    "directory preparation did not queue behind the refresh"
                );
                let document = created.document.clone().unwrap();
                let (committed, scopes) = if disable {
                    fixture
                        .config
                        .update_mcp_document(&UpdateMcpDocumentRequest {
                            document: document.clone(),
                            expected_revision: created.revision,
                            raw_toml: raw.replace("enabled = true", "enabled = false"),
                        })?
                } else {
                    fixture
                        .config
                        .delete_mcp_document(&DeleteMcpDocumentRequest {
                            document: document.clone(),
                            expected_revision: created.revision,
                        })?
                };
                // Revocation is synchronous with the actual configuration commit, before notification.
                anyhow::ensure!(
                    !original_authorization.is_active(),
                    "commit did not revoke the captured lease"
                );
                factory.reconcile_open_threads_for_scopes(&scopes).await;
                std::fs::remove_file(&flag)?;
                barrier.write_all(b"1").await?;
                drop(barrier);
                let refresh_result = running_refresh.as_mut().unwrap().await?;
                running_refresh.take();
                let (command, late_acquisition) = preparation.await;
                anyhow::ensure!(
                    owner.runtime.health_snapshot().await?.generation == before_discovery,
                    "revoked discovery published a new runtime generation"
                );
                anyhow::ensure!(
                    late_acquisition.is_err(),
                    "a revoked current generation was exposed as a fresh lease"
                );
                drop(command);
                let superseded = match refresh_result {
                    Ok(revision) => anyhow::bail!(
                        "stale MCP command succeeded with catalogRevision={}, current={}",
                        revision,
                        committed.snapshot.revision
                    ),
                    Err(error) => error,
                };
                anyhow::ensure!(
                    superseded.to_string().contains("superseded"),
                    "unexpected refresh refusal: {superseded}"
                );

                // Observe corrective publication through runtime events; no sleep or timer-based polling.
                let mut updates = owner.runtime.subscribe();
                loop {
                    if let Ok(lease) = owner.runtime.acquire_turn_lease().await
                        && lease.authorization().is_active()
                        && lease.tools().is_empty()
                    {
                        break;
                    }
                    updates.recv().await?;
                }
                let current = factory
                    .refresh_mcp_for_owner(&owner, CancellationToken::new())
                    .await?;
                anyhow::ensure!(
                    current.catalog_revision == committed.snapshot.revision,
                    "stable refresh did not report the new configuration revision"
                );
                anyhow::ensure!(
                    current
                        .state
                        .servers
                        .iter()
                        .all(|server| server.id != "barrier")
                        && current
                            .discovery
                            .servers
                            .iter()
                            .all(|server| server.server_id != "barrier")
                );

                // Even after current empty publication, the original retained lease cannot be installed.
                // Use the real Thread registration boundary, not a direct equality comparison alone.
                let descriptor = initial.tools().first().unwrap().clone();
                let tool =
                    ThreadMcpTool::new(initial, &descriptor.exposed_name, Arc::new(NoMedia))?;
                let prepared = prepare_registration(
                    &descriptor.exposed_name,
                    tool.definition(),
                    ToolCallPolicy::DirectOnly,
                )?;
                let source = pl_provider_fixture::lua_program_source(
                    &descriptor.exposed_name,
                    &serde_json::json!({}),
                );
                thread = Some(AgentHost::start(
                    owner.thread_id.clone(),
                    DynModelSession::new(binding_host::Calls {
                        calls: [("run_code".into(), source)].into(),
                        requests: Default::default(),
                    }),
                )?);
                let current_thread = thread.as_ref().unwrap();
                let registration = current_thread
                    .register_tools(binding_host::native_tools(
                        pl_tool::lua::LuaTool::new(),
                        [tool.registration(prepared)],
                    ))
                    .await;
                if registration.is_ok() {
                    // Try the call through Lua so the peer log exposes any regranted binding.
                    let _outcome = current_thread
                        .run_turn(binding_host::turn("late-call"))
                        .await;
                }
                anyhow::ensure!(
                    matches!(registration, Err(ThreadError::ToolPermissionRevoked)),
                    "late registration was not rejected for revoked authority: {registration:?}"
                );

                // Re-enabling/deleting-and-recreating issues a valid new authority and remains usable.
                let (restored, scopes) = if disable {
                    fixture
                        .config
                        .update_mcp_document(&UpdateMcpDocumentRequest {
                            document,
                            expected_revision: committed.revision,
                            raw_toml: raw.clone(),
                        })?
                } else {
                    fixture
                        .config
                        .create_mcp_document(&CreateMcpDocumentRequest {
                            scope: McpScope::Host,
                            id: "barrier".into(),
                            raw_toml: raw.clone(),
                        })?
                };
                factory.reconcile_open_threads_for_scopes(&scopes).await;
                let restored_receipt = factory
                    .refresh_mcp_for_owner(&owner, CancellationToken::new())
                    .await?;
                anyhow::ensure!(restored_receipt.catalog_revision == restored.snapshot.revision);
                let recovered = owner.runtime.acquire_turn_lease().await?;
                anyhow::ensure!(
                    recovered.authorization().is_active() && recovered.tools().len() == 1
                );
                anyhow::ensure!(
                    !original_authorization.is_active(),
                    "restoration revived the old authority"
                );
                Ok::<_, anyhow::Error>(())
            })
            .await
            .map_err(anyhow::Error::from)
            .and_then(std::convert::identity);

            // Always join the refresh and close the Thread/runtime, including early refusal, timeout,
            // assertion failure and transport errors. Dropping the body also drops its barrier socket.
            owner.cancel_producers();
            let refresh_cleanup = if let Some(refresh) = running_refresh.take() {
                refresh.await.map(|_| ()).map_err(anyhow::Error::from)
            } else {
                Ok(())
            };
            let thread_cleanup = if let Some(thread) = thread {
                thread.close().await.map_err(anyhow::Error::from)
            } else {
                Ok(())
            };
            let owner_cleanup = owner.close().await.map_err(anyhow::Error::from);
            let calls = match std::fs::read_to_string(log) {
                Ok(log) => log
                    .lines()
                    .map(serde_json::from_str::<serde_json::Value>)
                    .collect::<Result<Vec<_>, _>>()?
                    .into_iter()
                    .filter(|request| request["method"] == "tools/call")
                    .count(),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => 0,
                Err(error) => return Err(error.into()),
            };
            anyhow::ensure!(
                calls == 0,
                "revoked configuration accepted {calls} new external calls"
            );
            if let Err(error) = result {
                return Err(error.context(format!("cleanup: refresh={refresh_cleanup:?}, thread={thread_cleanup:?}, owner={owner_cleanup:?}")));
            }
            refresh_cleanup?;
            thread_cleanup?;
            owner_cleanup?;
            Ok(())
        }
    }

    use crate::test_fixture_binding_host as binding_host;

    use crate::test_fixture_mcp_stdio as mcp_stdio;

    mod reconnect_tests {
        //! Physical-owner, cancellation and sibling-isolation proofs for the Studio command.
        use super::{binding_host, mcp_stdio, owner};
        use crate::session::NativeResources;
        use crate::studio::StudioStore;
        use crate::studio::thread_factory::mcp_reconnect_tool;
        use crate::test_support::storage::close_factory;
        use crate::{CreateMcpDocumentRequest, McpScope};
        use any_agent::{
            context::ContextContent,
            model::DynModelSession,
            thread::{AgentHost, ToolOutcome},
            tool::opaque::Registration,
        };
        use anyhow::Context;
        use std::{sync::Arc, time::Duration};
        use tokio_util::sync::CancellationToken;

        fn gated_initialize(port: u16) -> String {
            mcp_stdio::STDIO_MCP_SCRIPT
        .replace(
            "import json, os, signal, sys, time",
            "import json, os, signal, socket, sys, time",
        )
        .replace(
            "    elif method == \"initialize\":",
            &format!("    elif method == \"initialize\":\n        with socket.create_connection(('127.0.0.1', {port})) as gate:\n            gate.sendall(b'1')\n            gate.recv(1)"),
        )
        }

        async fn call_registration(
            id: &str,
            tool_id: &str,
            registration: Registration,
            raw: &str,
        ) -> anyhow::Result<String> {
            let source =
                pl_provider_fixture::lua_program_source(tool_id, &serde_json::from_str(raw)?);
            let thread = AgentHost::start(
                id.into(),
                DynModelSession::new(binding_host::Calls {
                    calls: [("run_code".into(), source)].into(),
                    requests: Default::default(),
                }),
            )?;
            let result = async {
                thread
                    .register_tools(binding_host::native_tools(
                        pl_tool::lua::LuaTool::new(),
                        [registration],
                    ))
                    .await?;
                thread
                    .run_turn(binding_host::turn("reconnect-proof"))
                    .await?;
                let effects = thread.effects().await?;
                let mut deliveries = effects
                    .iter()
                    .flat_map(|effect| effect.deliveries.iter())
                    .filter(|delivery| delivery.tool_id == tool_id);
                let delivery = deliveries
                    .next()
                    .context("original business tool delivery")?;
                anyhow::ensure!(deliveries.next().is_none(), "business call was repeated");
                match &delivery.outcome {
                    // Text-only MCP responses have no Lua data value.
                    ToolOutcome::Succeeded => Ok(delivery
                        .output
                        .content()
                        .iter()
                        .filter_map(|part| match part {
                            ContextContent::Text { text } => Some(text.as_ref()),
                            _ => None,
                        })
                        .collect::<Vec<_>>()
                        .join("\n")),
                    ToolOutcome::Failed(error) => Ok(error.to_string()),
                    outcome => anyhow::bail!("unexpected business call outcome: {outcome:?}"),
                }
            }
            .await;
            thread.close().await?;
            result
        }

        #[tokio::test]
        async fn reconnect_binding_rejects_wrong_thread_replaced_and_expired_physical_owner()
        -> anyhow::Result<()> {
            let temp = tempfile::tempdir()?;
            let store = StudioStore::open(temp.path().join("data/studio.sqlite")).await?;
            let fixture = close_factory(&store)?;
            let factory = &fixture.factory;
            let resources = Arc::new(NativeResources::default());
            let old = owner(factory, &resources, "same-id", McpScope::Host, temp.path())?;
            let registration = mcp_reconnect_tool::registration(factory.clone(), &old)?;
            let output = call_registration(
                "wrong-id",
                "reconnect_mcp",
                registration,
                r#"{"serverId":"fixture"}"#,
            )
            .await?;
            anyhow::ensure!(output.contains("different Thread"), "{output}");
            let frozen = mcp_reconnect_tool::registration(factory.clone(), &old)?;
            let current = owner(factory, &resources, "same-id", McpScope::Host, temp.path())?;
            let output = call_registration(
                "same-id",
                "reconnect_mcp",
                frozen,
                r#"{"serverId":"fixture"}"#,
            )
            .await?;
            anyhow::ensure!(output.contains("no longer active"), "{output}");
            anyhow::ensure!(current.runtime.snapshots().await.is_empty());
            let expired = mcp_reconnect_tool::registration(factory.clone(), &old)?;
            old.close().await?;
            drop(old);
            let output = call_registration(
                "same-id",
                "reconnect_mcp",
                expired,
                r#"{"serverId":"fixture"}"#,
            )
            .await?;
            anyhow::ensure!(output.contains("no longer active"), "{output}");
            current.close().await?;
            Ok(())
        }

        #[tokio::test]
        async fn reconnect_cancellation_and_close_release_the_original_owner_command_boundary()
        -> anyhow::Result<()> {
            let temp = tempfile::tempdir()?;
            let store = StudioStore::open(temp.path().join("data/studio.sqlite")).await?;
            let fixture = close_factory(&store)?;
            let factory = &fixture.factory;
            let resources = Arc::new(NativeResources::default());
            let current = owner(factory, &resources, "cancel", McpScope::Host, temp.path())?;
            let result = async {
    let command = current.command_lock.lock().await;
    let cancellation = CancellationToken::new();
    let reconnect =
        factory.reconnect_mcp_for_owner(&current, Some("fixture"), cancellation.clone());
    tokio::pin!(reconnect);
    assert!(futures::poll!(&mut reconnect).is_pending());
    cancellation.cancel();
    let error = tokio::time::timeout(Duration::from_secs(2), &mut reconnect)
        .await?
        .unwrap_err();
    anyhow::ensure!(error.to_string().contains("cancelled"));
    drop(command);
    anyhow::ensure!(current.command_lock.try_lock().is_ok());

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let peer = temp.path().join("slow.py");
    // Signal actual initialize admission, then block; no sleeps infer runtime acceptance.
    std::fs::write(&peer, gated_initialize(listener.local_addr()?.port()))?;
    fixture.config.create_mcp_document(&CreateMcpDocumentRequest {
        scope: McpScope::Host,
        id: "slow".into(),
        raw_toml: format!("schema_version = 1\nid = 'slow'\nkind = 'server'\nenabled = true\ntransport = 'stdio'\ncommand = 'python3'\nargs = {}\nstartup_timeout_secs = 30\n",
            serde_json::to_string(&["-u".to_owned(), peer.display().to_string()])?),
    })?;
    let reconnect =
        factory.reconnect_mcp_for_owner(&current, Some("slow"), CancellationToken::new());
    tokio::pin!(reconnect);
    let accepted = tokio::select! {
        result = &mut reconnect => anyhow::bail!("reconnect ended before initialize: {result:?}"),
        accepted = tokio::time::timeout(Duration::from_secs(5), listener.accept()) =>
            accepted.context("close proof: initialize gate never entered")??,
    };
    let closing = current.close();
    tokio::pin!(closing);
    assert!(futures::poll!(&mut closing).is_pending());
    let error = tokio::time::timeout(Duration::from_secs(2), &mut reconnect)
        .await.context("close proof: reconnect did not observe owner close")?
        .unwrap_err();
    anyhow::ensure!(error.to_string().contains("closing"));
    tokio::time::timeout(Duration::from_secs(5), closing).await.context("close proof: owner did not join reset")??;
    drop(accepted);
    anyhow::ensure!(current.command_lock.try_lock().is_ok());
    anyhow::ensure!(
        factory
            .reconnect_mcp_for_owner(&current, Some("slow"), CancellationToken::new())
            .await
            .is_err()
    );
    Ok::<_, anyhow::Error>(())
    }.await;
            let closed = current.close().await;
            result?;
            closed?;
            Ok(())
        }

        #[tokio::test]
        async fn failed_reconnect_preserves_current_lease_during_same_configuration_preparation()
        -> anyhow::Result<()> {
            let temp = tempfile::tempdir()?;
            let store = StudioStore::open(temp.path().join("data/studio.sqlite")).await?;
            let fixture = close_factory(&store)?;
            let factory = &fixture.factory;
            let peer = temp.path().join("peer.py");
            std::fs::write(&peer, mcp_stdio::STDIO_MCP_SCRIPT)?;
            for id in ["fixture", "unrelated"] {
                fixture
                    .config
                    .create_mcp_document(&CreateMcpDocumentRequest {
                        scope: McpScope::Host,
                        id: id.into(),
                        raw_toml: format!(
                            "schema_version = 1\nid = '{id}'\nkind = 'server'\nenabled = true\n\
                 transport = 'stdio'\ncommand = 'python3'\nargs = {}\n\
                 startup_timeout_secs = 5\n[env]\nSPECIAL_ENV = '{id}'\nMCP_NO_RESOURCES = '1'\n",
                            serde_json::to_string(&["-u".to_owned(), peer.display().to_string()])?,
                        ),
                    })?;
            }
            let resources = Arc::new(NativeResources::default());
            let current = owner(
                factory,
                &resources,
                "failed-reset",
                McpScope::Host,
                temp.path(),
            )?;
            let result = async {
                factory
                    .refresh_mcp_for_owner(&current, CancellationToken::new())
                    .await?;
                let before = current.runtime.acquire_turn_lease().await?;
                let sibling_tools: Vec<_> = before
                    .tools()
                    .iter()
                    .filter(|tool| tool.server_id == "unrelated")
                    .cloned()
                    .collect();
                anyhow::ensure!(!sibling_tools.is_empty());
                // Only a new process sees this failure; the sibling's established session stays live.
                std::fs::write(&peer, "import sys\nsys.exit(1)\n")?;
                let error = factory
                    .reconnect_mcp_for_owner(&current, Some("fixture"), CancellationToken::new())
                    .await
                    .expect_err("replacement handshake must fail");
                anyhow::ensure!(error.to_string().contains("remains unavailable"));
                let resolved = factory.resolve_mcp_owner_snapshot(&current)?;
                // This is the preparation performed for the next actual model step. Unchanged
                // configuration must reuse the current lease without starting optional peers again.
                let next = current
                    .prepare_required(
                        resolved.servers,
                        Some(resolved.authorization),
                        None,
                        &CancellationToken::new(),
                    )
                    .await?;
                anyhow::ensure!(
                    next.generation() == before.generation(),
                    "same-configuration preparation started a new generation after failed reconnect"
                );
                anyhow::ensure!(
                    next.tools() == sibling_tools,
                    "failed target was re-exposed or an unrelated session was removed"
                );
                let snapshot = current.read_snapshot();
                anyhow::ensure!(
                    snapshot.servers.iter().any(|server| server.id == "fixture"
                        && server.lifecycle == crate::ThreadMcpLifecycleKind::Unavailable),
                    "next model preparation changed the failed target state: {snapshot:?}"
                );
                anyhow::ensure!(
                    snapshot
                        .servers
                        .iter()
                        .any(|server| server.id == "unrelated"
                            && server.lifecycle == crate::ThreadMcpLifecycleKind::Available)
                );
                Ok::<_, anyhow::Error>(())
            }
            .await;
            let closed = current.close().await;
            result?;
            closed?;
            Ok(())
        }

        #[tokio::test]
        async fn cancelled_accepted_reconnect_recovers_projection_and_preserves_sibling_sessions()
        -> anyhow::Result<()> {
            use pl_agent_tool::Tool;
            use pl_tool::{
                binding::{ToolCallPolicy, prepare_registration},
                mcp::thread::ThreadMcpTool,
                media::{RetainedToolMedia, ToolMedia, ToolMediaHost},
            };
            #[derive(Debug)]
            struct NoMedia;
            impl ToolMediaHost for NoMedia {
                async fn retain(
                    &self,
                    _: ToolMedia,
                ) -> Result<RetainedToolMedia, any_agent::tool::opaque::ToolError> {
                    unreachable!("the peer only returns text")
                }
            }
            let temp = tempfile::tempdir()?;
            let store = StudioStore::open(temp.path().join("data/studio.sqlite")).await?;
            let fixture = close_factory(&store)?;
            let factory = &fixture.factory;
            let peer = temp.path().join("peer.py");
            let log = temp.path().join("requests.jsonl");
            std::fs::write(&peer, mcp_stdio::STDIO_MCP_SCRIPT)?;
            for id in ["fixture", "unrelated"] {
                fixture.config.create_mcp_document(&CreateMcpDocumentRequest {
            scope: McpScope::Host, id: id.into(),
            raw_toml: format!("schema_version = 1\nid = '{id}'\nkind = 'server'\nenabled = true\ntransport = 'stdio'\ncommand = 'python3'\nargs = {}\nstartup_timeout_secs = 5\n[env]\nSPECIAL_ENV = '{id}'\nMCP_SCHEMA_TAG = '{id}'\nMCP_NO_RESOURCES = '1'\nMCP_REQUEST_LOG = {}\n",
                serde_json::to_string(&["-u".to_owned(), peer.display().to_string()])?,
                serde_json::to_string(&log.display().to_string())?),
        })?;
            }
            let a_resources = Arc::new(NativeResources::default());
            let b_resources = Arc::new(NativeResources::default());
            let a = owner(factory, &a_resources, "a", McpScope::Host, temp.path())?;
            let b = owner(factory, &b_resources, "b", McpScope::Host, temp.path())?;
            let result =
        async {
            factory
                .refresh_mcp_for_owner(&a, CancellationToken::new())
                .await?;
            factory
                .refresh_mcp_for_owner(&b, CancellationToken::new())
                .await?;
            let b_before = b.runtime.acquire_turn_lease().await?.generation();
            let b_state = b.read_snapshot();
            let a_before = a.runtime.acquire_turn_lease().await?.generation();
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
            std::fs::write(&peer, gated_initialize(listener.local_addr()?.port()))?;
            a.start_watcher(factory.clone());
            let mut projection = factory
                .subscribe_thread_mcp("a".into())
                .expect("bus open");
            let cancellation = CancellationToken::new();
            let reconnect = factory.reconnect_mcp_for_owner(&a, Some("fixture"), cancellation.clone());
            tokio::pin!(reconnect);
            let (mut gate, _) = tokio::select! {
                result = &mut reconnect => anyhow::bail!("reset ended before initialize: {result:?}"),
                accepted = tokio::time::timeout(Duration::from_secs(5), listener.accept()) =>
                    accepted.context("cancel proof: initialize gate never entered")??,
            };
            use tokio::io::{AsyncReadExt, AsyncWriteExt};
            let mut entered = [0];
            gate.read_exact(&mut entered).await?;
            anyhow::ensure!(entered == *b"1", "initialize gate was not entered");
            cancellation.cancel();
            let error = tokio::time::timeout(Duration::from_secs(2), &mut reconnect).await
                .context("cancel proof: caller cancellation did not return")?.unwrap_err();
            anyhow::ensure!(error.to_string().contains("cancelled"), "{error}");
            // Only the existing watcher may finish the reset and restore projection. No
            // explicit refresh, manual resume_projection or replacement reconnect is allowed.
            gate.write_all(b"1").await?;
            drop(gate);
            tokio::time::timeout(Duration::from_secs(5), async {
                loop {
                    let snapshot = a.read_snapshot();
                    if a.projection_ready.load(std::sync::atomic::Ordering::Acquire)
                        && ["fixture", "unrelated"].iter().all(|id| snapshot.servers.iter()
                            .any(|server| server.id == *id
                                && server.lifecycle == crate::ThreadMcpLifecycleKind::Available))
                        && a.runtime.acquire_turn_lease().await?.generation() > a_before
                    {
                        break;
                    }
                    projection.changed().await?;
                }
                Ok::<_, anyhow::Error>(())
            }).await.with_context(|| format!("cancel proof: original watcher did not restore projection; ready={}, state={:?}, requests={}",
                a.projection_ready.load(std::sync::atomic::Ordering::Acquire), a.read_snapshot(),
                std::fs::read_to_string(&log).unwrap_or_default()))??;
            anyhow::ensure!(a.command_lock.try_lock().is_ok(), "background reconcile retained command lock");
            anyhow::ensure!(b.runtime.acquire_turn_lease().await?.generation() == b_before);
            anyhow::ensure!(b.read_snapshot() == b_state);
            for calling in [&a, &b] {
            let lease = calling.runtime.acquire_turn_lease().await?;
            let descriptor = lease
                .tools()
                .iter()
                .find(|tool| tool.server_id == "fixture")
                .ok_or_else(|| anyhow::anyhow!("sibling lost fixture tool"))?
                .clone();
            let tool = ThreadMcpTool::new(lease, &descriptor.exposed_name, Arc::new(NoMedia))?;
            let prepared = prepare_registration(
                &descriptor.exposed_name,
                tool.definition(),
                ToolCallPolicy::DirectOnly,
            )?;
            let output = call_registration(
                &calling.thread_id,
                &descriptor.exposed_name,
                tool.registration(prepared),
                "{}",
            )
            .await?;
            anyhow::ensure!(output.contains("fixture"), "{output}");
            if Arc::ptr_eq(calling, &a) {
                a.close().await?;
            }
            }
            let requests = std::fs::read_to_string(&log)?
                .lines()
                .map(serde_json::from_str::<serde_json::Value>)
                .collect::<Result<Vec<_>, _>>()?;
            anyhow::ensure!(
                requests
                    .iter()
                    .filter(
                        |request| request["method"] == "initialize" && request["tag"] == "fixture"
                    )
                    .count()
                    == 3
            );
            anyhow::ensure!(
                requests
                    .iter()
                    .filter(|request| request["method"] == "initialize"
                        && request["tag"] == "unrelated")
                    .count()
                    == 2,
                "targeted reconnect restarted an unrelated server"
            );
            anyhow::ensure!(requests.iter().filter(|request| request["method"] == "tools/call").count() == 2,
                "cancellation replayed a business call");
            Ok::<_, anyhow::Error>(())
        }
        .await;
            let a_close = a.close().await;
            let b_close = b.close().await;
            result?;
            a_close?;
            b_close?;
            Ok(())
        }
    }
}
