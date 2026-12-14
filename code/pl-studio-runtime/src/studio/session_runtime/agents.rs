//! Product-owned relationship checks and descendant shutdown over generic Thread handles.

mod fork;

use super::observation::DeliveryDisposition;
use super::{Registry, SessionRuntime, State, ThreadAssemblyError};
use crate::session::{AcpHostExt, AgentRuntime};
use any_agent::{
    context::{ContextContent, OpaquePayload},
    thread::{ThreadLifecycle, input::InputState, task::TaskStatus},
    tool::opaque::Registration,
};
use pl_tool::collaboration::control::{
    AgentCallContext, AgentCloseOutcome, AgentInterruptResult, AgentSendResult, AgentSpawnResult,
    ControlError, SpawnReceipt,
};
use pl_tool::collaboration::thread::{
    AgentControlHost, AgentMessage, AgentSpawn, AgentSpawnProfile,
};
#[cfg(test)]
use pl_tool::collaboration::thread::{AgentControlKind, ThreadAgentControl};
use std::sync::{Arc, Weak};

#[derive(Debug, Clone)]
pub(crate) struct StudioAgentHost {
    registry: Weak<Registry>,
    pub(crate) identity: crate::AgentThreadIdentity,
    resources: AgentHostResources,
    pub(crate) catalog: crate::config::AgentProfileCatalog,
    selection: crate::DelegationSettings,
}

#[derive(Debug, Clone)]
enum AgentHostResources {
    Native(Weak<crate::session::NativeResources>),
    Acp(Weak<crate::studio::runtime::acp_business::AcpResources>),
}

impl StudioAgentHost {
    fn receipt_wake(
        &self,
        lease: &super::wake_leases::ChildWakeGuard,
    ) -> Option<any_agent::thread::WakeTicket> {
        if self.selection.mode == pl_protocol::DelegationMode::Automatic {
            lease.ticket.clone()
        } else {
            None
        }
    }

    pub(crate) fn delegation(&self) -> crate::DelegationSettings {
        self.selection
    }

    pub(crate) fn spawn_profiles(&self) -> Vec<AgentSpawnProfile> {
        if self.identity.parent_agent_id.is_some() {
            return Vec::new();
        }
        self.catalog
            .profiles
            .iter()
            .map(|profile| AgentSpawnProfile {
                profile_id: profile.definition.definition_id.clone(),
                backend: profile.binding.backend(),
                workspace_mode: profile.workspace_mode,
            })
            .collect()
    }

    pub(crate) fn spawn_enabled(&self) -> Result<bool, ControlError> {
        let owner = self.owner()?;
        let state = owner.0.state();
        Ok(self.identity.parent_agent_id.is_none()
            && state.published_workspace_factory().is_some()
            && !state
                .host
                .agent_services
                .as_ref()
                .is_some_and(|s| s.config.subagents_disabled()))
    }

    pub(crate) fn validate_instance(&self) -> Result<(), ControlError> {
        let owner = self.owner()?;
        let state = owner.0.state();
        state
            .session
            .require_control_caller(&self.identity, |runtime| match (&self.resources, runtime) {
                (AgentHostResources::Native(physical), AgentRuntime::Native(native)) => physical
                    .ptr_eq(&Arc::downgrade(&crate::session::native_preparation_scope(
                        &native.attachment.resources,
                    ))),
                (AgentHostResources::Acp(physical), AgentRuntime::Acp(acp)) => {
                    physical.ptr_eq(&Arc::downgrade(&acp.host_arc()))
                }
                _ => false,
            })
    }

    pub(crate) fn caller(&self, context: &AgentCallContext) -> Result<String, ControlError> {
        self.validate_instance()?;
        if context.caller != self.identity.agent_id || context.cancellation.is_cancelled() {
            return Err(ControlError::Closed);
        }
        Ok(self.identity.thread_id.to_string())
    }

    pub(crate) async fn authorize_workspace_call(
        &self,
        context: &AgentCallContext,
    ) -> Result<(), ControlError> {
        let caller = self.caller(context)?;
        let owner = self.owner()?;
        owner
            .ensure_agent_admission_open(&caller)
            .map_err(ControlError::service)?;
        Self::ensure_archive_execution_admission(&owner, &caller).await?;
        self.validate_instance()
    }

    async fn bind_accepted_run(&self, run_ref: &str) -> Result<(), ControlError> {
        // The Core Owner only trusts bindings made by this authorized dispatch path, not
        // arbitrary strings supplied by MCP clients or mentioned in an incoming report.
        let AgentHostResources::Acp(resources) = &self.resources else {
            return Ok(());
        };
        let resources = resources.upgrade().ok_or(ControlError::Closed)?;
        let owner = resources.program_owner.get().ok_or(ControlError::Closed)?;
        owner
            .bind_wake_key(run_ref.to_owned())
            .await
            .map_err(ControlError::service)?;
        tracing::trace!(
            target: "pl_studio_runtime::acp_host_call_evidence",
            record_json = %serde_json::json!({
                "kind": "acp_wait_fact",
                "version": 1,
                "fact": "childAccepted",
                "callerAgentId": self.identity.agent_id.as_str(),
                "runtimeInstance": resources.instance,
                "runRef": run_ref,
            }),
            "acp_wait_fact"
        );
        Ok(())
    }

    pub(in crate::studio) fn acp_host_resources(
        &self,
    ) -> Result<Arc<crate::studio::runtime::acp_business::AcpResources>, ControlError> {
        self.validate_instance()?;
        let AgentHostResources::Acp(resources) = &self.resources else {
            return Err(ControlError::Closed);
        };
        resources.upgrade().ok_or(ControlError::Closed)
    }

    /// Program submission is short and returns a task identity, not completion.
    /// Fence it with the same permit as child input before close checks the Program owner.
    pub(in crate::studio) async fn admit_acp_program(
        &self,
        context: &AgentCallContext,
    ) -> Result<Option<tokio::sync::OwnedMutexGuard<()>>, ControlError> {
        if self.identity.parent_agent_id.is_none() {
            return Ok(None);
        }
        let caller = self.caller(context)?;
        let owner = self.owner()?;
        let permit = owner.agent_operation(&caller).await;
        self.authorize_workspace_call(context).await?;
        let services = owner
            .0
            .state()
            .host
            .agent_services
            .clone()
            .ok_or(ControlError::Closed)?;
        if services
            .store
            .agent_close(&caller)
            .await
            .map_err(|error| ControlError::service(super::owner::ServiceError(error)))?
            .is_some()
        {
            return Err(ControlError::Closed);
        }
        Ok(Some(permit))
    }

    pub(in crate::studio) async fn acp_host_run(
        &self,
    ) -> Result<Option<pl_acp::session::RunId>, ControlError> {
        let AgentHostResources::Acp(resources) = &self.resources else {
            return Err(ControlError::Closed);
        };
        let resources = resources.upgrade().ok_or(ControlError::Closed)?;
        let session = resources
            .session()
            .map_err(|error| ControlError::service(super::owner::ServiceError(error)))?;
        let run = session
            .snapshot()
            .await
            .map_err(ControlError::service)?
            .active_run;
        self.validate_instance()?;
        Ok(run)
    }

    pub(crate) fn target_identity(
        &self,
        target: &str,
    ) -> Result<crate::AgentThreadIdentity, ControlError> {
        let owner = self.owner()?;
        let state = owner.0.state();
        state.session.control_target_identity(
            state
                .host
                .agent_services
                .as_ref()
                .map(|services| &*services.events),
            &self.identity.session_id,
            target,
        )
    }

    fn target_thread(&self, target: &str) -> Result<String, ControlError> {
        Ok(self.target_identity(target)?.thread_id.to_string())
    }

    fn target_agent(
        &self,
        owner: &SessionRuntime,
        thread: &str,
    ) -> Result<crate::AgentId, ControlError> {
        owner
            .0
            .state()
            .session
            .members
            .entries
            .get(thread)
            .map(|entry| entry.identity.agent_id.clone())
            .ok_or_else(|| ControlError::Missing(thread.into()))
    }

    pub(crate) fn owner(&self) -> Result<SessionRuntime, ControlError> {
        self.registry
            .upgrade()
            .map(SessionRuntime)
            .ok_or(ControlError::Closed)
    }
}

