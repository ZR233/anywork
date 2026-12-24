use std::{
    path::PathBuf,
    sync::{Arc, Mutex},
    time::Duration,
};

use anyhow::{Context, Result};
use tokio::sync::oneshot;

use super::super::StudioRuntime;
use super::super::bot_archive_test_host::BotArchiveTestHost;
use super::test_support::{HeldWorkspaceSnapshot, PausedWorkspaceSnapshots};

struct ProjectFixture {
    _temp: tempfile::TempDir,
    _host: BotArchiveTestHost,
    root: PathBuf,
    project_id: String,
    runtime: StudioRuntime,
}

impl ProjectFixture {
    async fn new() -> Result<Self> {
        let temp = tempfile::tempdir()?;
        let host = BotArchiveTestHost::new(&temp.path().join("home")).await?;
        let runtime = host.runtime.as_ref().clone();
        let root = temp.path().join("workspace");
        tokio::fs::create_dir(&root).await?;
        let project = runtime.open_project(&root).await?;
        Ok(Self {
            _temp: temp,
            _host: host,
            root,
            project_id: project.id,
            runtime,
        })
    }

    async fn create_active(&self) -> Result<crate::studio::ThreadRecord> {
        self.runtime
            .create_thread(&self.project_id, "LSP fixture")
            .await
    }

    async fn install_lsp_fixture(&self, display_name: &str) -> Result<()> {
        let configuration = self.root.join(".anywork/lsp/fixture.toml");
        tokio::fs::create_dir_all(configuration.parent().unwrap()).await?;
        let peer = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .context("Runtime crate parent")?
            .join("pl-tool/tests/support/lsp_fixture.py");
        anyhow::ensure!(peer.is_file(), "missing real LSP fixture {peer:?}");
        let source = format!(
            "schema_version = 1\nid = 'fixture'\ndisplay_name = '{display_name}'\ncommand = 'python3'\nargs = {}\nlanguage_ids = ['fixture']\nextensions = ['fixture']\noperations = ['hover']\n",
            serde_json::to_string(&[
                "-u".to_owned(),
                peer.display().to_string(),
                "{workspaceRoot}/lsp-requests.jsonl".to_owned(),
            ])?
        );
        tokio::fs::write(&configuration, source).await?;

        Ok(())
    }

    async fn shutdown(&self) -> Result<()> {
        self.runtime.shutdown_runtime().await?;
        Ok(())
    }
}

