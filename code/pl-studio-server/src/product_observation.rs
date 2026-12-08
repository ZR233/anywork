//! Owner observations adapted to the existing HTTP product payloads.

use std::time::{SystemTime, UNIX_EPOCH};

use futures::StreamExt;
use futures::future::BoxFuture;
use futures::stream::{self, BoxStream};
use pl_studio_runtime::observation::{LatestObservation, SessionCostsFrame, ThreadDirectoryFrame};
use pl_studio_runtime::{
    McpScope, SessionId, StudioAgentProfilesStateSnapshot, StudioError, StudioErrorCode,
    StudioModelCatalogStateSnapshot, StudioRecoveryStateSnapshot, StudioRuntime,
    StudioSessionCostSnapshot, StudioSettingsConfigStateSnapshot,
};
use serde::Serialize;
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

use crate::error::ApiError;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(
    tag = "kind",
    content = "scope",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub(crate) enum ServerProductTopic {
    ProjectDirectory,
    ThreadDirectory,
    AgentDirectory,
    SessionAgents {
        session_id: String,
    },
    SettingsConfig,
    ModelCatalog,
    Recovery,
    McpCatalog {
        scope: McpScope,
    },
    ThreadMcp {
        thread_id: String,
    },
    ThreadLsp {
        thread_id: String,
    },
    Lsp,
    Skills {
        workspace_id: String,
    },
    ThreadModeCatalog,
    AcpAuth,
    AcpInstall,
    AcpLocalDetection,
    ModelPerformance,
    SessionCosts {
        #[serde(rename = "rootThreadId")]
        session_id: String,
    },
    Updater,
    Persistence,
    PersistenceQueue,
    AgentProfiles,
    Bots,
    ChildInteractions {
        host_thread_id: String,
    },
}

impl ServerProductTopic {
    pub(crate) fn token(&self) -> &'static str {
        match self {
            Self::ProjectDirectory => "projectDirectory",
            Self::ThreadDirectory => "threadDirectory",
            Self::AgentDirectory => "agentDirectory",
            Self::SessionAgents { .. } => "sessionAgents",
            Self::SettingsConfig => "settingsConfig",
            Self::ModelCatalog => "modelCatalog",
            Self::Recovery => "recovery",
            Self::McpCatalog { .. } => "mcpCatalog",
            Self::ThreadMcp { .. } => "threadMcp",
            Self::ThreadLsp { .. } => "threadLsp",
            Self::Lsp => "lsp",
            Self::Skills { .. } => "skills",
            Self::ThreadModeCatalog => "threadModeCatalog",
            Self::AcpAuth => "acpAuth",
            Self::AcpInstall => "acpInstall",
            Self::AcpLocalDetection => "acpLocalDetection",
            Self::ModelPerformance => "modelPerformance",
            Self::SessionCosts { .. } => "sessionCosts",
            Self::Updater => "updater",
            Self::Persistence => "persistence",
            Self::PersistenceQueue => "persistenceQueue",
            Self::AgentProfiles => "agentProfiles",
            Self::Bots => "bots",
            Self::ChildInteractions { .. } => "childInteractions",
        }
    }
    pub(crate) fn update_token(&self) -> &'static str {
        match self {
            Self::ProjectDirectory => "projectDirectoryChanged",
            Self::ThreadDirectory => "threadDirectoryChanged",
            Self::AgentDirectory => "agentDirectoryChanged",
            Self::SessionAgents { .. } => "sessionAgentsChanged",
            Self::SettingsConfig => "settingsConfigStateChanged",
            Self::ModelCatalog => "modelCatalogStateChanged",
            Self::Recovery => "recoveryStateChanged",
            Self::McpCatalog { .. } => "mcpCatalogChanged",
            Self::ThreadMcp { .. } => "threadMcpStateChanged",
            Self::ThreadLsp { .. } => "threadLspStateChanged",
            Self::Lsp => "lspStateChanged",
            Self::Skills { .. } => "skillsStateChanged",
            Self::ThreadModeCatalog => "threadModeCatalogChanged",
            Self::AcpAuth => "acpAuthStateChanged",
            Self::AcpInstall => "acpInstallStateChanged",
            Self::AcpLocalDetection => "acpLocalDetectionStateChanged",
            Self::ModelPerformance => "modelPerformanceStateChanged",
            Self::SessionCosts { .. } => "sessionCostsChanged",
            Self::Updater => "updaterStateChanged",
            Self::Persistence => "persistenceStateChanged",
            Self::PersistenceQueue => "persistenceQueueStateChanged",
            Self::AgentProfiles => "agentProfilesStateChanged",
            Self::Bots => "botsStateChanged",
            Self::ChildInteractions { .. } => "childInteractionsChanged",
        }
    }
}