fn control_directory(
    state: &State,
) -> Option<&pl_studio_session::directory_state::StudioDirectoryState> {
    state
        .host
        .agent_services
        .as_ref()
        .map(|services| &*services.events)
}

/// Lists one in-flight tree member that holds capacity but has no published Thread snapshot.
/// The row carries identity plus the explicit preparing lifecycle; no model or run-state facts
/// are invented. Members whose parent is outside the tree are skipped.
fn push_preparing_row(
    state: &State,
    root: &str,
    rows: &mut std::collections::BTreeMap<String, serde_json::Value>,
    id: &str,
    parent: Option<&str>,
) -> Result<(), ControlError> {
    let Some(parent) = parent else {
        return Ok(());
    };
    if state
        .session
        .control_ancestry(control_directory(state), parent)?
        .last()
        .is_some_and(|id| id == root)
    {
        let identity = state
            .session
            .members
            .entries
            .get(id)
            .map(|entry| entry.identity.clone())
            .or_else(|| {
                state
                    .session
                    .activation
                    .pending_activation(id)
                    .map(|activation| activation.agent.clone())
            })
            .or_else(|| {
                state.host.agent_services.as_ref().and_then(|services| {
                    services
                        .events
                        .agent_execution_identity(id)
                        .map(|(identity, _, _)| identity)
                })
            });
        // New Native spawns explicitly allocate their member identity together with this
        // reservation. Cold members instead retain the committed directory identity above.
        let member = identity
            .as_ref()
            .map_or(id, |identity| identity.agent_id.as_str());
        let parent = state
            .session
            .members
            .entries
            .get(parent)
            .ok_or_else(|| ControlError::Missing(parent.into()))?
            .identity
            .agent_id
            .as_str();
        rows.insert(
            id.to_owned(),
            serde_json::json!({"id":member, "parentId":parent, "lifecycle":{"kind":"preparing"}}),
        );
    }
    Ok(())
}

pub(crate) fn agent_row(
    id: &str,
    parent: Option<&str>,
    snapshot: &any_agent::thread::ThreadSnapshot,
) -> anyhow::Result<serde_json::Value> {
    #[derive(serde::Serialize)]
    #[serde(rename_all = "camelCase")]
    struct AgentRow<'a> {
        id: &'a str,
        #[serde(skip_serializing_if = "Option::is_none")]
        parent_id: Option<&'a str>,
        lifecycle: &'a any_agent::thread::ThreadLifecycle,
        #[serde(skip_serializing_if = "Option::is_none")]
        frozen_model: Option<crate::NewThreadModelRoute>,
        #[serde(skip_serializing_if = "Option::is_none")]
        delegation_mode: Option<crate::DelegationMode>,
        #[serde(skip_serializing_if = "Option::is_none")]
        delegation_preference: Option<crate::DelegationPreference>,
        #[serde(skip_serializing_if = "Option::is_none")]
        last_turn: Option<&'a any_agent::thread::TurnRecord>,
        pending_inputs: usize,
        running_tasks: usize,
    }

    let model = crate::studio::model_route::saved_profile(snapshot)?
        .map(|(profile, _)| crate::studio::delegation::profile_model(&profile));
    let delegation = crate::studio::delegation::saved(snapshot)?;
    let row = AgentRow {
        id,
        parent_id: parent,
        lifecycle: &snapshot.lifecycle,
        frozen_model: model,
        delegation_mode: delegation.map(|value| value.mode),
        delegation_preference: delegation.map(|value| value.preference),
        last_turn: snapshot.turns.last(),
        pending_inputs: snapshot
            .inputs
            .iter()
            .filter(|input| input.state == InputState::Pending)
            .count(),
        running_tasks: snapshot
            .tasks
            .values()
            .filter(|task| task.status == TaskStatus::Running)
            .count(),
    };
    Ok(serde_json::to_value(row)?)
}

fn assigned_workspace(
    snapshot: &any_agent::thread::ThreadSnapshot,
) -> Result<Option<crate::AgentWorkspaceAssignmentSnapshot>, ThreadAssemblyError> {
    crate::studio::workspace_receipt::from_snapshot(snapshot).map_err(|source| {
        ThreadAssemblyError::Resource {
            operation: "decode assigned child workspace",
            source: Box::<dyn std::error::Error + Send + Sync>::from(source),
        }
    })
}

#[derive(Debug, thiserror::Error)]
#[error("child {id} preparation failed ({operation}); resource cleanup failed ({cleanup})")]
struct SpawnCleanupError {
    id: String,
    #[source]
    operation: ThreadAssemblyError,
    cleanup: ThreadAssemblyError,
}

async fn cleanup_spawn_failure(
    owner: &SessionRuntime,
    id: &str,
    operation: ThreadAssemblyError,
) -> ControlError {
    let abort_reason = format!("child_spawn_aborted: {operation}");
    owner.release_all_child_wake_leases(id);
    if let Some(services) = { owner.0.state().host.agent_services.clone() } {
        services
            .factory
            .mark_run_export_spawn_aborted(id, &abort_reason);
    }
    match owner.discard_child_resources(id).await {
        Ok(()) => ControlError::service(operation),
        Err(cleanup) => ControlError::service(SpawnCleanupError {
            id: id.into(),
            operation,
            cleanup,
        }),
    }
}

/// Cancellation seals the original reservation but still joins the admitted factory future.
async fn settle_child_preparation<T, E, F>(
    owner: &SessionRuntime,
    context: &AgentCallContext,
    reservation: &super::children::ChildReservation,
    preparation: F,
    map_error: impl FnOnce(E) -> ThreadAssemblyError,
) -> Result<T, ControlError>
where
    F: std::future::Future<Output = Result<T, E>>,
{
    tokio::pin!(preparation);
    let result = tokio::select! {
        result = &mut preparation => result,
        () = context.cancellation.cancelled() => {
            reservation.cancellation.cancel();
            preparation.await
        }
    };
    match result {
        Ok(prepared) => Ok(prepared),
        Err(error) => Err(cleanup_spawn_failure(owner, &reservation.id, map_error(error)).await),
    }
}

async fn configure_acp_child(
    session: &pl_acp::session::Session,
    options: Vec<pl_tool::collaboration::thread::AcpSessionConfig>,
) -> Result<(), ControlError> {
    let mut requested = Vec::new();
    for option in options {
        use pl_tool::collaboration::thread::AcpSessionConfigValue;
        let value = match option.value {
            AcpSessionConfigValue::Select(value) => {
                crate::acp_schema::SessionConfigOptionValue::ValueId {
                    value: value.into(),
                }
            }
            AcpSessionConfigValue::Boolean(value) => {
                crate::acp_schema::SessionConfigOptionValue::Boolean { value }
            }
        };
        // The original SDK checks the current declaration before issuing this RPC.
        session
            .set_config(option.id.clone().into(), value.clone())
            .await
            .map_err(ControlError::service)?;
        let snapshot = session.snapshot().await.map_err(ControlError::service)?;
        if !acp_config_matches(&snapshot, &option.id, &value) {
            return Err(ControlError::service(std::io::Error::other(
                "ACP child configuration readback differs from the request",
            )));
        }
        requested.retain(|(id, _)| id != &option.id);
        requested.push((option.id, value));
    }
    if !requested.is_empty() {
        let snapshot = session.snapshot().await.map_err(ControlError::service)?;
        if requested
            .iter()
            .any(|(id, value)| !acp_config_matches(&snapshot, id, value))
        {
            return Err(ControlError::service(std::io::Error::other(
                "later ACP child options changed an explicit selection; message not submitted",
            )));
        }
    }
    Ok::<_, ControlError>(())
}

/// Releases only setup admission on every return path; the session still owns accepted RPCs.
struct InitialAcpConfiguration<'a>(&'a crate::studio::runtime::acp_business::AcpResources);

impl Drop for InitialAcpConfiguration<'_> {
    fn drop(&mut self) {
        self.0.finish_initial_configuration();
    }
}

