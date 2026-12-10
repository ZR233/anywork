//! Paused Native installation: validate, transfer resources, configure, publish or retain cleanup.
use super::*;
use crate::session::{AcpHostExt, Reservation, native_preparation_scope};
use pl_studio_session::native_resources::{NativeBundle, NativeInstallation};

impl SessionRuntime {
    /// Validates history, opens a fresh model session, binds tools/services and publishes once.
    /// History recovery does not invoke models or tools or re-render old content.
    ///
    /// # Errors
    /// Rejects duplicate identities and corrupt history; failed cleanup keeps its owner registered.
    pub async fn assemble(&self, spec: StudioThreadSpec) -> Result<AgentHost, ThreadAssemblyError> {
        let reservation = self.reserve(&spec.id, spec.parent_id.as_deref())?;
        self.assemble_reserved(spec, &reservation).await
    }

    pub(crate) fn validate_assembly_spec(
        spec: &StudioThreadSpec,
        reservation: &Reservation,
    ) -> Result<(), ThreadAssemblyError> {
        if spec.id != reservation.id {
            return Err(ThreadAssemblyError::Identity(spec.id.clone()));
        }
        pl_studio_session::native_resources::validate_native_inputs(
            &spec.id,
            spec.parent_id.as_deref(),
            spec.current.as_ref(),
            &spec.initial_context,
        )
    }

    pub(crate) fn register_native_entry(
        &self,
        spec: &mut StudioThreadSpec,
        activation: ThreadActivation,
    ) -> Result<(AgentHost, Arc<crate::session::NativeResources>), ThreadAssemblyError> {
        // The paused owner receives the entire physical package before its admission or
        // observation becomes visible. Its retirement path also owns failed candidates.
        let thread =
            pl_studio_session::native_resources::open_paused_native(&spec.id, spec.current.take())?;
        let resources = native_preparation_scope(self.0.state().native_preparation(&spec.id)?);
        let mut state = self.0.state();
        // The factory's History writer already exists, even if Core setup fails before attach.
        // Retain the exact binding now, without polling its History/Current attachment.
        let close_storage = spec.history_sink.as_ref().map(|storage| {
            CloseStorage::execution(
                state.storage_attachment.clone(),
                thread.clone(),
                storage.clone(),
                state.agent_services.is_some(),
            )
        });
        state.members.register_paused_native(
            spec.id.clone(),
            activation,
            thread.clone(),
            spec.execution,
            spec.parent_id.clone(),
            pl_studio_session::members::NativeMemberAttachment::new(
                crate::session::NativeHostResources {
                    resources: resources.clone(),
                    workspace_usage: spec.workspace_usage.take(),
                    close_storage,
                },
            ),
        );
        Ok((thread, resources))
    }

    pub(crate) async fn install_initial_bundle(
        &self,
        spec: StudioThreadSpec,
        thread: &AgentHost,
        resources: &Arc<crate::session::NativeResources>,
        mut preparation_guard: Option<ThreadPreparationGuard>,
    ) -> Result<(), ThreadAssemblyError> {
        let initial_binding = resources.binding();
        let registrations = match &initial_binding {
            Some(binding) => spec
                .tools
                .into_iter()
                .filter_map(|registration| binding.guard_registration(registration))
                .collect(),
            None => spec.tools,
        };
        let installation =
            NativeInstallation::new(&spec.id, thread, &resources.candidates, registrations);
        let storage_setup = async {
            if let Some(binding) = &initial_binding {
                thread.register_owned_resource(binding.lifetime.commands.clone())?;
            }
            thread.set_resources(spec.resources).await?;
            thread.set_capacity(spec.capacity).await?;
            if spec.history_sink.is_some() {
                self.attach_execution_storage(&spec.id).await?;
            }
            Ok::<_, ThreadAssemblyError>(())
        }
        .await;
        let installation = installation.require_storage(storage_setup).await?;
        let cancellation = initial_binding
            .as_ref()
            .map(|binding| binding.lifetime.cancellation.clone());
        let snapshot = thread.snapshot();
        let mut facts = spec.initial_runtime_facts;
        if let Some(binding) = &initial_binding {
            facts.extend(crate::studio::StudioThreadFactory::bundle_facts(
                binding, &snapshot,
            ));
        }
        let runtime_binding = match initial_binding {
            Some(binding) => any_agent::thread::RuntimeBinding::new(binding),
            None => any_agent::thread::RuntimeBinding::new(()),
        };
        installation
            .install(
                &snapshot,
                NativeBundle {
                    model: spec.model,
                    binding: runtime_binding,
                    facts,
                    extensions: spec.initial_extensions,
                    initial_context: spec.initial_context,
                    cancellation,
                },
            )
            .await?;
        self.finish_native_binding_installation(resources, thread);
        // Freeze the observer's recovery baseline before exposing this owner to execution.
        // Observers may query the registry, so invoke them without its lock held.
        self.publish_observation(&spec.id, thread);
        if let Some(guard) = preparation_guard.take() {
            guard.disarm();
        }
        let mut state = self.0.state();
        let unpublished = state.is_unpublished_child(&spec.id);
        let ready = state.complete_native_installation(&spec.id, unpublished)?;
        if ready && let Some(services) = &state.agent_services {
            services.factory.publish_native_tool_admission(&spec.id);
        }
        Ok::<_, ThreadAssemblyError>(())
    }