pub(crate) enum Frame {
    Snapshot { revision: u64, value: Value },
    Patch(Value),
    Lagged(u64),
}

impl Frame {
    fn snapshot(revision: u64, value: impl Serialize) -> Result<Self, ApiError> {
        Ok(Self::Snapshot {
            revision,
            value: encode(value)?,
        })
    }
}

fn encode(value: impl Serialize) -> Result<Value, ApiError> {
    serde_json::to_value(value).map_err(|error| ApiError::from(anyhow::Error::new(error)))
}

pub(crate) type Observation = BoxStream<'static, Result<Frame, ApiError>>;
type NextFrame<O, T, E> = for<'a> fn(&'a O) -> BoxFuture<'a, Result<Option<T>, E>>;

// Unify the pull shape without spawning a producer per owner. The stream owns the
// registration; cancelling its parent wakes idle reads and lets admitted reads settle.
fn frames<O, T, E>(
    owner: O,
    next: NextFrame<O, T, E>,
    map: impl FnMut(T) -> Result<Frame, ApiError> + Send + 'static,
) -> Observation
where
    O: Send + 'static,
    T: 'static,
    E: Into<ApiError> + 'static,
{
    stream::unfold((owner, map), move |(owner, mut map)| async move {
        let item = match next(&owner).await {
            Ok(Some(frame)) => map(frame),
            Ok(None) => return None,
            Err(error) => Err(error.into()),
        };
        Some((item, (owner, map)))
    })
    .boxed()
}

fn latest<T: Serialize + Send + 'static>(owner: LatestObservation<T>) -> Observation {
    frames(
        owner,
        |owner| Box::pin(owner.next()),
        |frame| Frame::snapshot(frame.stamp.revision, frame.value),
    )
}

pub(crate) async fn open(
    runtime: &StudioRuntime,
    topic: &ServerProductTopic,
    shutdown: CancellationToken,
) -> Result<Observation, ApiError> {
    use ServerProductTopic::*;
    Ok(match topic {
        ProjectDirectory => latest(runtime.open_project_directory_observation(shutdown)),
        ThreadDirectory => frames(
            runtime.open_thread_directory_observation(shutdown),
            |owner| Box::pin(owner.next()),
            |frame| match frame {
                ThreadDirectoryFrame::Snapshot { stamp, page } => {
                    Frame::snapshot(stamp.revision, page)
                }
                ThreadDirectoryFrame::Patch { delta, .. } => Ok(Frame::Patch(encode(&*delta)?)),
                ThreadDirectoryFrame::Lagged { missed } => Ok(Frame::Lagged(missed)),
            },
        ),
        AgentDirectory => latest(runtime.open_agent_directory_observation(shutdown)),
        SessionAgents { session_id } => {
            latest(runtime.open_session_agents_observation(session_id.clone(), shutdown)?)
        }
        SettingsConfig => frames(
            runtime.open_settings_config_observation(shutdown),
            |owner| Box::pin(owner.next()),
            |frame| {
                Frame::snapshot(
                    frame.revision,
                    StudioSettingsConfigStateSnapshot { state: frame.state },
                )
            },
        ),
        ModelCatalog => frames(
            runtime.open_model_catalog_observation(shutdown),
            |owner| Box::pin(owner.next()),
            |frame| {
                Frame::snapshot(
                    frame.revision,
                    StudioModelCatalogStateSnapshot { state: frame.state },
                )
            },
        ),
        Recovery => frames(
            runtime.open_recovery_state_observation(shutdown),
            |owner| Box::pin(owner.next()),
            |frame| {
                Frame::snapshot(
                    frame.revision,
                    StudioRecoveryStateSnapshot { state: frame.state },
                )
            },
        ),
        McpCatalog { scope } => frames(
            runtime.open_mcp_catalog_observation(scope.clone(), shutdown)?,
            |owner| Box::pin(owner.next()),
            |frame| Frame::snapshot(frame.revision, frame.state),
        ),
        ThreadMcp { thread_id } => {
            latest(runtime.open_thread_mcp_observation(thread_id.clone(), shutdown)?)
        }
        ThreadLsp { thread_id } => latest(
            runtime
                .open_thread_lsp_observation(thread_id.clone(), shutdown)
                .await?,
        ),
        Lsp => latest(runtime.open_lsp_observation(shutdown)),
        Skills { workspace_id } => frames(
            runtime.open_skills_observation(workspace_id.clone(), shutdown)?,
            |owner| Box::pin(owner.next()),
            |frame| Frame::snapshot(frame.revision, frame.snapshot),
        ),
        ThreadModeCatalog => latest(runtime.open_thread_mode_catalog_observation(shutdown)),
        AcpAuth => latest(runtime.open_acp_auth_observation(shutdown)),
        AcpInstall => latest(runtime.open_acp_install_observation(shutdown)),
        AcpLocalDetection => latest(runtime.open_acp_local_detection_observation(shutdown)),
        ModelPerformance => latest(runtime.open_model_performance_observation(shutdown)),
        SessionCosts { session_id } => session_costs(
            runtime,
            SessionId::new(session_id).map_err(anyhow::Error::from)?,
            shutdown,
        ),
        Updater => frames(
            runtime.open_updater_observation(shutdown),
            |owner| Box::pin(owner.next()),
            |frame| Frame::snapshot(frame.revision, frame.state),
        ),
        Persistence => latest(runtime.open_persistence_observation(shutdown)),
        PersistenceQueue => latest(runtime.open_persistence_queue_observation(shutdown)),
        AgentProfiles => frames(
            runtime.open_agent_profiles_observation(shutdown),
            |owner| Box::pin(owner.next()),
            |frame| {
                Frame::snapshot(
                    frame.revision,
                    StudioAgentProfilesStateSnapshot { state: frame.state },
                )
            },
        ),
        Bots => latest(runtime.open_bots_observation(shutdown)),
        ChildInteractions { host_thread_id } => latest(
            runtime
                .open_child_interactions_observation(host_thread_id.clone(), shutdown)
                .await?,
        ),
    })
}

