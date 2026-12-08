//! Only selects a Runtime owner at open; subsequent operations use that concrete source.

use pl_studio_runtime::{
    McpScope, RecoveryStateObservation, SessionCostsFrame, SessionId, StudioRuntime,
    StudioSessionCostSnapshot, StudioSessionCostsState, TokenSpeedFrame, TokenSpeedObservation,
    TokenSpeedStamp, TypedSessionCostsObservation,
    observation::{
        AgentDirectoryObservation, AgentProfilesObservation, BotsObservation,
        ChildInteractionsObservation, LatestObservation, LspObservation, McpCatalogObservation,
        ModelCatalogObservation, PersistenceObservation, PersistenceQueueObservation,
        ProjectDirectoryObservation, SessionAgentsObservation, SettingsConfigObservation,
        SkillsObservation, ThreadLspObservation, ThreadMcpObservation,
        ThreadModeCatalogObservation, UpdaterObservation,
    },
};
use tokio_util::sync::CancellationToken;

use super::types::{
    BridgeObservationFrame, BridgeObservationRequest, BridgeObservationStamp,
    BridgeObservationValue,
};
use crate::api::studio::{
    convert::runtime::{
        bridge_agent_directory, bridge_agent_profiles, bridge_bots_state,
        bridge_child_interactions_resource, bridge_lsp_state, bridge_model_catalog_state,
        bridge_persistence_queue_state, bridge_persistence_state, bridge_project_directory,
        bridge_recovery_state, bridge_session_costs_state, bridge_settings_config_state,
        bridge_skills_state, bridge_thread_mode_catalog, bridge_update_state,
    },
    types::{
        BridgeAgentProfilesStateSnapshot, BridgeChildInteractionsState, BridgeError,
        BridgeSessionAgentsState,
    },
};
use crate::pull_observation::PullObservationSource;

use BridgeObservationValue as Value;

#[flutter_rust_bridge::frb(ignore)]
pub(super) enum ObservationSource {
    TokenSpeed {
        observation: TokenSpeedObservation,
        resource_key: String,
    },
    RecoveryState(RecoveryStateObservation),
    ProjectDirectory(ProjectDirectoryObservation),
    AgentDirectory(AgentDirectoryObservation),
    SessionAgents(SessionAgentsObservation),
    SettingsConfig(SettingsConfigObservation),
    ModelCatalog(ModelCatalogObservation),
    McpCatalog(McpCatalogObservation),
    ThreadMcp(ThreadMcpObservation),
    ThreadLsp(ThreadLspObservation),
    Lsp(LspObservation),
    Skills(SkillsObservation),
    ThreadModeCatalog(ThreadModeCatalogObservation),
    SessionCosts(TypedSessionCostsObservation),
    ChildInteractions(ChildInteractionsObservation),
    Updater(UpdaterObservation),
    Persistence(PersistenceObservation),
    PersistenceQueue(PersistenceQueueObservation),
    AgentProfiles(AgentProfilesObservation),
    Bots(BotsObservation),
}