fn acp_config_matches(
    snapshot: &pl_acp::session::Snapshot,
    id: &str,
    value: &crate::acp_schema::SessionConfigOptionValue,
) -> bool {
    use crate::acp_schema::{SessionConfigKind, SessionConfigOptionValue};
    snapshot.config_options.as_ref().is_some_and(|options| {
        options.iter().any(|option| {
            option.id.to_string() == id
                && match (&option.kind, value) {
                    (
                        SessionConfigKind::Select(select),
                        SessionConfigOptionValue::ValueId { value },
                    ) => select.current_value == *value,
                    (
                        SessionConfigKind::Boolean(boolean),
                        SessionConfigOptionValue::Boolean { value },
                    ) => boolean.current_value == *value,
                    _ => false,
                }
        })
    })
}

impl StudioAgentHost {
    async fn spawn_acp_owned(
        &self,
        owner: SessionRuntime,
        context: AgentCallContext,
        request: AgentSpawn,
        parent_operation: tokio::sync::OwnedMutexGuard<()>,
    ) -> Result<AgentSpawnResult, ControlError> {
        if request.model_selection.is_some()
            || request.writable_paths.is_some()
            || request.review_target_agent_id.is_some()
            || request.review_feedback.is_some()
        {
            return Err(ControlError::service(std::io::Error::other(
                "ACP target forbids modelSelection, writablePaths and structured review",
            )));
        }
        let caller = self.caller(&context)?;
        let services = owner
            .0
            .state()
            .host
            .agent_services
            .clone()
            .ok_or(ControlError::Closed)?;
        let (profile, definition) = services
            .config
            .resolve_acp_child_profile(&request.profile_id)
            .map_err(ControlError::service)?;
        if profile.workspace_mode == crate::AgentWorkspaceMode::Review {
            return Err(ControlError::service(std::io::Error::other(
                "ACP target supports ordinary tasks only",
            )));
        }
        let business = services.acp_business.clone().ok_or(ControlError::Closed)?;
        let (_, reservation) = owner
            .reserve_child(&context)
            .map_err(ControlError::service)?;
        services
            .factory
            .begin_child_preparation(&caller, &reservation.id)
            .await
            .map_err(ControlError::service)?;
        let workspace_owner = owner
            .0
            .state()
            .session
            .unpublished_child(&reservation.id)
            .expect("a child reservation holds unpublished resources")
            .workspace
            .clone();
        let child_request = super::ChildThreadRequest {
            workspace_owner,
            id: reservation.id.clone(),
            cancellation: reservation.cancellation.clone(),
            caller: caller.clone(),
            call_id: context.call_id.clone(),
            profile_id: request.profile_id.clone(),
            model_selection: None,
            delegation: self.selection,
            task_summary: request.task_summary,
            writable_paths: None,
            review_target_agent_id: None,
            review_feedback: None,
            review_target: None,
            review_workspace: None,
            metadata: OpaquePayload::new(
                "pl.studio.agent-metadata",
                1,
                serde_json::to_string(&request.metadata).map_err(ControlError::service)?,
            )
            .map_err(ControlError::service)?,
        };
        let preparation = business.open_child(&owner, &child_request, &profile, definition);
        let (resources, workspace) = settle_child_preparation(
            &owner,
            &context,
            &reservation,
            preparation,
            |error: anyhow::Error| ThreadAssemblyError::Resource {
                operation: "prepare ACP child",
                source: error.into_boxed_dyn_error(),
            },
        )
        .await?;
        let _configuration_admission = InitialAcpConfiguration(&resources);
        let agent = self.target_agent(&owner, &reservation.id)?;
        let mut receipt = SpawnReceipt {
            agent_id: agent.to_string(),
            profile_id: request.profile_id,
            model: None,
            delegation: self.selection,
            workspace: Some(workspace),
            message_accepted: false,
            message_sequence: None,
            run_ref: None,
        };
        if let Err(error) = services.store.publish_preparation(&reservation.id).await {
            return Ok(AgentSpawnResult {
                receipt_wake: None,
                receipt,
                message_error: Some(ControlError::service(super::owner::ServiceError(error))),
            });
        }
        // The child is now published and owns its configuration RPCs. Parent/child close must
        // not wait for a configuration reply before it can seal and close this session.
        drop(parent_operation);
        let delivery = async {
            if context.cancellation.is_cancelled() {
                return Err(ControlError::Closed);
            }
            let session = resources
                .session()
                .map_err(|error| ControlError::service(super::owner::ServiceError(error)))?;
            // Config RPCs remain owned by the session driver. Close must be able to acquire
            // the member operation lock even when the peer never answers a configuration.
            let configuration = configure_acp_child(session, request.acp_config);
            tokio::select! { biased;
                () = context.cancellation.cancelled() => return Err(ControlError::Closed),
                () = resources.cancellation.cancelled() => return Err(ControlError::Closed),
                result = configuration => result?,
            }
            let _operation = tokio::select! { biased;
                () = context.cancellation.cancelled() => return Err(ControlError::Closed),
                () = resources.cancellation.cancelled() => return Err(ControlError::Closed),
                permit = owner.agent_operation(&reservation.id) => permit,
            };
            owner
                .ensure_agent_admission_open(&reservation.id)
                .map_err(ControlError::service)?;
            self.caller(&context)?;
            if context.cancellation.is_cancelled() || resources.cancellation.is_cancelled() {
                return Err(ControlError::Closed);
            }
            let lease = owner.acquire_child_wake_lease(caller.as_str(), &reservation.id);
            let run = resources
                .submit_collaboration_prompt(
                    vec![crate::acp_schema::ContentBlock::Text(
                        pl_acp::session::schema::TextContent::new(request.message),
                    )],
                    true,
                )
                .await
                .map_err(ControlError::service)?;
            lease.bind_acp_run(super::wake_leases::acp_run_key(run));
            let run_ref = super::run_ref::acp(&resources.generation, run.instance, run.sequence);
            self.bind_accepted_run(&run_ref).await?;
            Ok::<_, ControlError>(run_ref)
        }
        .await;
        receipt.message_accepted = delivery.is_ok();
        receipt.run_ref = delivery.as_ref().ok().cloned();
        Ok(AgentSpawnResult {
            receipt_wake: None,
            receipt,
            message_error: delivery.err(),
        })
    }

    async fn ensure_archive_execution_admission(
        owner: &SessionRuntime,
        id: &str,
    ) -> Result<(), ControlError> {
        let services = { owner.0.state().host.agent_services.clone() };
        if let Some(services) = services {
            services
                .factory
                .ensure_member_execution_allowed(id)
                .await
                .map_err(|error| ControlError::service(super::owner::ServiceError(error)))?;
        }
        Ok(())
    }

    fn native_spawn_receipt(
        &self,
        owner: &SessionRuntime,
        id: &str,
        child: &any_agent::thread::AgentHost,
        profile_id: String,
        delegation: crate::DelegationSettings,
    ) -> Result<SpawnReceipt, ThreadAssemblyError> {
        let workspace = assigned_workspace(&child.snapshot())?;
        let profile = crate::studio::model_route::saved_profile(&child.snapshot())
            .map_err(|source| ThreadAssemblyError::Resource {
                operation: "decode frozen child Profile",
                source: source.into(),
            })?
            .ok_or_else(|| ThreadAssemblyError::Identity("child has no frozen Profile".into()))?
            .0;
        let model = crate::studio::delegation::profile_model(&profile);
        let agent_id = self
            .target_agent(owner, id)
            .map_err(|source| ThreadAssemblyError::Resource {
                operation: "resolve prepared child identity",
                source: Box::new(source),
            })?
            .to_string();
        Ok(SpawnReceipt {
            agent_id,
            profile_id,
            model: Some(model),
            delegation,
            workspace,
            message_accepted: false,
            message_sequence: None,
            run_ref: None,
        })
    }

