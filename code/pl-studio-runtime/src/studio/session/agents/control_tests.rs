//! Real Native owners and tool bindings; only physical preparation is replaced.
use super::*;
use crate::session::{ChildThreadRequest, StudioChildFactory, StudioThreadSpec, ThreadActivation};
use any_agent::tool::opaque::CallContext;
use pl_agent_tool::Tool;

fn call(agent: &str) -> AgentCallContext {
    AgentCallContext {
        caller: crate::AgentId::new(agent).unwrap(),
        call_id: "trusted-call".into(),
        cancellation: Default::default(),
    }
}

fn native_call(thread: &str) -> CallContext {
    CallContext {
        thread_id: thread.into(),
        turn_id: "turn".into(),
        call_id: "trusted-call".into(),
        grant: Default::default(),
        context: Default::default(),
        history_fence: 0,
        model_projection: None,
        tasks: None,
        cancellation: Default::default(),
        extensions: Arc::new(Default::default()),
        catalog: Arc::from([]),
        extension_sequence: 0,
    }
}

fn host(owner: &SessionRuntime, thread: &str) -> Arc<StudioAgentHost> {
    Arc::new(archive_tests::host(owner, thread))
}

fn frontend(
    host: Arc<StudioAgentHost>,
    kind: AgentControlKind,
) -> ThreadAgentControl<StudioAgentHost> {
    ThreadAgentControl::new(
        host.clone(),
        kind,
        kind.declaration(&host.spawn_profiles(), host.delegation().mode)
            .unwrap()
            .unwrap(),
        host.identity.clone(),
        move || host.validate_instance(),
    )
}

async fn member(
    owner: &SessionRuntime,
    root: &std::path::Path,
    thread: &str,
    agent: &str,
    parent: Option<(&str, &str)>,
) -> any_agent::thread::AgentHost {
    let mut identity = ThreadActivation::native_test(thread, parent.map(|(thread, _)| thread));
    identity.agent.session_id = owner.id().clone();
    identity.agent.agent_id = crate::AgentId::new(agent).unwrap();
    identity.agent.parent_agent_id = parent.map(|(_, agent)| crate::AgentId::new(agent).unwrap());
    owner.install_explicit_activation(identity);
    owner
        .assemble(archive_tests::spec(
            thread.into(),
            parent.map(|(thread, _)| thread.into()),
            root,
        ))
        .await
        .unwrap()
}

#[tokio::test]
async fn malformed_member_extension_does_not_hide_healthy_siblings() {
    let dir = tempfile::tempdir().unwrap();
    let owner = SessionRuntime::default();
    member(&owner, dir.path(), "root", "parent", None).await;
    member(
        &owner,
        dir.path(),
        "healthy",
        "sibling",
        Some(("root", "parent")),
    )
    .await;
    let mut activation = ThreadActivation::native_test("broken", Some("root"));
    activation.agent.session_id = owner.id().clone();
    activation.agent.agent_id = crate::AgentId::new("damaged").unwrap();
    activation.agent.parent_agent_id = Some(crate::AgentId::new("parent").unwrap());
    owner.install_explicit_activation(activation);
    let mut spec = archive_tests::spec("broken".into(), Some("root".into()), dir.path());
    spec.initial_extensions.insert(
        crate::studio::model_route::AGENT_PROFILE_EXTENSION.into(),
        OpaquePayload::text("invalid profile"),
    );
    owner.assemble(spec).await.unwrap();
    let rows = host(&owner, "root").list(call("parent")).await.unwrap();
    assert_eq!(rows.len(), 3);
    let broken = rows.iter().find(|row| row["id"] == "damaged").unwrap();
    assert_eq!(broken["parentId"], "parent");
    assert_eq!(broken["residency"], "resident");
    assert_eq!(broken["lifecycle"]["kind"], "unknown");
    assert_eq!(broken["activity"]["kind"], "unknown");
    assert!(
        broken["snapshotError"]
            .as_str()
            .is_some_and(|error| !error.is_empty())
    );
    assert_eq!(broken["actions"], serde_json::json!(["close"]));
    let sibling = rows.iter().find(|row| row["id"] == "sibling").unwrap();
    assert_eq!(sibling["activity"]["kind"], "idle");
    assert_eq!(sibling["actions"], serde_json::json!(["send", "close"]));
    assert!(owner.close_session().await.is_empty());
}

