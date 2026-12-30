//! Real spawn/assembly/retained-disposal interleavings; only the physical factory is a fixture.
use super::*;
use any_agent::thread::ThreadLifecycle;
use any_agent::tool::{ToolOutput, opaque::ToolError};

pub(super) fn host(owner: &SessionRuntime, id: &str) -> StudioAgentHost {
    let state = owner.0.state();
    let entry = state.session.members.get(id).expect("member");
    StudioAgentHost {
        registry: Arc::downgrade(&owner.0),
        identity: entry.identity().clone(),
        resources: AgentHostResources::Native(Arc::downgrade(
            &entry.native().unwrap().attachment.resources,
        )),
        catalog: test_roles(),
        automatic_acp: Default::default(),
        #[cfg(all(test, target_os = "linux"))]
        child_preparation_gate: None,
        selection: crate::studio::delegation::saved(&entry.native().unwrap().thread.snapshot())
            .unwrap()
            .unwrap_or_default(),
    }
}

fn test_roles() -> crate::config::AgentProfileCatalog {
    let mut catalog = crate::config::AgentProfileCatalog::default();
    for (id, workspace_mode) in [
        ("fixture", crate::AgentWorkspaceMode::Directory),
        ("review-fixture", crate::AgentWorkspaceMode::Review),
    ] {
        catalog.profiles.push(crate::AgentProfile {
            definition: crate::AgentDefinitionSnapshot {
                definition_id: id.into(),
                display_name: id.into(),
                description: "Test role".into(),
                when_to_use: "Test admission".into(),
                source: "fixture".into(),
                revision: "test-revision".into(),
                content_hash: "test-hash".into(),
            },
            enabled: true,
            system: false,
            workspace_mode,
            binding: crate::AgentBinding::Native(crate::NativeAgentConfig {
                route: None,
                system_instructions: None,
            }),
        });
    }
    catalog
}

use crate::session::{ChildThreadRequest, StudioChildFactory, StudioThreadSpec};
use any_agent::thread::extensions::ExtensionMutation;
use std::{
    future::Future,
    sync::{
        Mutex,
        atomic::{AtomicBool, Ordering},
    },
    task::Poll,
};

pub(crate) use crate::test_support::archive_test_spec as spec;

#[derive(Debug)]
struct SpawnFactory {
    id: Arc<Mutex<Option<String>>>,
    release: Arc<tokio::sync::Semaphore>,
    dispositions: Arc<Mutex<Vec<pl_tool::collaboration::thread::WorkspaceRelease>>>,
    root: std::path::PathBuf,
}
impl StudioChildFactory<crate::session::NativeResources> for SpawnFactory {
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
        *self.id.lock().unwrap() = Some(request.id.clone());
        self.release.acquire().await.unwrap().forget();
        Ok(spec(request.id, Some(request.caller), &self.root))
    }

    async fn discard_unpublished(
        &self,
        _: &str,
        _: Option<&crate::studio::WorkspaceUsageLease>,
        disposition: pl_tool::collaboration::thread::WorkspaceRelease,
    ) -> Result<(), ThreadAssemblyError> {
        self.dispositions.lock().unwrap().push(disposition);
        Ok(())
    }
}

#[derive(Debug)]
struct UnsupportedAdmission;

impl StudioChildFactory<crate::session::NativeResources> for UnsupportedAdmission {
    type Admission = ();

    async fn admit(
        &self,
        _: &str,
        _: crate::DelegationSettings,
        _: Option<crate::NewThreadModelRoute>,
    ) -> Result<(), ThreadAssemblyError> {
        Err(ThreadAssemblyError::UnsupportedBackend {
            backend: crate::AgentBackendKind::Acp,
        })
    }

    async fn prepare(
        &self,
        _: ChildThreadRequest,
        _: (),
    ) -> Result<StudioThreadSpec, ThreadAssemblyError> {
        panic!("unsupported admission must not enter preparation")
    }

    async fn discard_unpublished(
        &self,
        _: &str,
        _: Option<&crate::studio::WorkspaceUsageLease>,
        _: pl_tool::collaboration::thread::WorkspaceRelease,
    ) -> Result<(), ThreadAssemblyError> {
        panic!("unsupported admission must not own unpublished resources")
    }
}

