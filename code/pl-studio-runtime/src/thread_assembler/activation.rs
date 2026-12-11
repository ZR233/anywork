//! Owned, coalesced preparation before publishing a root or restored Thread.
use super::*;

use crate::session::native_preparation_scope;
use futures::FutureExt;
use pl_studio_session::session_state::{
    NativeActivationAdmission, PreparationSettlement, await_activation,
};
use std::future::Future;

pub use pl_studio_session::members::ThreadActivation;

/// Preparation cancellation belongs to the assembler, independently of individual waiting clients.
#[derive(Debug)]
pub struct ThreadPreparation {
    pub workspace_owner: super::WorkspacePreparationOwner,
    pub identity: ThreadActivation,
    pub cancellation: tokio_util::sync::CancellationToken,
    /// Preflighted collaboration registrations; no physical tool allocation has started yet.
    pub agent_controls: Vec<Registration>,
    /// Root-only strategy read from canonical saved/newly admitted facts before tool preflight.
    pub delegation: Option<crate::DelegationSettings>,
    /// The complete checkpoint read for this preparation, when present.
    pub current: Option<ThreadCurrent>,
}

/// Resolves an existing product task into fresh model/tool resources and saved facts.
pub trait StudioActivationFactory: std::fmt::Debug + Send + Sync + 'static {
    /// Reads this generation's complete Current and, for a root, selects its frozen strategy.
    /// Runs only for the activation owner, before allocating physical resources.
    fn prepare_execution(
        &self,
        identity: &ThreadActivation,
    ) -> impl Future<
        Output = Result<
            (Option<crate::DelegationSettings>, Option<ThreadCurrent>),
            ThreadAssemblyError,
        >,
    > + Send;

    /// Owns cleanup of allocations when preparation fails before returning a spec.
    /// Must honor cancellation and must not execute restored model calls or tool effects.
    fn prepare(
        &self,
        request: ThreadPreparation,
    ) -> impl Future<Output = Result<StudioThreadSpec, ThreadAssemblyError>> + Send;
}