    pub(crate) async fn assemble_reserved(
        &self,
        mut spec: StudioThreadSpec,
        reservation: &Reservation,
    ) -> Result<AgentHost, ThreadAssemblyError> {
        tracing::debug!(
            target: "conversation_work",
            thread_id = %spec.id,
            tool_or_ssh_initialization = 1,
            "execution resources requested"
        );
        Self::validate_assembly_spec(&spec, reservation)?;
        let activation = self.consume_activation(&spec.id)?;
        if activation.parent_id() != spec.parent_id.as_deref() {
            return Err(ThreadAssemblyError::Identity(spec.id));
        }
        let is_root = activation.agent.parent_agent_id.is_none();
        if !is_root && !spec.agent_controls.is_empty() {
            return Err(ThreadAssemblyError::ChildDepth);
        }
        spec.tools.append(&mut spec.agent_controls);
        if !is_root {
            let resources = native_preparation_scope(self.0.state().native_preparation(&spec.id)?);
            spec.tools
                .extend(self.child_session_tools(&activation.agent, &resources)?);
        }
        let (thread, resources) = self.register_native_entry(&mut spec, activation)?;
        let id = spec.id.clone();
        let preparation_guard = spec.preparation_guard.take();
        let setup = self
            .install_initial_bundle(spec, &thread, &resources, preparation_guard)
            .await;
        if let Err(setup) = setup {
            let settled = async {
                let purpose = self.operation_close_purpose(&id, ClosePurpose::Preserve);
                self.prepare_close_for_purpose(&id, &thread, purpose)
                    .await?;
                let purpose = self.operation_close_purpose(&id, purpose);
                if purpose == ClosePurpose::Delete {
                    self.close_native_core(&id, &thread, purpose).await?;
                } else {
                    // This is cleanup of the original attempt, not a new storage attachment.
                    let binding = self.retained_close_storage_binding(&id);
                    close_storage::wait_with_confirmed_current(
                        binding.as_deref(),
                        &thread,
                        thread.close(),
                    )
                    .await??;
                }
                let purpose = self.operation_close_purpose(&id, purpose);
                self.drain_observation_for_purpose(&id, purpose).await?;
                let purpose = self.operation_close_purpose(&id, purpose);
                self.join_close_storage_for_purpose(&id, purpose).await?;
                self.confirm_preparation_close_for_purpose(&id, is_root, purpose)
                    .await
            }
            .await;
            let (removed, error) = self
                .0
                .state()
                .rollback_native_installation(id, setup, settled);
            drop(removed);
            return Err(error);
        }
        if is_root {
            self.publish_prepared_root(&id).await?;
        }
        Ok(thread)
    }

    /// Creates a child with an independent context from its frozen Profile and initial facts.
    /// Model sessions, task state, mutable extensions and executors are created independently.
    ///
    /// # Errors
    /// Rejects mismatched parent identities or recovery history.
    pub async fn assemble_child(
        &self,
        spec: StudioThreadSpec,
        caller: &pl_tool::collaboration::control::AgentCallContext,
    ) -> Result<AgentHost, ThreadAssemblyError> {
        let caller_thread = self
            .0
            .state()
            .members
            .thread_of(&caller.caller)
            .ok_or(ThreadAssemblyError::Closed)?
            .to_owned();
        if spec.parent_id.as_deref() != Some(caller_thread.as_str()) || spec.current.is_some() {
            return Err(ThreadAssemblyError::Identity(spec.id));
        }
        self.assemble(spec).await
    }

    pub(crate) fn reserve(
        &self,
        id: &str,
        parent: Option<&str>,
    ) -> Result<Reservation, ThreadAssemblyError> {
        self.reserve_resources(id, parent, None)
    }

    pub(crate) fn reserve_resources(
        &self,
        id: &str,
        parent: Option<&str>,
        resources: Option<crate::session::PreparedResources>,
    ) -> Result<Reservation, ThreadAssemblyError> {
        use crate::session::PreparedResources;
        let mut state = self.0.state();
        let State {
            service,
            unpublished_children,
            ..
        } = &mut *state;
        let registry = self.0.clone();
        service.reserve(
            id,
            parent,
            || {
                let resources = resources.unwrap_or_else(|| {
                    PreparedResources::Native(
                        unpublished_children
                            .get(id)
                            .map(|child| child.workspace.native_resources())
                            .unwrap_or_default(),
                    )
                });
                let cancellation = match &resources {
                    PreparedResources::Native(_) => Default::default(),
                    PreparedResources::Acp(acp) => acp.host().cancellation.clone(),
                };
                (resources, cancellation)
            },
            move |id| {
                let mut state = registry.state();
                let unpublished = state.is_unpublished_child(id);
                state.service.release_reservation(id, unpublished);
                drop(state);
                registry.changed.notify_waiters();
            },
        )
    }
}