/// Product environment replacement only; reservation, spawn ownership and failed disposal remain real.
pub(crate) async fn spawn_failed_archive_fixture(
    owner: SessionRuntime,
    root: String,
    factory: impl StudioChildFactory<crate::session::NativeResources>,
) -> Result<AgentSpawnResult, ControlError> {
    owner
        .0
        .state()
        .replace_child_factory_for_test(crate::session::children::ChildFactory::new(factory));
    let context = AgentCallContext {
        caller: crate::AgentId::new(root.clone()).unwrap(),
        call_id: "archive-first-write".into(),
        cancellation: Default::default(),
    };
    let request = AgentSpawn {
        parallel: None,
        handoff: Default::default(),
        profile_id: "fixture".into(),
        session_options: None,
        model_selection: None,
        task_summary: "archive first write".to_owned().try_into().unwrap(),
        message: "never delivered".into(),
        writable_paths: None,
        review_target_agent_id: None,
        review_feedback: None,
        metadata: serde_json::Value::Null,
    };
    let permit = owner.agent_operation(&root).await;
    host(&owner, &root)
        .spawn_owned(owner, context, request, permit, None)
        .await
}

#[tokio::test]
async fn unsupported_profile_fails_outer_spawn_before_reservation_or_review_workspace() {
    let root = tempfile::tempdir().unwrap();
    let owner = SessionRuntime::default();
    owner.set_child_factory(UnsupportedAdmission).unwrap();
    owner.install_explicit_activation(crate::session::ThreadActivation::native_test("root", None));
    let parent = owner
        .assemble(spec("root".into(), None, root.path()))
        .await
        .unwrap();
    parent
        .mutate_extensions(vec![ExtensionMutation::Put {
            id: crate::studio::delegation::EXTENSION.into(),
            expected_revision: None,
            payload: crate::studio::delegation::encode(Default::default()).unwrap(),
        }])
        .await
        .unwrap();
    let context = AgentCallContext {
        caller: crate::AgentId::new("root").unwrap(),
        call_id: "unsupported-spawn".into(),
        cancellation: Default::default(),
    };
    let request = AgentSpawn {
        parallel: None,
        handoff: Default::default(),
        profile_id: "review-fixture".into(),
        session_options: None,
        model_selection: None,
        task_summary: "must reject before review".to_owned().try_into().unwrap(),
        message: "must never be delivered".into(),
        writable_paths: None,
        review_target_agent_id: Some("root".into()),
        review_feedback: None,
        metadata: serde_json::Value::Null,
    };
    let permit = owner.agent_operation("root").await;
    let error = host(&owner, "root")
        .spawn_owned(owner.clone(), context, request, permit, None)
        .await
        .unwrap_err();
    assert!(matches!(
        match &error {
            ControlError::Service(source) => source.downcast_ref::<ThreadAssemblyError>(),
            _ => None,
        },
        Some(ThreadAssemblyError::UnsupportedBackend {
            backend: crate::AgentBackendKind::Acp
        })
    ));
    let state = owner.0.state();
    assert!(
        state
            .session
            .activation
            .preparing_children()
            .next()
            .is_none()
    );
    assert!(state.session.unpublished_children().next().is_none());
    assert_eq!(state.session.members.len(), 1);
}