#[cfg(unix)] // The in-process SSH target must have POSIX absolute paths.
#[tokio::test]
async fn deleting_two_session_owners_does_not_claim_old_ssh_lsp_process_exit() -> Result<()> {
    use crate::session::{SessionRuntime, session_close_tests::member};
    use crate::studio::{
        thread_factory::tool_bindings::{ThreadToolLifetime, ToolBinding},
        worktree::worktree_lease::WorkspaceEndpoint,
    };
    use any_agent::tool::opaque::ToolAuthorization;
    use pl_lsp::runtime::LspRuntimeError;
    use pl_tool::{
        command::WorkspaceExecutionBinding,
        environment::{ExecutionEnvironment, ExecutionOs, ShellDialect},
        remote::{SshServerProfile, SshWorkspaceBinding},
        workspace::{AgentWorkspace, ToolWorkspace},
    };

    let env = ProjectFixture::new().await?;
    env.install_lsp_fixture("Shared over SSH").await?;
    let root = dunce::canonicalize(&env.root)?;
    let runtime = &env.runtime;
    let factory = &runtime.session_commands.thread_factory;
    let profile = Arc::new(SshServerProfile {
        alias: "in-process-helper".into(),
        host_name: "fixture".into(),
        port: 22,
        username: "fixture".into(),
        identity_file: None,
    });
    let (client, server) = tokio::io::duplex(64 * 1024);
    let helper = tokio::spawn(pl_remote_helper::serve_connection(server));
    let executor = pl_remote_helper::Executor::remote(client).await?;
    let execution = WorkspaceExecutionBinding::new(executor.clone(), root.to_str().unwrap())?;
    let host = factory.lsp_host_binding(&env.project_id, &execution)?;
    let mut owners = Vec::new();
    for (id, worktree) in [
        ("first", false),
        ("second", false),
        ("private-checkout", true),
    ] {
        let session = SessionRuntime::default();
        session.set_agent_services(
            runtime.config_runtime.clone(),
            runtime.store.clone(),
            runtime.workspaces.directory_state.clone(),
            factory.clone(),
            runtime.statistics_service().clone(),
            runtime.lifecycle.recovery.clone(),
        )?;
        let _conversation = runtime
            .store
            .conversation_store_for(&env.project_id, id)
            .await?;
        member(&session, id, None, &root).await?;
        let thread = session.observed_thread(id).context("resident member")?;
        let scope = session.native_resources(&thread)?;
        let usage = runtime
            .workspaces
            .worktrees
            .reserve_workspace(id, WorkspaceEndpoint::from_profile(Some(&profile)))?;
        let identity = crate::studio::worktree::worktree_lease::WorkspaceIdentity::canonical(
            WorkspaceEndpoint::from_profile(Some(&profile)),
            execution.root().into(),
        )?;
        runtime
            .workspaces
            .worktrees
            .assign_workspace(&usage, identity.clone())?;
        runtime
            .workspaces
            .worktrees
            .preserve_workspace_resources(id, identity);
        let lease = host.acquire().await?;
        let project_root = if worktree {
            root.join("primary-checkout")
        } else {
            root.clone()
        };
        let workspace = if worktree {
            AgentWorkspace::worktree(&project_root, &root)
        } else {
            AgentWorkspace::local(&root)
        };
        scope
            .tool_binding
            .prepare_binding(any_agent::thread::RuntimeBinding::new(ToolBinding {
                assignment: None,
                workspace_usage: usage.downgrade(),
                lifetime: Arc::new(ThreadToolLifetime::default()),
                incarnation: Arc::new(()),
                authorization: ToolAuthorization::unique(),
                catalog: None,
                added_skills: Default::default(),
                policy_key: String::new(),
                policies: Default::default(),
                project: crate::studio::WorkspaceRecord {
                    id: env.project_id.clone(),
                    kind: crate::WorkspaceKind::Project,
                    name: "fixture".into(),
                    path: project_root.to_string_lossy().into_owned(),
                    ssh_alias: Some(profile.alias.clone()),
                    updated_at: 0,
                },
                workspace: ToolWorkspace::new(workspace.with_session_id(id)),
                execution_facts: Vec::new(),
                workspace_unavailable: false,
                workspace_authorization: ToolAuthorization::unique(),
                remote: Some(SshWorkspaceBinding {
                    profile: profile.clone(),
                    execution: execution.clone(),
                    execution_environment: ExecutionEnvironment::for_ssh(
                        ExecutionOs::Linux,
                        ShellDialect::Bash,
                        "/bin/bash",
                    ),
                }),
                lsp_lease: Some(lease.clone()),
                lsp_binding_id: None,
                mcp_owner: None,
                ssh_profile: Some((*profile).clone()),
            }))?;
        factory.bind_resource_scope(id, &scope)?;
        owners.push((id, session, scope, lease, usage, worktree));
    }
    tokio::time::timeout(Duration::from_secs(10), owners[0].3.wait_initialized()).await??;
    assert!(
        host.registry.has_ready_servers(&root).await,
        "fixture LSP must be running"
    );

    // Close the original client transport, but join the fixture's actual helper and
    // process on the server side. This cannot deliver a process receipt to the client.
    executor.close().await?;
    tokio::time::timeout(Duration::from_secs(10), helper).await???;
    for (_, _, _, lease, _, _) in &owners {
        for _ in 0..2 {
            assert!(
                matches!(
                    lease.close().await,
                    Err(LspRuntimeError::ReleaseUnconfirmed {
                        disconnected_process_executor: Some(id),
                        ..
                    }) if id == executor.id()
                ),
                "strict close/retry must not turn transport loss into a process receipt"
            );
        }
    }
    let (id, _, scope, _, _, _) = &owners[0];
    let preserve = factory
        .close_scope_tools(id, scope, crate::session::ClosePurpose::Preserve)
        .await
        .expect_err("ordinary shutdown must still require process confirmation");
    assert!(matches!(
        preserve,
        crate::session::ThreadAssemblyError::LspRelease { .. }
    ));
    assert!(scope.binding().is_some());

    let (client, server) = tokio::io::duplex(64 * 1024);
    let replacement_helper = tokio::spawn(pl_remote_helper::serve_connection(server));
    let replacement = pl_remote_helper::Executor::remote(client).await?;
    let replacement_execution =
        WorkspaceExecutionBinding::new(replacement.clone(), root.to_str().unwrap())?;
    let replacement_host = factory.lsp_host_binding(&env.project_id, &replacement_execution)?;
    let replacement_lease = replacement_host.acquire().await?;
    tokio::time::timeout(
        Duration::from_secs(10),
        replacement_lease.wait_initialized(),
    )
    .await??;
    assert!(replacement_host.registry.has_ready_servers(&root).await);
    assert!(matches!(
        owners[0].3.retire_user(Some(&replacement)).await,
        Err(LspRuntimeError::ReleaseUnconfirmed { .. })
    ));

    // Exercise the same old-user retirement used before Native rebuilds its
    // tools. The new generation does not provide a receipt for the old one.
    let old = owners[1]
        .2
        .binding()
        .context("original ordinary workspace")?;
    assert!(old.workspace_authorization.is_active());
    let mut offline = old.clone();
    offline.workspace_unavailable = true;
    assert!(!offline.ssh_workspace_refresh_needed(None));
    assert!(!offline.ssh_workspace_refresh_needed(Some(executor.id())));
    assert!(offline.ssh_workspace_refresh_needed(Some(replacement.id())));
    factory
        .retire_ssh_workspace_lsp_for_refresh(owners[1].0, &old)
        .await?;
    assert!(!old.workspace_authorization.is_active());
    assert!(old.authorization.is_active(), "independent host tool grant");
    assert!(
        !old.lsp_lease
            .as_ref()
            .unwrap()
            .is_bound_to(&replacement_host.registry, &root),
        "the old lease must not be rebound to the new executor"
    );
    let private = owners[2].2.binding().context("original private checkout")?;
    assert!(
        factory
            .retire_ssh_workspace_lsp_for_refresh(owners[2].0, &private)
            .await
            .is_err()
    );
    assert!(!private.workspace_authorization.is_active());

    let (id, session, scope, ..) = &owners[0];
    let (_mcp, old_mcp) =
        crate::studio::thread_factory::mcp::tests::attach_retryable_mcp_close_failure(
            factory, id, scope,
        )
        .await?;
    let first_delete = session.close_tree_for_deletion(id, &[]).await;
    let retained_mcp = scope
        .mcp
        .current()
        .is_some_and(|current| Arc::ptr_eq(&current, &old_mcp))
        && scope.binding().is_some()
        && session.observed_thread(id).is_some();

    // Collect outcomes before asserting so a red run still joins the replacement.
    let mut closes = Vec::new();
    for (id, session, _, _, _, _) in &owners {
        closes.push(session.close_tree_for_deletion(id, &[]).await);
    }
    let replacement_survived = replacement_host.registry.has_ready_servers(&root).await;
    replacement_lease.close().await?;
    replacement.close().await?;
    tokio::time::timeout(Duration::from_secs(10), replacement_helper).await???;
    let global = runtime.tools.lsp.shutdown().await;
    let shutdown = env.shutdown().await;
    let first_failure = first_delete.expect_err("a tool-owner failure still blocks deletion");
    assert_eq!(
        pl_studio_session::session_service::deletion_reason(&first_failure.into()),
        "mcp_release_unconfirmed"
    );
    assert!(retained_mcp);
    for ((id, session, scope, _, _, worktree), close) in owners.iter().zip(closes) {
        if *worktree {
            let blocked = close.expect_err("private checkout must retain its original owner");
            assert_eq!(
                pl_studio_session::session_service::deletion_reason(&blocked.into()),
                "lsp_release_unconfirmed"
            );
            assert!(scope.binding().is_some());
            assert!(session.observed_thread(id).is_some());
        } else {
            close.with_context(|| format!("permanent-delete close must retire {id}"))?;
            assert!(scope.binding().is_none());
            assert!(scope.mcp.current().is_none());
            assert!(session.observed_thread(id).is_none());
            session.close_tree_for_deletion(id, &[]).await?;
        }
    }
    assert!(replacement_survived);
    assert!(matches!(
        global,
        Err(LspRuntimeError::ReleaseUnconfirmed { .. })
    ));
    assert!(
        shutdown.is_err(),
        "Studio shutdown must also report the retained old partition"
    );
    assert!(
        matches!(
            owners[0].3.retire_user(Some(&executor)).await,
            Err(LspRuntimeError::ReleaseUnconfirmed { .. })
        ),
        "a stopped global manager cannot accept a new transfer"
    );
    Ok(())
}

