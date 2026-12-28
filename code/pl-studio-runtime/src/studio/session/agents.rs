//! Product-owned relationship checks and descendant shutdown over generic Thread handles.

mod fork;

use super::delegation_models::{SelectionAccount, acp_choices};
use super::observation::DeliveryDisposition;
use super::{Registry, SessionRuntime, State, ThreadAssemblyError};
use crate::config::{AcpDefinitionEntry, AcpDefinitionsSnapshot, AgentProfileCatalog};
use crate::session::AgentRuntime;
use crate::studio::runtime::acp_business::{AcpBusinessOwner, AcpResources};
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
    AcpSessionConfig, AcpSessionConfigValue, AgentControlHost, AgentMessage, AgentSpawn,
    AgentSpawnProfile,
};
#[cfg(test)]
use pl_tool::collaboration::thread::{AgentControlKind, ThreadAgentControl};
use std::{
    collections::BTreeMap,
    sync::{Arc, Weak},
};

#[derive(Debug, Clone)]
pub(crate) struct StudioAgentHost {
    registry: Weak<Registry>,
    pub(crate) identity: crate::AgentThreadIdentity,
    resources: AgentHostResources,
    pub(crate) catalog: crate::config::AgentProfileCatalog,
    pub(super) automatic_acp: BTreeMap<String, u64>,
    selection: crate::DelegationSettings,
    #[cfg(all(test, target_os = "linux"))]
    child_preparation_gate: Option<Arc<tokio::sync::Mutex<()>>>,
}

/// This namespace is outside the saved Profile ID grammar.
const AUTOMATIC_ACP_PROFILE_PREFIX: &str = "automatic-acp:";

/// The host owns both the declaration and the connection revision; tool inputs
/// never mint entries.
fn append_automatic_acp_profiles(
    catalog: &mut AgentProfileCatalog,
    accounts: &AcpDefinitionsSnapshot,
) -> BTreeMap<String, u64> {
    let mut revisions = BTreeMap::new();
    for entry in accounts
        .definitions
        .values()
        .filter(|entry| entry.definition.enabled)
    {
        let account = &entry.definition;
        let id = format!("{AUTOMATIC_ACP_PROFILE_PREFIX}{}", account.id);
        // The saved grammar already prevents collisions with users. Keep the
        // guard for future builtin IDs too, including builtin root definitions.
        if catalog
            .profiles
            .iter()
            .any(|profile| profile.definition.definition_id == id)
            || crate::agent::definition::is_root_definition_id(&id)
        {
            tracing::error!(profile_id = %id, "automatic ACP profile identity collides");
            continue;
        }
        let content_hash =
            crate::canonical_content_hash(format!("{id}:{}", account.display_name).as_bytes());
        catalog.profiles.push(crate::AgentProfile {
            definition: crate::protocol::AgentDefinitionSnapshot {
                definition_id: id.clone(),
                display_name: account.display_name.clone(),
                description: "由宿主派生的 ACP 执行入口，必须显式提供 modelSelection。".into(),
                when_to_use: "选定该账号的模型后，派发普通 directory 任务。".into(),
                source: "studio-automatic-acp".into(),
                revision: content_hash.clone(),
                content_hash,
            },
            binding: crate::AgentBinding::Acp(crate::protocol::AcpAgentConfig {
                account_id: account.id.clone(),
            }),
            system: true,
            enabled: true,
            workspace_mode: crate::AgentWorkspaceMode::Directory,
        });
        revisions.insert(id, entry.connection_revision);
    }
    revisions
}

#[derive(Debug, Clone)]
enum AgentHostResources {
    Native(Weak<crate::session::NativeResources>),
    Acp(Weak<crate::studio::runtime::acp_business::AcpResources>),
}