#[tokio::test]
async fn automatic_account_refresh_freezes_revisions_without_inventing_roles() {
    let dir = tempfile::tempdir().unwrap();
    let owner = SessionRuntime::default();
    member(&owner, dir.path(), "native-root", "root-member", None).await;
    let mut host = host(&owner, "native-root").as_ref().clone();
    assert!(
        !host.admits_automatic_acp(),
        "fixed roots do not derive ACP entries"
    );
    host.selection.mode = crate::DelegationMode::Automatic;
    assert!(host.admits_automatic_acp());

    let mut accounts = AcpDefinitionsSnapshot::default();
    for (id, enabled) in [("peer.A", true), ("peer-a", true), ("disabled", false)] {
        let mut definition = crate::config::AcpServiceDefinition::template(
            id.into(),
            "Same Display Name".into(),
            crate::config::AcpProvider::Antigravity,
        );
        definition.enabled = enabled;
        accounts.definitions.insert(
            id.into(),
            AcpDefinitionEntry {
                definition,
                connection_revision: 4,
                document_revision: 2,
            },
        );
    }
    let existing_profile_ids = host
        .catalog
        .profiles
        .iter()
        .map(|profile| profile.definition.definition_id.clone())
        .collect::<Vec<_>>();
    host.freeze_automatic_accounts(&accounts);
    let declared = host.spawn_profiles();
    assert_eq!(
        declared
            .iter()
            .map(|profile| profile.profile_id.clone())
            .collect::<Vec<_>>(),
        existing_profile_ids
    );
    assert!(
        declared
            .iter()
            .all(|profile| !profile.profile_id.starts_with("automatic-acp:"))
    );
    assert_eq!(host.automatic_acp.len(), 2);
    assert_eq!(host.automatic_acp.get("peer-a"), Some(&4));
    assert!(!host.automatic_acp.contains_key("disabled"));
    let frozen = host.clone();

    let updated = accounts.definitions.get_mut("peer.A").unwrap();
    updated.definition.display_name = "Renamed".into();
    updated.connection_revision = 5;
    accounts
        .definitions
        .get_mut("peer-a")
        .unwrap()
        .definition
        .enabled = false;
    host.freeze_automatic_accounts(&accounts);
    let refreshed = host.spawn_profiles();
    assert_eq!(
        refreshed.len(),
        declared.len(),
        "account changes do not create profile identities"
    );
    assert_eq!(
        host.automatic_acp.get("peer.A"),
        Some(&5),
        "display name is not identity"
    );
    assert_eq!(
        frozen.automatic_acp.get("peer.A"),
        Some(&4),
        "in-flight catalog stays frozen"
    );
    assert!(!host.automatic_acp.contains_key("peer-a"));
    assert_eq!(host.automatic_acp.len(), 1);
    owner.close("native-root").await.unwrap();
}

#[tokio::test]
async fn product_tree_controls_native_members_with_distinct_typed_ids() {
    let dir = tempfile::tempdir().unwrap();
    let owner = SessionRuntime::default();
    member(&owner, dir.path(), "native-root", "root-member", None).await;
    member(
        &owner,
        dir.path(),
        "native-child",
        "child-member",
        Some(("native-root", "root-member")),
    )
    .await;
    {
        let mut state = owner.0.state();
        // Native binding metadata cannot redefine the product member tree.
        state
            .session
            .members
            .native_mut("native-root")
            .unwrap()
            .parent_id = Some("irrelevant".into());
        state
            .session
            .members
            .native_mut("native-child")
            .unwrap()
            .parent_id = None;
    }
    let root = host(&owner, "native-root");
    let mut foreign = ThreadActivation::native_test("foreign-native", None);
    foreign.agent.session_id = crate::SessionId::new("other-session").unwrap();
    owner.install_explicit_activation(foreign);
    let rejected = owner
        .assemble(archive_tests::spec(
            "foreign-native".into(),
            None,
            dir.path(),
        ))
        .await
        .unwrap_err();
    assert!(matches!(rejected, ThreadAssemblyError::Identity(_)));
    assert!(matches!(
        root.interrupt(call("root-member"), "foreign-native").await,
        Err(ControlError::Missing(_))
    ));
    let rows = root.list(call("root-member")).await.unwrap();
    assert_eq!(rows.len(), 2);
    assert!(rows.iter().all(|row| row["backend"] == "native"));
    let child = rows.iter().find(|row| row["id"] == "child-member").unwrap();
    assert_eq!(child["parentId"], "root-member");
    assert_eq!(child["residency"], "resident");
    assert_eq!(child["lifecycle"]["kind"], "open");
    assert_eq!(child["activity"]["kind"], "idle");
    assert!(
        child["actions"]
            .as_array()
            .unwrap()
            .iter()
            .any(|a| a == "send")
    );
    assert!(
        !child["actions"]
            .as_array()
            .unwrap()
            .iter()
            .any(|a| a == "interrupt")
    );
    assert_eq!(
        rows.iter().find(|row| row["id"] == "root-member").unwrap()["actions"],
        serde_json::json!([])
    );
    assert!(matches!(
        root.interrupt(call("root-member"), "child-member").await,
        Err(ControlError::StaleExecution(_))
    ));
    assert!(matches!(
        root.interrupt(call("root-member"), "root-member").await,
        Err(ControlError::Relationship { .. })
    ));
    let child = host(&owner, "native-child");
    assert!(matches!(
        child.interrupt(call("child-member"), "root-member").await,
        Err(ControlError::Relationship { .. })
    ));
    assert!(
        root.list(call("child-member")).await.is_err(),
        "trusted caller still must match the frozen binding"
    );
    assert!(owner.close_session().await.is_empty());
}