#[tokio::test]
async fn archive_spawn_publication_failure_releases_child_permit_and_joins_root_spawn() {
    let root = tempfile::tempdir().unwrap();
    let owner = SessionRuntime::default();
    let id = Arc::new(Mutex::new(None));
    let release = Arc::new(tokio::sync::Semaphore::new(0));
    let dispositions = Arc::new(Mutex::new(Vec::new()));
    owner
        .set_child_factory(SpawnFactory {
            id: id.clone(),
            release: release.clone(),
            dispositions: dispositions.clone(),
            root: root.path().into(),
        })
        .unwrap();
    let observed = Arc::new(AtomicBool::new(false));
    let observed_child = observed.clone();
    owner
        .observe_assembly(crate::session::observation::ObservationCallbacks {
            observe: Arc::new(move |id, _, _| {
                if id != "root" {
                    observed_child.store(true, Ordering::SeqCst);
                }
            }),
            ..Default::default()
        })
        .unwrap();
    owner.install_explicit_activation(crate::session::ThreadActivation::native_test("root", None));
    let parent = owner
        .assemble(spec("root".into(), None, root.path()))
        .await
        .unwrap();
    parent
        .mutate_extensions(vec![ExtensionMutation::Put {
            id: crate::studio::delegation::EXTENSION.into(),
            expected_revision: None,
            payload: crate::studio::delegation::encode(Default::default()).unwrap(),
        }])
        .await
        .unwrap();
    let context = AgentCallContext {
        caller: crate::AgentId::new("root").unwrap(),
        call_id: "spawn".into(),
        cancellation: Default::default(),
    };
    let request = AgentSpawn {
        parallel: None,
        handoff: Default::default(),
        profile_id: "fixture".into(),
        model_selection: None,
        task_summary: "archive publication race".to_owned().try_into().unwrap(),
        session_options: None,
        message: "must never be delivered".into(),
        writable_paths: None,
        review_target_agent_id: None,
        review_feedback: None,
        metadata: serde_json::Value::Null,
    };
    let host = host(&owner, "root");
    let parent_operation = owner.agent_operation("root").await;
    let spawn = host.spawn_owned(owner.clone(), context, request, parent_operation, None);
    tokio::pin!(spawn);
    assert!(futures::poll!(&mut spawn).is_pending());
    let child_id = id.lock().unwrap().clone().unwrap();
    // The spawn is parked inside the factory's release gate, before child assembly; give the
    // child the same explicit typed identity the standalone roots use.
    owner.install_explicit_activation(crate::session::ThreadActivation::native_test(
        &child_id,
        Some("root"),
    ));
    let child_operation = owner.agent_operation(&child_id).await;
    release.add_permits(1);
    // The observer runs at the end of real assembly. With no review target or services there
    // is no await from that callback until spawn_owned queues on the held publication permit.
    futures::future::poll_fn(|cx| {
        assert!(spawn.as_mut().poll(cx).is_pending());
        if observed.load(Ordering::SeqCst) {
            Poll::Ready(())
        } else {
            Poll::Pending
        }
    })
    .await;
    let child = owner.observed_thread(&child_id).unwrap();
    assert!(child.snapshot().inputs.is_empty());
    let scope = owner.seal_archive_scope(&["root".into()]).unwrap();
    drop(child_operation);
    let result = tokio::time::timeout(std::time::Duration::from_secs(2), &mut spawn)
        .await
        .expect("publish rejection must not deadlock its own retained-disposal permit");
    assert!(result.is_err());
    tokio::time::timeout(
        std::time::Duration::from_secs(2),
        owner.drain_archive_preparations(&scope),
    )
    .await
    .expect("the failed spawn must also release the root permit")
    .unwrap();
    assert_eq!(
        *dispositions.lock().unwrap(),
        vec![pl_tool::collaboration::thread::WorkspaceRelease::Preserve]
    );
    assert!(owner.observed_thread(&child_id).is_none());
    assert!(child.snapshot().inputs.is_empty());
    drop(scope);
    owner.close("root").await.unwrap();
}

#[derive(Debug, Default, Clone)]
struct RejectFirstDeletionResourceClose(Arc<std::sync::atomic::AtomicUsize>);

impl pl_agent_tool::Tool for RejectFirstDeletionResourceClose {
    type Input = OpaquePayload;
    type Context = any_agent::tool::opaque::CallContext;
    type Output = ToolOutput;
    type Error = ToolError;

    fn definition(&self) -> &pl_agent_tool::ToolDefinition {
        static DEFINITION: std::sync::LazyLock<pl_agent_tool::ToolDefinition> =
            std::sync::LazyLock::new(|| {
                pl_agent_tool::ToolDefinition::text("close-probe", "Deletion resource close probe")
                    .expect("valid definition")
            });
        &DEFINITION
    }

    async fn execute(
        &self,
        _: OpaquePayload,
        _: any_agent::tool::opaque::CallContext,
    ) -> Result<ToolOutput, ToolError> {
        Err(ToolError::new(std::io::Error::other("unused fixture tool")))
    }

    async fn close(&self) -> Result<(), ToolError> {
        if self.0.fetch_add(1, Ordering::SeqCst) == 0 {
            return Err(ToolError::new(std::io::Error::other(
                "retained deletion resource close failed once",
            )));
        }
        Ok(())
    }
}