impl SessionRuntime {
    /// Coalesces concurrent activation and owns preparation even if a waiting client disconnects.
    ///
    /// # Errors
    /// Rejects mismatched parent identities, closing owners, failed resources and corrupt history.
    pub async fn activate(
        &self,
        identity: ThreadActivation,
        factory: impl StudioActivationFactory,
    ) -> Result<AgentHost, ThreadAssemblyError> {
        identity.ensure_native()?;
        if &identity.agent.session_id != self.id() {
            return Err(ThreadAssemblyError::Identity(identity.id().to_owned()));
        }
        // A retained failed owner can carry the entire cleanup/settlement future.
        // Isolate that retry before composing the new activation's admission state.
        Box::pin(self.close_failed_preparation(identity.id(), super::AcpCloseWait::Bounded))
            .await?;
        loop {
            let changed = self.0.changed.notified();
            tokio::pin!(changed);
            changed.as_mut().enable();
            let admission = self.0.state().session.native_activation(&identity)?;
            match admission {
                NativeActivationAdmission::Existing(thread) => return Ok(thread),
                NativeActivationAdmission::RetireReportReceiver => {
                    // Keep the receiver's retained cleanup out of this activation waiter frame.
                    Box::pin(self.finish_report_receiver(identity.id())).await?;
                    continue;
                }
                NativeActivationAdmission::Join(result) => return await_activation(result).await,
                NativeActivationAdmission::AwaitRegistration => {
                    changed.await;
                    continue;
                }
                NativeActivationAdmission::Reserve => {}
            }
            let reservation = match self.reserve(identity.id(), identity.parent_id()) {
                Ok(reservation) => reservation,
                Err(ThreadAssemblyError::Identity(_))
                    if {
                        let state = self.0.state();
                        state.session.activation.is_creating(identity.id())
                            || state.session.members.entries.contains_key(identity.id())
                    } =>
                {
                    continue;
                }
                Err(error) => return Err(error),
            };
            let (publication, result, cancellation) =
                self.0.state().session.start_activation(identity.id())?;
            self.0.changed.notify_waiters();
            let owner = self.clone();
            tokio::spawn(async move {
                let workspace_owner = super::child_resources::new_workspace_preparation();
                let operation = std::panic::AssertUnwindSafe(async {
                    let _operation = owner.agent_operation(identity.id()).await;
                    if cancellation.is_cancelled()
                        || owner
                            .0
                            .state()
                            .session
                            .close
                            .sealed_agents
                            .contains_key(identity.id())
                    {
                        return Err(ThreadAssemblyError::Closed);
                    }
                    // The reservation prevents another product Core for this identity. Do not
                    // read an earlier checkpoint while its prior writer still owns final save.
                    owner.require_activation_checkpoint_ready(identity.id())?;
                    let (delegation, current) = factory.prepare_execution(&identity).await?;
                    if cancellation.is_cancelled() {
                        return Err(ThreadAssemblyError::Closed);
                    }
                    let resources = native_preparation_scope(
                        owner.0.state().session.native_preparation(identity.id())?,
                    );
                    let agent_controls = match delegation {
                        Some(selection) => {
                            let profiles = owner.agent_profiles_snapshot()?;
                            owner.agent_control_tools(
                                &identity.agent,
                                &resources,
                                &profiles,
                                selection,
                            )?
                        }
                        None => Vec::new(),
                    };
                    workspace_owner.bind_native_resources(resources);
                    owner.bind_workspace_preparation(
                        &workspace_owner,
                        identity.id(),
                        &cancellation,
                    )?;
                    let spec = factory
                        .prepare(ThreadPreparation {
                            workspace_owner: workspace_owner.clone(),
                            identity: identity.clone(),
                            cancellation: cancellation.clone(),
                            agent_controls,
                            delegation,
                            current,
                        })
                        .await?;
                    if spec.id.as_str() != identity.id()
                        || spec.parent_id.as_deref() != identity.parent_id()
                    {
                        return Err(ThreadAssemblyError::Identity(spec.id));
                    }
                    if let Some(selection) = delegation
                        && spec.frozen_delegation()? != selection
                    {
                        return Err(ThreadAssemblyError::Identity(
                            "prepared root delegation differs from its preflight".into(),
                        ));
                    }
                    if cancellation.is_cancelled() {
                        return Err(ThreadAssemblyError::Closed);
                    }
                    owner
                        .0
                        .state()
                        .session
                        .activation
                        .begin_publication(identity.id(), identity.clone());
                    let assembled = owner.assemble_reserved(spec, &reservation).await;
                    owner
                        .0
                        .state()
                        .session
                        .activation
                        .end_publication(identity.id());
                    assembled
                })
                .catch_unwind()
                .await;
                let outcome = operation.unwrap_or(Err(ThreadAssemblyError::ActivationPanicked));
                let outcome = if let Err(setup) = outcome {
                    // Capture only this workspace's physical rollback. Use a weak
                    // generation reference because failure may retain the action for retry.
                    let registry = Arc::downgrade(&owner.0);
                    let id = identity.id().to_owned();
                    let rollback_workspace = workspace_owner.clone();
                    let settlement = PreparationSettlement::new(move || {
                        let registry = registry.clone();
                        let id = id.clone();
                        let workspace = rollback_workspace.clone();
                        Box::pin(async move {
                            let owner = SessionRuntime(
                                registry.upgrade().ok_or(ThreadAssemblyError::Closed)?,
                            );
                            owner.settle_failed_activation(&id, &workspace).await
                        })
                    });
                    let cancellation = owner
                        .0
                        .state()
                        .session
                        .retain_activation_rollback(identity.id(), settlement.clone());
                    cancellation.cancel();
                    let settlement = std::panic::AssertUnwindSafe(settlement.settle())
                        .catch_unwind()
                        .await
                        .unwrap_or(Err(ThreadAssemblyError::ActivationPanicked));
                    Err(owner.0.state().session.finish_activation_rollback(
                        identity.id(),
                        setup,
                        settlement,
                    ))
                } else {
                    outcome
                };
                publication.finish(reservation, outcome);
            });
            return await_activation(result).await;
        }
    }
}

#[cfg(test)]
mod backend_tests {
    use super::*;
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };

    #[derive(Debug, Clone)]
    struct CountingFactory {
        delegation_reads: Arc<AtomicUsize>,
        preparations: Arc<AtomicUsize>,
    }

    impl StudioActivationFactory for CountingFactory {
        async fn prepare_execution(
            &self,
            identity: &ThreadActivation,
        ) -> Result<(Option<crate::DelegationSettings>, Option<ThreadCurrent>), ThreadAssemblyError>
        {
            self.delegation_reads.fetch_add(1, Ordering::SeqCst);
            Err(ThreadAssemblyError::Identity(identity.id().to_owned()))
        }

        async fn prepare(
            &self,
            request: ThreadPreparation,
        ) -> Result<StudioThreadSpec, ThreadAssemblyError> {
            self.preparations.fetch_add(1, Ordering::SeqCst);
            Err(ThreadAssemblyError::Identity(
                request.identity.id().to_owned(),
            ))
        }
    }

    #[tokio::test]
    async fn acp_is_rejected_before_factory_work_or_reservation() {
        let owner = SessionRuntime::default();
        let delegation_reads = Arc::new(AtomicUsize::new(0));
        let preparations = Arc::new(AtomicUsize::new(0));
        let factory = CountingFactory {
            delegation_reads: delegation_reads.clone(),
            preparations: preparations.clone(),
        };
        let mut identity = ThreadActivation::native_test("acp-root", None);
        identity.binding = crate::AgentBinding::Acp(crate::AcpAgentConfig {
            account_id: "acp-account".into(),
        });

        assert!(matches!(
            owner.activate(identity, factory.clone()).await,
            Err(ThreadAssemblyError::UnsupportedBackend {
                backend: crate::AgentBackendKind::Acp
            })
        ));
        assert_eq!(delegation_reads.load(Ordering::SeqCst), 0);
        assert_eq!(preparations.load(Ordering::SeqCst), 0);

        // Reusing the same Thread identity must reach preflight, proving ACP rejection did not
        // leave an assembler reservation or private preparation owner behind.
        assert!(
            owner
                .activate(ThreadActivation::native_test("acp-root", None), factory)
                .await
                .is_err()
        );
        assert_eq!(delegation_reads.load(Ordering::SeqCst), 1);
        assert_eq!(preparations.load(Ordering::SeqCst), 0);

        let child_owner = SessionRuntime::default();
        let child_delegation_reads = Arc::new(AtomicUsize::new(0));
        let child_preparations = Arc::new(AtomicUsize::new(0));
        let child_factory = CountingFactory {
            delegation_reads: child_delegation_reads.clone(),
            preparations: child_preparations.clone(),
        };
        let mut child = ThreadActivation::native_test("acp-child", Some("native-parent"));
        child.binding = crate::AgentBinding::Acp(crate::AcpAgentConfig {
            account_id: "acp-account".into(),
        });
        assert!(matches!(
            child_owner.activate(child, child_factory.clone()).await,
            Err(ThreadAssemblyError::UnsupportedBackend {
                backend: crate::AgentBackendKind::Acp
            })
        ));
        assert_eq!(child_delegation_reads.load(Ordering::SeqCst), 0);
        assert_eq!(child_preparations.load(Ordering::SeqCst), 0);
        let state = child_owner.0.state();
        assert!(!state.session.activation.is_creating("acp-child"));
        assert!(!state.session.members.entries.contains_key("acp-child"));
    }
}