#[tokio::test]
async fn old_native_tools_cannot_rebind_a_reactivated_member() {
    let dir = tempfile::tempdir().unwrap();
    let owner = SessionRuntime::default();
    member(&owner, dir.path(), "native-root", "root-member", None).await;
    let old_host = host(&owner, "native-root");
    let old = frontend(old_host.clone(), AgentControlKind::List);
    let json = || OpaquePayload::new("application/json", 1, "{}").unwrap();
    assert!(
        old.execute(json(), native_call("other-native"))
            .await
            .is_err()
    );
    assert!(
        old.execute(json(), native_call("native-root"))
            .await
            .is_ok()
    );
    owner.close("native-root").await.unwrap();
    member(&owner, dir.path(), "native-root", "root-member", None).await;
    assert!(
        old.execute(json(), native_call("native-root"))
            .await
            .is_err()
    );
    assert!(old_host.list(call("root-member")).await.is_err());
    let current = host(&owner, "native-root");
    assert_eq!(current.list(call("root-member")).await.unwrap().len(), 1);
    owner
        .0
        .state()
        .session
        .close
        .sealed_agents
        .insert("native-root".into(), 1);
    assert!(current.list(call("root-member")).await.is_err());
    owner
        .0
        .state()
        .session
        .close
        .sealed_agents
        .remove("native-root");
    crate::studio::agent_close::seal_execution(&owner.thread("native-root").unwrap())
        .await
        .unwrap();
    assert!(current.list(call("root-member")).await.is_err());
    assert!(owner.close_session().await.is_empty());
}

#[tokio::test]
async fn native_send_replays_the_original_receipt_and_rejects_changed_body() {
    let dir = tempfile::tempdir().unwrap();
    let owner = SessionRuntime::default();
    member(&owner, dir.path(), "native-root", "root-member", None).await;
    let child = member(
        &owner,
        dir.path(),
        "native-child",
        "child-member",
        Some(("native-root", "root-member")),
    )
    .await;
    let sequence = child
        .send_message(any_agent::thread::inbox::ThreadMessage {
            kind: any_agent::context::AgentMessageKind::Report,
            id: format!(
                "agent-message:{}:native-root:trusted-call",
                "native-root".len()
            ),
            source_id: "agent:native-root".into(),
            payload: OpaquePayload::text("same"),
            context: vec![ContextContent::Text {
                text: Arc::from("same"),
            }],
        })
        .await
        .unwrap();
    let tool = frontend(host(&owner, "native-root"), AgentControlKind::Send);
    let input = |body: &str| {
        OpaquePayload::new(
            "application/json",
            1,
            serde_json::json!({"target":"child-member", "message":body}).to_string(),
        )
        .unwrap()
    };
    let receipt = tool
        .execute(input("same"), native_call("native-root"))
        .await
        .unwrap();
    let receipt = receipt.data().expect("message receipt data");
    assert_eq!(receipt["sequence"], sequence);
    assert_eq!(receipt["target"], "child-member");
    assert!(
        tool.execute(input("changed"), native_call("native-root"))
            .await
            .is_err()
    );
    assert_eq!(child.snapshot().inbox_sequence, sequence);
    assert!(
        child.snapshot().execution.is_none(),
        "a duplicate must not start or stop execution"
    );
    assert!(child.snapshot().inputs.is_empty());
    assert!(owner.close_session().await.is_empty());
}

