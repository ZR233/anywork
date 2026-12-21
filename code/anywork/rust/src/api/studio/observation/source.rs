//! Selects the Runtime owner at open, then erases only the bridge-side pull operations.

use std::{future::Future, pin::Pin, sync::Arc};

use pl_studio_runtime::{
    AgentStatisticsFrame, McpScope, SessionCostsFrame, SessionId, StudioRuntime, TokenSpeedFrame,
    observation::{LatestObservation, LatestObservationFrame},
};
use tokio_util::sync::CancellationToken;

use super::types::{
    BridgeObservationFrame as Frame, BridgeObservationRequest as Request, BridgeObservationStamp,
    BridgeObservationValue as Value,
};
use crate::api::studio::{
    convert::runtime::{
        bridge_agent_directory, bridge_agent_profiles, bridge_child_interactions_resource,
        bridge_lsp_state, bridge_model_catalog_state, bridge_persistence_queue_state,
        bridge_persistence_state, bridge_project_directory, bridge_recovery_state,
        bridge_settings_config_state, bridge_skills_state, bridge_thread_mode_catalog,
        bridge_update_state,
    },
    statistics::convert::bridge_agent_snapshot,
    types::{
        BridgeAgentProfilesStateSnapshot, BridgeChildInteractionsState, BridgeError,
        BridgeSessionAgentsState,
    },
};
use crate::pull_observation::PullObservationSource;

type PullFuture<T> = Pin<Box<dyn Future<Output = Result<T, BridgeError>> + Send>>;

#[flutter_rust_bridge::frb(ignore)]
pub(super) struct ObservationSource {
    next: Box<dyn Fn() -> PullFuture<Option<Frame>> + Send + Sync>,
    request_close: Box<dyn Fn() + Send + Sync>,
    close: Box<dyn Fn() -> PullFuture<()> + Send + Sync>,
}

// All three operations retain the same receiver. ManagedPullObservation still
// seals and joins the in-flight read before invoking close.
macro_rules! mapped_source {
    ($observation:expr, $map:expr) => {{
        let observation = Arc::new($observation);
        let read = Arc::clone(&observation);
        let cancel = Arc::clone(&observation);
        let map = Arc::new($map);
        ObservationSource {
            next: Box::new(move || {
                let read = Arc::clone(&read);
                let map = Arc::clone(&map);
                Box::pin(async move { read.next().await?.map(|frame| map(frame)).transpose() })
            }),
            request_close: Box::new(move || cancel.request_close()),
            close: Box::new(move || {
                let observation = Arc::clone(&observation);
                Box::pin(async move { Ok(observation.close().await?) })
            }),
        }
    }};
}