impl ObservationSource {
    pub(super) async fn open(
        runtime: StudioRuntime,
        request: BridgeObservationRequest,
        shutdown: CancellationToken,
    ) -> Result<Self, BridgeError> {
        match request {
            BridgeObservationRequest::TokenSpeed(key) => {
                let observation = runtime
                    .open_token_speed_observation(key.try_into()?, shutdown)
                    .await?;
                let key = observation.agent();
                let resource_key = serde_json::json!([
                    "statistics.token_speed.v1",
                    key.session_id.as_str(),
                    key.agent_id.as_str()
                ])
                .to_string();
                Ok(Self::TokenSpeed {
                    observation,
                    resource_key,
                })
            }
            BridgeObservationRequest::RecoveryState => Ok(Self::RecoveryState(
                runtime.open_recovery_state_observation(shutdown),
            )),
            BridgeObservationRequest::ProjectDirectory => Ok(Self::ProjectDirectory(
                runtime.open_project_directory_observation(shutdown),
            )),
            BridgeObservationRequest::AgentDirectory => Ok(Self::AgentDirectory(
                runtime.open_agent_directory_observation(shutdown),
            )),
            BridgeObservationRequest::SessionAgents { session_id } => Ok(Self::SessionAgents(
                runtime.open_session_agents_observation(session_id, shutdown)?,
            )),
            BridgeObservationRequest::SettingsConfig => Ok(Self::SettingsConfig(
                runtime.open_settings_config_observation(shutdown),
            )),
            BridgeObservationRequest::ModelCatalog => Ok(Self::ModelCatalog(
                runtime.open_model_catalog_observation(shutdown),
            )),
            BridgeObservationRequest::McpCatalog { scope } => Ok(Self::McpCatalog(
                runtime.open_mcp_catalog_observation(scope.into(), shutdown)?,
            )),
            BridgeObservationRequest::ThreadMcp { thread_id } => Ok(Self::ThreadMcp(
                runtime.open_thread_mcp_observation(thread_id, shutdown)?,
            )),
            BridgeObservationRequest::ThreadLsp { thread_id } => Ok(Self::ThreadLsp(
                runtime
                    .open_thread_lsp_observation(thread_id, shutdown)
                    .await?,
            )),
            BridgeObservationRequest::Lsp => Ok(Self::Lsp(runtime.open_lsp_observation(shutdown))),
            BridgeObservationRequest::Skills { workspace_id } => Ok(Self::Skills(
                runtime.open_skills_observation(workspace_id, shutdown)?,
            )),
            BridgeObservationRequest::ThreadModeCatalog => Ok(Self::ThreadModeCatalog(
                runtime.open_thread_mode_catalog_observation(shutdown),
            )),
            BridgeObservationRequest::SessionCosts { root_thread_id } => {
                let session_id = SessionId::new(root_thread_id)
                    .map_err(|_| BridgeError::invalid_argument("sessionId must not be empty"))?;
                Ok(Self::SessionCosts(
                    runtime.open_session_costs_observation(session_id, shutdown),
                ))
            }
            BridgeObservationRequest::ChildInteractions { host_thread_id } => {
                Ok(Self::ChildInteractions(
                    runtime
                        .open_child_interactions_observation(host_thread_id, shutdown)
                        .await?,
                ))
            }
            BridgeObservationRequest::Updater => {
                Ok(Self::Updater(runtime.open_updater_observation(shutdown)))
            }
            BridgeObservationRequest::Persistence => Ok(Self::Persistence(
                runtime.open_persistence_observation(shutdown),
            )),
            BridgeObservationRequest::PersistenceQueue => Ok(Self::PersistenceQueue(
                runtime.open_persistence_queue_observation(shutdown),
            )),
            BridgeObservationRequest::AgentProfiles => Ok(Self::AgentProfiles(
                runtime.open_agent_profiles_observation(shutdown),
            )),
            BridgeObservationRequest::Bots => {
                Ok(Self::Bots(runtime.open_bots_observation(shutdown)))
            }
        }
    }
}

fn resource_key(parts: &[&str]) -> String {
    serde_json::json!(parts).to_string()
}

fn snapshot(
    key: &[&str],
    owner_epoch: String,
    revision: u64,
    value: Value,
) -> BridgeObservationFrame {
    BridgeObservationFrame::Snapshot {
        stamp: BridgeObservationStamp {
            resource_key: resource_key(key),
            owner_epoch,
            revision,
        },
        value: Box::new(value),
    }
}

async fn latest<T: Send + 'static>(
    observation: &LatestObservation<T>,
    key: impl FnOnce(&T) -> String,
    convert: impl FnOnce(T) -> Result<Value, BridgeError>,
) -> Result<Option<BridgeObservationFrame>, BridgeError> {
    observation
        .next()
        .await?
        .map(|frame| {
            Ok(BridgeObservationFrame::Snapshot {
                stamp: BridgeObservationStamp {
                    resource_key: key(&frame.value),
                    owner_epoch: frame.stamp.owner_epoch,
                    revision: frame.stamp.revision,
                },
                value: Box::new(convert(frame.value)?),
            })
        })
        .transpose()
}

async fn latest_global<T: Send + 'static>(
    observation: &LatestObservation<T>,
    export_id: &str,
    convert: impl FnOnce(T) -> Value,
) -> Result<Option<BridgeObservationFrame>, BridgeError> {
    latest(
        observation,
        |_| resource_key(&[export_id]),
        |value| Ok(convert(value)),
    )
    .await
}

impl PullObservationSource for ObservationSource {
    type Frame = BridgeObservationFrame;