#[derive(Debug)]
struct PhysicalFactory {
    owner: Weak<Registry>,
    path: std::path::PathBuf,
    wait_for_cancel: bool,
}

impl StudioChildFactory<crate::session::NativeResources> for PhysicalFactory {
    type Admission = ();
    async fn admit(
        &self,
        _: &str,
        _: crate::DelegationSettings,
        _: Option<crate::NewThreadModelRoute>,
    ) -> Result<(), ThreadAssemblyError> {
        Ok(())
    }

    async fn prepare(
        &self,
        request: ChildThreadRequest,
        _: (),
    ) -> Result<StudioThreadSpec, ThreadAssemblyError> {
        if self.wait_for_cancel {
            request.cancellation.cancelled().await;
            return Err(ThreadAssemblyError::Closed);
        }
        let mut activation = ThreadActivation::native_test(&request.id, Some(&request.caller));
        let owner = SessionRuntime(self.owner.upgrade().unwrap());
        activation.agent.session_id = owner.id().clone();
        activation.agent.parent_agent_id = Some(
            owner
                .0
                .state()
                .session
                .members
                .get(&request.caller)
                .expect("caller")
                .identity()
                .agent_id
                .clone(),
        );
        owner.install_explicit_activation(activation);
        let mut spec = archive_tests::spec(request.id, Some(request.caller), &self.path);
        let assignment = crate::AgentWorkspaceAssignmentSnapshot {
            mode: crate::AgentWorkspaceMode::Directory,
            project_root: self.path.to_string_lossy().into_owned(),
            root: self.path.to_string_lossy().into_owned(),
            writable_paths: Some(Vec::new()),
            worktree: None,
            review_target: None,
        };
        spec.initial_extensions.insert(
            crate::studio::workspace_receipt::EXTENSION.into(),
            crate::studio::workspace_receipt::to_payload(&assignment).unwrap(),
        );
        Ok(spec)
    }

    async fn discard_unpublished(
        &self,
        _: &str,
        _: Option<&crate::studio::WorkspaceUsageLease>,
        _: pl_tool::collaboration::thread::WorkspaceRelease,
    ) -> Result<(), ThreadAssemblyError> {
        Ok(())
    }
}

async fn spawning_owner(path: &std::path::Path, wait_for_cancel: bool) -> SessionRuntime {
    let owner = SessionRuntime::default();
    owner.observe_assembly(Default::default()).unwrap();
    owner
        .set_child_factory(PhysicalFactory {
            owner: Arc::downgrade(&owner.0),
            path: path.into(),
            wait_for_cancel,
        })
        .unwrap();
    let root = member(&owner, path, "native-root", "root-member", None).await;
    root.mutate_extensions(vec![
        any_agent::thread::extensions::ExtensionMutation::Put {
            id: crate::studio::delegation::EXTENSION.into(),
            expected_revision: None,
            payload: crate::studio::delegation::encode(Default::default()).unwrap(),
        },
    ])
    .await
    .unwrap();
    owner
}

#[tokio::test]
async fn unpublished_fixed_role_cannot_be_admitted_by_a_permissive_factory() {
    let dir = tempfile::tempdir().unwrap();
    let owner = spawning_owner(dir.path(), false).await;
    let request = pl_agent_tool::typed::decode_json(
        r#"{"profileId":"not-published","taskSummary":"reject missing role","message":"no task"}"#,
    )
    .unwrap();
    let rejected = host(&owner, "native-root")
        .spawn(call("root-member"), request)
        .await
        .unwrap_err();
    let ControlError::Service(source) = &rejected else {
        panic!("unexpected rejection: {rejected:?}");
    };
    assert!(
        matches!(
            source.downcast_ref::<ThreadAssemblyError>(),
            Some(ThreadAssemblyError::Configuration(
                pl_studio_config::ConfigRuntimeError::Core(pl_protocol::PureError::ConfigError(message))
            )) if message.contains("not-published")
        ),
        "{rejected:?}"
    );
    assert_eq!(owner.0.state().session.unpublished_children().count(), 0);
    assert_eq!(owner.0.state().session.members.len(), 1);
    owner.close("native-root").await.unwrap();
}