#[tokio::test]
async fn deletion_joins_original_binding_after_queued_attachment_is_sealed_closed()
-> anyhow::Result<()> {
    use crate::test_support::storage::{ThreadStorageSink, register_test_thread};
    use crate::{
        session::CloseStorage,
        studio::{StudioStore, store::thread_preparation::PreparationIdentity},
    };
    use any_agent::thread::ThreadError;

    for execution in [true, false] {
        let temp = tempfile::tempdir()?;
        let store = StudioStore::open(temp.path().join("home/data/studio.sqlite")).await?;
        let mut protocol = crate::Thread::placeholder("sealed-attachment");
        protocol.workspace_id = "workspace".into();
        protocol.root_thread_id = protocol.id.clone();
        register_test_thread(&store, &protocol).await?;
        let owner = SessionRuntime::default();
        let resource = RejectFirstDeletionResourceClose::default();
        let registration = Registration::prepare(
            "close-probe".into(),
            pl_agent_tool::Tool::definition(&resource).clone(),
            false,
        )?;
        let mut prepared = spec(protocol.id.clone(), None, temp.path());
        prepared
            .tools
            .push(registration.attach(pl_agent_tool::ToolHandle::new(resource.clone())));
        owner.install_explicit_activation(crate::session::ThreadActivation::native_test(
            &protocol.id,
            protocol.parent_thread_id.as_deref(),
        ));
        let thread = owner.assemble(prepared).await?;
        let sink = ThreadStorageSink::new(store.clone(), protocol.clone()).await?;
        let binding = sink.binding();
        drop(sink);
        let completing_thread = thread.clone();
        let storage = binding.storage.clone();
        let completion = pl_studio_session::close_storage::retain_attachment(
            Arc::new(super::super::close_storage::NativeStorageAttachment),
            completing_thread,
            storage,
            None,
        );
        owner
            .0
            .state()
            .session
            .members
            .native_mut(&protocol.id)
            .unwrap()
            .attachment
            .close_storage = Some(if execution {
            CloseStorage::Execution {
                completion: completion.clone(),
                binding: Some(binding.clone()),
                preparation_storage: None,
                observation_installed: false,
                joined: false,
                statistics: None,
            }
        } else {
            CloseStorage::Attaching {
                binding: binding.clone(),
                completion: completion.clone(),
            }
        });
        // This current-thread test enqueues AttachHistory without yielding to the serial core.
        // The retained completion therefore exists before deletion seals admission.
        let mut queued = Box::pin(completion.join());
        assert!(futures::poll!(&mut queued).is_pending());
        owner.prepare_deletion(std::slice::from_ref(&protocol.id));
        assert!(
            matches!(queued.await, Err(error) if matches!(error.as_ref(), ThreadError::Closed))
        );
        assert!(!thread.snapshot().persistence.attached);
        assert!(
            owner.attach_close_storage(&protocol.id).await.is_err(),
            "preserving close must still require successful attachment"
        );
        let members = [PreparationIdentity {
            thread_id: protocol.id.clone(),
            workspace_id: protocol.workspace_id.clone(),
            parent_id: None,
            root_id: protocol.id.clone(),
        }];
        let failure = owner
            .close_tree_for_deletion(&protocol.id, &members)
            .await
            .expect_err("a true resource close failure must retain the owner");
        // The delete dependency graph propagates branch failures as SubtreeClose; the
        // original resource-close failure stays the sole first cause with no siblings.
        assert!(
            matches!(
                &failure,
                ThreadAssemblyError::SubtreeClose {
                    first,
                    ..
                } if matches!(first.as_ref(), ThreadAssemblyError::Thread(ThreadError::Tool(_)))
            ),
            "{failure:?}"
        );
        assert_eq!(resource.0.load(Ordering::SeqCst), 1);
        assert!(owner.observed_thread(&protocol.id).is_some());
        assert!(
            !binding.channel.deletion_joined_for_test(),
            "resource failure cannot count as a writer join"
        );
        assert!(
            matches!(completion.peek(), Some(Err(error)) if matches!(error.as_ref(), ThreadError::Closed))
        );
        if !execution {
            assert!(
                matches!(
                    owner
                        .0
                        .state()
                        .session
                        .members
                        .get(&protocol.id)
                        .expect("member")
                        .native()
                        .unwrap()
                        .attachment
                        .close_storage,
                    Some(CloseStorage::Attaching { .. })
                ),
                "a rejected attachment must not become Attached"
            );
        }
        owner
            .close_tree_for_deletion(&protocol.id, &members)
            .await?;
        assert!(
            binding.channel.deletion_joined_for_test(),
            "the original writer must actually join"
        );
        assert!(owner.observed_thread(&protocol.id).is_none());
        assert_eq!(thread.snapshot().lifecycle, ThreadLifecycle::Closed);
        assert_eq!(resource.0.load(Ordering::SeqCst), 2);
        assert!(!thread.snapshot().persistence.attached);
        owner
            .close_tree_for_deletion(&protocol.id, &members)
            .await?;
        store.product().close().await?;
    }
    Ok(())
}
#[tokio::test]
async fn archive_setup_failure_before_observer_retains_original_current_until_save_ack()
-> anyhow::Result<()> {
    use crate::studio::{
        StudioStore,
        store::thread_preparation::{PreparationIdentity, PreparationSave},
    };
    use crate::test_support::storage::{
        ThreadStorageSink, close_factory, register_test_thread, spawn_live_projection_for_thread,
    };
    use anyhow::Context;
    let temp = tempfile::tempdir()?;
    let database = temp.path().join("home/data/studio.sqlite");
    let store = StudioStore::open(&database).await.with_context(|| {
        format!(
            "open current storage-ACK fixture product database {}",
            database.display()
        )
    })?;
    let factory = close_factory(&store)?;
    let owner = SessionRuntime::default();
    factory.install(&owner).await?;
    let mut protocol = crate::Thread::placeholder("private-setup");
    protocol.workspace_id = "workspace".into();
    protocol.root_thread_id = protocol.id.clone();
    register_test_thread(&store, &protocol).await?;
    let host_temp = store
        .product()
        .registered_session_paths(&protocol.id)?
        .temp_dir();
    let pending_file = host_temp.join("pending-private-setup");
    tokio::fs::write(
        &pending_file,
        b"not disposable before the original save ACK",
    )
    .await?;
    store
        .begin_thread_preparation(PreparationIdentity {
            thread_id: protocol.id.clone(),
            workspace_id: protocol.workspace_id.clone(),
            parent_id: None,
            root_id: protocol.id.clone(),
        })
        .await?;
    // The empty History owner prevents the shared sink from probing Current merely to decide
    // whether this is a legacy TOML import. The injected Current failure therefore lands at
    // the real setup-cleanup save boundary below.
    store.history(&protocol.id).await?.close().await?;
    let current_file = store
        .product()
        .registered_session_paths(&protocol.id)?
        .context_database();
    tokio::fs::create_dir_all(&current_file).await?;
    let sink = ThreadStorageSink::new(store.clone(), protocol.clone()).await?;
    let projection = spawn_live_projection_for_thread(store.clone(), &protocol.id);
    let mut prepared = spec(protocol.id.clone(), None, temp.path());
    prepared.history_sink = Some(sink.binding());
    // Invalid extension initialization occurs after history attachment but before
    // publish_observation.
    prepared.initial_extensions.insert(
        String::new(),
        OpaquePayload::text("invalid extension identity"),
    );
    owner.install_explicit_activation(crate::session::ThreadActivation::native_test(
        &protocol.id,
        None,
    ));
    let result = owner.assemble(prepared).await;
    assert!(matches!(result, Err(ThreadAssemblyError::Cleanup { .. })));
    let retained = owner
        .observed_thread(&protocol.id)
        .expect("original storage owner");
    assert_eq!(retained.snapshot().lifecycle, ThreadLifecycle::Closed);
    let paths = store.product().registered_session_paths(&protocol.id)?;
    let writer = store
        .product()
        .thread_persistence()
        .current_writer(&protocol.id, paths.root().to_path_buf())
        .await?;
    assert!(
        writer.snapshot().error.is_some(),
        "the original Current save failure must remain visible"
    );
    {
        let state = owner.0.state();
        assert!(matches!(
            state
                .session
                .members
                .get(&protocol.id)
                .expect("member")
                .native()
                .unwrap()
                .attachment
                .close_storage,
            Some(crate::session::CloseStorage::Execution {
                observation_installed: false,
                joined: false,
                binding: Some(_),
                ..
            })
        ));
    }
    assert_eq!(
        store.thread_preparation(&protocol.id).await?.unwrap().save,
        PreparationSave::Required
    );
    assert!(
        owner.close(&protocol.id).await.is_err(),
        "Closed is not an ACK"
    );
    assert!(owner.observed_thread(&protocol.id).is_some());
    assert_eq!(
        tokio::fs::read(&pending_file).await?,
        b"not disposable before the original save ACK"
    );
    tokio::fs::remove_dir(&current_file).await?;
    owner.close(&protocol.id).await?;
    assert!(owner.observed_thread(&protocol.id).is_none());
    let acknowledged = store.thread_preparation(&protocol.id).await?.unwrap();
    assert_eq!(acknowledged.save, PreparationSave::Confirmed);
    assert!(acknowledged.stopped && acknowledged.retired);
    let current = store
        .state_for(&protocol.workspace_id, &protocol.id)?
        .load_current()
        .await?
        .unwrap();
    assert_eq!(current.state.lifecycle, ThreadLifecycle::Closed);
    projection.await?;
    factory.shutdown().await?;
    Ok(())
}
