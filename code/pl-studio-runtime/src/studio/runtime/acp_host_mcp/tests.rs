use super::*;

#[test]
fn acp_root_role_is_not_sent_to_children_and_config_remains_additive() -> Result<()> {
    let root = crate::AgentThreadIdentity {
        session_id: crate::SessionId::new("session-a")?,
        agent_id: crate::AgentId::new("agent-root")?,
        parent_agent_id: None,
        thread_id: crate::ThreadId::new("thread-root")?,
    };
    let child = crate::AgentThreadIdentity {
        session_id: root.session_id.clone(),
        agent_id: crate::AgentId::new("agent-child")?,
        parent_agent_id: Some(root.agent_id.clone()),
        thread_id: crate::ThreadId::new("thread-child")?,
    };
    let config = crate::config::InstructionsConfig {
        base_override: "base override fixture".into(),
        developer: "developer fixture".into(),
        user: "user fixture".into(),
        ..Default::default()
    };
    let catalog = crate::config::test_instructions();
    let root_text = instruction_base(&catalog, &config, &root, ".", None, false);
    let child_text = instruction_base(&catalog, &config, &child, ".", None, false);
    let root_role = "你是主智能体，担任架构师和项目负责人";
    assert!(root_text.contains(root_role));
    assert!(!child_text.contains(root_role));
    for text in [root_text, child_text] {
        assert!(text.contains("## 方案讨论、确认与执行"));
        assert!(text.contains("## ACP 协议差异"));
        assert!(!text.contains("## 工作过程与沟通"));
        assert!(text.contains("base override fixture"));
        assert!(text.ends_with("\n\ndeveloper fixture\n\nuser fixture"));
    }
    Ok(())
}

mod host_mcp_match {
    use std::collections::BTreeMap;

    use pl_acp::session::PermissionToolCall;
    use pl_agent_tool::ToolDefinition;

    use super::{HostBinding, matches_host_mcp_tool_call, schema};

    fn catalog() -> BTreeMap<String, HostBinding> {
        let mut tools: BTreeMap<String, HostBinding> = BTreeMap::new();
        for name in ["list_agents", "get_agent_detail", "exec_command"] {
            let definition = ToolDefinition::text(name, "match catalog").expect("tool name");
            let projection = pl_studio_mcp::ToolProjection::prepare(
                &definition,
                pl_studio_mcp::JsonInput::Object,
                false,
            )
            .expect("tool projection");
            pl_studio_mcp::binding::insert_binding(
                &mut tools,
                projection,
                super::Disposition::Direct,
                std::sync::Arc::new(|_, _, _, _| {
                    Box::pin(async { unreachable!("matcher catalog is not invoked") })
                }),
                Box::new(|| Box::pin(async { Ok(()) })),
            );
        }
        tools
    }

    fn meta(value: serde_json::Value) -> schema::Meta {
        let mut meta = schema::Meta::new();
        for (key, item) in value.as_object().expect("meta object").clone() {
            meta.insert(key, item);
        }
        meta
    }