#[tokio::test]
async fn permanent_deletion_accepts_lsp_release_with_a_protocol_warning() -> Result<()> {
    use pl_lsp::runtime::LspRuntimeError;
    use tokio::io::AsyncWriteExt as _;

    let env = ProjectFixture::new().await?;
    env.install_lsp_fixture("Shutdown warning").await?;
    let mut config = tokio::fs::OpenOptions::new()
        .append(true)
        .open(env.root.join(".anywork/lsp/fixture.toml"))
        .await?;
    config
        .write_all(b"\n[env]\nLSP_FIXTURE_REJECT_SHUTDOWN = '1'\n")
        .await?;
    drop(config);
    let member = env.create_active().await?;
    let lease = env
        .runtime
        .session_commands
        .thread_factory
        .binding_snapshot(&member.id)
        .context("active member tools")?
        .lsp_lease
        .context("LSP lease")?;
    tokio::time::timeout(Duration::from_secs(10), lease.wait_initialized()).await??;
    assert!(
        lease
            .registry()
            .has_ready_servers(lease.workspace_root())
            .await
    );

    env.runtime
        .delete_thread("lsp-confirmed-delete".into(), member.id.clone())
        .await?
        .context("permanent deletion reply")?;
    assert!(env.runtime.store.read_thread(&member.id).await?.is_none());
    assert!(
        matches!(
            lease.close().await,
            Err(LspRuntimeError::ReleasedWithIssues { issues }) if !issues.is_empty()
        ),
        "the warning must be kept, not mistaken for an unconfirmed release"
    );
    env.shutdown().await
}

