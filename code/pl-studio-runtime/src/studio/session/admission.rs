//! Last-mile admission shared by direct assembler inputs and interaction continuations.
use super::{SessionRuntime, ThreadAssemblyError, owner::StudioSessionOwner};
use crate::studio::model_binding::{NativeBundleOwner, NativeModelConfiguration};
use any_agent::thread::{AgentHost, ThreadError};
use anyhow::Result;

#[derive(Clone, Copy)]
pub(crate) enum WorkspaceAdmission<'a> {
    Explicit,
    VerifiedReview(&'a crate::studio::thread_factory::ReviewWorkspaceCheck),
}

impl StudioSessionOwner {
    pub(crate) async fn prepare_model_admission(
        &self,
        session: &SessionRuntime,
        id: &str,
        thread: &AgentHost,
        workspace: WorkspaceAdmission<'_>,
    ) -> Result<()> {
        let snapshot = thread.snapshot();
        let record = self.product.record(id)?;
        self.recovery.ensure_thread_read_access(&record)?;
        if let WorkspaceAdmission::VerifiedReview(proof) = workspace {
            anyhow::ensure!(
                proof.target() == id,
                "workspace proof belongs to another target"
            );
            proof.recheck()?;
        }
        self.recovery.ensure_thread_execution_access(&record)?;
        anyhow::ensure!(
            !pl_studio_session::agent_close::is_explicitly_closed(&snapshot)?,
            "child is explicitly closed"
        );
        session.prepare_native_input(id, thread).await?;
        if let WorkspaceAdmission::VerifiedReview(proof) = workspace {
            proof.recheck()?;
        }
        Ok(())
    }
}

impl SessionRuntime {
    /// Resolves and validates the exact saved Native route. A newly selected model uses the
    /// same package preparation as a catalog refresh, and old command controls remain reachable
    /// while an incompatible ordinary candidate waits for its outstanding leases.
    pub(crate) async fn prepare_native_input(
        &self,
        id: &str,
        thread: &AgentHost,
    ) -> Result<pl_model::config::ResolvedModelRoute> {
        let services = self
            .0
            .state()
            .host
            .agent_services
            .clone()
            .ok_or(ThreadAssemblyError::Closed)?;
        let mut snapshot = thread.snapshot();
        let mut config = NativeModelConfiguration::resolve(
            &services.config,
            &snapshot,
            services.store.location_resolver(id),
            services.factory.thread_modes(),
            services.factory.instructions().clone(),
        )?;
        let model_ready = |state: &any_agent::thread::ThreadSnapshot,
                           config: &NativeModelConfiguration| {
            state.model_available
                && state.runtime_bundle.model_identity.as_deref() == Some(config.model.identity())
        };
        if model_ready(&snapshot, &config)
            && !services
                .factory
                .remote_instructions_changed(id, &config.config.instructions)
                .await?
        {
            return Ok(config.route);
        }

        let scope = self.native_resources(thread)?;
        let (gate, cancellation) = services.factory.tool_operation(id)?;
        let installation = tokio::select! {
            biased;
            () = cancellation.cancelled() => return Err(ThreadError::Closed.into()),
            guard = gate.lock_owned() => guard,
        };
        snapshot = thread.snapshot();
        config = NativeModelConfiguration::resolve(
            &services.config,
            &snapshot,
            services.store.location_resolver(id),
            services.factory.thread_modes(),
            services.factory.instructions().clone(),
        )?;
        let route = config.route.clone();
        let model_already_ready = model_ready(&snapshot, &config);
        let instructions_changed = services
            .factory
            .remote_instructions_changed(id, &config.config.instructions)
            .await?;
        if model_already_ready && !instructions_changed {
            return Ok(route);
        }
        let desired = config.desired().into();
        let candidate = config
            .prepare_bundle(
                NativeBundleOwner {
                    id,
                    session: self,
                    factory: &services.factory,
                    config: &services.config,
                    thread,
                    snapshot: &snapshot,
                    bot_tools_enabled: None,
                },
                cancellation,
                desired,
                || true,
            )
            .await?;
        let mut receipt = scope
            .candidates
            .stage_runtime_bundle(thread.clone(), candidate)
            .await?;
        drop(installation);
        if instructions_changed && model_already_ready && snapshot.model_execution.is_none() {
            // A changed project document belongs to the same package as the resumed model input.
            // If Core is busy, its safe install boundary also protects any old running tool.
            receipt.installed().await?;
        } else {
            receipt.prepared().await?;
        }
        Ok(route)
    }

    /// The caller holds the same identity's operation permit through actual core admission.
    pub(crate) async fn prepare_input_admission(
        &self,
        id: &str,
        thread: &AgentHost,
    ) -> Result<(), ThreadAssemblyError> {
        self.ensure_agent_admission_open(id)?;
        let services = self.0.state().host.agent_services.clone();
        // Standalone assemblers have no product configuration owner. Studio always installs one
        // before assembly, so every production path resolves its frozen selector against it.
        if let Some(services) = services {
            // Model/workspace preparation carries its own snapshot and IO state. Keep it
            // out of interaction continuations while the same caller retains admission,
            // cancellation and the service snapshot; no independent task is introduced.
            Box::pin(services.prepare_model_admission(
                self,
                id,
                thread,
                WorkspaceAdmission::Explicit,
            ))
            .await
            .map_err(|source| ThreadAssemblyError::Resource {
                operation: "admit Thread model",
                source: source.into(),
            })?;
        }
        Ok(())
    }

    pub(crate) async fn prepare_verified_review_admission(
        &self,
        id: &str,
        thread: &AgentHost,
        proof: &crate::studio::thread_factory::ReviewWorkspaceCheck,
    ) -> Result<(), ThreadAssemblyError> {
        self.ensure_agent_admission_open(id)?;
        let services = self
            .0
            .state()
            .host
            .agent_services
            .clone()
            .ok_or(ThreadAssemblyError::Closed)?;
        services
            .prepare_model_admission(self, id, thread, WorkspaceAdmission::VerifiedReview(proof))
            .await
            .map_err(|source| ThreadAssemblyError::Resource {
                operation: "admit frozen review input",
                source: source.into(),
            })
    }
}