#[cfg(test)]
mod checkpoint_tests {
    use super::*;
    use crate::agent_host::current_file::CurrentRead;
    use crate::studio::StudioStore;
    use crate::test_support::storage::{close_factory, register_test_thread};
    use std::sync::Mutex;

    #[derive(Clone, Debug)]
    struct ReadCheckpoint {
        directory: std::path::PathBuf,
        seen: Arc<Mutex<Option<ThreadLifecycle>>>,
    }

    impl StudioActivationFactory for ReadCheckpoint {
        async fn prepare_execution(
            &self,
            identity: &ThreadActivation,
        ) -> Result<(Option<crate::DelegationSettings>, Option<ThreadCurrent>), ThreadAssemblyError>
        {
            let file = crate::agent_host::current_file::current_file(
                self.directory.clone(),
                identity.id().into(),
            );
            let current = file
                .read(CurrentRead::Strict)
                .await
                .expect("read the real checkpoint")
                .expect("old writer saved a checkpoint");
            *self.seen.lock().unwrap() = Some(current.state.lifecycle);
            Ok((None, Some(current)))
        }

        async fn prepare(
            &self,
            _: ThreadPreparation,
        ) -> Result<StudioThreadSpec, ThreadAssemblyError> {
            // Stop after observing the actual checkpoint; the probe does not allocate a new Core.
            Err(ThreadAssemblyError::Identity(
                "test checkpoint probe complete".into(),
            ))
        }
    }

    #[tokio::test]
    async fn activation_reads_checkpoint_only_after_previous_writer_releases() -> anyhow::Result<()>
    {
        let temp = tempfile::tempdir()?;
        let store = StudioStore::open(&temp.path().join("data/studio.sqlite")).await?;
        let fixture = close_factory(&store)?;
        let owner = SessionRuntime::default();
        fixture.install(&owner).await?;
        let mut record = crate::Thread::placeholder("activation-after-current");
        record.workspace_id = "workspace".into();
        record.root_thread_id = record.id.clone();
        register_test_thread(&store, &record).await?;
        let conversation = store.conversation_store(&record.id).await?;
        let previous = AgentHost::start_current(record.id.clone(), None)?;
        conversation.attach_current(previous.clone()).await?;
        conversation.flush_current(previous.runtime_epoch()).await?;

        let checkpoint = ReadCheckpoint {
            directory: store
                .registered_session_paths(&record.id)?
                .root()
                .to_path_buf(),
            seen: Default::default(),
        };
        let identity = ThreadActivation::native_test(&record.id, None);
        let first = owner.activate(identity.clone(), checkpoint.clone()).await;
        let error = anyhow::Error::from(first.expect_err("old writer still owns the final save"));
        assert!(
            format!("{error:#}").contains("previous Current writer has not released"),
            "{error:#}",
        );
        assert_eq!(*checkpoint.seen.lock().unwrap(), None);
        assert!(owner.observed_thread(&record.id).is_none());

        previous.close().await?;
        conversation
            .close_current(&previous, crate::thread_assembler::ClosePurpose::Preserve)
            .await?;
        let second = owner.activate(identity, checkpoint.clone()).await;
        let error = anyhow::Error::from(second.expect_err("stop at the checkpoint probe"));
        assert!(
            format!("{error:#}").contains("test checkpoint probe complete"),
            "{error:#}"
        );
        assert_eq!(
            *checkpoint.seen.lock().unwrap(),
            Some(ThreadLifecycle::Closed)
        );
        fixture.shutdown().await?;
        store.close().await?;
        Ok(())
    }
}