    #[test]
    fn matches_only_structural_host_tool_identity() {
        let tools = catalog();
        let listed = meta(serde_json::json!({
            "mcp": {"server": "anywork", "tool": "anywork_list_agents"},
            "is_mcp_tool_call": true,
        }));
        let waiting = meta(serde_json::json!({
            "mcp": {"server": "anywork", "tool": "anywork_get_agent_detail"},
            "is_mcp_tool_call": true,
        }));
        let flag_only = meta(serde_json::json!({"is_mcp_tool_call": true}));
        let other_server = meta(serde_json::json!({
            "mcp": {"server": "other", "tool": "anywork_list_agents"},
            "is_mcp_tool_call": true,
        }));
        let unknown_tool = meta(serde_json::json!({
            "mcp": {"server": "anywork", "tool": "anywork_unknown"},
            "is_mcp_tool_call": true,
        }));
        let rejected_flag = meta(serde_json::json!({
            "mcp": {"server": "anywork", "tool": "anywork_list_agents"},
            "is_mcp_tool_call": false,
        }));
        let server_only = meta(serde_json::json!({"mcp":{"server":"anywork"}}));
        let cases = [
            (None, Some(&server_only), true, "service alone"),
            (
                Some("mcp_anywork_future"),
                Some(&server_only),
                true,
                "new tool with server",
            ),
            (
                Some("mcp_other_future"),
                Some(&server_only),
                false,
                "conflicting namespace",
            ),
            (None, Some(&listed), true, "omitted name with host meta"),
            (
                Some("mcp_anywork_anywork_list_agents"),
                None,
                true,
                "antigravity separator",
            ),
            (
                Some("mcp__anywork__anywork_list_agents"),
                None,
                true,
                "claude separator",
            ),
            (
                Some("mcp:anywork:anywork_list_agents"),
                None,
                true,
                "colon separator",
            ),
            (
                Some("mcp/anywork/anywork_list_agents"),
                None,
                true,
                "slash separator",
            ),
            (
                Some("mcp.anywork.anywork_list_agents"),
                None,
                true,
                "dot separator",
            ),
            (
                Some("mcp-anywork-anywork_list_agents"),
                None,
                true,
                "hyphen separator",
            ),
            (
                Some("anywork_anywork_list_agents"),
                None,
                true,
                "server prefix",
            ),
            (
                Some("mcp_anywork_anywork_list_agents"),
                Some(&listed),
                true,
                "consistent name and meta",
            ),
            (
                Some("mcp_anywork_anywork_list_agents"),
                Some(&flag_only),
                true,
                "true flag without mcp object",
            ),
            (None, None, false, "absent identity"),
            (Some("anywork_list_agents"), None, false, "bare tool name"),
            (
                Some("mcp_anywork_anywork_list_agents_extra"),
                None,
                false,
                "trailing suffix",
            ),
            (
                Some("mcp_other_anywork_list_agents"),
                None,
                false,
                "other server in name",
            ),
            (None, Some(&other_server), false, "other server in meta"),
            (
                Some("mcp_anywork_anywork_unknown"),
                None,
                false,
                "unknown tool in name",
            ),
            (None, Some(&unknown_tool), true, "unknown tool in meta"),
            (
                Some("mcp_anywork_anywork_list_agents"),
                Some(&rejected_flag),
                false,
                "false mcp flag rejects a valid name",
            ),
            (
                Some("mcp_anywork_anywork_list_agents"),
                Some(&waiting),
                true,
                "name and meta tool mismatch",
            ),
            (
                Some("bash"),
                Some(&listed),
                false,
                "disallowed name with valid meta",
            ),
            (
                Some("anywork_list_agents"),
                Some(&listed),
                true,
                "registered unprefixed host mcp tool with valid meta",
            ),
            (
                Some("anywork_list_agents"),
                None,
                false,
                "unprefixed tool without server declaration",
            ),
        ];
        for (name, meta, expected, label) in cases {
            assert_eq!(
                matches_host_mcp_tool_call(
                    PermissionToolCall {
                        name,
                        meta,
                        request_meta: None,
                        wrapped_mcp_server: None
                    },
                    &tools
                ),
                expected,
                "{label}"
            );
        }
        let gemini_cli = meta(serde_json::json!({
            "gemini-cli": {"serverName": "anywork"},
        }));
        let gemini_cli_other = meta(serde_json::json!({
            "gemini-cli": {"serverName": "other"},
        }));
        assert!(matches_host_mcp_tool_call(
            PermissionToolCall {
                name: None,
                meta: Some(&gemini_cli),
                request_meta: None,
                wrapped_mcp_server: None,
            },
            &tools
        ));
        assert!(matches_host_mcp_tool_call(
            PermissionToolCall {
                name: None,
                meta: None,
                request_meta: Some(&server_only),
                wrapped_mcp_server: None,
            },
            &tools
        ));
        assert!(!matches_host_mcp_tool_call(
            PermissionToolCall {
                name: None,
                meta: Some(&server_only),
                request_meta: Some(&gemini_cli_other),
                wrapped_mcp_server: None,
            },
            &tools
        ));
    }
}

mod future_sizes {
    use super::*;
    use pl_tool::collaboration::thread::{AgentCloseOptions, AgentControlHost, AgentSpawn};
    use rmcp::{RoleServer, ServerHandler, model::CallToolRequestParams, service::RequestContext};