impl ObservationSource {
    pub(super) async fn open(
        runtime: StudioRuntime,
        request: Request,
        shutdown: CancellationToken,
    ) -> Result<Self, BridgeError> {
        Ok(match request {
            Request::AgentStatistics(key) => {
                let observation = runtime
                    .statistics()
                    .observe_agent_statistics(key.try_into()?, shutdown)
                    .await?;
                let agent = observation.agent();
                let key = resource_key(&[
                    "statistics.agent.v1",
                    agent.session_id.as_str(),
                    agent.agent_id.as_str(),
                ]);
                let owner_epoch = runtime.owner_epoch().to_owned();
                mapped_source!(observation, move |frame| Ok(match frame {
                    AgentStatisticsFrame::Snapshot { stamp, value } => snapshot(
                        key.clone(),
                        stamp.owner_epoch,
                        stamp.revision,
                        Value::AgentStatistics(Box::new(bridge_agent_snapshot(&value))),
                    ),
                    AgentStatisticsFrame::Deleted { stamp, revision } => Frame::Deleted {
                        resource_key: key.clone(),
                        owner_epoch: stamp
                            .map_or_else(|| owner_epoch.clone(), |stamp| stamp.owner_epoch),
                        revision: Some(revision),
                    },
                }))
            }
            Request::TokenSpeed(key) => {
                let observation = runtime
                    .statistics()
                    .observe_token_speed(key.try_into()?, shutdown)
                    .await?;
                let agent = observation.agent();
                let key = resource_key(&[
                    "statistics.token_speed.v1",
                    agent.session_id.as_str(),
                    agent.agent_id.as_str(),
                ]);
                // Stats is initialized with the runtime epoch. A deletion can
                // arrive before the reader has delivered its first snapshot.
                let owner_epoch = runtime.owner_epoch().to_owned();
                mapped_source!(observation, move |frame| Ok(match frame {
                    TokenSpeedFrame::Snapshot { stamp, value } => snapshot(
                        key.clone(),
                        stamp.owner_epoch,
                        stamp.revision,
                        Value::TokenSpeed(value.into()),
                    ),
                    TokenSpeedFrame::Deleted { stamp, revision } => Frame::Deleted {
                        resource_key: key.clone(),
                        owner_epoch: stamp
                            .map_or_else(|| owner_epoch.clone(), |stamp| stamp.owner_epoch),
                        revision: Some(revision),
                    },
                }))
            }
            Request::RecoveryState => global(
                runtime.open_recovery_state_observation(shutdown),
                "recovery.state.v1",
                |value| Value::RecoveryState(bridge_recovery_state(value.state)),
            ),
            Request::ProjectDirectory => global(
                runtime.open_project_directory_observation(shutdown),
                "studio.project_directory.v1",
                |value| Value::ProjectDirectory(bridge_project_directory(value.state)),
            ),
            Request::AgentDirectory => global(
                runtime.open_agent_directory_observation(shutdown),
                "studio.agent_directory.v1",
                |value| Value::AgentDirectory(bridge_agent_directory(value.state)),
            ),
            Request::SessionAgents { session_id } => latest(
                runtime.open_session_agents_observation(session_id, shutdown)?,
                |value| resource_key(&["studio.session_agents.v1", &value.session_id]),
                |value| {
                    Ok(Value::SessionAgents(BridgeSessionAgentsState {
                        session_id: value.session_id,
                        directory: bridge_agent_directory(value.directory.state),
                    }))
                },
            ),
            Request::SettingsConfig => global(
                runtime.settings().observe_config(shutdown),
                "config.settings.v1",
                |value| Value::SettingsConfig(Box::new(bridge_settings_config_state(value.state))),
            ),
            Request::ModelCatalog => global(
                runtime.accounts().observe_model_catalog(shutdown),
                "config.model_catalog.v1",
                |value| Value::ModelCatalog(Box::new(bridge_model_catalog_state(value.state))),
            ),
            Request::McpCatalog { scope } => latest(
                runtime.mcp().observe_catalog(scope.into(), shutdown)?,
                |value| match &value.scope {
                    McpScope::Host => resource_key(&["config.mcp_catalog.v1", "host"]),
                    McpScope::Ssh { ssh_alias } => {
                        resource_key(&["config.mcp_catalog.v1", "ssh", ssh_alias])
                    }
                },
                |value| Ok(Value::McpCatalog(value.into())),
            ),
            Request::ThreadMcp { thread_id } => latest(
                runtime.mcp().observe_thread(thread_id, shutdown)?,
                |value| resource_key(&["studio.thread_mcp.v1", &value.thread_id]),
                |value| Ok(Value::ThreadMcp(value.into())),
            ),
            Request::ThreadLsp { thread_id } => latest(
                runtime.lsp().observe_thread(thread_id, shutdown).await?,
                |value| resource_key(&["studio.thread_lsp.v1", &value.thread_id]),
                |value| Ok(Value::ThreadLsp(value.into())),
            ),
            Request::Lsp => global(runtime.lsp().observe(shutdown), "studio.lsp.v1", |value| {
                Value::Lsp(bridge_lsp_state(value.state))
            }),
            Request::Skills { workspace_id } => latest(
                runtime.skills().observe(workspace_id, shutdown)?,
                |value| resource_key(&["studio.skills.v1", &value.workspace_id]),
                |value| Ok(Value::Skills(bridge_skills_state(value))),
            ),
            Request::ThreadModeCatalog => global(
                runtime.modes().observe_catalog(shutdown),
                "config.thread_mode_catalog.v1",
                |value| Value::ThreadModeCatalog(bridge_thread_mode_catalog(value)),
            ),
            Request::SessionCosts { session_id } => {
                let session_id = SessionId::new(session_id)
                    .map_err(|_| BridgeError::invalid_argument("sessionId must not be empty"))?;
                mapped_source!(
                    runtime
                        .statistics()
                        .observe_session_costs(session_id, shutdown),
                    |frame| Ok(session_costs_frame(frame))
                )
            }
            Request::ChildInteractions { host_thread_id } => latest(
                runtime
                    .open_child_interactions_observation(host_thread_id, shutdown)
                    .await?,
                |value| resource_key(&["studio.child_interactions.v1", &value.host_thread_id]),
                |value| {
                    Ok(Value::ChildInteractions(Box::new(
                        BridgeChildInteractionsState {
                            host_thread_id: value.host_thread_id,
                            state: bridge_child_interactions_resource(value.state)?,
                        },
                    )))
                },
            ),
            Request::Updater => global(
                runtime.updater().observe(shutdown),
                "studio.updater.v1",
                |value| Value::Updater(bridge_update_state(value)),
            ),
            Request::Persistence => global(
                runtime.open_persistence_observation(shutdown),
                "studio.persistence.v1",
                |value| Value::Persistence(bridge_persistence_state(value)),
            ),
            Request::PersistenceQueue => global(
                runtime.open_persistence_queue_observation(shutdown),
                "studio.persistence_queue.v1",
                |value| Value::PersistenceQueue(Box::new(bridge_persistence_queue_state(value))),
            ),
            Request::AgentProfiles => global(
                runtime.settings().observe_agent_profiles(shutdown),
                "config.agent_profiles.v1",
                |value| {
                    Value::AgentProfiles(Box::new(BridgeAgentProfilesStateSnapshot {
                        state: bridge_agent_profiles(value.state),
                    }))
                },
            ),
            #[cfg(feature = "bot")]
            Request::Bots => global(
                runtime.bots().observe(shutdown),
                "studio.bots.v1",
                |value| {
                    Value::Bots(Box::new(
                        crate::api::studio::convert::runtime::bridge_bots_state(value),
                    ))
                },
            ),
            #[cfg(not(feature = "bot"))]
            Request::Bots => return Err(crate::api::studio::handlers::bots::bridge_bot_disabled()),
        })
    }
}