    pub(super) async fn spawn_owned(
        &self,
        owner: SessionRuntime,
        context: AgentCallContext,
        request: AgentSpawn,
        _parent_operation: tokio::sync::OwnedMutexGuard<()>,
        direct: Option<Arc<super::host_agent_tools::once::DirectReport>>,
    ) -> Result<AgentSpawnResult, ControlError> {
        let caller = self.caller(&context)?;
        if owner
            .0
            .state()
            .host
            .agent_services
            .as_ref()
            .is_some_and(|s| s.config.subagents_disabled())
        {
            return Err(ControlError::service(std::io::Error::other(
                "subagents disabled by host",
            )));
        }
        owner
            .ensure_agent_admission_open(&caller)
            .map_err(ControlError::service)?;
        Self::ensure_archive_execution_admission(&owner, &caller).await?;
        let mut request = request;
        request
            .handoff
            .append_to(&mut request.message)
            .map_err(ControlError::service)?;
        let delegation = self.selection;
        let factory = owner
            .child_factory(&context)
            .map_err(ControlError::service)?;
        let declared = self
            .catalog
            .profiles
            .iter()
            .find(|profile| profile.definition.definition_id == request.profile_id);
        if request.handoff.forks_context()
            && !(matches!(self.resources, AgentHostResources::Native(_))
                && declared.is_some_and(|profile| {
                    matches!(profile.binding, crate::AgentBinding::Native(_))
                        && matches!(
                            profile.workspace_mode,
                            crate::AgentWorkspaceMode::Directory
                                | crate::AgentWorkspaceMode::Unrestricted
                        )
                }))
        {
            return Err(ControlError::service(ThreadAssemblyError::ContextFork(
                "requires a native parent and a native shared-directory child",
            )));
        }
        if matches!(self.resources, AgentHostResources::Acp(_))
            && (request.review_target_agent_id.is_some()
                || request.review_feedback.is_some()
                || declared.is_some_and(|profile| {
                    profile.workspace_mode == crate::AgentWorkspaceMode::Review
                }))
        {
            return Err(ControlError::service(
                ThreadAssemblyError::UnsupportedBackend {
                    backend: crate::AgentBackendKind::Acp,
                },
            ));
        }
        if declared.is_some_and(|profile| matches!(profile.binding, crate::AgentBinding::Acp(_))) {
            return self
                .spawn_acp_owned(owner, context, request, _parent_operation)
                .await;
        }
        if !request.acp_config.is_empty() {
            return Err(ControlError::service(std::io::Error::other(
                "Native targets reject ACP session configuration",
            )));
        }
        let admission = factory
            .admit(
                &request.profile_id,
                delegation,
                request.model_selection.clone(),
            )
            .await
            .map_err(ControlError::service)?;
        // Reject an incompatible explicit route before reserving a member or workspace.
        // The actual child binding and the parent's current route are rechecked at handoff.
        if request.handoff.forks_context()
            && let Some(route) = &request.model_selection
        {
            let parent = owner.thread(&caller).ok_or(ControlError::Closed)?;
            fork::check_route(&parent.snapshot(), Some(route)).map_err(ControlError::service)?;
        }
        // The model names a member; the existing Native review preparation consumes its
        // default Thread binding, just like the Native send and close implementations.
        let review_target_thread = request
            .review_target_agent_id
            .as_deref()
            .map(|target| self.target_thread(target))
            .transpose()?;
        if review_target_thread.as_deref() == Some(caller.as_str()) {
            return Err(ControlError::service(
                ThreadAssemblyError::ReviewTargetInvalid(caller.clone()),
            ));
        }
        let (_, reservation) = owner
            .reserve_child(&context)
            .map_err(ControlError::service)?;
        if let Some(services) = { owner.0.state().host.agent_services.clone() } {
            services
                .factory
                .begin_child_preparation(&caller, &reservation.id)
                .await
                .map_err(ControlError::service)?;
        }
        let _review_operation = match review_target_thread.as_deref() {
            Some(target) => Some(owner.agent_operation(target).await),
            None => None,
        };
        let review_target = match review_target_thread.as_deref() {
            Some(target) => Some(
                owner
                    .freeze_review_target(&caller, target, request.review_feedback)
                    .await
                    .map_err(|error| ControlError::service(super::owner::ServiceError(error)))?,
            ),
            None => None,
        };
        let (review_target, review_workspace, review_check) = match review_target {
            Some((target, workspace, check)) => (Some(target), Some(workspace), Some(check)),
            None => (None, None, None),
        };
        let workspace_owner = {
            owner
                .0
                .state()
                .session
                .unpublished_child(&reservation.id)
                .ok_or_else(|| ControlError::Missing(reservation.id.clone()))?
                .workspace
                .clone()
        };
        let preparation = admission(super::ChildThreadRequest {
            workspace_owner,
            id: reservation.id.clone(),
            cancellation: reservation.cancellation.clone(),
            caller: caller.clone(),
            call_id: context.call_id.clone(),
            profile_id: request.profile_id.clone(),
            model_selection: request.model_selection,
            delegation,
            task_summary: request.task_summary,
            writable_paths: request.writable_paths,
            review_target_agent_id: review_target_thread,
            review_feedback: request.review_feedback,
            review_target,
            review_workspace,
            metadata: OpaquePayload::new(
                "pl.studio.agent-metadata",
                1,
                serde_json::to_string(&request.metadata).map_err(ControlError::service)?,
            )
            .map_err(ControlError::service)?,
        });
        let spec = settle_child_preparation(
            &owner,
            &context,
            &reservation,
            preparation,
            std::convert::identity,
        )
        .await?;
        if reservation.cancellation.is_cancelled() {
            drop(spec);
            return Err(cleanup_spawn_failure(
                &owner,
                &reservation.id,
                any_agent::thread::ThreadError::Cancelled.into(),
            )
            .await);
        }
        if spec.id != reservation.id {
            let invalid = spec.id.clone();
            drop(spec);
            return Err(cleanup_spawn_failure(
                &owner,
                &reservation.id,
                ThreadAssemblyError::Identity(invalid),
            )
            .await);
        }
        let id = spec.id.clone();
        if let Some(check) = &review_check
            && let Err(error) = check.confirm().await
        {
            return Err(cleanup_spawn_failure(
                &owner,
                &id,
                ThreadAssemblyError::Resource {
                    operation: "recheck reviewed workspace before publication",
                    source: Box::new(error),
                },
            )
            .await);
        }
        let options = spec.execution;
        let assembly = owner.assemble_child(spec, &context);
        let child = settle_child_preparation(
            &owner,
            &context,
            &reservation,
            assembly,
            std::convert::identity,
        )
        .await?;
        if reservation.cancellation.is_cancelled() {
            return Err(cleanup_spawn_failure(
                &owner,
                &id,
                any_agent::thread::ThreadError::Cancelled.into(),
            )
            .await);
        }
        if let Some(direct) = direct {
            let resources = owner.native_thread_identity_and_resources(&id, &child);
            match resources {
                Ok((_, resources)) => {
                    if resources.direct_report.set(direct).is_err() {
                        return Err(cleanup_spawn_failure(
                            &owner,
                            &id,
                            ThreadAssemblyError::Identity(
                                "child already has a result recipient".into(),
                            ),
                        )
                        .await);
                    }
                }
                Err(error) => return Err(cleanup_spawn_failure(&owner, &id, error).await),
            }
        }
        let mut receipt =
            match self.native_spawn_receipt(&owner, &id, &child, request.profile_id, delegation) {
                Ok(receipt) => receipt,
                Err(error) => return Err(cleanup_spawn_failure(&owner, &id, error).await),
            };
        if request.handoff.forks_context()
            && let Err(error) =
                fork::prepend(&owner, &caller, &id, &child, &receipt, &mut request.message)
        {
            return Err(cleanup_spawn_failure(&owner, &id, error).await);
        }
        if let Some(check) = &review_check
            && let Err(error) = check.confirm().await
        {
            return Err(cleanup_spawn_failure(
                &owner,
                &id,
                ThreadAssemblyError::Resource {
                    operation: "confirm reviewed workspace before publication",
                    source: Box::new(error),
                },
            )
            .await);
        }
        if reservation.cancellation.is_cancelled() || context.cancellation.is_cancelled() {
            return Err(cleanup_spawn_failure(
                &owner,
                &id,
                any_agent::thread::ThreadError::Cancelled.into(),
            )
            .await);
        }
        let operation = owner.agent_operation(&id).await;
        if context.cancellation.is_cancelled() {
            reservation.cancellation.cancel();
            drop(operation);
            return Err(cleanup_spawn_failure(
                &owner,
                &id,
                any_agent::thread::ThreadError::Cancelled.into(),
            )
            .await);
        }
        if let Err(error) = owner.publish_child_resources(&id) {
            // Retained disposal acquires this same identity's permit. Never join it while
            // holding the publication permit (the caller also owns the root spawn permit).
            drop(operation);
            return Err(cleanup_spawn_failure(&owner, &id, error).await);
        }
        let _operation = operation;
        if let Some(services) = { owner.0.state().host.agent_services.clone() }
            && let Err(error) = services.store.publish_preparation(&id).await
        {
            return Ok(AgentSpawnResult {
                receipt_wake: None,
                receipt,
                message_error: Some(ControlError::service(super::owner::ServiceError(error))),
            });
        }
        let message = any_agent::thread::inbox::ThreadMessage {
            kind: any_agent::context::AgentMessageKind::Task,
            id: format!("initial:{}:{}", caller.len(), context.call_id),
            source_id: format!("agent:{}", caller),
            payload: OpaquePayload::text(request.message.clone()),
            context: vec![ContextContent::Text {
                text: Arc::from(request.message),
            }],
        };
        // The existing owner resolves only its bounded current identities.
        let lease = owner.acquire_child_wake_lease(&caller, &id);
        let receipt_wake = self.receipt_wake(&lease);
        let delivery = match owner.adjudicate_message(&id, &message) {
            DeliveryDisposition::Receipt(sequence) => Ok(sequence),
            DeliveryDisposition::New => match owner.prepare_input_admission(&id, &child).await {
                Ok(()) => child
                    .send_message_and_continue(message, options)
                    .await
                    .map_err(ThreadAssemblyError::from),
                Err(error) => Err(error),
            },
            DeliveryDisposition::Conflict => {
                Err(ThreadAssemblyError::MessageConflict(message.id.clone()))
            }
        };
        let (sequence, message_error) = match delivery {
            Ok(sequence) => {
                // A replay answers with the original receipt, whose sequence is already covered by
                // a settled Turn: binding releases this acquisition instead of leaking it.
                lease.bind_native_message(sequence);
                (Some(sequence), None)
            }
            Err(source) => (None, Some(ControlError::service(source))),
        };
        receipt.message_accepted = sequence.is_some();
        receipt.message_sequence = sequence;
        receipt.run_ref = sequence.map(|sequence| super::run_ref::native(&id, sequence));
        if let Some(run_ref) = &receipt.run_ref {
            self.bind_accepted_run(run_ref).await?;
        }
        Ok(AgentSpawnResult {
            receipt_wake,
            receipt,
            message_error,
        })
    }
}