    #[flutter_rust_bridge::frb(ignore)]
    async fn next(&self) -> Result<Option<Self::Frame>, BridgeError> {
        match self {
            Self::TokenSpeed {
                observation,
                resource_key,
            } => {
                let stamp = |stamp: TokenSpeedStamp| BridgeObservationStamp {
                    resource_key: resource_key.clone(),
                    owner_epoch: stamp.owner_epoch,
                    revision: stamp.revision,
                };
                Ok(observation.next().await?.map(|frame| match frame {
                    TokenSpeedFrame::Snapshot {
                        stamp: version,
                        value,
                    } => BridgeObservationFrame::Snapshot {
                        stamp: stamp(version),
                        value: Box::new(Value::TokenSpeed(value.into())),
                    },
                    TokenSpeedFrame::Deleted { stamp: version, .. } => {
                        BridgeObservationFrame::Deleted {
                            stamp: version.map(stamp),
                        }
                    }
                }))
            }
            Self::RecoveryState(observation) => Ok(observation.next().await?.map(|frame| {
                snapshot(
                    &["recovery.state.v1"],
                    frame.owner_epoch,
                    frame.revision,
                    Value::RecoveryState(bridge_recovery_state(frame.state)),
                )
            })),
            Self::ProjectDirectory(observation) => {
                latest_global(observation, "studio.project_directory.v1", |value| {
                    Value::ProjectDirectory(bridge_project_directory(value.state))
                })
                .await
            }
            Self::AgentDirectory(observation) => {
                latest_global(observation, "studio.agent_directory.v1", |value| {
                    Value::AgentDirectory(bridge_agent_directory(value.state))
                })
                .await
            }
            Self::SessionAgents(observation) => {
                latest(
                    observation,
                    |value| resource_key(&["studio.session_agents.v1", &value.session_id]),
                    |value| {
                        Ok(Value::SessionAgents(BridgeSessionAgentsState {
                            session_id: value.session_id,
                            directory: bridge_agent_directory(value.directory.state),
                        }))
                    },
                )
                .await
            }
            Self::SettingsConfig(observation) => Ok(observation.next().await?.map(|frame| {
                snapshot(
                    &["config.settings.v1"],
                    frame.owner_epoch,
                    frame.revision,
                    Value::SettingsConfig(Box::new(bridge_settings_config_state(frame.state))),
                )
            })),
            Self::ModelCatalog(observation) => Ok(observation.next().await?.map(|frame| {
                snapshot(
                    &["config.model_catalog.v1"],
                    frame.owner_epoch,
                    frame.revision,
                    Value::ModelCatalog(Box::new(bridge_model_catalog_state(frame.state))),
                )
            })),
            Self::McpCatalog(observation) => Ok(observation.next().await?.map(|frame| {
                let key = match &frame.state.scope {
                    McpScope::Host => &["config.mcp_catalog.v1", "host"][..],
                    McpScope::Ssh { ssh_alias } => &["config.mcp_catalog.v1", "ssh", ssh_alias][..],
                };
                let stamp = BridgeObservationStamp {
                    resource_key: resource_key(key),
                    owner_epoch: frame.owner_epoch,
                    revision: frame.revision,
                };
                BridgeObservationFrame::Snapshot {
                    stamp,
                    value: Box::new(Value::McpCatalog(frame.state.into())),
                }
            })),
            Self::ThreadMcp(observation) => {
                latest(
                    observation,
                    |value| resource_key(&["studio.thread_mcp.v1", &value.thread_id]),
                    |value| Ok(Value::ThreadMcp(value.into())),
                )
                .await
            }
            Self::ThreadLsp(observation) => {
                latest(
                    observation,
                    |value| resource_key(&["studio.thread_lsp.v1", &value.thread_id]),
                    |value| Ok(Value::ThreadLsp(value.into())),
                )
                .await
            }
            Self::Lsp(observation) => {
                latest_global(observation, "studio.lsp.v1", |value| {
                    Value::Lsp(bridge_lsp_state(value.state))
                })
                .await
            }
            Self::Skills(observation) => Ok(observation.next().await?.map(|frame| {
                let value = bridge_skills_state(frame.snapshot);
                let key = resource_key(&["studio.skills.v1", &value.workspace_id]);
                BridgeObservationFrame::Snapshot {
                    stamp: BridgeObservationStamp {
                        resource_key: key,
                        owner_epoch: frame.owner_epoch,
                        revision: frame.revision,
                    },
                    value: Box::new(Value::Skills(value)),
                }
            })),
            Self::ThreadModeCatalog(observation) => {
                latest_global(observation, "config.thread_mode_catalog.v1", |value| {
                    Value::ThreadModeCatalog(bridge_thread_mode_catalog(value))
                })
                .await
            }
            Self::SessionCosts(observation) => {
                Ok(observation.next().await?.map(|frame| match frame {
                    SessionCostsFrame::Snapshot {
                        owner_epoch,
                        revision,
                        value,
                    } => {
                        let session_id = value.session_id.into_string();
                        let state = bridge_session_costs_state(StudioSessionCostsState {
                            root_thread_id: session_id.clone(),
                            revision,
                            // The typed owner does not publish a timestamp or the legacy writer cut.
                            // The old DTO already encodes those absences as zero and None.
                            updated_at: 0,
                            statistics_pending: value.statistics_pending,
                            statistics_gap: value.global_writer_statistics_gap,
                            read_failed: false,
                            cost: value.cost.map(|cost| StudioSessionCostSnapshot {
                                root_thread_id: session_id.clone(),
                                purpose_costs: cost.purpose_costs,
                                costs: cost.costs,
                            }),
                            source: None,
                        });
                        snapshot(
                            &["studio.session_costs.v1", &session_id],
                            owner_epoch,
                            revision,
                            Value::SessionCosts(Box::new(state)),
                        )
                    }
                    SessionCostsFrame::Deleted { .. } => {
                        BridgeObservationFrame::Deleted { stamp: None }
                    }
                }))
            }
            Self::ChildInteractions(observation) => {
                latest(
                    observation,
                    |value| resource_key(&["studio.child_interactions.v1", &value.host_thread_id]),
                    |value| {
                        Ok(Value::ChildInteractions(Box::new(
                            BridgeChildInteractionsState {
                                host_thread_id: value.host_thread_id,
                                state: bridge_child_interactions_resource(value.state)?,
                            },
                        )))
                    },
                )
                .await
            }
            Self::Updater(observation) => Ok(observation.next().await?.map(|frame| {
                snapshot(
                    &["studio.updater.v1"],
                    frame.owner_epoch,
                    frame.revision,
                    Value::Updater(bridge_update_state(frame.state)),
                )
            })),
            Self::Persistence(observation) => {
                latest_global(observation, "studio.persistence.v1", |value| {
                    Value::Persistence(bridge_persistence_state(value))
                })
                .await
            }
            Self::PersistenceQueue(observation) => {
                latest_global(observation, "studio.persistence_queue.v1", |value| {
                    Value::PersistenceQueue(Box::new(bridge_persistence_queue_state(value)))
                })
                .await
            }
            Self::AgentProfiles(observation) => Ok(observation.next().await?.map(|frame| {
                snapshot(
                    &["config.agent_profiles.v1"],
                    frame.owner_epoch,
                    frame.revision,
                    Value::AgentProfiles(Box::new(BridgeAgentProfilesStateSnapshot {
                        state: bridge_agent_profiles(frame.state),
                    })),
                )
            })),
            Self::Bots(observation) => {
                latest_global(observation, "studio.bots.v1", |value| {
                    Value::Bots(Box::new(bridge_bots_state(value)))
                })
                .await
            }
        }
    }