#[tokio::test]
async fn concurrent_project_probes_keep_same_named_servers_attributed() -> Result<()> {
    let env = ProjectFixture::new().await?;
    let observed = tokio::time::timeout(Duration::from_secs(20), async {
        let other_root = env
            .root
            .parent()
            .context("fixture parent")?
            .join("other-workspace");
        let document = "schema_version = 1\nid = 'fixture'\n\
            display_name = 'Identical service'\n\
            command = 'anywork-test-intentionally-missing-lsp-program'\n\
            language_ids = ['fixture']\nextensions = ['fixture']\n";
        for root in [&env.root, &other_root] {
            let configuration = root.join(".anywork/lsp");
            tokio::fs::create_dir_all(&configuration).await?;
            tokio::fs::write(configuration.join("fixture.toml"), document).await?;
        }
        let other = env.runtime.open_project(&other_root).await?;
        let lsp = env.runtime.lsp();
        tokio::try_join!(
            lsp.probe_server(&env.project_id),
            lsp.probe_server(&other.id)
        )?;

        let snapshot = lsp.read_state().await;
        let health = snapshot.state.value().context("published LSP health")?;
        assert_eq!(health.workspaces.len(), 2);
        for (project, root) in [(&env.project_id, &env.root), (&other.id, &other_root)] {
            let workspace = health
                .workspaces
                .iter()
                .find(|w| w.project_ids == [project.as_str()])
                .context("owned probe")?;
            assert_eq!(
                PathBuf::from(&workspace.workspace_root),
                dunce::canonicalize(root)?
            );
            assert_eq!(workspace.servers.len(), 1);
            assert_eq!(workspace.servers[0].id, "fixture");
            assert_eq!(workspace.servers[0].display_name, "Identical service");
        }

        let observed_root = health
            .workspaces
            .iter()
            .find(|workspace| workspace.project_ids == [env.project_id.as_str()])
            .context("project root before archive")?;
        let target = crate::LspProjectResetTarget {
            workspace_id: env.project_id.clone(),
            executor_id: observed_root
                .executor_id
                .clone()
                .context("project executor")?,
            workspace_root: observed_root.workspace_root.clone(),
        };
        let observation = lsp.observe(Default::default());
        env.runtime.archive_project(&env.project_id).await?;
        loop {
            let frame = observation
                .next()
                .await?
                .context("LSP observation closed")?;
            if frame
                .value
                .state
                .value()
                .is_some_and(|health| health.workspaces.len() == 1)
            {
                let remaining = &frame.value.state.value().unwrap().workspaces[0];
                assert_eq!(remaining.project_ids, [other.id.as_str()]);
                assert_eq!(remaining.servers[0].id, "fixture");
                break;
            }
        }
        assert!(
            lsp.reset_request(crate::LspResetRequest::Workspace { target })
                .await
                .is_err()
        );
        Ok::<_, anyhow::Error>(())
    })
    .await
    .context("project LSP state did not converge");
    let shutdown = env.shutdown().await;
    observed??;
    shutdown
}