impl AgentControlHost for StudioAgentHost {
    async fn spawn(
        &self,
        context: AgentCallContext,
        request: AgentSpawn,
    ) -> Result<AgentSpawnResult, ControlError> {
        let owner = self.owner()?;
        let caller = self.caller(&context)?;
        let parent_operation = owner.agent_operation(&caller).await;
        self.validate_instance()?;
        let services = owner.0.state().host.agent_services.clone();
        if services.is_some() {
            let admission = owner.clone();
            let caller = caller.clone();
            let admitted_caller = caller.clone();
            let host = self.clone();
            owner
                .review_dispatcher()
                .run(
                    caller,
                    format!("spawn:{}", context.call_id),
                    move || {
                        admission.ensure_agent_admission_open(&admitted_caller)?;
                        Ok(())
                    },
                    async move {
                        // Keep preparation/cleanup state on the heap before the existing
                        // operation owner moves this worker through JoinSet/Tokio admission.
                        Ok(Box::pin(host.spawn_owned(
                            owner,
                            context,
                            request,
                            parent_operation,
                            None,
                        ))
                        .await)
                    },
                )
                .await
                .map_err(|error| ControlError::service(super::owner::ServiceError(error)))?
        } else {
            Box::pin(self.spawn_owned(owner, context, request, parent_operation, None)).await
        }
    }

    async fn send(
        &self,
        context: AgentCallContext,
        mut message: AgentMessage,
    ) -> Result<AgentSendResult, ControlError> {
        let caller_id = self.caller(&context)?;
        let caller = caller_id.as_str();
        let target_agent = message.target.clone();
        let identity = {
            let owner = self.owner()?;
            let state = owner.0.state();
            state.session.direct_message_target(
                control_directory(&state),
                &self.identity,
                &context.caller,
                &message.target,
            )?
        };
        message.target = identity.thread_id.to_string();
        let owner = self.owner()?;
        if caller == message.target {
            return Err(ControlError::Relationship {
                caller: caller.into(),
                target: target_agent,
            });
        }
        // Preserve caller qualification across cold activation and target admission.
        let _caller_operation = owner.agent_operation(caller).await;
        self.validate_instance()?;
        Self::ensure_archive_execution_admission(&owner, caller).await?;
        Self::ensure_archive_execution_admission(&owner, &message.target).await?;
        let services = owner.0.state().host.agent_services.clone();
        if let Some(services) = &services {
            services
                .product
                .authorize(caller, &message.target)
                .map_err(|error| ControlError::service(super::owner::ServiceError(error)))?;
        }
        if owner.direct_report_child(&message.target).is_some() {
            return Err(ControlError::service(std::io::Error::other(
                "one-shot explorers cannot accept follow-up messages",
            )));
        }
        let acp_target = services.as_ref().is_some_and(|services| {
            services
                .events
                .agent_execution_identity(&message.target)
                .is_some_and(|(_, binding, _)| matches!(binding, crate::AgentBinding::Acp(_)))
        }) || owner
            .0
            .state()
            .session
            .members
            .entries
            .get(&message.target)
            .is_some_and(|entry| matches!(entry.runtime, crate::session::AgentRuntime::Acp(_)));
        if acp_target {
            let _operation = owner.agent_operation(&message.target).await;
            let services = services.as_ref().ok_or(ControlError::Closed)?;
            let business = services.acp_business.as_ref().ok_or(ControlError::Closed)?;
            let resources = business
                .activate_child(&owner, caller, &message.target)
                .await
                .map_err(|error| ControlError::service(super::owner::ServiceError(error)))?;
            self.validate_instance()?;
            owner
                .ensure_agent_admission_open(&message.target)
                .map_err(ControlError::service)?;
            let content = vec![crate::acp_schema::ContentBlock::Text(
                pl_acp::session::schema::TextContent::new(message.message),
            )];
            let lease = owner.acquire_child_wake_lease(caller, &message.target);
            let run = resources
                .submit_collaboration_prompt(content, false)
                .await
                .map_err(ControlError::service)?;
            lease.bind_acp_run(super::wake_leases::acp_run_key(run));
            let run_ref = super::run_ref::acp(&resources.generation, run.instance, run.sequence);
            self.bind_accepted_run(&run_ref).await?;
            return Ok(AgentSendResult {
                receipt_wake: None,
                target: target_agent,
                message_id: message.id,
                sequence: None,
                run_ref,
            });
        }
        if owner.thread(&message.target).is_none() {
            let services = owner.0.state().host.agent_services.clone();
            if let Some(services) = services {
                services
                    .activate_child(&owner, caller, &message.target)
                    .await
                    .map_err(|error| ControlError::service(super::owner::ServiceError(error)))?;
            }
        }
        let _operation = owner.agent_operation(&message.target).await;
        owner
            .ensure_agent_admission_open(&message.target)
            .map_err(ControlError::service)?;
        let (target, options) = {
            let state = owner.0.state();
            if state.session.close.closing {
                return Err(ControlError::Closed);
            }
            state
                .session
                .require_descendant(control_directory(&state), caller, &message.target)?;
            let entry = state
                .session
                .members
                .entries
                .get(&message.target)
                .filter(|entry| {
                    entry.native().is_ok_and(|native| {
                        native.ready
                            && state.session.members.membership_parent(entry) == Some(caller)
                    })
                })
                .ok_or_else(|| ControlError::Relationship {
                    caller: caller.into(),
                    target: message.target.clone(),
                })?;
            (
                entry
                    .native()
                    .map_err(|_| ControlError::Closed)?
                    .thread
                    .clone(),
                entry.native().map_err(|_| ControlError::Closed)?.execution,
            )
        };
        let delivery = any_agent::thread::inbox::ThreadMessage {
            kind: any_agent::context::AgentMessageKind::Report,
            id: message.id.clone(),
            source_id: format!("agent:{caller}"),
            payload: OpaquePayload::text(message.message.clone()),
            context: vec![ContextContent::Text {
                text: Arc::from(message.message),
            }],
        };
        // Admission uses the current owner, never a saved identity index.
        let lease = owner.acquire_child_wake_lease(caller, &message.target);
        let sequence = match owner.adjudicate_message(&message.target, &delivery) {
            DeliveryDisposition::Receipt(sequence) => sequence,
            DeliveryDisposition::New => {
                owner
                    .prepare_input_admission(&message.target, &target)
                    .await
                    .map_err(ControlError::service)?;
                target
                    .send_message_and_continue(delivery, options)
                    .await
                    .map_err(ThreadAssemblyError::from)
                    .map_err(ControlError::service)?
            }
            DeliveryDisposition::Conflict => {
                return Err(ControlError::service(ThreadAssemblyError::MessageConflict(
                    message.id.clone(),
                )));
            }
        };
        let receipt_wake = self.receipt_wake(&lease);
        lease.bind_native_message(sequence);
        let run_ref = super::run_ref::native(&message.target, sequence);
        self.bind_accepted_run(&run_ref).await?;
        Ok(AgentSendResult {
            receipt_wake,
            target: target_agent,
            message_id: message.id,
            sequence: Some(sequence),
            run_ref,
        })
    }