#[tokio::test]
async fn preparing_capacity_and_root_policy_use_product_membership() {
    let dir = tempfile::tempdir().unwrap();
    let owner = spawning_owner(dir.path(), false).await;
    let request: AgentSpawn = pl_agent_tool::typed::decode_json(
        r#"{"profileId":"review-fixture","taskSummary":"invalid review","message":"test","reviewTargetAgentId":"root-member"}"#,
    ).unwrap();
    let error = host(&owner, "native-root")
        .spawn(call("root-member"), request)
        .await
        .unwrap_err();
    assert!(matches!(
        error,
        ControlError::Service(source) if matches!(source.downcast_ref::<ThreadAssemblyError>(), Some(ThreadAssemblyError::ReviewTargetInvalid(_)))
    ));
    assert!(
        owner
            .0
            .state()
            .session
            .unpublished_children()
            .next()
            .is_none()
    );
    member(
        &owner,
        dir.path(),
        "native-child",
        "child-member",
        Some(("native-root", "root-member")),
    )
    .await;
    {
        let mut state = owner.0.state();
        state
            .session
            .members
            .native_mut("native-root")
            .unwrap()
            .parent_id = Some("irrelevant".into());
        state
            .session
            .members
            .native_mut("native-child")
            .unwrap()
            .parent_id = None;
    }
    assert!(matches!(
        owner.reserve_child(&call("child-member")),
        Err(ThreadAssemblyError::ChildDepth)
    ));
    let mut reservations = Vec::new();
    let context = call("root-member");
    for _ in 0..14 {
        reservations.push(owner.reserve_child(&context).unwrap().1);
    }
    assert!(matches!(
        owner.reserve_child(&call("root-member")),
        Err(ThreadAssemblyError::ChildCapacity(16))
    ));
    let rows = host(&owner, "native-root")
        .list(call("root-member"))
        .await
        .unwrap();
    assert_eq!(rows.len(), 16);
    let preparing = rows
        .iter()
        .filter(|row| row["residency"] == "preparing")
        .collect::<Vec<_>>();
    assert_eq!(preparing.len(), 14);
    for row in preparing {
        assert_eq!(row["parentId"], "root-member");
        assert_eq!(row["activity"]["kind"], "unknown");
        assert_eq!(row["actions"], serde_json::json!([]));
        assert!(row.get("pendingInputs").is_none() && row.get("runningTasks").is_none());
    }
    context.cancellation.cancel();
    assert!(
        !reservations[0].cancellation.is_cancelled(),
        "call cancellation is not child lifetime"
    );
    drop(reservations);
    assert!(owner.close_session().await.is_empty());
}

#[tokio::test]
async fn call_cancellation_settles_the_original_unpublished_preparation() {
    let dir = tempfile::tempdir().unwrap();
    let owner = spawning_owner(dir.path(), true).await;
    let context = call("root-member");
    let cancellation = context.cancellation.clone();
    let request = pl_agent_tool::typed::decode_json(
        r#"{"profileId":"fixture","taskSummary":"cancel preparation","message":"test"}"#,
    )
    .unwrap();
    let host = host(&owner, "native-root");
    let spawn = host.spawn(context, request);
    tokio::pin!(spawn);
    assert!(futures::poll!(&mut spawn).is_pending());
    assert_eq!(owner.0.state().session.unpublished_children().count(), 1);
    cancellation.cancel();
    assert!(
        tokio::time::timeout(std::time::Duration::from_secs(2), spawn)
            .await
            .unwrap()
            .is_err()
    );
    assert!(
        owner
            .0
            .state()
            .session
            .unpublished_children()
            .next()
            .is_none()
    );
    assert!(
        owner
            .0
            .state()
            .session
            .activation
            .preparing_children()
            .next()
            .is_none()
    );
    assert!(owner.close_session().await.is_empty());
}

mod publication_commit {
    use super::*;
    use crate::studio::StudioStore;
    use crate::test_support::storage::close_factory;
    use any_agent::model::{
        DynModelSession, Model, ModelError, ModelFactory, ModelRequest, ModelSession,
        ModelStepOutput, ModelToolCall, PreparedModelCall,
    };
    use sea_orm::ConnectionTrait;

    struct PersistentFactory {
        physical: PhysicalFactory,
        store: StudioStore,
    }