async fn wait_thread_lsp(
    runtime: &StudioRuntime,
    thread_id: &str,
    matches: impl Fn(&crate::StudioThreadLspStateSnapshot) -> bool,
) -> Result<crate::protocol::StudioThreadLspStateSnapshot> {
    let subscription = runtime
        .lsp()
        .observe_thread(thread_id.to_owned(), Default::default())
        .await?;
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let snapshot = subscription
                .next()
                .await?
                .context("Thread LSP observation closed")?
                .value;
            if matches(&snapshot) {
                return Ok::<_, anyhow::Error>(snapshot);
            }
        }
    })
    .await
    .context("expected Thread LSP state was not published")?
}

#[tokio::test]
async fn cold_reads_and_reset_preserve_binding_then_hot_reset_applies_configuration() -> Result<()>
{
    let env = ProjectFixture::new().await?;
    env.install_lsp_fixture("first").await?;
    let thread = env
        .runtime
        .create_thread(&env.project_id, "cold LSP fixture")
        .await?;
    let warmed =
        wait_thread_lsp(&env.runtime, &thread.id, |state| state.binding_id.is_some()).await?;
    Box::pin(env.runtime.ensure_thread_owner(&thread.id))
        .await?
        .flush()
        .await?;
    env.runtime
        .session_of(&thread.id)
        .context("owning session")?
        .close(&thread.id)
        .await?;
    env.runtime.refresh_thread_lsp_states().await;
    let cold = env.runtime.lsp().read_thread_state(&thread.id).await?;
    assert!(cold.binding_id.is_none());
    assert!(cold.servers.is_empty());
    let request = crate::ThreadLspResetRequest {
        thread_id: thread.id.clone(),
        binding_id: warmed.binding_id.context("original LSP binding")?,
        server_id: "fixture".into(),
    };
    let stale = env
        .runtime
        .lsp()
        .reset_thread_server(request.clone())
        .await
        .unwrap_err();
    assert_eq!(
        stale.downcast_ref::<crate::StudioError>().unwrap().reason(),
        Some(crate::StudioErrorReason::StaleLspBinding.label())
    );
    assert!(
        env.runtime
            .session_commands
            .thread_factory
            .resource_scope(&thread.id)
            .is_none()
    );

    let _owner = Box::pin(env.runtime.ensure_thread_owner(&thread.id)).await?;
    let first = wait_thread_lsp(&env.runtime, &thread.id, |state| {
        state
            .servers
            .iter()
            .any(|server| server.display_name == "first" && server.phase == "ready")
    })
    .await?;
    let binding_id = first
        .binding_id
        .clone()
        .context("warm Thread LSP binding")?;
    env.runtime.refresh_thread_lsp_states().await;
    env.runtime.refresh_thread_lsp_states().await;
    assert_eq!(
        env.runtime.lsp().read_thread_state(&thread.id).await?,
        first
    );

    env.install_lsp_fixture("thread reset").await?;
    env.runtime
        .lsp()
        .reset_thread_server(crate::ThreadLspResetRequest {
            binding_id: binding_id.clone(),
            ..request
        })
        .await?;
    let reset = wait_thread_lsp(&env.runtime, &thread.id, |state| {
        state
            .servers
            .iter()
            .any(|server| server.display_name == "thread reset" && server.phase == "ready")
    })
    .await?;
    assert_eq!(reset.binding_id.as_deref(), Some(binding_id.as_str()));
    assert!(reset.revision > first.revision);

    let project_target = crate::LspProjectResetTarget {
        workspace_id: env.project_id.clone(),
        executor_id: env
            .runtime
            .session_commands
            .thread_factory
            .local_executor()
            .id()
            .to_string(),
        workspace_root: dunce::canonicalize(&env.root)?
            .to_str()
            .context("registered LSP root")?
            .to_owned(),
    };
    let stale = env
        .runtime
        .lsp()
        .reset_request(crate::LspResetRequest::Workspace {
            target: crate::LspProjectResetTarget {
                executor_id: "retired-executor".into(),
                ..project_target.clone()
            },
        })
        .await
        .expect_err("reset must not substitute the current executor");
    let stale = stale.downcast::<crate::StudioError>()?;
    assert_eq!(
        stale.reason(),
        Some(crate::StudioErrorReason::StaleLspBinding.label())
    );
    assert_eq!(
        env.runtime.lsp().read_thread_state(&thread.id).await?,
        reset
    );

    env.install_lsp_fixture("project reset").await?;
    env.runtime
        .lsp()
        .reset_request(crate::LspResetRequest::Workspace {
            target: project_target,
        })
        .await?;
    let project_reset = wait_thread_lsp(&env.runtime, &thread.id, |state| {
        state
            .servers
            .iter()
            .any(|server| server.display_name == "project reset" && server.phase == "ready")
    })
    .await?;
    assert_eq!(project_reset.binding_id, reset.binding_id);
    assert!(project_reset.revision > reset.revision);
    env.shutdown().await
}