    async fn list(
        &self,
        context: AgentCallContext,
    ) -> Result<Vec<serde_json::Value>, ControlError> {
        let caller_id = self.caller(&context)?;
        let caller = caller_id.as_str();
        let owner = self.owner()?;
        let mut acp_members = Vec::new();
        let mut rows = {
            let state = owner.0.state();
            if state.session.close.closing {
                return Err(ControlError::Closed);
            }
            if !state
                .session
                .members
                .entries
                .get(caller)
                .is_some_and(|entry| entry.is_open())
            {
                return Err(ControlError::Missing(caller.into()));
            }
            let path = state
                .session
                .control_ancestry(control_directory(&state), caller)?;
            let root = path.last().ok_or(ControlError::Ancestry)?;
            // A complete listing also covers in-flight members: reserved spawns and cold
            // activations that already hold tree capacity but are not published yet. They carry
            // no Thread snapshot, so only identity and the explicit preparing fact are projected.
            let mut rows = std::collections::BTreeMap::new();
            for (id, child) in state.session.unpublished_children() {
                push_preparing_row(&state, root, &mut rows, id, Some(child.parent.as_str()))?;
            }
            for (id, preparation) in state.session.activation.preparations() {
                push_preparing_row(
                    &state,
                    root,
                    &mut rows,
                    id,
                    preparation.parent_id.as_deref(),
                )?;
            }
            for (id, entry) in &state.session.members.entries {
                if state
                    .session
                    .control_ancestry(control_directory(&state), id)?
                    .last()
                    != Some(root)
                {
                    continue;
                }
                let native = match &entry.runtime {
                    crate::session::AgentRuntime::Native(native) => native,
                    crate::session::AgentRuntime::Acp(acp) => {
                        acp_members.push((entry.identity.clone(), acp.host_arc()));
                        continue;
                    }
                };
                let snapshot = native.thread.snapshot();
                if !native.ready && snapshot.lifecycle == ThreadLifecycle::Open {
                    if !rows.contains_key(id) {
                        push_preparing_row(
                            &state,
                            root,
                            &mut rows,
                            id,
                            state.session.members.membership_parent(entry),
                        )?;
                    }
                    continue;
                }
                rows.insert(
                    id.clone(),
                    agent_row(
                        entry.identity.agent_id.as_str(),
                        entry
                            .identity
                            .parent_agent_id
                            .as_ref()
                            .map(crate::AgentId::as_str),
                        &snapshot,
                    )
                    .map_err(|error| ControlError::service(super::owner::ServiceError(error)))?,
                );
            }
            rows.into_values().collect::<Vec<_>>()
        };
        for (identity, resources) in acp_members {
            let mut row = serde_json::json!({
                "id": identity.agent_id, "backend": "acp",
                "hostMcp": resources.host_mcp_status().await,
            });
            if let Some(parent_id) = identity.parent_agent_id {
                row["parentId"] = serde_json::json!(parent_id);
            }
            if let Some(error) = resources.delivery_error() {
                row["deliveryError"] = serde_json::json!(error);
            }
            match resources.session() {
                Ok(session) => match session.snapshot().await {
                    Ok(snapshot) => {
                        row["lifecycle"] = serde_json::json!({"kind": if snapshot.closing {"closing"} else {"open"}});
                        if let Some(run) = snapshot.active_run {
                            row["activeRun"] = serde_json::json!({"instance": run.instance, "sequence": run.sequence});
                        }
                        if let Some(completed) = snapshot.last_completed {
                            let result = match completed.result {
                                Ok(response) => serde_json::json!({"ok": response}),
                                Err(error) => serde_json::json!({"error": error}),
                            };
                            row["lastCompleted"] = serde_json::json!({
                                "run":{"instance":completed.run.instance,"sequence":completed.run.sequence},
                                "completionSequence":completed.completion_sequence,
                                "result":result,"summary":completed.summary,"truncated":completed.truncated,
                            });
                        }
                    }
                    Err(error) => row["snapshotError"] = error.to_string().into(),
                },
                Err(error) => row["snapshotError"] = error.to_string().into(),
            }
            rows.push(row);
        }
        let services = owner.0.state().host.agent_services.clone();
        if let Some(services) = services {
            let loaded = rows
                .iter()
                .filter_map(|row| row["id"].as_str().map(str::to_owned))
                .collect();
            rows.extend(
                services
                    .saved_agents(caller, &loaded)
                    .await
                    .map_err(|error| ControlError::service(super::owner::ServiceError(error)))?,
            );
        }
        Ok(rows)
    }

    async fn interrupt(
        &self,
        context: AgentCallContext,
        target: &str,
    ) -> Result<AgentInterruptResult, ControlError> {
        let caller_id = self.caller(&context)?;
        let caller = caller_id.as_str();
        let target_agent = target.to_owned();
        let target_id = self.target_thread(target)?;
        let target = target_id.as_str();
        let owner = self.owner()?;
        let _caller_operation = owner.agent_operation(caller).await;
        self.validate_instance()?;
        owner
            .ensure_agent_admission_open(target)
            .map_err(ControlError::service)?;
        let acp = {
            let state = owner.0.state();
            state
                .session
                .acp_interrupt_target(control_directory(&state), caller, target)?
                .map(|host| host.host_arc())
        };
        if let Some(acp) = acp {
            let session = acp
                .session()
                .map_err(|error| ControlError::service(super::owner::ServiceError(error)))?;
            let run = session
                .snapshot()
                .await
                .map_err(ControlError::service)?
                .active_run
                .ok_or_else(|| ControlError::StaleExecution(target.into()))?;
            acp.interrupt_run(run)
                .await
                .map_err(ControlError::service)?;
            return Ok(AgentInterruptResult {
                target: target_agent,
                execution_id: format!("{}:{}", run.instance, run.sequence),
                interrupted: true,
            });
        }
        // The parent stops exactly the execution it observed, through the same precise stop the user
        // interfaces use. A superseded identity fails instead of cancelling whatever runs now.
        let (thread, execution_id) = {
            let state = owner.0.state();
            state
                .session
                .native_interrupt_target(control_directory(&state), caller, target)?
        };
        let interrupted = thread
            .interrupt_execution(execution_id.clone())
            .await
            .map_err(ControlError::service)?;
        Ok(AgentInterruptResult {
            target: target_agent,
            execution_id,
            interrupted,
        })
    }