    fn bounded<Input, F: std::future::Future + std::marker::Send>(
        _: impl FnOnce(Input) -> F,
    ) -> usize {
        std::mem::size_of::<F>()
    }

    #[test]
    fn host_mcp_handler_future_sizes() {
        bounded(
            |(handler, value, context): (&'static Handler, Value, AgentCallContext)| {
                handler.invoke_domain("anywork_wait", value, context, None)
            },
        );
        let request = bounded(
            |(handler, request, context): (
                &'static HostMcpService<Handler>,
                CallToolRequestParams,
                RequestContext<RoleServer>,
            )| handler.call_tool(request, context),
        );
        bounded(
            |(host, context, request): (&'static StudioAgentHost, AgentCallContext, AgentSpawn)| {
                host.spawn(context, request)
            },
        );
        bounded(|(host, context): (&'static StudioAgentHost, AgentCallContext)| host.list(context));
        bounded(
            |(host, context): (&'static StudioAgentHost, AgentCallContext)| {
                host.close(context, "child", AgentCloseOptions::skip_evaluation(false))
            },
        );
        bounded(
            |(host, context, request): (
                &'static StudioAgentHost,
                AgentCallContext,
                crate::ListDelegationModelsRequest,
            )| host.list_delegation_models(context, request),
        );
        bounded(
            |(host, context, request): (
                &'static StudioAgentHost,
                AgentCallContext,
                crate::GetDelegationModelsRequest,
            )| host.get_delegation_models(context, request),
        );
        assert!(request <= 16 * 1024, "tool request inlines {request} bytes");
    }
}

mod catalog_installer_join {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::task::Context;
    use std::time::Duration;

    use tokio::task::JoinHandle;

    async fn join_installer(
        installer: &mut Option<JoinHandle<()>>,
        deadline: tokio::time::Instant,
    ) -> anyhow::Result<()> {
        tokio::time::timeout_at(deadline, super::join_installer(installer))
            .await
            .map_err(|_| anyhow::anyhow!("catalog installer remains pending"))??;
        Ok(())
    }

    fn deadline_in(duration: Duration) -> tokio::time::Instant {
        tokio::time::Instant::now() + duration
    }

    /// An installer parked in an uninterruptible section: `abort()` cannot take effect until the
    /// task reaches an await point, which mirrors a build that has not noticed the close yet.
    fn installed_spinner(started: &Arc<AtomicBool>, release: &Arc<AtomicBool>) -> JoinHandle<()> {
        let started = started.clone();
        let release = release.clone();
        tokio::spawn(async move {
            started.store(true, Ordering::Release);
            while !release.load(Ordering::Acquire) {
                std::hint::spin_loop();
            }
        })
    }

    /// An installer parked at an await point: it never finishes on its own and holds no worker
    /// thread while parked, so only the close's `abort()` can end it.
    fn parked_installer(started: &Arc<AtomicBool>) -> JoinHandle<()> {
        let started = started.clone();
        tokio::spawn(async move {
            started.store(true, Ordering::Release);
            std::future::pending::<()>().await;
        })
    }

    async fn wait_until(condition: impl Fn() -> bool) {
        while !condition() {
            tokio::task::yield_now().await;
        }
    }

    #[tokio::test]
    async fn a_finished_installer_is_joined_and_released() {
        let mut installer = Some(tokio::spawn(async {}));
        join_installer(&mut installer, deadline_in(Duration::from_secs(5)))
            .await
            .expect("a finished installer joins");
        assert!(
            installer.is_none(),
            "the terminal installer must not keep a handle"
        );

        // A later close has nothing left to join; polling a completed handle would panic.
        join_installer(&mut installer, deadline_in(Duration::from_secs(5)))
            .await
            .expect("a joined installer is never polled again");
    }

    #[tokio::test]
    async fn a_cancelled_installer_is_terminal() {
        let started = Arc::new(AtomicBool::new(false));
        let mut installer = Some(parked_installer(&started));
        wait_until(|| started.load(Ordering::Acquire)).await;

        join_installer(&mut installer, deadline_in(Duration::from_secs(5)))
            .await
            .expect("an aborted installer is terminal");
        assert!(installer.is_none());
    }

    /// A close that cannot join the installer reports pending and keeps the very same handle; the
    /// retried close joins that task instead of starting over or leaking it.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn an_installer_that_has_not_exited_keeps_its_handle_for_the_retry() {
        let (started, release) = (
            Arc::new(AtomicBool::new(false)),
            Arc::new(AtomicBool::new(false)),
        );
        let mut installer = Some(installed_spinner(&started, &release));
        wait_until(|| started.load(Ordering::Acquire)).await;
        let installer_id = installer.as_ref().map(JoinHandle::id);

        let pending = join_installer(&mut installer, deadline_in(Duration::from_millis(50)))
            .await
            .expect_err("an installer that has not exited keeps the close pending");
        assert!(pending.to_string().contains("remains pending"), "{pending}");
        assert_eq!(
            installer.as_ref().map(JoinHandle::id),
            installer_id,
            "the close keeps the original installer handle"
        );

        release.store(true, Ordering::Release);
        wait_until(|| installer.as_ref().is_some_and(JoinHandle::is_finished)).await;
        join_installer(&mut installer, deadline_in(Duration::from_secs(5)))
            .await
            .expect("the retried close joins the original installer");
        assert!(installer.is_none());
    }

    /// Cancelling the outer close while it waits for the installer leaves the handle where the
    /// next close attempt finds it, and that retry still joins the same single task.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_close_cancelled_mid_join_keeps_the_same_installer_for_the_retry() {
        let (started, release) = (
            Arc::new(AtomicBool::new(false)),
            Arc::new(AtomicBool::new(false)),
        );
        let mut installer = Some(installed_spinner(&started, &release));
        wait_until(|| started.load(Ordering::Acquire)).await;
        let installer_id = installer.as_ref().map(JoinHandle::id);

        {
            let waker = futures::task::noop_waker();
            let mut context = Context::from_waker(&waker);
            let mut close = Box::pin(join_installer(
                &mut installer,
                deadline_in(Duration::from_secs(30)),
            ));
            assert!(
                std::future::Future::poll(close.as_mut(), &mut context).is_pending(),
                "the join cannot finish while the installer is still running"
            );
            // The whole close future is dropped here, exactly as a cancelled close would be.
        }
        assert_eq!(
            installer.as_ref().map(JoinHandle::id),
            installer_id,
            "a cancelled close must leave the installer handle in place"
        );

        release.store(true, Ordering::Release);
        wait_until(|| installer.as_ref().is_some_and(JoinHandle::is_finished)).await;
        join_installer(&mut installer, deadline_in(Duration::from_secs(5)))
            .await
            .expect("the retried close joins the same installer");
        assert!(installer.is_none());
    }