    impl std::fmt::Debug for PersistentFactory {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("PersistentFactory")
        }
    }

    impl StudioChildFactory<crate::session::NativeResources> for PersistentFactory {
        type Admission = ();

        async fn admit(
            &self,
            _: &str,
            _: crate::DelegationSettings,
            _: Option<crate::NewThreadModelRoute>,
        ) -> Result<(), ThreadAssemblyError> {
            Ok(())
        }

        async fn prepare(
            &self,
            request: ChildThreadRequest,
            _: (),
        ) -> Result<StudioThreadSpec, ThreadAssemblyError> {
            let mut record = crate::Thread::placeholder(&request.id);
            record.workspace_id = "publication-project".into();
            record.root_thread_id = SessionRuntime(self.physical.owner.upgrade().unwrap())
                .id()
                .to_string();
            record.parent_thread_id = Some(request.caller.clone());
            record.workspace_path = self.physical.path.to_string_lossy().into_owned();
            crate::test_support::storage::register_test_thread(&self.store, &record)
                .await
                .map_err(|source| ThreadAssemblyError::Resource {
                    operation: "commit fixture child directory",
                    source: source.into_boxed_dyn_error(),
                })?;
            self.physical.prepare(request, ()).await
        }

        async fn discard_unpublished(
            &self,
            _: &str,
            _: Option<&crate::studio::WorkspaceUsageLease>,
            _: pl_tool::collaboration::thread::WorkspaceRelease,
        ) -> Result<(), ThreadAssemblyError> {
            Ok(())
        }
    }

    struct SpawnModel;
    struct SpawnSession(bool);
    impl Model for SpawnModel {
        async fn open_session(&self) -> Result<DynModelSession, ModelError> {
            Ok(DynModelSession::new(SpawnSession(false)))
        }
    }
    impl ModelSession for SpawnSession {
        async fn prepare(
            &mut self,
            request: ModelRequest,
        ) -> Result<PreparedModelCall, ModelError> {
            let calls = if std::mem::replace(&mut self.0, true) {
                Vec::new()
            } else {
                let program = request
                    .tools
                    .iter()
                    .find(|tool| tool.tool_id == "run_code")
                    .expect("Native Program declaration");
                let input = "--! wake_ms=-1\nreturn tools.spawn_agent{profileId='fixture', taskSummary='publication failure', message='must not be admitted'}";
                vec![ModelToolCall {
                    call_id: "publish-commit".into(),
                    tool_id: "run_code".into(),
                    arguments: OpaquePayload::text(input.to_owned()),
                    rejection: None,
                    presentation_contract: program.presentation_contract.clone(),
                }]
            };
            Ok(PreparedModelCall::new(async move {
                Ok(ModelStepOutput {
                    turn_action: Default::default(),
                    attempt_id: request.attempt_id,
                    base_context_revision: request.context.revision,
                    content: vec![ContextContent::Text {
                        text: Arc::from("fixture step"),
                    }],
                    tool_calls: calls,
                    private_context: None,
                    usage: Default::default(),
                })
            }))
        }
        async fn close(&mut self) -> Result<(), ModelError> {
            Ok(())
        }
    }

    #[tokio::test]
    async fn sqlite_publication_failure_retains_native_receipt_and_closeable_child()
    -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let store = StudioStore::open(dir.path().join("data/studio.sqlite")).await?;
        let services = close_factory(&store)?;
        let owner = SessionRuntime::open(crate::SessionId::new("native-root")?);
        owner.set_child_factory(PersistentFactory {
            physical: PhysicalFactory {
                owner: Arc::downgrade(&owner.0),
                path: dir.path().into(),
                wait_for_cancel: false,
            },
            store: store.clone(),
        })?;
        services.install(&owner).await?;
        let mut record = crate::Thread::placeholder("native-root");
        record.workspace_id = "publication-project".into();
        record.root_thread_id = "native-root".into();
        record.workspace_path = dir.path().to_string_lossy().into_owned();
        crate::test_support::storage::register_test_thread(&store, &record).await?;
        let root = member(&owner, dir.path(), "native-root", "native-root", None).await;
        root.mutate_extensions(vec![
            any_agent::thread::extensions::ExtensionMutation::Put {
                id: crate::studio::delegation::EXTENSION.into(),
                expected_revision: None,
                payload: crate::studio::delegation::encode(Default::default())?,
            },
        ])
        .await?;
        let tool = frontend(host(&owner, "native-root"), AgentControlKind::Spawn);
        let prepared = pl_tool::binding::prepare_registration(
            "spawn_agent",
            tool.definition(),
            pl_model::completion::ToolCallPolicy::DirectOnly,
        )?;
        root.register_tools(crate::test_fixture_binding_host::native_tools(
            pl_tool::lua::LuaTool::new(),
            [tool.registration(prepared)],
        ))
        .await?;
        root.replace_model(ModelFactory::new(SpawnModel)).await?;
        // Reject only the real false -> true publication write, not preparation/assembly writes.
        store
            .database()
            .execute_unprepared(
                "CREATE TRIGGER reject_spawn_publication BEFORE UPDATE ON studio_objects
             WHEN NEW.object_kind='threadPreparation'
               AND json_extract(OLD.payload_json,'$.published')=0
               AND json_extract(NEW.payload_json,'$.published')=1
             BEGIN SELECT RAISE(ABORT,'controlled spawn publication rejection'); END",
            )
            .await?;
        tokio::time::timeout(
            std::time::Duration::from_secs(10),
            root.run_turn(any_agent::thread::TurnInput {
                turn_id: "publish".into(),
                attempt_prefix: "attempt-publish".into(),
                content: vec![ContextContent::Text {
                    text: Arc::from("spawn"),
                }],
                max_model_steps: any_agent::thread::ModelStepLimit::Limited(3.try_into()?),
                cancellation: Default::default(),
            }),
        )
        .await??;
        let effects = root.effects().await?;
        let deliveries = effects
            .iter()
            .flat_map(|effect| effect.deliveries.iter())
            .filter(|delivery| delivery.tool_id == "spawn_agent")
            .collect::<Vec<_>>();
        let [delivery] = deliveries.as_slice() else {
            panic!("expected one original spawn delivery");
        };
        assert!(matches!(
            &delivery.target,
            any_agent::thread::ToolDeliveryTarget::Nested { parent_call_id }
                if parent_call_id == "publish-commit"
        ));
        let any_agent::thread::ToolOutcome::Failed(error) = &delivery.outcome else {
            panic!("publication rejection must remain a failed Native tool call: {delivery:?}");
        };
        assert!(error.source.is::<ControlError>(), "{error:?}");
        let mut source: Option<&(dyn std::error::Error + 'static)> = Some(error.as_ref());
        let mut database_error = false;
        while let Some(cause) = source {
            database_error |= cause.downcast_ref::<sea_orm::DbErr>().is_some_and(|error| {
                error
                    .to_string()
                    .contains("controlled spawn publication rejection")
            });
            source = cause.source();
        }
        assert!(
            database_error,
            "the original typed SQLite error must survive Native delivery: {error:?}"
        );
        assert!(
            error
                .to_string()
                .contains("conversation preparation record"),
            "{error:?}"
        );
        assert_eq!(
            owner.0.state().session.members.len(),
            2,
            "the child was already published"
        );
        assert!(
            owner
                .0
                .state()
                .session
                .unpublished_children()
                .next()
                .is_none()
        );
        let receipt = delivery.output.data().expect("agent-control receipt data");
        assert_eq!(receipt["backend"], "native");
        assert_eq!(receipt["messageAccepted"], false);
        assert!(receipt.get("messageSequence").is_none());
        assert!(receipt.get("runRef").is_none());
        assert_eq!(
            receipt["workspace"]["root"],
            dir.path().to_string_lossy().as_ref()
        );
        let id = receipt["agentId"]
            .as_str()
            .expect("published member identity");
        let child = owner.thread(id).expect("memory publication remains ready");
        assert!(
            !owner
                .0
                .state()
                .session
                .unpublished_children()
                .any(|(child, _)| child == id)
        );
        assert!(!store.thread_preparation(id).await?.unwrap().published);
        assert!(child.snapshot().inbox.is_empty());
        assert!(child.snapshot().inputs.is_empty());
        assert!(child.snapshot().execution.is_none());
        store
            .database()
            .execute_unprepared("DROP TRIGGER reject_spawn_publication")
            .await?;
        owner.close(id).await?;
        assert!(owner.observed_thread(id).is_none());
        assert!(owner.close_session().await.is_empty());
        services.shutdown().await?;
        store.product().close().await?;
        Ok(())
    }
}