    async fn close(
        &self,
        context: AgentCallContext,
        target: &str,
        options: pl_tool::collaboration::thread::AgentCloseOptions,
    ) -> Result<AgentCloseOutcome, ControlError> {
        let caller_id = self.caller(&context)?;
        let caller = caller_id.as_str();
        let target_id = self.target_thread(target)?;
        let target = target_id.as_str();
        let owner = self.owner()?;
        let root_operation = owner.agent_operation(caller).await;
        self.validate_instance()?;
        let services = owner.0.state().host.agent_services.clone();
        if let Some(services) = services {
            let admission = owner.clone();
            let root = caller.to_owned();
            let caller = caller.to_owned();
            let target_id = target.to_owned();
            let outcome = owner
                .review_dispatcher()
                .run(
                    caller.clone(),
                    format!(
                        "close:{}:{target}:{}",
                        target.len(),
                        any_agent::context::content_hash(
                            &serde_json::to_vec(&options).map_err(ControlError::service)?
                        )
                    ),
                    move || {
                        admission.ensure_agent_admission_open(&root)?;
                        anyhow::ensure!(
                            admission
                                .0
                                .state()
                                .session
                                .members
                                .entries
                                .get(&root)
                                .is_some_and(|entry| entry.identity.parent_agent_id.is_none()),
                            "only a root may close child agents"
                        );
                        Ok(())
                    },
                    Box::pin(async move {
                        services
                            .close_child_tree(owner, caller, target_id, options, root_operation)
                            .await
                    }),
                )
                .await
                .map_err(|error| ControlError::service(super::owner::ServiceError(error)))?;
            return Ok(outcome);
        }
        Err(ControlError::service(super::owner::ServiceError(
            anyhow::anyhow!("final child retirement requires the Studio durable resource owner"),
        )))
    }
}

impl SessionRuntime {
    /// Existing targets survive a Profile or dispatch change and may be cold.
    pub(crate) fn child_tool_targets(&self, root: &str) -> (bool, bool) {
        let (mut any, mut native, services) = {
            let state = self.0.state();
            let mut any = false;
            let mut native = false;
            if let Some(root_agent) = state
                .session
                .members
                .entries
                .get(root)
                .map(|entry| &entry.identity.agent_id)
            {
                for entry in state.session.members.entries.values() {
                    if entry.identity.parent_agent_id.as_ref() == Some(root_agent) {
                        any = true;
                        native |= matches!(entry.runtime, crate::session::AgentRuntime::Native(_));
                    }
                }
            }
            (any, native, state.host.agent_services.clone())
        };
        if let Some(services) = services {
            match services.events.members_for_root(root) {
                Ok(members) => {
                    for member in members
                        .iter()
                        .filter(|member| member.parent_thread_id.as_deref() == Some(root))
                    {
                        any = true;
                        native |= member.is_native();
                    }
                }
                Err(error) => tracing::warn!(%error, root, "read saved collaboration targets"),
            }
        }
        (any, native)
    }

    fn worktree(
        &self,
        caller: &crate::AgentThreadIdentity,
        resources: AgentHostResources,
        profiles: &crate::config::AgentProfilesSnapshot,
        selection: crate::DelegationSettings,
    ) -> Result<StudioAgentHost, ThreadAssemblyError> {
        let mut catalog = profiles
            .catalog
            .executable(selection.mode)
            .map_err(|source| ThreadAssemblyError::Resource {
                operation: "read executable Agent Profile catalog",
                source: Box::new(source),
            })?;
        catalog.profiles.retain(|profile| {
            profile.definition.definition_id != crate::config::ROOT_AGENT_ROUTE_KEY
                && !crate::agent::definition::is_root_definition_id(
                    &profile.definition.definition_id,
                )
                && (!matches!(resources, AgentHostResources::Acp(_))
                    || profile.workspace_mode != crate::AgentWorkspaceMode::Review)
        });
        Ok(StudioAgentHost {
            registry: Arc::downgrade(&self.0),
            identity: caller.clone(),
            resources,
            catalog,
            selection,
        })
    }

    pub(crate) fn acp_agent_host(
        &self,
        caller: &crate::AgentThreadIdentity,
        resources: &Arc<crate::studio::runtime::acp_business::AcpResources>,
        profiles: &crate::config::AgentProfilesSnapshot,
        selection: crate::DelegationSettings,
    ) -> Result<StudioAgentHost, ThreadAssemblyError> {
        self.worktree(
            caller,
            AgentHostResources::Acp(Arc::downgrade(resources)),
            profiles,
            selection,
        )
    }

    pub(crate) fn native_agent_host(
        &self,
        caller: &crate::AgentThreadIdentity,
        resources: &Arc<crate::session::NativeResources>,
        profiles: &crate::config::AgentProfilesSnapshot,
        selection: crate::DelegationSettings,
    ) -> Result<StudioAgentHost, ThreadAssemblyError> {
        self.worktree(
            caller,
            AgentHostResources::Native(Arc::downgrade(resources)),
            profiles,
            selection,
        )
    }

    fn native_thread_identity_and_resources(
        &self,
        id: &str,
        thread: &any_agent::thread::AgentHost,
    ) -> Result<
        (
            crate::AgentThreadIdentity,
            Arc<crate::session::NativeResources>,
        ),
        ThreadAssemblyError,
    > {
        let state = self.0.state();
        let entry = state
            .session
            .members
            .entries
            .get(id)
            .filter(|entry| {
                entry
                    .native()
                    .is_ok_and(|native| native.thread.same_instance(thread))
            })
            .ok_or(ThreadAssemblyError::Closed)?;
        Ok((
            entry.identity.clone(),
            crate::session::native_preparation_scope(&entry.native()?.attachment.resources),
        ))
    }

    pub(crate) fn agent_control_tools_for_thread(
        &self,
        id: &str,
        thread: &any_agent::thread::AgentHost,
        profiles: &crate::config::AgentProfilesSnapshot,
        selection: crate::DelegationSettings,
    ) -> Result<Vec<Registration>, ThreadAssemblyError> {
        let (identity, resources) = self.native_thread_identity_and_resources(id, thread)?;
        self.agent_control_tools(&identity, &resources, profiles, selection)
    }

    /// Creates session query tools for an active Native child thread without requiring root
    /// delegation profiles or selection state.
    pub(crate) fn child_session_tools_for_thread(
        &self,
        id: &str,
        thread: &any_agent::thread::AgentHost,
    ) -> Result<Vec<Registration>, ThreadAssemblyError> {
        let (identity, resources) = self.native_thread_identity_and_resources(id, thread)?;
        self.child_session_tools(&identity, &resources)
    }

    /// Registers `read_agent_session` for a Native child through the unified `host_agent_tools`
    /// catalog so root-only delegation controls remain gated by `parent_agent_id.is_none()`.
    pub(crate) fn child_session_tools(
        &self,
        caller: &crate::AgentThreadIdentity,
        resources: &Arc<crate::session::NativeResources>,
    ) -> Result<Vec<Registration>, ThreadAssemblyError> {
        if caller.parent_agent_id.is_none() {
            return Err(ThreadAssemblyError::Identity(caller.thread_id.to_string()));
        }
        let host = Arc::new(StudioAgentHost {
            registry: Arc::downgrade(&self.0),
            identity: caller.clone(),
            resources: AgentHostResources::Native(Arc::downgrade(resources)),
            catalog: Default::default(),
            selection: Default::default(),
        });
        let mut sink = super::host_agent_tools::NativeAgentTools(Vec::new());
        super::host_agent_tools::register(host, false, false, &mut sink).map_err(|source| {
            ThreadAssemblyError::Resource {
                operation: "prepare child session query tools",
                source: source.into_boxed_dyn_error(),
            }
        })?;
        Ok(sink.0)
    }

    /// Creates control frontends and a query view from one published Profile generation.
    /// Tools hold a weak coordinator reference and cannot keep their registry alive.
    ///
    /// # Errors
    /// Returns catalog, schema construction, model declaration encoding or registration errors.
    pub(crate) fn agent_control_tools(
        &self,
        caller: &crate::AgentThreadIdentity,
        resources: &Arc<crate::session::NativeResources>,
        profiles: &crate::config::AgentProfilesSnapshot,
        selection: crate::DelegationSettings,
    ) -> Result<Vec<Registration>, ThreadAssemblyError> {
        let host = Arc::new(self.native_agent_host(caller, resources, profiles, selection)?);
        let (has_children, has_native_child) = self.child_tool_targets(caller.thread_id.as_str());
        let mut sink = super::host_agent_tools::NativeAgentTools(Vec::new());
        super::host_agent_tools::register(host.clone(), has_children, false, &mut sink).map_err(
            |source| ThreadAssemblyError::Resource {
                operation: "prepare shared Agent tools",
                source: source.into_boxed_dyn_error(),
            },
        )?;
        let mut tools = sink.0;
        tools.extend(self.evaluation_registration(host, has_native_child, false)?);
        Ok(tools)
    }
}