impl PullObservationSource for ObservationSource {
    type Frame = Frame;

    #[flutter_rust_bridge::frb(ignore)]
    async fn next(&self) -> Result<Option<Frame>, BridgeError> {
        (self.next)().await
    }

    #[flutter_rust_bridge::frb(ignore)]
    fn request_close(&self) {
        (self.request_close)();
    }

    #[flutter_rust_bridge::frb(ignore)]
    async fn close(&self) -> Result<(), BridgeError> {
        (self.close)().await
    }
}

fn latest<T: Clone + Send + 'static>(
    observation: LatestObservation<T>,
    key: impl Fn(&T) -> String + Send + Sync + 'static,
    convert: impl Fn(T) -> Result<Value, BridgeError> + Send + Sync + 'static,
) -> ObservationSource {
    mapped_source!(observation, move |frame: LatestObservationFrame<T>| Ok(
        snapshot(
            key(&frame.value),
            frame.stamp.owner_epoch,
            frame.stamp.revision,
            convert(frame.value)?,
        )
    ))
}

fn global<T: Clone + Send + 'static>(
    observation: LatestObservation<T>,
    export_id: &str,
    convert: impl Fn(T) -> Value + Send + Sync + 'static,
) -> ObservationSource {
    let key = resource_key(&[export_id]);
    latest(
        observation,
        move |_| key.clone(),
        move |value| Ok(convert(value)),
    )
}

fn resource_key(parts: &[&str]) -> String {
    serde_json::json!(parts).to_string()
}

fn snapshot(resource_key: String, owner_epoch: String, revision: u64, value: Value) -> Frame {
    Frame::Snapshot {
        stamp: BridgeObservationStamp {
            resource_key,
            owner_epoch,
            revision,
        },
        value: Box::new(value),
    }
}

pub(super) fn session_costs_frame(frame: SessionCostsFrame) -> Frame {
    const EXPORT_ID: &str = "studio.session_costs.v1";
    match frame {
        SessionCostsFrame::Snapshot {
            owner_epoch,
            revision,
            value,
        } => snapshot(
            resource_key(&[EXPORT_ID, value.session_id.as_str()]),
            owner_epoch,
            revision,
            Value::SessionCosts(Box::new((*value).into())),
        ),
        SessionCostsFrame::Deleted {
            owner_epoch,
            session_id,
        } => Frame::Deleted {
            resource_key: resource_key(&[EXPORT_ID, session_id.as_str()]),
            owner_epoch,
            revision: None,
        },
    }
}
