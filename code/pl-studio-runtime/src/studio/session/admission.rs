//! Last-mile admission shared by direct assembler inputs and interaction continuations.
use super::{SessionRuntime, ThreadAssemblyError, owner::StudioSessionOwner};
use crate::studio::model_binding::{NativeBundleOwner, NativeModelConfiguration};
use any_agent::thread::{AgentHost, ThreadError};
use anyhow::Result;
use std::sync::Arc;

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
    /// Catalog refresh is speculative: the selector may commit before the observer
    /// has even seen it. Resolve against this exact generation at the request cut.
    pub(super) async fn install_request_preparation(
        &self,
        id: &str,
        thread: &AgentHost,
        resources: &Arc<super::NativeResources>,
    ) -> Result<(), ThreadError> {
        let scope = Arc::downgrade(resources);
        let registry = Arc::downgrade(&self.0);
        let id: Arc<str> = id.into();
        thread
            .set_model_request_preparation(
                crate::studio::model_route::MODEL_ROUTE_EXTENSION,
                move || {
                    let scope = scope.clone();
                    let registry = registry.clone();
                    let id = id.clone();
                    async move {
                        let session =
                            SessionRuntime(registry.upgrade().ok_or(ThreadError::Closed)?);
                        let thread = session.observed_thread(&id).ok_or(ThreadError::Closed)?;
                        let current = session
                            .native_resources(&thread)
                            .map_err(|_| ThreadError::Closed)?;
                        if !scope.ptr_eq(&Arc::downgrade(&current)) {
                            return Err(ThreadError::Closed);
                        }
                        session
                            .prepare_request_model(&id, &thread)
                            .await
                            .map_err(request_error)
                    }
                },
            )
            .await
    }

    async fn prepare_request_model(&self, id: &str, thread: &AgentHost) -> Result<String> {
        let services = self
            .0
            .state()
            .host
            .agent_services
            .clone()
            .ok_or(ThreadAssemblyError::Closed)?;
        let snapshot = thread.snapshot_shared();
        let (config, _) = services.config.native_configuration()?;
        let route = crate::studio::model_binding::resolve_saved(&snapshot, &config)?;
        let identity = crate::agent_host::model_identity(&route);
        if snapshot.model_available
            && snapshot.runtime_bundle.model_identity.as_deref() == Some(identity.as_str())
        {
            return Ok(identity);
        }
        // Reuse the per-member installation gate, preflight and tool-lease owner.
        let route = self
            .stage_native_model(id, thread, &services, false)
            .await?;
        Ok(crate::agent_host::model_identity(&route))
    }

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
        let snapshot = thread.snapshot_shared();
        let config = NativeModelConfiguration::resolve(
            &services.config,
            &snapshot,
            services.store.location_resolver(id),
            services.factory.thread_modes(),
            services.factory.instructions().clone(),
            services.factory.checkpoint_history(id),
            &services.account_usage,
        )?;
        if config.is_installed(&snapshot)
            && !services
                .factory
                .remote_bundle_refresh_needed(id, &config.config.instructions)
                .await?
        {
            return Ok(config.route);
        }

        // A concurrent catalog refresh can install a bundle between opening and
        // admission. Re-resolve the saved selector under the same gate once. No
        // input has been accepted and no model request has been dispatched here.
        match self.stage_native_model(id, thread, &services, true).await {
            Err(error) if stale_bundle(&error) => {
                self.stage_native_model(id, thread, &services, true).await
            }
            result => result,
        }
    }

    async fn stage_native_model(
        &self,
        id: &str,
        thread: &AgentHost,
        services: &StudioSessionOwner,
        check_remote_bundle: bool,
    ) -> Result<pl_model::config::ResolvedModelRoute> {
        let scope = self.native_resources(thread)?;
        let (gate, cancellation) = services.factory.tool_operation(id)?;
        let installation = tokio::select! {
            biased;
            () = cancellation.cancelled() => return Err(ThreadError::Closed.into()),
            guard = gate.lock_owned() => guard,
        };
        let snapshot = thread.snapshot_shared();
        let config = NativeModelConfiguration::resolve(
            &services.config,
            &snapshot,
            services.store.location_resolver(id),
            services.factory.thread_modes(),
            services.factory.instructions().clone(),
            services.factory.checkpoint_history(id),
            &services.account_usage,
        )?;
        let route = config.route.clone();
        let model_already_ready = config.is_installed(&snapshot);
        let remote_refresh_needed = check_remote_bundle
            && services
                .factory
                .remote_bundle_refresh_needed(id, &config.config.instructions)
                .await?;
        if model_already_ready && !remote_refresh_needed {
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
        if remote_refresh_needed && model_already_ready && snapshot.model_execution.is_none() {
            // A new executor or project document belongs to the package for resumed input.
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

// An obsolete opening is not a failed inference. The owner will re-read the latest
// selector; real configuration and provider errors must never run the old model.
fn stale_bundle(error: &anyhow::Error) -> bool {
    error.chain().any(|cause| {
        matches!(
            cause.downcast_ref::<ThreadError>(),
            Some(ThreadError::StaleRuntimeBundle)
        ) || cause
            .downcast_ref::<Arc<ThreadError>>()
            .is_some_and(|cause| matches!(**cause, ThreadError::StaleRuntimeBundle))
    })
}

fn request_error(error: anyhow::Error) -> ThreadError {
    if stale_bundle(&error) {
        return ThreadError::StaleRuntimeBundle;
    }
    ThreadError::Model(Arc::new(any_agent::model::ModelError {
        context_recovery: None,
        kind: any_agent::model::ModelFailureKind::Unavailable,
        details: None,
        usage: Default::default(),
        source: Some(error.into()),
    }))
}