fn session_costs(
    runtime: &StudioRuntime,
    session_id: SessionId,
    shutdown: CancellationToken,
) -> Observation {
    let mut last_revision = None;
    frames(
        runtime.open_session_costs_observation(session_id, shutdown),
        |owner| Box::pin(owner.next()),
        move |frame| match frame {
            SessionCostsFrame::Snapshot {
                owner_epoch,
                revision,
                value,
            } => {
                last_revision = Some(revision);
                let session_id = value.session_id.as_str();
                let cost = value.cost.map(|cost| StudioSessionCostSnapshot {
                    root_thread_id: session_id.to_owned(),
                    purpose_costs: cost.purpose_costs,
                    costs: cost.costs,
                });
                // The typed cut exposes the scope ledger revision but not the old
                // global directory and writer counters. Do not invent source cuts.
                Frame::snapshot(
                    revision,
                    json!({
                        "rootThreadId": session_id,
                        "revision": revision,
                        "updatedAt": unix_seconds(),
                        "statisticsPending": value.statistics_pending,
                        "statisticsGap": value.global_writer_statistics_gap,
                        "readFailed": false,
                        "cost": cost,
                        "source": {
                            "ownerEpoch": owner_epoch,
                            "sessionId": session_id,
                            "archived": value.archived,
                            "ledgerRevision": value.ledger_revision,
                        },
                    }),
                )
            }
            SessionCostsFrame::Deleted {
                owner_epoch,
                session_id,
            } => {
                // A tombstone has no owner revision. Advance past the last
                // delivered value only in this legacy wire projection.
                let revision = last_revision
                    .ok_or_else(|| StudioError::not_found("session costs"))?
                    .saturating_add(1);
                Frame::snapshot(
                    revision,
                    json!({
                        "rootThreadId": session_id.as_str(),
                        "revision": revision,
                        "updatedAt": unix_seconds(),
                        "statisticsPending": false,
                        "statisticsGap": false,
                        "readFailed": false,
                        "cost": null,
                        "source": {
                            "ownerEpoch": owner_epoch,
                            "sessionId": null,
                            "archived": false,
                            "ledgerRevision": 0,
                        },
                    }),
                )
            }
        },
    )
}

#[derive(Serialize)]
pub(crate) struct Baseline {
    topic: ServerProductTopic,
    pub(crate) revision: u64,
    state: std::collections::BTreeMap<&'static str, Value>,
}

pub(crate) async fn baseline(
    topic: &ServerProductTopic,
    observation: &mut Observation,
) -> Result<Baseline, ApiError> {
    match observation.next().await.transpose()? {
        Some(Frame::Snapshot { revision, value }) => Ok(Baseline {
            topic: topic.clone(),
            revision,
            state: [(topic.token(), value)].into(),
        }),
        None => Err(StudioError::new(
            StudioErrorCode::Cancelled,
            "Product observation closed",
            false,
        )
        .into()),
        Some(Frame::Patch(_) | Frame::Lagged(_)) => {
            unreachable!("owner observations deliver the baseline first")
        }
    }
}

pub(crate) fn unix_seconds() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}