#[cfg(test)]
pub(crate) mod archive_tests {
    //! Real spawn/assembly/retained-disposal interleavings; only the physical factory is a fixture.
    use super::*;
    use any_agent::tool::{ToolOutput, opaque::ToolError};

    fn host(owner: &SessionRuntime, id: &str) -> StudioAgentHost {
        let state = owner.0.state();
        let entry = &state.session.members.entries[id];
        StudioAgentHost {
            registry: Arc::downgrade(&owner.0),
            identity: entry.identity.clone(),
            resources: AgentHostResources::Native(Arc::downgrade(
                &crate::session::native_preparation_scope(
                    &entry.native().unwrap().attachment.resources,
                ),
            )),
            catalog: Default::default(),
            selection: crate::studio::delegation::saved(&entry.native().unwrap().thread.snapshot())
                .unwrap()
                .unwrap_or_default(),
        }
    }

    use crate::thread_assembler::{ChildThreadRequest, StudioChildFactory, StudioThreadSpec};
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
    impl StudioChildFactory for SpawnFactory {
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

    impl StudioChildFactory for UnsupportedAdmission {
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
        factory: impl StudioChildFactory,
    ) -> Result<AgentSpawnResult, ControlError> {
        owner.0.state().replace_child_factory_for_test(
            crate::thread_assembler::children::ChildFactory::new(factory),
        );
        let context = AgentCallContext {
            caller: crate::AgentId::new(root.clone()).unwrap(),
            call_id: "archive-first-write".into(),
            cancellation: Default::default(),
        };
        let request = AgentSpawn {
            parallel: false,
            handoff: Default::default(),
            profile_id: "fixture".into(),
            acp_config: Vec::new(),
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
        owner.install_explicit_activation(crate::thread_assembler::ThreadActivation::native_test(
            "root", None,
        ));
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
            parallel: false,
            handoff: Default::default(),
            profile_id: "acp-profile".into(),
            acp_config: Vec::new(),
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
        assert_eq!(state.session.members.entries.len(), 1);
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
            .observe_assembly(
                move |id, _, _| {
                    if id != "root" {
                        observed_child.store(true, Ordering::SeqCst);
                    }
                },
                |_, _| Box::pin(async { Ok(()) }),
                None,
                |_, _, _| Box::pin(async { Ok(()) }),
                |_| Box::pin(async { Ok(()) }),
            )
            .unwrap();
        owner.install_explicit_activation(crate::thread_assembler::ThreadActivation::native_test(
            "root", None,
        ));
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
            parallel: false,
            handoff: Default::default(),
            profile_id: "fixture".into(),
            model_selection: None,
            task_summary: "archive publication race".to_owned().try_into().unwrap(),
            acp_config: Vec::new(),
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
        owner.install_explicit_activation(crate::thread_assembler::ThreadActivation::native_test(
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
                    pl_agent_tool::ToolDefinition::text(
                        "close-probe",
                        "Deletion resource close probe",
                    )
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
            studio::{StudioStore, store::thread_preparation::PreparationIdentity},
            thread_assembler::CloseStorage,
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
            owner.install_explicit_activation(
                crate::thread_assembler::ThreadActivation::native_test(
                    &protocol.id,
                    protocol.parent_thread_id.as_deref(),
                ),
            );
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
                .entries
                .get_mut(&protocol.id)
                .unwrap()
                .native_mut()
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
                        owner.0.state().session.members.entries[&protocol.id]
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
            ThreadStorageSink, close_factory, register_test_thread,
            spawn_live_projection_for_thread,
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
            .current_file();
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
        owner.install_explicit_activation(crate::thread_assembler::ThreadActivation::native_test(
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
                state.session.members.entries[&protocol.id]
                    .native()
                    .unwrap()
                    .attachment
                    .close_storage,
                Some(crate::thread_assembler::CloseStorage::Execution {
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
}

#[cfg(test)]
mod control_tests {
    //! Real Native owners and tool bindings; only physical preparation is replaced.
    use super::*;
    use crate::thread_assembler::{
        ChildThreadRequest, StudioChildFactory, StudioThreadSpec, ThreadActivation,
    };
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
        let state = owner.0.state();
        let entry = &state.session.members.entries[thread];
        Arc::new(StudioAgentHost {
            registry: Arc::downgrade(&owner.0),
            identity: entry.identity.clone(),
            resources: AgentHostResources::Native(Arc::downgrade(
                &crate::session::native_preparation_scope(
                    &entry.native().unwrap().attachment.resources,
                ),
            )),
            catalog: Default::default(),
            selection: crate::studio::delegation::saved(&entry.native().unwrap().thread.snapshot())
                .unwrap()
                .unwrap_or_default(),
        })
    }

    fn frontend(
        host: Arc<StudioAgentHost>,
        kind: AgentControlKind,
    ) -> ThreadAgentControl<StudioAgentHost> {
        ThreadAgentControl::new(
            host.clone(),
            kind,
            kind.declaration(
                &[AgentSpawnProfile {
                    profile_id: "fixture".into(),
                    backend: crate::AgentBackendKind::Native,
                    workspace_mode: crate::AgentWorkspaceMode::Directory,
                }],
                crate::DelegationMode::default(),
            )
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
        identity.agent.parent_agent_id =
            parent.map(|(_, agent)| crate::AgentId::new(agent).unwrap());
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
                .entries
                .get_mut("native-root")
                .unwrap()
                .native_mut()
                .unwrap()
                .parent_id = Some("irrelevant".into());
            state
                .session
                .members
                .entries
                .get_mut("native-child")
                .unwrap()
                .native_mut()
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
        let child = rows.iter().find(|row| row["id"] == "child-member").unwrap();
        assert_eq!(child["parentId"], "root-member");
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
        crate::studio::agent_close::commit(&owner.thread("native-root").unwrap())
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

    impl StudioChildFactory for PhysicalFactory {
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
                owner.0.state().session.members.entries[&request.caller]
                    .identity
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
        owner
            .observe_assembly(
                |_, _, _| {},
                |_, _| Box::pin(async { Ok(()) }),
                None,
                |_, _, _| Box::pin(async { Ok(()) }),
                |_| Box::pin(async { Ok(()) }),
            )
            .unwrap();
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
    async fn preparing_capacity_and_root_policy_use_product_membership() {
        let dir = tempfile::tempdir().unwrap();
        let owner = spawning_owner(dir.path(), false).await;
        let request: AgentSpawn = pl_agent_tool::typed::decode_json(
        r#"{"profileId":"fixture","taskSummary":"invalid review","message":"test","reviewTargetAgentId":"root-member"}"#,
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
                .entries
                .get_mut("native-root")
                .unwrap()
                .native_mut()
                .unwrap()
                .parent_id = Some("irrelevant".into());
            state
                .session
                .members
                .entries
                .get_mut("native-child")
                .unwrap()
                .native_mut()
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
        assert_eq!(
            host(&owner, "native-root")
                .list(call("root-member"))
                .await
                .unwrap()
                .len(),
            16
        );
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

        impl StudioChildFactory for PersistentFactory {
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
                owner.0.state().session.members.entries.len(),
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
            assert_eq!(receipt["messageAccepted"], false);
            assert!(receipt.get("messageSequence").is_none());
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
}

#[cfg(test)]
mod future_sizes {
    use super::*;

    use crate::test_support::bounded_future as bounded;

    #[test]
    fn spawn_handoff_future_remains_bounded() {
        // Inspect the real trait future, including its managed-operation handoff.
        // The closure is never called: no fixture resources or leaked host are needed.
        bounded(
            "StudioAgentHost spawn handoff",
            |(host, context, request): (&'static StudioAgentHost, AgentCallContext, AgentSpawn)| {
                host.spawn(context, request)
            },
        );
    }
}