    #[flutter_rust_bridge::frb(ignore)]
    fn request_close(&self) {
        match self {
            Self::TokenSpeed { observation, .. } => observation.request_close(),
            Self::RecoveryState(observation) => observation.request_close(),
            Self::ProjectDirectory(observation) => observation.request_close(),
            Self::AgentDirectory(observation) => observation.request_close(),
            Self::SessionAgents(observation) => observation.request_close(),
            Self::SettingsConfig(observation) => observation.request_close(),
            Self::ModelCatalog(observation) => observation.request_close(),
            Self::McpCatalog(observation) => observation.request_close(),
            Self::ThreadMcp(observation) => observation.request_close(),
            Self::ThreadLsp(observation) => observation.request_close(),
            Self::Lsp(observation) => observation.request_close(),
            Self::Skills(observation) => observation.request_close(),
            Self::ThreadModeCatalog(observation) => observation.request_close(),
            Self::SessionCosts(observation) => observation.request_close(),
            Self::ChildInteractions(observation) => observation.request_close(),
            Self::Updater(observation) => observation.request_close(),
            Self::Persistence(observation) => observation.request_close(),
            Self::PersistenceQueue(observation) => observation.request_close(),
            Self::AgentProfiles(observation) => observation.request_close(),
            Self::Bots(observation) => observation.request_close(),
        }
    }

    #[flutter_rust_bridge::frb(ignore)]
    async fn close(&self) -> Result<(), BridgeError> {
        match self {
            Self::TokenSpeed { observation, .. } => observation.close().await?,
            Self::RecoveryState(observation) => observation.close().await?,
            Self::ProjectDirectory(observation) => observation.close().await?,
            Self::AgentDirectory(observation) => observation.close().await?,
            Self::SessionAgents(observation) => observation.close().await?,
            Self::SettingsConfig(observation) => observation.close().await?,
            Self::ModelCatalog(observation) => observation.close().await?,
            Self::McpCatalog(observation) => observation.close().await?,
            Self::ThreadMcp(observation) => observation.close().await?,
            Self::ThreadLsp(observation) => observation.close().await?,
            Self::Lsp(observation) => observation.close().await?,
            Self::Skills(observation) => observation.close().await?,
            Self::ThreadModeCatalog(observation) => observation.close().await?,
            Self::SessionCosts(observation) => observation.close().await?,
            Self::ChildInteractions(observation) => observation.close().await?,
            Self::Updater(observation) => observation.close().await?,
            Self::Persistence(observation) => observation.close().await?,
            Self::PersistenceQueue(observation) => observation.close().await?,
            Self::AgentProfiles(observation) => observation.close().await?,
            Self::Bots(observation) => observation.close().await?,
        }
        Ok(())
    }
}