#[cfg(unix)]
#[tokio::test]
async fn native_and_acp_assemblies_share_the_canonical_directory_and_release_independently()
-> Result<()> {
    use crate::studio::thread_factory::AcpWorkspaceRequest;
    use pl_lsp::query::{LspQuery, LspQueryOperation};

    let env = ProjectFixture::new().await?;
    env.install_lsp_fixture("shared workspace").await?;
    let native = env.create_active().await?;
    wait_thread_lsp(&env.runtime, &native.id, |state| {
        state.servers.iter().any(|server| server.phase == "ready")
    })
    .await?;
    let logical_root = env.root.with_file_name("workspace-alias");
    std::os::unix::fs::symlink(&env.root, &logical_root)?;
    let canonical = dunce::canonicalize(&env.root)?;
    let source = canonical.join("source.fixture");
    tokio::fs::write(&source, "source\n").await?;

    let factory = &env.runtime.session_commands.thread_factory;
    let project = env
        .runtime
        .workspaces
        .project_record(&env.project_id)
        .await?;
    let config = env.runtime.config_runtime.read()?.config;
    let member = "acp-lsp-equivalent-path";
    let usage = factory.reserve_workspace_use(member, &project).await?;
    let cancellation = tokio_util::sync::CancellationToken::new();
    let acp = factory
        .prepare_acp_workspace(AcpWorkspaceRequest {
            id: member,
            project: &project,
            business_root: logical_root
                .to_str()
                .context("workspace alias is not UTF-8")?,
            usage: &usage,
            session_mode: crate::ThreadWorkspaceMode::Local,
            config: &config,
            cancellation: &cancellation,
        })
        .await?;
    let acp = acp.lsp.context("ACP did not acquire an LSP lease")?;
    let native_binding = factory
        .binding_snapshot(&native.id)
        .context("Native LSP binding")?;
    let lease = native_binding.lsp_lease.context("Native LSP lease")?;
    assert!(lease.is_bound_to(&acp.registry, acp.paths.workspace_root()));
    assert_eq!(acp.paths.workspace_root(), canonical);

    env.runtime.lsp().probe_server(&env.project_id).await?;
    assert!(
        acp.registry
            .has_ready_servers(acp.paths.workspace_root())
            .await
    );
    env.runtime
        .session_of(&native.id)
        .context("Native owner")?
        .close(&native.id)
        .await?;
    let result = acp
        .registry
        .query_in_workspace(
            acp.paths.workspace_root(),
            LspQuery {
                language_id: Some("fixture".into()),
                operation: LspQueryOperation::Hover,
                file_path: Some(source),
                line: Some(1),
                character: Some(1),
                query: None,
                max_results: None,
                server_id: Some("fixture".into()),
            },
        )
        .await?;
    assert!(result.result.contains("fixture hover"));
    acp.lease.close().await?;
    let probe = acp
        .registry
        .snapshots_for_workspace(acp.paths.workspace_root())
        .await;
    assert!(probe.iter().any(|server| server.id == "fixture"
        && server.phase == pl_lsp::runtime::LspLifecyclePhase::Stopped));
    env.runtime.archive_project(&env.project_id).await?;
    assert!(
        acp.registry
            .snapshots_for_workspace(acp.paths.workspace_root())
            .await
            .is_empty()
    );
    env.shutdown().await
}