impl StudioAgentHost {
    /// Hold this host's spawns after admission/reservation but before preparation.
    /// Dropping the guard also releases the worker if the test fails or unwinds.
    #[cfg(all(test, target_os = "linux"))]
    pub(crate) fn pause_child_preparation_for_test(&mut self) -> tokio::sync::OwnedMutexGuard<()> {
        let gate = Arc::new(tokio::sync::Mutex::new(()));
        let hold = gate
            .clone()
            .try_lock_owned()
            .expect("new child preparation gate is unlocked");
        self.child_preparation_gate = Some(gate);
        hold
    }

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
                requires_model_selection: self
                    .automatic_acp
                    .contains_key(&profile.definition.definition_id),
            })
            .collect()
    }

    /// ACP Program regeneration refreshes only host-derived entries. Saved
    /// presets and their original physical instance remain frozen as before.
    pub(crate) fn with_latest_automatic_acp(
        mut self,
        config: &crate::config::ConfigRuntime,
    ) -> Result<Self, crate::config::ConfigRuntimeError> {
        if self.admits_automatic_acp() {
            config
                .with_acp_snapshot(|_, accounts| self.replace_automatic_acp_profiles(accounts))?;
        }
        Ok(self)
    }

    fn replace_automatic_acp_profiles(&mut self, accounts: &AcpDefinitionsSnapshot) {
        self.catalog.profiles.retain(|profile| {
            !self
                .automatic_acp
                .contains_key(&profile.definition.definition_id)
        });
        self.automatic_acp = append_automatic_acp_profiles(&mut self.catalog, accounts);
    }

    fn admits_automatic_acp(&self) -> bool {
        self.identity.parent_agent_id.is_none()
            && self.selection.mode == crate::DelegationMode::Automatic
    }

    pub(crate) fn automatic_acp_config(&self) -> Option<crate::config::ConfigRuntime> {
        if !self.admits_automatic_acp() {
            return None;
        }
        let owner = self.owner().ok()?;
        let services = owner.0.state().host.agent_services.clone()?;
        services.acp_business.as_ref()?;
        Some(services.config.clone())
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
                (AgentHostResources::Native(physical), AgentRuntime::Native(native)) => {
                    physical.ptr_eq(&Arc::downgrade(&native.attachment.resources))
                }
                (AgentHostResources::Acp(physical), AgentRuntime::Acp(acp)) => {
                    physical.ptr_eq(&Arc::downgrade(acp))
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

    /// Observation is a separate parent-side action, never a rollback of a child input.
    async fn observe_accepted_run(&self, run_ref: &str) -> Option<String> {
        let error = self.bind_accepted_run(run_ref).await.err()?;
        tracing::warn!(run_ref, %error, "accepted child run could not be registered for observation");
        Some(format!(
            "Task accepted; parent observation registration failed: {error}. Do not replay."
        ))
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
            .get(thread)
            .map(|entry| entry.identity().agent_id.clone())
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
            .get(id)
            .map(|entry| entry.identity().clone())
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
            .get(parent)
            .ok_or_else(|| ControlError::Missing(parent.into()))?
            .identity()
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
        backend: pl_protocol::AgentBackendKind,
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
        backend: pl_protocol::AgentBackendKind::Native,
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

enum SpawnAdmission<'a> {
    Native(pl_studio_session::child_factory::ErasedAdmission<'a, super::NativeResources>),
    Acp {
        business: &'a AcpBusinessOwner,
        profile: Box<(crate::AgentProfile, AcpDefinitionEntry)>,
    },
}

enum PublishedChild<'a> {
    Native {
        child: any_agent::thread::AgentHost,
        options: any_agent::thread::input::InputDriverOptions,
        _parent_operation: tokio::sync::OwnedMutexGuard<()>,
        _operation: tokio::sync::OwnedMutexGuard<()>,
    },
    Acp {
        configuration: InitialAcpConfiguration<'a>,
        publication_error: Option<ControlError>,
    },
}

struct AcceptedRun {
    run_ref: String,
    sequence: Option<u64>,
    receipt_wake: Option<any_agent::thread::WakeTicket>,
}

/// The entire private phase, including journal creation and review admission, runs
/// under one cleanup boundary. Never drop an admitted factory future on cancellation.
async fn settle_child_preparation<T>(
    owner: &SessionRuntime,
    context: &AgentCallContext,
    reservation: &super::children::ChildReservation,
    preparation: impl Future<Output = Result<T, ThreadAssemblyError>>,
) -> Result<T, ControlError> {
    let result = {
        tokio::pin!(preparation);
        tokio::select! { biased;
            () = context.cancellation.cancelled() => {
                reservation.cancellation.cancel();
                preparation.await
            }
            result = &mut preparation => result,
        }
    };
    // The private future and all its permits have been dropped on failure. Retained
    // disposal may acquire the child permit and join deliveries into the parent.
    match result {
        Ok(prepared) => Ok(prepared),
        Err(error) => Err(cleanup_spawn_failure(owner, &reservation.id, error).await),
    }
}

async fn configure_acp_child(
    session: &pl_acp::session::Session,
    options: Vec<AcpSessionConfig>,
    automatic: bool,
    agy: bool,
) -> Result<Vec<crate::studio::DraftAcpSelection>, AcpConfigurationFailure> {
    use crate::acp_schema::SessionConfigOptionCategory;
    if automatic {
        let snapshot = session.snapshot().await.map_err(ControlError::service)?;
        let offered = snapshot.config_options.as_deref().unwrap_or_default();
        let model_options = offered.iter().filter(|option| {
            option.category.as_ref() == Some(&SessionConfigOptionCategory::Model)
                && acp_option_has_values(option)
        });
        let ids = model_options
            .map(|option| option.id.to_string())
            .collect::<Vec<_>>();
        match options.first() {
            Some(model) if ids.len() == 1 && ids[0] == model.id => {}
            None if ids.is_empty() => {}
            Some(_) => {
                return Err(AcpConfigurationFailure::Declaration(acp_selection_error(
                    "ACP model option changed since discovery",
                )));
            }
            None => {
                return Err(acp_selection_error("This ACP account requires modelSelection").into());
            }
        }
    }
    let mut requested = Vec::new();
    let mut options = options.into_iter().peekable();
    while let Some(option) = options.next() {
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
        if let Err(error) = session
            .set_config(option.id.clone().into(), value.clone())
            .await
        {
            // The selections were already checked during admission. These
            // two errors here specifically mean the live SDK declaration no
            // longer admits them. RPC, cancellation and lifecycle failures
            // do not establish a conflicting declaration.
            let stale = automatic
                && matches!(
                    error,
                    pl_acp::session::Error::InvalidOption | pl_acp::session::Error::Unsupported
                );
            let error = ControlError::service(error);
            return Err(if stale {
                AcpConfigurationFailure::Declaration(error)
            } else {
                error.into()
            });
        }
        let snapshot = session.snapshot().await.map_err(ControlError::service)?;
        if !acp_config_matches(&snapshot, &option.id, &value) {
            return Err(AcpConfigurationFailure::Declaration(acp_selection_error(
                "ACP child configuration readback differs from the request",
            )));
        }
        // Model changes can introduce, remove or replace the effort control.
        // An omitted effort is valid only if the selected model has no choices.
        if automatic && requested.is_empty() {
            verify_acp_effort_declaration(
                &snapshot,
                options.peek().map(|option| option.id.as_str()),
                agy,
            )?;
        }
        requested.push((option.id, value));
    }
    if !requested.is_empty() {
        let snapshot = session.snapshot().await.map_err(ControlError::service)?;
        if requested
            .iter()
            .any(|(id, value)| !acp_config_matches(&snapshot, id, value))
        {
            return Err(AcpConfigurationFailure::Declaration(acp_selection_error(
                "later ACP child options changed an explicit selection; message not submitted",
            )));
        }
        if automatic {
            verify_acp_effort_declaration(
                &snapshot,
                requested.get(1).map(|(id, _)| id.as_str()),
                agy,
            )?;
        }
    }
    Ok(requested
        .into_iter()
        .map(|(id, value)| crate::studio::DraftAcpSelection {
            id: id.into(),
            value,
        })
        .collect())
}

enum AcpConfigurationFailure {
    Declaration(ControlError),
    Operation(ControlError),
}

impl From<ControlError> for AcpConfigurationFailure {
    fn from(error: ControlError) -> Self {
        Self::Operation(error)
    }
}

fn verify_acp_effort_declaration(
    snapshot: &pl_acp::session::Snapshot,
    expected_id: Option<&str>,
    agy: bool,
) -> Result<(), AcpConfigurationFailure> {
    use crate::acp_schema::SessionConfigOptionCategory;
    let mut options = snapshot
        .config_options
        .as_deref()
        .unwrap_or_default()
        .iter()
        .filter(|entry| {
            acp_option_has_values(entry)
                && (entry.category.as_ref() == Some(&SessionConfigOptionCategory::ThoughtLevel)
                    || (agy && entry.id.to_string() == "thought_level"))
        });
    match (expected_id, options.next()) {
        (None, None) => Ok(()),
        (Some(id), Some(option)) if option.id.to_string() == id && options.next().is_none() => {
            Ok(())
        }
        _ => Err(AcpConfigurationFailure::Declaration(acp_selection_error(
            "ACP model effort declaration changed since discovery",
        ))),
    }
}

fn acp_option_has_values(option: &crate::acp_schema::SessionConfigOption) -> bool {
    use crate::acp_schema::{SessionConfigKind, SessionConfigSelectOptions};
    let SessionConfigKind::Select(select) = &option.kind else {
        return false;
    };
    match &select.options {
        SessionConfigSelectOptions::Ungrouped(options) => !options.is_empty(),
        SessionConfigSelectOptions::Grouped(groups) => {
            groups.iter().any(|group| !group.options.is_empty())
        }
        _ => false,
    }
}

fn acp_quota_error() -> crate::StudioError {
    crate::StudioError::new(
        crate::StudioErrorCode::Unavailable,
        "ACP model is temporarily unavailable due to quota restrictions",
        false,
    )
}

fn acp_selection_error(message: &'static str) -> ControlError {
    ControlError::service(std::io::Error::other(message))
}

async fn resolve_acp_selection(
    business: &AcpBusinessOwner,
    config: &crate::config::ConfigRuntime,
    entry: &AcpDefinitionEntry,
    selection: &crate::NewThreadModelRoute,
) -> anyhow::Result<(Vec<AcpSessionConfig>, AcpSelectionObservation)> {
    if business
        .account_runtime()
        .quota_blocked(&entry.definition.id, &selection.model_id)
    {
        return Err(acp_quota_error().into());
    }
    let choice = acp_choices(config, business.account_runtime(), entry, false)
        .await?
        .into_iter()
        .find(|choice| choice.model_id == selection.model_id)
        .ok_or_else(|| anyhow::anyhow!("ACP account did not declare this modelId"))?;
    if business
        .account_runtime()
        .quota_blocked(&entry.definition.id, &choice.model_id)
    {
        return Err(acp_quota_error().into());
    }
    let mut options = vec![AcpSessionConfig {
        id: choice.model_config_id,
        value: AcpSessionConfigValue::Select(choice.model_id),
    }];
    match (&selection.effort, choice.effort_config_id) {
        (None, _) if choice.reasoning_efforts.is_empty() => {}
        (Some(value), Some(id)) if choice.reasoning_efforts.contains(value) => {
            options.push(AcpSessionConfig {
                id,
                value: AcpSessionConfigValue::Select(value.clone()),
            });
        }
        _ => anyhow::bail!("effort must match a declared option for this ACP model"),
    }
    Ok((
        options,
        AcpSelectionObservation {
            account_id: entry.definition.id.clone(),
            connection_revision: choice.connection_revision,
            observation_id: choice.observation_id,
        },
    ))
}

struct AcpSelectionObservation {
    account_id: String,
    connection_revision: u64,
    observation_id: uuid::Uuid,
}

/// Releases only setup admission on every return path; the session still owns accepted RPCs.
struct InitialAcpConfiguration<'a> {
    business: &'a AcpBusinessOwner,
    resources: Arc<AcpResources>,
    options: Vec<AcpSessionConfig>,
    observation: Option<AcpSelectionObservation>,
    automatic: bool,
    agy: bool,
}

impl Drop for InitialAcpConfiguration<'_> {
    fn drop(&mut self) {
        self.resources.finish_initial_configuration();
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
    fn admit_acp_spawn<'a>(
        &self,
        services: &'a super::owner::StudioSessionOwner,
        declared: &crate::AgentProfile,
        request: &AgentSpawn,
    ) -> Result<SpawnAdmission<'a>, ControlError> {
        if request.parallel {
            return Err(ControlError::service(std::io::Error::other(
                "ACP target forbids parallel=true",
            )));
        }
        if request.writable_paths.is_some()
            || request.review_target_agent_id.is_some()
            || request.review_feedback.is_some()
        {
            return Err(ControlError::service(std::io::Error::other(
                "ACP target forbids writablePaths and structured review",
            )));
        }
        let crate::AgentBinding::Acp(binding) = &declared.binding else {
            unreachable!("selected only for a frozen ACP profile");
        };
        let mode = self.selection.mode;
        if let Some(selection) = &request.model_selection {
            if mode != crate::DelegationMode::Automatic {
                return Err(acp_selection_error(
                    "fixed Profile delegation forbids modelSelection",
                ));
            }
            if SelectionAccount::parse(&selection.account_id)
                != Some(SelectionAccount::Acp(&binding.account_id))
            {
                return Err(acp_selection_error(
                    "modelSelection must use the ACP Profile's bound account",
                ));
            }
        }
        let profile = if let Some(revision) = self.automatic_acp.get(&request.profile_id) {
            if mode != crate::DelegationMode::Automatic || request.model_selection.is_none() {
                return Err(acp_selection_error(
                    "automatic ACP entry requires explicit modelSelection",
                ));
            }
            let entry = services
                .config
                .with_acp_snapshot(|_, accounts| {
                    accounts
                        .definitions
                        .get(&binding.account_id)
                        .filter(|entry| {
                            entry.definition.enabled && entry.connection_revision == *revision
                        })
                        .cloned()
                })
                .map_err(ControlError::service)?
                .ok_or_else(|| {
                    acp_selection_error(
                        "ACP account changed since this dispatch catalog was published",
                    )
                })?;
            (declared.clone(), entry)
        } else {
            services
                .config
                .resolve_acp_child_profile(&request.profile_id)
                .map_err(ControlError::service)?
        };
        if profile.0.workspace_mode == crate::AgentWorkspaceMode::Review {
            return Err(acp_selection_error(
                "ACP target supports ordinary tasks only",
            ));
        }
        if binding.account_id != profile.1.definition.id
            || declared.workspace_mode != profile.0.workspace_mode
        {
            return Err(acp_selection_error(
                "ACP profile changed since this dispatch catalog was published",
            ));
        }
        let business = services.acp_business.as_ref().ok_or(ControlError::Closed)?;
        let quota_model_id = request
            .model_selection
            .as_ref()
            .map_or("", |selection| selection.model_id.as_str());
        if business
            .account_runtime()
            .quota_blocked(&profile.1.definition.id, quota_model_id)
        {
            return Err(ControlError::service(acp_quota_error()));
        }
        Ok(SpawnAdmission::Acp {
            business,
            profile: Box::new(profile),
        })
    }

    async fn submit_acp_child(
        &self,
        owner: &SessionRuntime,
        context: &AgentCallContext,
        id: &str,
        configuration: &mut InitialAcpConfiguration<'_>,
        request: AgentSpawn,
    ) -> Result<AcceptedRun, ControlError> {
        let resources = &configuration.resources;
        let session = resources
            .session()
            .map_err(|error| ControlError::service(super::owner::ServiceError(error)))?;
        // No parent/child permit while waiting on the peer. The original driver owns
        // accepted config RPCs. Once a durable write starts, join it before returning.
        let configured = tokio::select! { biased;
            () = context.cancellation.cancelled() => return Err(ControlError::Closed),
            () = resources.cancellation.cancelled() => return Err(ControlError::Closed),
            result = configure_acp_child(
                session, std::mem::take(&mut configuration.options),
                configuration.automatic, configuration.agy,
            ) => result,
        };
        let selections = match configured {
            Ok(selections) => selections,
            Err(AcpConfigurationFailure::Operation(error)) => return Err(error),
            Err(AcpConfigurationFailure::Declaration(error)) => {
                if let Some(observation) = &configuration.observation {
                    configuration
                        .business
                        .account_runtime()
                        .expire_initial_configuration(
                            &observation.account_id,
                            observation.connection_revision,
                            observation.observation_id,
                        )
                        .await;
                }
                return Err(error);
            }
        };
        if !selections.is_empty() {
            configuration
                .business
                .record_child_config(id, resources, selections)
                .await
                .map_err(|error| ControlError::service(super::owner::ServiceError(error)))?;
        }
        let _operation = tokio::select! { biased;
            () = context.cancellation.cancelled() => return Err(ControlError::Closed),
            () = resources.cancellation.cancelled() => return Err(ControlError::Closed),
            permit = owner.agent_operation(id) => permit,
        };
        owner
            .ensure_agent_admission_open(id)
            .map_err(ControlError::service)?;
        Self::ensure_archive_execution_admission(owner, id).await?;
        let caller = self.caller(context)?;
        if context.cancellation.is_cancelled() || resources.cancellation.is_cancelled() {
            return Err(ControlError::Closed);
        }
        let lease = owner.acquire_child_wake_lease(&caller, id);
        let run = resources
            .submit_collaboration_prompt(
                vec![crate::acp_schema::ContentBlock::Text(
                    pl_acp::session::schema::TextContent::new(request.message),
                )],
                true,
                &context.cancellation,
            )
            .await
            .map_err(ControlError::service)?;
        lease.bind_acp_run(super::wake_leases::acp_run_key(run));
        Ok(AcceptedRun {
            run_ref: super::run_ref::acp(&resources.generation, run.instance, run.sequence),
            sequence: None,
            receipt_wake: None,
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
            backend: pl_protocol::AgentBackendKind::Native,
            model: Some(model),
            delegation,
            workspace,
            message_accepted: false,
            message_sequence: None,
            run_ref: None,
            observation_error: None,
        })
    }

    pub(super) async fn spawn_owned(
        &self,
        owner: SessionRuntime,
        context: AgentCallContext,
        request: AgentSpawn,
        parent_operation: tokio::sync::OwnedMutexGuard<()>,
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
        let automatic = delegation.mode == crate::DelegationMode::Automatic;
        if automatic && request.acp_config.is_some() {
            return Err(acp_selection_error(
                "automatic delegation forbids acpConfig; use modelSelection",
            ));
        }
        let factory = owner
            .child_factory(&context)
            .map_err(ControlError::service)?;
        let declared = self
            .catalog
            .profiles
            .iter()
            .find(|profile| profile.definition.definition_id == request.profile_id);
        if declared.is_none()
            && (automatic || request.profile_id.starts_with(AUTOMATIC_ACP_PROFILE_PREFIX))
        {
            return Err(ControlError::service(std::io::Error::other(format!(
                "profileId is not available in this dispatch catalog: {}",
                request.profile_id
            ))));
        }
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
        let services = owner.0.state().host.agent_services.clone();
        let admission = if let Some(declared) = declared
            && matches!(declared.binding, crate::AgentBinding::Acp(_))
        {
            if direct.is_some() {
                return Err(acp_selection_error(
                    "agent_once requires its Native explorer profile",
                ));
            }
            self.admit_acp_spawn(
                services.as_deref().ok_or(ControlError::Closed)?,
                declared,
                &request,
            )?
        } else {
            if automatic && let Some(selection) = &mut request.model_selection {
                let Some(SelectionAccount::Native(account_id)) =
                    SelectionAccount::parse(&selection.account_id)
                else {
                    return Err(acp_selection_error(
                        "modelSelection account does not support this profile",
                    ));
                };
                selection.account_id = account_id.to_owned();
            }
            // The fixed-mode executable catalog can omit profiles. Resolve the
            // target before attributing an ACP configuration error to Native.
            let native = factory
                .admit(
                    &request.profile_id,
                    delegation,
                    request.model_selection.clone(),
                )
                .await
                .map_err(ControlError::service)?;
            if request.acp_config.is_some() {
                return Err(acp_selection_error(
                    "Native targets reject ACP session configuration",
                ));
            }
            SpawnAdmission::Native(native)
        };
        if request.handoff.forks_context()
            && let Some(route) = &request.model_selection
        {
            let parent = owner.thread(&caller).ok_or(ControlError::Closed)?;
            fork::check_route(&parent.snapshot(), Some(route)).map_err(ControlError::service)?;
        }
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
        let metadata = OpaquePayload::new(
            "pl.studio.agent-metadata",
            1,
            serde_json::to_string(&request.metadata).map_err(ControlError::service)?,
        )
        .map_err(ControlError::service)?;
        let (_, reservation) = owner
            .reserve_child(&context)
            .map_err(ControlError::service)?;
        let thread_id = reservation.id.clone();
        let id = thread_id.as_str();
        let preparation = async {
            #[cfg(all(test, target_os = "linux"))]
            if let Some(gate) = &self.child_preparation_gate {
                drop(gate.lock().await);
            }
            if let Some(services) = &services {
                services
                    .factory
                    .begin_child_preparation(&caller, id)
                    .await?;
            }
            let check_cancelled = || {
                if reservation.cancellation.is_cancelled() || context.cancellation.is_cancelled() {
                    Err(ThreadAssemblyError::from(
                        any_agent::thread::ThreadError::Cancelled,
                    ))
                } else {
                    Ok(())
                }
            };
            check_cancelled()?;
            let workspace_owner = owner
                .0
                .state()
                .session
                .unpublished_child(id)
                .ok_or_else(|| ThreadAssemblyError::Identity(id.into()))?
                .workspace
                .clone();
            let mut child_request = super::ChildThreadRequest {
                workspace_owner,
                id: id.to_owned(),
                cancellation: reservation.cancellation.clone(),
                caller: caller.clone(),
                call_id: context.call_id.clone(),
                profile_id: request.profile_id.clone(),
                model_selection: request.model_selection.take(),
                delegation,
                task_summary: request.task_summary.clone(),
                writable_paths: request.writable_paths.take(),
                review_target_agent_id: review_target_thread,
                review_feedback: request.review_feedback,
                review_target: None,
                review_workspace: None,
                metadata,
            };
            let admission = match admission {
                SpawnAdmission::Acp { business, profile } => {
                    // The reservation now fences the workspace. Never join a remote open
                    // (or its close/report cleanup) while holding the parent inbox permit.
                    drop(parent_operation);
                    let (profile, entry) = *profile;
                    let agy =
                        crate::studio::runtime::acp_accounts::is_agy_account(&entry.definition);
                    let (options, observation) = if let Some(selection) =
                        child_request.model_selection.take()
                    {
                        let services = services.as_deref().ok_or(ThreadAssemblyError::Closed)?;
                        tokio::select! { biased;
                            () = child_request.cancellation.cancelled() => return Err(ThreadAssemblyError::Closed),
                            () = context.cancellation.cancelled() => return Err(ThreadAssemblyError::Closed),
                            result = resolve_acp_selection(business, &services.config, &entry, &selection) => {
                                let (options, observation) = result.map_err(|error| ThreadAssemblyError::Resource {
                                    operation: "resolve ACP model selection",
                                    source: error.into_boxed_dyn_error(),
                                })?;
                                (options, Some(observation))
                            }
                        }
                    } else {
                        (request.acp_config.take().unwrap_or_default(), None)
                    };
                    let opened = business
                        .open_child(
                            &owner,
                            &child_request,
                            &profile,
                            entry.definition,
                            observation
                                .as_ref()
                                .map(|observed| observed.connection_revision),
                            !options.is_empty(),
                        )
                        .await
                        .map_err(|error| ThreadAssemblyError::Resource {
                            operation: "prepare ACP child",
                            // Keep the original typed error downcastable without
                            // changing the redacted Display at this boundary.
                            source: error.reallocate_into_boxed_dyn_error_without_backtrace(),
                        })?;
                    let receipt = SpawnReceipt {
                        agent_id: opened.identity.agent_id.to_string(),
                        profile_id: child_request.profile_id,
                        backend: pl_protocol::AgentBackendKind::Acp,
                        model: None,
                        delegation,
                        workspace: Some(opened.workspace),
                        message_accepted: false,
                        message_sequence: None,
                        run_ref: None,
                        observation_error: None,
                    };
                    return Ok((
                        receipt,
                        PublishedChild::Acp {
                            configuration: InitialAcpConfiguration {
                                business,
                                resources: opened.resources,
                                options,
                                observation,
                                automatic,
                                agy,
                            },
                            publication_error: opened.publication_error.map(ControlError::service),
                        },
                    ));
                }
                SpawnAdmission::Native(admission) => admission,
            };
            // Review owns root -> target through the Native publication cut.
            let mut review_operation = None;
            let mut review_check = None;
            if let Some(target) = child_request.review_target_agent_id.as_deref() {
                review_operation = Some(tokio::select! { biased;
                    () = reservation.cancellation.cancelled() => return Err(ThreadAssemblyError::Closed),
                    permit = owner.agent_operation(target) => permit,
                });
                let (frozen, workspace, check) = owner
                    .freeze_review_target(&caller, target, request.review_feedback)
                    .await
                    .map_err(|error| ThreadAssemblyError::Resource {
                        operation: "freeze reviewed workspace",
                        source: error.into_boxed_dyn_error(),
                    })?;
                child_request.review_target = Some(frozen);
                child_request.review_workspace = Some(workspace);
                review_check = Some(check);
            }
            check_cancelled()?;
            let spec = admission(child_request).await?;
            check_cancelled()?;
            if spec.id != id {
                return Err(ThreadAssemblyError::Identity(spec.id.clone()));
            }
            if let Some(check) = &review_check {
                check
                    .confirm()
                    .await
                    .map_err(|error| ThreadAssemblyError::Resource {
                        operation: "recheck reviewed workspace before publication",
                        source: Box::new(error),
                    })?;
            }
            let options = spec.execution;
            let child = owner.assemble_child(spec, &context).await?;
            check_cancelled()?;
            if let Some(direct) = direct {
                let (_, resources) = owner.native_thread_identity_and_resources(id, &child)?;
                resources.direct_report.set(direct).map_err(|_| {
                    ThreadAssemblyError::Identity("child already has a result recipient".into())
                })?;
            }
            let receipt = self.native_spawn_receipt(
                &owner,
                id,
                &child,
                request.profile_id.clone(),
                delegation,
            )?;
            if request.handoff.forks_context() {
                fork::prepend(&owner, &caller, id, &child, &receipt, &mut request.message)?;
            }
            if let Some(check) = &review_check {
                check
                    .confirm()
                    .await
                    .map_err(|error| ThreadAssemblyError::Resource {
                        operation: "confirm reviewed workspace before publication",
                        source: Box::new(error),
                    })?;
            }
            check_cancelled()?;
            let operation = owner.agent_operation(id).await;
            check_cancelled()?;
            owner.publish_child_resources(id)?;
            drop(review_operation);
            Ok((
                receipt,
                PublishedChild::Native {
                    child,
                    options,
                    _parent_operation: parent_operation,
                    _operation: operation,
                },
            ))
        };
        let (mut receipt, mut published) =
            settle_child_preparation(&owner, &context, &reservation, Box::pin(preparation)).await?;

        // From here on the directory member survives every failure. Keep the actual
        // creation receipt even if the preparation ACK or the first input fails.
        let delivery = async {
            if let Some(services) = &services {
                services
                    .store
                    .publish_preparation(id)
                    .await
                    .map_err(|error| ControlError::service(super::owner::ServiceError(error)))?;
            }
            if context.cancellation.is_cancelled() || reservation.cancellation.is_cancelled() {
                return Err(ControlError::Closed);
            }
            // A published ACP member owns setup admission now. Its close must not wait
            // for this reservation while we wait for its configuration RPC to finish.
            drop(reservation);
            match &mut published {
                PublishedChild::Acp {
                    configuration,
                    publication_error,
                } => {
                    if let Some(error) = publication_error.take() {
                        return Err(error);
                    }
                    self.submit_acp_child(&owner, &context, id, configuration, request)
                        .await
                }
                PublishedChild::Native { child, options, .. } => {
                    let message = any_agent::thread::inbox::ThreadMessage {
                        kind: any_agent::context::AgentMessageKind::Task,
                        id: format!("initial:{}:{}", caller.len(), context.call_id),
                        source_id: format!("agent:{caller}"),
                        payload: OpaquePayload::text(request.message.clone()),
                        context: vec![ContextContent::Text {
                            text: Arc::from(request.message),
                        }],
                    };
                    let lease = owner.acquire_child_wake_lease(&caller, id);
                    let receipt_wake = self.receipt_wake(&lease);
                    let sequence = match owner.adjudicate_message(id, &message) {
                        DeliveryDisposition::Receipt(sequence) => sequence,
                        DeliveryDisposition::New => {
                            owner
                                .prepare_input_admission(id, child)
                                .await
                                .map_err(ControlError::service)?;
                            child
                                .send_message_and_continue(message, *options)
                                .await
                                .map_err(ThreadAssemblyError::from)
                                .map_err(ControlError::service)?
                        }
                        DeliveryDisposition::Conflict => {
                            return Err(ControlError::service(
                                ThreadAssemblyError::MessageConflict(message.id),
                            ));
                        }
                    };
                    lease.bind_native_message(sequence);
                    Ok(AcceptedRun {
                        run_ref: super::run_ref::native(id, sequence),
                        sequence: Some(sequence),
                        receipt_wake,
                    })
                }
            }
        }
        .await;
        // Registration belongs to the parent; neither physical member permit is needed.
        drop(published);
        let (receipt_wake, message_error) = match delivery {
            Ok(accepted) => {
                receipt.message_accepted = true;
                receipt.message_sequence = accepted.sequence;
                receipt.observation_error = self.observe_accepted_run(&accepted.run_ref).await;
                receipt.run_ref = Some(accepted.run_ref);
                (accepted.receipt_wake, None)
            }
            Err(error) => (None, Some(error)),
        };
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
        // Serialize activation registration with close; ACP protocol IO is joined
        // outside these gates and the same physical caller/target must still qualify.
        let caller_operation = owner.agent_operation(caller).await;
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
            .get(&message.target)
            .is_some_and(|entry| matches!(entry.runtime, crate::session::AgentRuntime::Acp(_)));
        if acp_target {
            let operation = owner.agent_operation(&message.target).await;
            let services = services.as_ref().ok_or(ControlError::Closed)?;
            let business = services.acp_business.as_ref().ok_or(ControlError::Closed)?;
            let resources = business
                .begin_child_activation(&owner, caller, &message.target)
                .await
                .map_err(|error| ControlError::service(super::owner::ServiceError(error)))?;
            drop(operation);
            drop(caller_operation);
            resources
                .completion
                .wait()
                .await
                .map_err(ControlError::service)?;
            let caller_operation = owner.agent_operation(caller).await;
            let operation = owner.agent_operation(&message.target).await;
            self.caller(&context)?;
            owner
                .ensure_agent_admission_open(&message.target)
                .map_err(ControlError::service)?;
            owner
                .acp_resources(&message.target, &target_agent, resources.instance)
                .map_err(ControlError::service)?;
            Self::ensure_archive_execution_admission(&owner, &message.target).await?;
            let content = vec![crate::acp_schema::ContentBlock::Text(
                pl_acp::session::schema::TextContent::new(message.message),
            )];
            let lease = owner.acquire_child_wake_lease(caller, &message.target);
            let run = resources
                .submit_collaboration_prompt(content, false, &context.cancellation)
                .await
                .map_err(ControlError::service)?;
            lease.bind_acp_run(super::wake_leases::acp_run_key(run));
            let run_ref = super::run_ref::acp(&resources.generation, run.instance, run.sequence);
            drop(operation);
            drop(caller_operation);
            let observation_error = self.observe_accepted_run(&run_ref).await;
            return Ok(AgentSendResult {
                receipt_wake: None,
                target: target_agent,
                message_id: message.id,
                sequence: None,
                run_ref,
                observation_error,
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
        let operation = owner.agent_operation(&message.target).await;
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
        drop(operation);
        drop(caller_operation);
        let observation_error = self.observe_accepted_run(&run_ref).await;
        Ok(AgentSendResult {
            receipt_wake,
            target: target_agent,
            message_id: message.id,
            sequence: Some(sequence),
            run_ref,
            observation_error,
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
            for (id, entry) in state.session.members.iter() {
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
                        // Publication and preparation release can straddle this snapshot.
                        // The resident owns the row, even if its SDK snapshot later fails.
                        rows.remove(id);
                        acp_members.push((entry.identity().clone(), acp.clone()));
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
                    id.to_owned(),
                    agent_row(
                        entry.identity().agent_id.as_str(),
                        entry
                            .identity()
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
            let outcome =
                owner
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
                                admission.0.state().session.members.get(&root).is_some_and(
                                    |entry| entry.identity().parent_agent_id.is_none()
                                ),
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
                .get(root)
                .map(|entry| &entry.identity().agent_id)
            {
                for entry in state.session.members.values() {
                    if entry.identity().parent_agent_id.as_ref() == Some(root_agent) {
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
        let host = StudioAgentHost {
            registry: Arc::downgrade(&self.0),
            identity: caller.clone(),
            resources,
            catalog,
            automatic_acp: Default::default(),
            selection,
            #[cfg(all(test, target_os = "linux"))]
            child_preparation_gate: None,
        };
        if let Some(config) = host.automatic_acp_config() {
            return host.with_latest_automatic_acp(&config).map_err(|source| {
                ThreadAssemblyError::Resource {
                    operation: "read automatic ACP dispatch profiles",
                    source: Box::new(source),
                }
            });
        }
        Ok(host)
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
            .get(id)
            .filter(|entry| {
                entry
                    .native()
                    .is_ok_and(|native| native.thread.same_instance(thread))
            })
            .ok_or(ThreadAssemblyError::Closed)?;
        Ok((
            entry.identity().clone(),
            entry.native()?.attachment.resources.clone(),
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
            automatic_acp: Default::default(),
            selection: Default::default(),
            #[cfg(all(test, target_os = "linux"))]
            child_preparation_gate: None,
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
pub(crate) mod archive_tests;
#[cfg(test)]
mod control_tests;
#[cfg(test)]
mod future_sizes;