    #[tokio::test]
    async fn close_failure_survives_its_join_slot_for_host_transport() {
        let mut transport = super::HostTransport {
            shutdown: Default::default(),
            join: Some(tokio::spawn(async {
                Err(std::io::Error::other("fixture I/O failure"))
            })),
            sessions: None,
            ipc: None,
            handlers: Default::default(),
            terminal_error: None,
        };
        for _ in 0..2 {
            assert_eq!(
                transport.close().await,
                Err(super::HostTransportCloseError {
                    kind: crate::StudioErrorCode::Unavailable,
                    endpoint_pending: false
                })
            );
            assert!(transport.join.is_none());
        }
    }

    #[tokio::test]
    async fn a_panicking_installer_is_a_visible_close_failure() {
        let mut installer = Some(tokio::spawn(async {
            panic!("catalog installer regression failure")
        }));
        wait_until(|| installer.as_ref().is_some_and(JoinHandle::is_finished)).await;

        let error = join_installer(&mut installer, deadline_in(Duration::from_secs(5)))
            .await
            .expect_err("a panicked installer must fail the close");
        assert!(
            error
                .downcast_ref::<tokio::task::JoinError>()
                .is_some_and(tokio::task::JoinError::is_panic),
            "the panic stays a visible close failure: {error:?}"
        );
        assert!(installer.is_none());
    }
}