#[tokio::test]
async fn thread_lsp_rejects_invalid_bindings_and_publishes_retirement() -> Result<()> {
    let env = ProjectFixture::new().await?;
    let first = env.create_active().await?;
    let first_state =
        wait_thread_lsp(&env.runtime, &first.id, |state| state.binding_id.is_some()).await?;
    assert!(!first_state.binding_id.as_deref().unwrap().is_empty());
    assert!(first_state.servers.is_empty());
    let first_read = env.runtime.lsp().read_thread_state(&first.id).await?;
    assert_eq!(first_read.revision, first_state.revision);

    let second = env.create_active().await?;
    let second_state =
        wait_thread_lsp(&env.runtime, &second.id, |state| state.binding_id.is_some()).await?;
    assert!(!second_state.binding_id.as_deref().unwrap().is_empty());
    assert!(second_state.revision > first_state.revision);

    let stale = env
        .runtime
        .lsp()
        .reset_thread_server(crate::ThreadLspResetRequest {
            thread_id: first.id.clone(),
            binding_id: "expired-binding-qualification".into(),
            server_id: "irrelevant-while-stale".into(),
        })
        .await
        .expect_err("stale qualification must be rejected before member lookup");
    let stale = stale
        .downcast_ref::<crate::StudioError>()
        .expect("typed stale binding error");
    assert_eq!(stale.code, crate::StudioErrorCode::Conflict);
    assert_eq!(
        stale.reason(),
        Some(crate::StudioErrorReason::StaleLspBinding.label())
    );

    let absent = env
        .runtime
        .lsp()
        .reset_thread_server(crate::ThreadLspResetRequest {
            thread_id: first.id.clone(),
            binding_id: first_state.binding_id.clone().unwrap(),
            server_id: "not-a-member".into(),
        })
        .await
        .expect_err("a server outside this binding must be rejected");
    assert_eq!(
        absent
            .downcast_ref::<crate::StudioError>()
            .map(|error| error.code),
        Some(crate::StudioErrorCode::NotFound)
    );

    let retired_subscription = env
        .runtime
        .lsp()
        .observe_thread(first.id.clone(), Default::default())
        .await?;
    let scope = env
        .runtime
        .session_commands
        .thread_factory
        .resource_scope(&first.id)
        .expect("active Thread resource scope");
    env.runtime
        .session_commands
        .thread_factory
        .close_scope_tools(&first.id, &scope, crate::session::ClosePurpose::Preserve)
        .await?;
    let retired = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let snapshot = retired_subscription
                .next()
                .await?
                .context("Thread LSP observation closed before retirement")?
                .value;
            if snapshot.binding_id.is_none() && snapshot.revision > first_state.revision {
                return Ok::<_, anyhow::Error>(snapshot);
            }
        }
    })
    .await
    .context("retired Thread LSP empty projection was not published")??;
    assert!(retired.servers.is_empty());
    let empty_read = env.runtime.lsp().read_thread_state(&first.id).await?;
    assert_eq!(empty_read.revision, retired.revision);
    assert_eq!(empty_read.binding_id, None);
    assert!(empty_read.servers.is_empty());

    let released = env
        .runtime
        .lsp()
        .reset_thread_server(crate::ThreadLspResetRequest {
            thread_id: first.id.clone(),
            binding_id: first_state.binding_id.clone().unwrap(),
            server_id: "released-binding-server".into(),
        })
        .await
        .expect_err("a retired Thread binding must be rejected as stale");
    let released = released
        .downcast_ref::<crate::StudioError>()
        .expect("typed released binding error");
    assert_eq!(released.code, crate::StudioErrorCode::Conflict);
    assert_eq!(
        released.reason(),
        Some(crate::StudioErrorReason::StaleLspBinding.label())
    );

    let unknown = env
        .runtime
        .lsp()
        .read_thread_state("unknown-thread-lsp")
        .await
        .expect_err("unknown Thread must not become an empty successful projection");
    assert_eq!(
        unknown
            .downcast_ref::<crate::StudioError>()
            .map(|error| error.code),
        Some(crate::StudioErrorCode::NotFound)
    );
    env.shutdown().await?;
    Ok(())
}

#[tokio::test]
async fn thread_lsp_cancellation_after_snapshot_commits_only_empty_projection() -> Result<()> {
    let env = ProjectFixture::new().await?;
    env.install_lsp_fixture("fixture").await?;
    let created = env.create_active().await?;
    let thread_id = created.id.clone();
    let observation = env
        .runtime
        .lsp()
        .observe_thread(thread_id.clone(), Default::default())
        .await?;
    let initial = loop {
        let snapshot = observation
            .next()
            .await?
            .context("Thread LSP observation closed")?
            .value;
        if snapshot.binding_id.is_some()
            && snapshot.servers.iter().any(|server| server.id == "fixture")
        {
            break snapshot;
        }
    };
    let binding_id = initial.binding_id.clone().unwrap();
    let retirement = env
        .runtime
        .lsp()
        .observe_thread(thread_id.clone(), Default::default())
        .await?;
    let (entered, captured) = oneshot::channel();
    let (resume, released) = oneshot::channel();
    let source = PausedWorkspaceSnapshots {
        server: "fixture",
        gate: Arc::new(Mutex::new(Some(HeldWorkspaceSnapshot {
            entered,
            released,
        }))),
    };
    let services = env.runtime.lsp_observation_services();
    let refresh = tokio::spawn(async move { services.refresh_thread_states(&source).await });
    let captured = tokio::time::timeout(Duration::from_secs(10), captured).await??;
    let current = env
        .runtime
        .session_commands
        .thread_factory
        .binding_snapshot(&thread_id);
    let Some(current) = current else {
        resume.send(()).unwrap();
        anyhow::bail!("current accepted Thread binding disappeared before cancellation");
    };
    let same_binding = current.lsp_binding_id.as_deref() == Some(binding_id.as_str());
    let captured_member = captured.iter().any(|server| server.id == "fixture");
    current.lifetime.cancel();
    resume.send(()).unwrap();
    assert!(
        same_binding,
        "the cancellation must target the captured binding"
    );
    assert!(
        captured_member,
        "captured LSP server member must be non-empty"
    );
    refresh.await?;
    let published = env.runtime.lsp().read_thread_state(&thread_id).await?;
    assert!(published.revision > initial.revision);
    assert_eq!(published.binding_id, None);
    assert!(published.servers.is_empty());
    let retired_event = loop {
        let snapshot = retirement
            .next()
            .await?
            .context("Thread LSP observation closed before invalidation")?
            .value;
        if snapshot.revision > initial.revision {
            break snapshot;
        }
    };
    assert_eq!(retired_event.binding_id, None);
    assert!(retired_event.servers.is_empty());
    env.shutdown().await?;
    Ok(())
}
