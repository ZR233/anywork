//! Read-only per-agent statistics over the canonical statistics service of the runtime behind
//! [`AppState`].
//!
//! Every handler delegates to `StudioRuntime` and serializes the `pl_studio_statistics` contract
//! types as they are: there is no HTTP-specific reducer, DTO or write command. Identities come
//! from the path as typed ids, so blank parts are rejected before the directory resolves them.

use std::convert::Infallible;
use std::time::Duration;

use axum::Json;
use axum::extract::{Path, State};
use axum::response::sse::{Event, KeepAlive, Sse};
use futures::Stream;
use pl_studio_runtime::{
    AgentId, AgentKey, AgentStatisticsEvent, AgentStatisticsPage, AgentStatisticsSnapshot,
    CostGroupBy, CostProjection, CostQuery, CostScope, CostSummary, CostTimeRange,
    DEFAULT_HISTORY_LIMIT, HistoryCursor, HistoryQuery, SessionId, StudioError,
};
use serde::{Deserialize, Serialize};
use tokio::sync::mpsc;
use tokio_stream::wrappers::ReceiverStream;
use utoipa::IntoParams;
use utoipa_axum::{router::OpenApiRouter, routes};

use crate::AppState;
use crate::error::ApiError;
use crate::routes::{ApiQuery, StudioApiErrors};
use crate::sse::send_json;

/// Snapshot frames are already latest-value on the runtime side; the buffer only absorbs a slow
/// reader between two publications.
const FEED_BUFFER: usize = 8;
const KEEP_ALIVE: Duration = Duration::from_secs(15);

pub(crate) fn routes() -> OpenApiRouter<AppState> {
    OpenApiRouter::new()
        .routes(routes!(agent_statistics))
        .routes(routes!(agent_cost))
        .routes(routes!(usage_costs))
        .routes(routes!(agent_history))
        .routes(routes!(agent_feed))
}

fn invalid(message: &str) -> ApiError {
    ApiError(StudioError::invalid_argument(message))
}

/// Path identity → contract key; an empty part is a protocol error, never a `NotFound`.
fn agent_key(session_id: String, agent_id: String) -> Result<AgentKey, ApiError> {
    Ok(AgentKey {
        session_id: SessionId::new(session_id)
            .map_err(|_| invalid("agent statistics identity must not be empty"))?,
        agent_id: AgentId::new(agent_id)
            .map_err(|_| invalid("agent statistics identity must not be empty"))?,
    })
}

/// Keyset cursor parts and page size of one history request; names match the serialized
/// `nextCursor`, so a client passes a returned cursor back verbatim.
#[derive(Debug, Default, Deserialize, IntoParams)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct AgentHistoryQuery {
    pub(crate) cursor_recorded_at: Option<i64>,
    pub(crate) cursor_kind: Option<String>,
    pub(crate) cursor_record_id: Option<String>,
    pub(crate) limit: Option<u32>,
}

/// A cursor is one keyset position: its three parts travel together or not at all. The record
/// id and the page size are validated by the contract itself.
fn history_query(query: &AgentHistoryQuery) -> Result<HistoryQuery, ApiError> {
    let cursor = match (
        query.cursor_recorded_at,
        query.cursor_kind.as_deref(),
        query.cursor_record_id.as_deref(),
    ) {
        (None, None, None) => None,
        (Some(recorded_at), Some(kind), Some(record_id)) => Some(HistoryCursor {
            recorded_at,
            kind: serde_json::from_value(serde_json::Value::String(kind.to_owned()))
                .map_err(|_| invalid("cursorKind must be a history record kind"))?,
            record_id: record_id.to_owned(),
        }),
        _ => {
            return Err(invalid(
                "history cursor requires cursorRecordedAt, cursorKind and cursorRecordId together",
            ));
        }
    };
    Ok(HistoryQuery {
        cursor,
        limit: query.limit.unwrap_or(DEFAULT_HISTORY_LIMIT),
    })
}

/// The absolute latest-value snapshot of one agent; unknown agents are `404`, an agent without
/// data yields an empty snapshot instead of zero consumption.
#[utoipa::path(
    get,
    path = "/api/v1/statistics/agents/{session_id}/{agent_id}",
    operation_id = "statistics.readAgent",
    params(("session_id" = String, Path), ("agent_id" = String, Path)),
    responses(StudioApiErrors, (status = 200, body = ref("#/components/schemas/AgentStatisticsSnapshot")))
)]
pub(crate) async fn agent_statistics(
    State(state): State<AppState>,
    Path((session_id, agent_id)): Path<(String, String)>,
) -> Result<Json<AgentStatisticsSnapshot>, ApiError> {
    Ok(Json(
        state
            .runtime
            .query_agent_statistics(agent_key(session_id, agent_id)?)
            .await?,
    ))
}

/// Saved cost facts of one agent grouped by currency; never recomputed from a price table.
#[utoipa::path(
    get,
    path = "/api/v1/statistics/agents/{session_id}/{agent_id}/cost",
    operation_id = "statistics.readAgentCost",
    params(("session_id" = String, Path), ("agent_id" = String, Path)),
    responses(StudioApiErrors, (status = 200, body = ref("#/components/schemas/CostSummary")))
)]
pub(crate) async fn agent_cost(
    State(state): State<AppState>,
    Path((session_id, agent_id)): Path<(String, String)>,
) -> Result<Json<CostSummary>, ApiError> {
    Ok(Json(
        state
            .runtime
            .query_agent_cost(agent_key(session_id, agent_id)?)
            .await?,
    ))
}

#[derive(Debug, Clone, Copy, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
enum UsageCostGrouping {
    Agent,
    Account,
    Model,
    Purpose,
    UtcDay,
}

impl From<UsageCostGrouping> for CostGroupBy {
    fn from(value: UsageCostGrouping) -> Self {
        match value {
            UsageCostGrouping::Agent => Self::Agent,
            UsageCostGrouping::Account => Self::Account,
            UsageCostGrouping::Model => Self::Model,
            UsageCostGrouping::Purpose => Self::Purpose,
            UsageCostGrouping::UtcDay => Self::UtcDay,
        }
    }
}

#[derive(Debug, Default, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct UsageCostQuery {
    /// Select one session, or use with agentId to select one Agent.
    session_id: Option<String>,
    /// Requires sessionId; mutually exclusive with accountId.
    agent_id: Option<String>,
    /// Select one account; mutually exclusive with sessionId and agentId.
    account_id: Option<String>,
    /// Inclusive UTC Unix seconds; requires endUtc.
    start_utc: Option<i64>,
    /// Exclusive UTC Unix seconds; requires startUtc and must be greater.
    end_utc: Option<i64>,
    /// Optional grouping; totals and groups use the same selection and revision.
    #[param(inline)]
    group_by: Option<UsageCostGrouping>,
    /// Include detailed cumulative-report coverage in an unfiltered summary.
    include_report_details: Option<bool>,
}

impl UsageCostQuery {
    fn time_range(&self) -> Result<Option<CostTimeRange>, ApiError> {
        match (self.start_utc, self.end_utc) {
            (None, None) => Ok(None),
            (Some(start), Some(end)) if start < end => Ok(Some(start..end)),
            _ => Err(invalid(
                "startUtc and endUtc must be supplied together with startUtc < endUtc",
            )),
        }
    }
}

/// Committed SQLite costs. Does not activate Agents or contact providers.
#[utoipa::path(
    get,
    path = "/api/v1/statistics/usage/costs",
    operation_id = "statistics.queryUsageCosts",
    params(UsageCostQuery),
    responses(StudioApiErrors, (status = 200, body = ref("#/components/schemas/GlobalCostProjection")))
)]
pub(crate) async fn usage_costs(
    State(state): State<AppState>,
    ApiQuery(query): ApiQuery<UsageCostQuery>,
) -> Result<Json<CostProjection>, ApiError> {
    let session;
    let agent;
    let scope = match (&query.session_id, &query.agent_id, &query.account_id) {
        (None, None, None) => CostScope::Global,
        (Some(id), None, None) => {
            session =
                SessionId::new(id.clone()).map_err(|_| invalid("sessionId must not be empty"))?;
            CostScope::Session(&session)
        }
        (Some(session_id), Some(agent_id), None) => {
            agent = agent_key(session_id.clone(), agent_id.clone())?;
            CostScope::Agent(&agent)
        }
        (None, None, Some(id)) if !id.trim().is_empty() => CostScope::Account(id),
        _ => {
            return Err(invalid(
                "use sessionId (with optional agentId) or a non-empty accountId",
            ));
        }
    };
    let selection = CostQuery {
        scope,
        time_range: query.time_range()?,
        group_by: query.group_by.map(Into::into),
        include_report_details: query.include_report_details.unwrap_or_default(),
    };
    Ok(Json(state.runtime.query_usage_costs(&selection).await?))
}

/// One keyset page of an agent's persisted history, newest first.
#[utoipa::path(
    get,
    path = "/api/v1/statistics/agents/{session_id}/{agent_id}/history",
    operation_id = "statistics.readAgentHistory",
    params(
        ("session_id" = String, Path),
        ("agent_id" = String, Path),
        AgentHistoryQuery
    ),
    responses(StudioApiErrors, (status = 200, body = Object, description = "AgentStatisticsPage"))
)]
pub(crate) async fn agent_history(
    State(state): State<AppState>,
    Path((session_id, agent_id)): Path<(String, String)>,
    ApiQuery(query): ApiQuery<AgentHistoryQuery>,
) -> Result<Json<AgentStatisticsPage>, ApiError> {
    Ok(Json(
        state
            .runtime
            .query_agent_statistics_history(
                agent_key(session_id, agent_id)?,
                history_query(&query)?,
            )
            .await?,
    ))
}

/// `deleted` frame: the agent was permanently removed; the stream ends right after it.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct AgentDeleted<'a> {
    agent: &'a AgentKey,
    revision: u64,
}

/// Latest-value subscription of one agent. The first frame is the complete baseline `snapshot`
/// (`id` = revision); later `snapshot` frames only carry changed revisions. `deleted` and
/// `failure` are terminal and followed by a best-effort `closed` marker. There is no durable
/// replay: a reconnect starts again from the current baseline.
#[utoipa::path(
    get,
    path = "/api/v1/statistics/agents/{session_id}/{agent_id}/feed",
    operation_id = "statistics.subscribeAgent",
    params(("session_id" = String, Path), ("agent_id" = String, Path)),
    responses(
        StudioApiErrors,
        (status = 200, body = String, content_type = "text/event-stream", description = "Agent statistics event stream; snapshot data uses AgentStatisticsSnapshot")
    )
)]
pub(crate) async fn agent_feed(
    State(state): State<AppState>,
    Path((session_id, agent_id)): Path<(String, String)>,
) -> Result<Sse<impl Stream<Item = Result<Event, Infallible>>>, ApiError> {
    let agent = agent_key(session_id, agent_id)?;
    let permit = state
        .streams
        .clone()
        .try_acquire_owned()
        .map_err(|_| ApiError::overloaded())?;
    let feed = state.runtime.open_agent_statistics_feed(agent).await?;
    let shutdown = state.shutdown.clone();
    let (sender, receiver) = mpsc::channel(FEED_BUFFER);
    tokio::spawn(async move {
        let _permit = permit;
        loop {
            let event = tokio::select! {
                biased;
                () = shutdown.cancelled() => break,
                () = sender.closed() => break,
                event = feed.next() => event,
            };
            match event {
                Ok(Some(AgentStatisticsEvent::Snapshot(snapshot))) => {
                    let id = snapshot.revision.to_string();
                    if !send_json(&sender, &shutdown, "snapshot", Some(&id), &*snapshot).await {
                        break;
                    }
                }
                Ok(Some(AgentStatisticsEvent::Deleted { agent, revision })) => {
                    let _ = send_json(
                        &sender,
                        &shutdown,
                        "deleted",
                        None,
                        &AgentDeleted {
                            agent: &agent,
                            revision,
                        },
                    )
                    .await;
                    break;
                }
                Ok(None) => break,
                Err(error) => {
                    let _ = send_json(&sender, &shutdown, "failure", None, &error).await;
                    break;
                }
            }
        }
        // Dropping the feed handle releases only this subscription; the agent, its collection
        // and other subscribers keep running.
        drop(feed);
        let _ = sender.try_send(Ok(Event::default().event("closed").data("{}")));
    });
    Ok(Sse::new(ReceiverStream::new(receiver))
        .keep_alive(KeepAlive::new().interval(KEEP_ALIVE).text("")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use anyhow::{Context, Result, ensure};
    use axum::extract::Path;
    use axum::http::StatusCode;
    use axum::response::IntoResponse;
    use futures::StreamExt;
    use pl_studio_runtime::{
        ConversationEvent, CreateThreadRequest, DelegationMode, NewThreadModelRoute,
        StudioErrorCode, StudioHostKind, StudioPromptInput, StudioRuntime, StudioRuntimeOptions,
        ThreadWorkspaceMode, TurnState,
        config::{ConfigPaths, ConfigStore, StudioConfig},
        mode::ThreadModeId,
    };
    use tokio_util::sync::CancellationToken;

    #[test]
    fn openapi_exposes_only_statistics_read_routes() -> Result<()> {
        let document = serde_json::to_value(crate::openapi_document())?;
        let paths = document["paths"].as_object().context("missing paths")?;
        for path in [
            "/api/v1/statistics/agents/{session_id}/{agent_id}",
            "/api/v1/statistics/agents/{session_id}/{agent_id}/cost",
            "/api/v1/statistics/agents/{session_id}/{agent_id}/history",
            "/api/v1/statistics/agents/{session_id}/{agent_id}/feed",
            "/api/v1/statistics/usage/costs",
        ] {
            assert!(paths[path]["get"].is_object(), "{path}");
        }
        for (path, operations) in paths {
            if path.starts_with("/api/v1/statistics/") {
                let methods = operations
                    .as_object()
                    .context("path operations")?
                    .keys()
                    .map(String::as_str)
                    .collect::<Vec<_>>();
                assert_eq!(methods, ["get"], "statistics routes are read-only: {path}");
            }
        }
        let parameters = &paths["/api/v1/statistics/agents/{session_id}/{agent_id}/history"]["get"]
            ["parameters"];
        let names = parameters
            .as_array()
            .context("history parameters")?
            .iter()
            .map(|parameter| parameter["name"].as_str().context("parameter name"))
            .collect::<Result<Vec<_>>>()?;
        assert_eq!(
            names,
            [
                "session_id",
                "agent_id",
                "cursorRecordedAt",
                "cursorKind",
                "cursorRecordId",
                "limit",
            ]
        );
        let query = paths["/api/v1/statistics/usage/costs"]["get"]["parameters"]
            .as_array()
            .context("usage costs parameters")?;
        assert_eq!(
            query
                .iter()
                .map(|p| p["name"].as_str().unwrap())
                .collect::<Vec<_>>(),
            [
                "sessionId",
                "agentId",
                "accountId",
                "startUtc",
                "endUtc",
                "groupBy",
                "includeReportDetails",
            ],
        );
        assert_eq!(
            query[5]["schema"]["enum"],
            serde_json::json!(["agent", "account", "model", "purpose", "utcDay"])
        );
        Ok(())
    }

    #[tokio::test]
    async fn global_usage_costs_are_read_from_the_empty_ledger() -> Result<()> {
        use axum::body::{Body, to_bytes};
        use axum::http::Request;
        use tower::ServiceExt;

        let home = tempfile::tempdir()?;
        let (runtime, state) = idle_runtime(home.path()).await?;
        let result: Result<()> = async {
            let (router, _) = crate::routes::api_router()
                .with_state(state)
                .split_for_parts();
            let uri = "/api/v1/statistics/usage/costs";
            let response = router
                .clone()
                .oneshot(Request::builder().uri(uri).body(Body::empty())?)
                .await?;
            assert_eq!(response.status(), StatusCode::OK);
            let wire: serde_json::Value =
                serde_json::from_slice(&to_bytes(response.into_body(), 16_384).await?)?;
            assert_eq!(wire["revision"], 0);
            assert_eq!(wire["groups"], serde_json::json!([]));
            for dimension in ["standard", "actual"] {
                assert_eq!(wire["costs"][dimension]["completeness"], "empty");
                assert_eq!(wire["costs"][dimension]["amounts"], serde_json::json!([]));
            }
            for (query, expected) in [
                (
                    "?accountId=unseen&startUtc=-1&endUtc=1&groupBy=utcDay",
                    StatusCode::OK,
                ),
                ("?agentId=unscoped", StatusCode::BAD_REQUEST),
                (
                    "?sessionId=session&accountId=account",
                    StatusCode::BAD_REQUEST,
                ),
                ("?startUtc=10", StatusCode::BAD_REQUEST),
                ("?startUtc=10&endUtc=10", StatusCode::BAD_REQUEST),
                ("?groupBy=currency", StatusCode::BAD_REQUEST),
            ] {
                let response = router
                    .clone()
                    .oneshot(
                        Request::builder()
                            .uri(format!("{uri}{query}"))
                            .body(Body::empty())?,
                    )
                    .await?;
                assert_eq!(response.status(), expected, "{query}");
            }
            Ok(())
        }
        .await;
        let shutdown = runtime.shutdown_runtime().await;
        result?;
        shutdown?;
        Ok(())
    }

    /// Handler results carry the HTTP error type; tests report them as failures with the
    /// Studio error body.
    fn accepted<T>(result: std::result::Result<T, ApiError>) -> Result<T> {
        result.map_err(|error| anyhow::anyhow!(format!("{:?}", error.0)))
    }

    /// Isolated runtime without a model provider: directory lookups resolve, nothing executes.
    async fn idle_runtime(home: &std::path::Path) -> Result<(StudioRuntime, AppState)> {
        let runtime = StudioRuntime::initialize(StudioRuntimeOptions {
            host: StudioHostKind::Test,
            ..StudioRuntimeOptions::http_server(Some(home.to_path_buf()))
        })
        .await?;
        let state = AppState::new(runtime.clone(), CancellationToken::new());
        Ok((runtime, state))
    }

    #[tokio::test]
    async fn agent_statistics_handlers_reject_unknown_identities_and_malformed_queries()
    -> Result<()> {
        let home = tempfile::tempdir()?;
        let (runtime, state) = idle_runtime(home.path()).await?;
        let result: Result<()> = async {
            let not_found = agent_statistics(
                State(state.clone()),
                Path(("missing-session".into(), "missing-agent".into())),
            )
            .await
            .err()
            .context("an unknown agent resolved to a snapshot")?;
            assert_eq!(not_found.0.code, StudioErrorCode::NotFound);
            assert_eq!(not_found.into_response().status(), StatusCode::NOT_FOUND);
            for (session_id, agent_id) in
                [(" ".into(), "agent".into()), ("session".into(), "".into())]
            {
                let blank = agent_cost(State(state.clone()), Path((session_id, agent_id)))
                    .await
                    .err()
                    .context("a blank identity was admitted")?;
                assert_eq!(blank.0.code, StudioErrorCode::InvalidArgument);
                assert_eq!(blank.into_response().status(), StatusCode::BAD_REQUEST);
            }
            // 分页错误先于目录查找报出；游标三件套必须齐全，kind 只接受序列化标签。
            let missing = || Path(("missing-session".to_owned(), "missing-agent".to_owned()));
            let partial = agent_history(
                State(state.clone()),
                missing(),
                ApiQuery(AgentHistoryQuery {
                    cursor_recorded_at: Some(1),
                    ..AgentHistoryQuery::default()
                }),
            )
            .await
            .err()
            .context("a partial cursor was admitted")?;
            assert_eq!(partial.0.code, StudioErrorCode::InvalidArgument);
            let storage_label = agent_history(
                State(state.clone()),
                missing(),
                ApiQuery(AgentHistoryQuery {
                    cursor_recorded_at: Some(1),
                    cursor_kind: Some("legacy".into()),
                    cursor_record_id: Some("record".into()),
                    limit: None,
                }),
            )
            .await
            .err()
            .context("a storage label was accepted as a cursor kind")?;
            assert_eq!(storage_label.0.code, StudioErrorCode::InvalidArgument);
            for limit in [0, 129] {
                let invalid = agent_history(
                    State(state.clone()),
                    missing(),
                    ApiQuery(AgentHistoryQuery {
                        limit: Some(limit),
                        ..AgentHistoryQuery::default()
                    }),
                )
                .await
                .err()
                .context("an out-of-range page limit was admitted")?;
                assert_eq!(invalid.0.code, StudioErrorCode::InvalidArgument);
            }
            let unknown = agent_history(
                State(state.clone()),
                missing(),
                ApiQuery(AgentHistoryQuery::default()),
            )
            .await
            .err()
            .context("an unknown agent resolved to a history page")?;
            assert_eq!(unknown.0.code, StudioErrorCode::NotFound);
            let blank = agent_feed(State(state.clone()), Path(("session".into(), " ".into())))
                .await
                .err()
                .context("a blank identity opened a feed")?;
            assert_eq!(blank.0.code, StudioErrorCode::InvalidArgument);
            let unknown = agent_feed(
                State(state.clone()),
                Path(("missing-session".into(), "missing-agent".into())),
            )
            .await
            .err()
            .context("an unknown agent opened a feed")?;
            assert_eq!(unknown.0.code, StudioErrorCode::NotFound);
            Ok(())
        }
        .await;
        let shutdown = runtime.shutdown_runtime().await;
        result?;
        shutdown?;
        Ok(())
    }

    const MODEL: &str = "http-statistics-fixture";
    const ACCOUNT: &str = "http-statistics-fixture";
    const TITLE: &str = "HTTP statistics fixture";
    const PROMPT: &str = "committed statistics over HTTP";
    const INPUT: &str = "input-http-statistics";

    /// One completed Native turn through the provider fixture, so committed material exists.
    async fn completed_turn_runtime(home: &std::path::Path) -> Result<(StudioRuntime, String)> {
        use pl_model::{
            config::{AccountConfig, AccountId, ModelRouteConfig},
            model::{ModelDefinition, ModelTransportProfile},
        };
        use pl_provider_fixture::{FixtureServer, Protocol, Reply, Step};

        let project = home.join("project");
        std::fs::create_dir(&project)?;
        let provider = FixtureServer::start(vec![Step::prompt(
            Protocol::ResponsesHttp,
            PROMPT,
            0,
            Reply::Sse(pl_provider_fixture::responses_text(
                "A completed response for the HTTP statistics read.",
                "http-statistics-answer",
                MODEL,
            )),
        )])
        .await?;
        let initialized = async {
            let mut model = ModelDefinition::compatible(MODEL);
            model
                .extra
                .binding
                .set_transport(ModelTransportProfile::responses_http());
            model.extra.capabilities.instruction_snapshot_overrides = true;
            model.base.model_messages.instructions_template =
                "Follow the finite conversation fixture.".into();
            let account_id = AccountId::new(ACCOUNT)?;
            let mut config = StudioConfig::default_config()?;
            config.models.accounts.clear();
            config.models.accounts.insert(
                account_id.clone(),
                AccountConfig::from_explicit_models(
                    pl_model::protocol::providers::openai::compatible_endpoint(
                        ACCOUNT,
                        provider.base_url(),
                    ),
                    vec![model],
                ),
            );
            let route = ModelRouteConfig {
                account_id,
                model_id: MODEL.into(),
                effort: None,
            };
            for selected in config
                .models
                .routes
                .values_mut()
                .chain(config.mode_model_routes.values_mut())
            {
                *selected = route.clone();
            }
            ConfigStore::new(ConfigPaths::from_config_dir(home)).save(&config)?;
            Result::<StudioRuntime>::Ok(
                StudioRuntime::initialize(StudioRuntimeOptions {
                    studio_home: Some(home.to_path_buf()),
                    host: StudioHostKind::Test,
                    ..StudioRuntimeOptions::desktop()
                })
                .await?,
            )
        }
        .await;
        let runtime = match initialized {
            Ok(runtime) => runtime,
            Err(error) => {
                let provider = provider.finish().await;
                return Err(error.context(format!("provider cleanup: {provider:?}")));
            }
        };
        let created = async {
            let project = runtime.open_project(&project).await?;
            let started = Box::pin(runtime.create_thread_command(
                project.id,
                CreateThreadRequest {
                    title: Some(TITLE.into()),
                    input: StudioPromptInput {
                        input_id: INPUT.into(),
                        text: PROMPT.into(),
                        attachments: Vec::new(),
                    },
                    mode: ThreadModeId::auto().as_str().into(),
                    route: NewThreadModelRoute {
                        account_id: ACCOUNT.into(),
                        model_id: MODEL.into(),
                        effort: None,
                    },
                    service_tier: None,
                    delegation_mode: Some(DelegationMode::Profile),
                    delegation_preference: None,
                    workspace_mode: ThreadWorkspaceMode::Local,
                },
                None,
            ))
            .await?;
            let thread_id = started.thread.id;
            let feed = runtime.open_conversation_feed(&thread_id, 16).await?;
            let completion = tokio::time::timeout(Duration::from_secs(20), async {
                loop {
                    let event = feed
                        .next_event()
                        .await
                        .context("the conversation feed ended before completion")?;
                    if let ConversationEvent::SessionMeta(meta) = event
                        && [meta.active_turn, meta.last_turn]
                            .into_iter()
                            .flatten()
                            .any(|turn| {
                                turn.input_id.as_deref() == Some(INPUT)
                                    && matches!(turn.state, TurnState::Completed(_))
                            })
                    {
                        break;
                    }
                }
                anyhow::Ok(())
            })
            .await;
            feed.request_close();
            feed.close().await;
            completion
                .context("the fixture turn did not settle")?
                .context("the conversation feed ended before completion")?;
            runtime.synchronize_thread_observation(&thread_id).await?;
            Result::<String>::Ok(thread_id)
        }
        .await;
        match created {
            Ok(thread_id) => Ok((runtime, thread_id)),
            Err(error) => {
                let shutdown = runtime.shutdown_runtime().await;
                let provider = provider.finish().await;
                Err(error.context(format!(
                    "cleanup: runtime={shutdown:?}; provider={provider:?}"
                )))
            }
        }
    }

    #[tokio::test]
    async fn state_isolates_a_failed_session_and_product_sse_rebases_on_reconnect() -> Result<()> {
        use axum::body::{Body, to_bytes};
        use axum::http::Request;
        use sea_orm::{ConnectionTrait, Database, DatabaseBackend, Statement};
        use tower::ServiceExt;

        let home = tempfile::tempdir()?;
        let (runtime, healthy) = completed_turn_runtime(home.path()).await?;
        let result: Result<()> = async {
            let workspace = runtime.open_project(&home.path().join("project")).await?;
            let affected = runtime.create_thread(&workspace.id, "Broken costs").await?;
            let database = home.path().join("data/calls/calls.sqlite");
            let db = Database::connect(format!("sqlite://{}?mode=rw", database.display())).await?;
            db.execute_raw(Statement::from_sql_and_values(
                DatabaseBackend::Sqlite,
                "INSERT INTO session_cost_rollups(session_id,aggregate_json) VALUES (?,'{')",
                [affected.id.clone().into()],
            ))
            .await?;
            db.close().await?;

            let app = AppState::new(runtime.clone(), CancellationToken::new());
            let slots = app.streams.clone();
            let available = slots.available_permits();
            let (router, _) = crate::routes::api_router()
                .with_state(app)
                .split_for_parts();
            let response = router
                .clone()
                .oneshot(
                    Request::builder()
                        .uri("/api/v1/state")
                        .body(Body::empty())?,
                )
                .await?;
            assert_eq!(response.status(), StatusCode::OK);
            let state: serde_json::Value =
                serde_json::from_slice(&to_bytes(response.into_body(), 2 * 1024 * 1024).await?)?;
            assert_eq!(
                state["sessionCosts"]
                    .as_array()
                    .context("session costs")?
                    .len(),
                1
            );
            assert_eq!(state["sessionCosts"][0]["rootThreadId"], healthy);
            assert_eq!(
                state["sessionCostErrors"]
                    .as_array()
                    .context("scoped errors")?
                    .len(),
                1
            );
            assert_eq!(state["sessionCostErrors"][0]["sessionId"], affected.id);
            assert_eq!(state["sessionCostErrors"][0]["error"]["code"], "storage");
            assert!(state["settingsConfig"].is_object());
            assert!(state["threadDirectory"].is_object());

            let uri = format!("/api/v1/events/product?topic=sessionCosts&rootThreadId={healthy}");
            let response = router
                .clone()
                .oneshot(Request::builder().uri(uri).body(Body::empty())?)
                .await?;
            assert_eq!(response.status(), StatusCode::OK);
            let mut costs = response.into_body().into_data_stream();
            let mut buffered = Vec::new();
            // Leave the capacity-one body unread while the directory changes.
            runtime
                .archive_thread("sse-archive-costs".into(), healthy.clone())
                .await?
                .context("archive the observed session")?;
            let (name, _, _) = tokio::time::timeout(
                Duration::from_secs(5),
                next_frame(&mut costs, &mut buffered),
            )
            .await??
            .context("costs baseline")?;
            assert_eq!(name, "baseline");
            let (name, _, archived) = tokio::time::timeout(
                Duration::from_secs(5),
                next_frame(&mut costs, &mut buffered),
            )
            .await??
            .context("archived costs update")?;
            assert_eq!(name, "event");
            assert_eq!(
                archived["kind"]["sessionCostsChanged"]["source"]["archived"],
                true
            );
            // Change the selected session repeatedly with its capacity-one body paused.
            runtime.restore_thread(healthy.clone()).await?;
            runtime
                .archive_thread("sse-archive-costs-again".into(), healthy.clone())
                .await?
                .context("archive the restored session")?;
            runtime
                .delete_thread("sse-delete-costs".into(), healthy.clone())
                .await?
                .context("delete the observed session")?;
            let removed = tokio::time::timeout(Duration::from_secs(5), async {
                loop {
                    let (name, _, frame) = next_frame(&mut costs, &mut buffered)
                        .await?
                        .context("same SSE stream clears deleted costs")?;
                    assert_eq!(
                        name, "event",
                        "slow session-cost receivers keep their stream"
                    );
                    let frame = &frame["kind"]["sessionCostsChanged"];
                    assert_eq!(frame["rootThreadId"], healthy);
                    if frame["source"]["sessionId"].is_null() {
                        break Ok::<_, anyhow::Error>(frame.clone());
                    }
                }
            })
            .await??;
            assert!(removed["cost"].is_null());
            drop(costs);
            tokio::time::timeout(Duration::from_secs(5), async {
                while slots.available_permits() != available {
                    tokio::task::yield_now().await;
                }
            })
            .await?;

            let topic = "/api/v1/events/product?topic=modelPerformance";
            let response = router
                .oneshot(
                    Request::builder()
                        .uri(topic)
                        .header("last-event-id", "previous-runtime:999999")
                        .body(Body::empty())?,
                )
                .await?;
            assert_eq!(response.status(), StatusCode::OK);
            let mut stream = response.into_body().into_data_stream();
            let mut buffered = Vec::new();
            let (name, _, stale) = tokio::time::timeout(
                Duration::from_secs(5),
                next_frame(&mut stream, &mut buffered),
            )
            .await??
            .context("reconnect reset")?;
            assert_eq!(name, "stale");
            assert_eq!(stale["reason"], "replayUnsupported");
            let (name, _, baseline) = tokio::time::timeout(
                Duration::from_secs(5),
                next_frame(&mut stream, &mut buffered),
            )
            .await??
            .context("fresh baseline")?;
            assert_eq!(name, "baseline");
            assert!(
                baseline["revision"]
                    .as_u64()
                    .context("current runtime revision")?
                    < 999_999
            );
            Ok(())
        }
        .await;
        let shutdown = runtime.shutdown_runtime().await;
        result?;
        shutdown?;
        Ok(())
    }

    /// Reads the next complete SSE frame: `(event, id, data)`; `None` when the body ended.
    async fn next_frame(
        body: &mut axum::body::BodyDataStream,
        buffered: &mut Vec<u8>,
    ) -> Result<Option<(String, Option<String>, serde_json::Value)>> {
        loop {
            if let Some(end) = buffered.windows(2).position(|window| window == b"\n\n") {
                let block: Vec<u8> = buffered.drain(..end + 2).collect();
                let block = String::from_utf8(block)?;
                let mut event = None;
                let mut id = None;
                let mut data = None;
                for line in block.lines() {
                    if let Some(value) = line.strip_prefix("event: ") {
                        event = Some(value.to_owned());
                    } else if let Some(value) = line.strip_prefix("id: ") {
                        id = Some(value.to_owned());
                    } else if let Some(value) = line.strip_prefix("data: ") {
                        data = Some(serde_json::from_str(value)?);
                    }
                }
                let event = event.context("frame without an event name")?;
                let data = match data {
                    Some(data) => data,
                    None => serde_json::from_str("{}")?,
                };
                return Ok(Some((event, id, data)));
            }
            match body.next().await {
                Some(Ok(bytes)) => buffered.extend_from_slice(&bytes),
                Some(Err(error)) => return Err(error.into()),
                None => return Ok(None),
            }
        }
    }

    #[tokio::test]
    async fn agent_statistics_handlers_and_feed_return_the_committed_material() -> Result<()> {
        let home = tempfile::tempdir()?;
        let (runtime, thread_id) = completed_turn_runtime(home.path()).await?;
        let state = AppState::new(runtime.clone(), CancellationToken::new());
        let result = async {
            // 目录首版：成员 id 复用其 thread id 字节，会话 id 复用 root thread id 字节。
            let agent = (thread_id.clone(), thread_id.clone());
            let Json(snapshot) =
                accepted(agent_statistics(State(state.clone()), Path(agent.clone())).await)?;
            assert_eq!(snapshot.agent.session_id.as_str(), thread_id);
            assert_eq!(snapshot.agent.agent_id.as_str(), thread_id);
            ensure!(
                snapshot.totals.native_api_attempts.succeeded >= 1,
                "the completed turn left no native attempt"
            );
            let completed = snapshot
                .last_completed
                .as_ref()
                .context("the completed turn left no terminal")?;
            assert_eq!(
                completed.unit,
                pl_studio_runtime::ObservationUnit::ApiAttempt
            );
            assert_eq!(completed.source, pl_studio_runtime::Source::NativeApi);
            assert_eq!(completed.evidence, pl_studio_runtime::Evidence::Measured);

            let Json(cost) = accepted(agent_cost(State(state.clone()), Path(agent.clone())).await)?;
            ensure!(
                cost.standard.coverage.native_attempts.unknown_records
                    <= snapshot.totals.native_api_attempts.succeeded
            );

            let Json(filtered) = accepted(
                usage_costs(
                    State(state.clone()),
                    ApiQuery(UsageCostQuery {
                        session_id: Some(thread_id.clone()),
                        agent_id: Some(thread_id.clone()),
                        start_utc: Some(completed.completed_at),
                        end_utc: Some(completed.completed_at + 1),
                        group_by: Some(UsageCostGrouping::Agent),
                        ..UsageCostQuery::default()
                    }),
                )
                .await,
            )?;
            assert_eq!(filtered.groups.len(), 1);
            assert_eq!(
                filtered.groups[0].key,
                pl_studio_runtime::CostGroupKey::Agent(accepted(agent_key(
                    thread_id.clone(),
                    thread_id.clone()
                ))?)
            );
            assert_eq!(filtered.groups[0].costs, filtered.costs);
            let Json(excluded) = accepted(
                usage_costs(
                    State(state.clone()),
                    ApiQuery(UsageCostQuery {
                        account_id: Some(ACCOUNT.into()),
                        start_utc: Some(completed.completed_at - 100),
                        end_utc: Some(completed.completed_at),
                        group_by: Some(UsageCostGrouping::UtcDay),
                        ..UsageCostQuery::default()
                    }),
                )
                .await,
            )?;
            assert!(excluded.groups.is_empty());

            // keyset 分页：limit 1 逐页读完，页与页之间无重复；满页总带下一游标，游标之后
            // 没有记录时以空页结束。
            let page = |cursor: Option<HistoryCursor>| {
                let state = state.clone();
                let agent = agent.clone();
                async move {
                    let query = AgentHistoryQuery {
                        cursor_recorded_at: cursor.as_ref().map(|cursor| cursor.recorded_at),
                        cursor_kind: cursor.as_ref().and_then(|cursor| {
                            serde_json::to_value(cursor.kind)
                                .ok()
                                .and_then(|value| value.as_str().map(str::to_owned))
                        }),
                        cursor_record_id: cursor.as_ref().map(|cursor| cursor.record_id.clone()),
                        limit: Some(1),
                    };
                    accepted(
                        agent_history(State(state.clone()), Path(agent.clone()), ApiQuery(query))
                            .await,
                    )
                    .map(|Json(page)| page)
                }
            };
            let mut cursor: Option<HistoryCursor> = None;
            let mut seen = std::collections::BTreeSet::new();
            loop {
                let page = page(cursor.clone()).await?;
                if page.items.is_empty() {
                    assert!(cursor.is_some(), "the first page is never empty");
                    assert!(page.next_cursor.is_none(), "an empty page ends the history");
                    break;
                }
                assert_eq!(page.items.len(), 1);
                let item = &page.items[0];
                assert_eq!(item.kind, pl_studio_runtime::StatisticsRecordKind::Native);
                assert_eq!(
                    item.observation.unit,
                    pl_studio_runtime::ObservationUnit::ApiAttempt
                );
                assert!(seen.insert(item.observation.record_id.clone()));
                match page.next_cursor {
                    Some(next) => cursor = Some(next),
                    None => break,
                }
            }
            assert_eq!(
                seen.len() as u64,
                snapshot.totals.native_api_attempts.succeeded
            );

            // 首帧是注册时同 revision 的完整基线，id 即 revision；之后由 shutdown 结束流。
            let response = accepted(agent_feed(State(state.clone()), Path(agent.clone())).await)?
                .into_response();
            assert_eq!(response.headers()["content-type"], "text/event-stream");
            let (parts, body) = response.into_parts();
            let mut body = body.into_data_stream();
            let mut buffered = Vec::new();
            let first = tokio::time::timeout(
                Duration::from_secs(10),
                next_frame(&mut body, &mut buffered),
            )
            .await
            .context("the agent feed did not deliver its baseline")??;
            let (event, id, data) = first.context("the agent feed closed before its baseline")?;
            assert_eq!(event, "snapshot");
            assert_eq!(id.as_deref(), Some(snapshot.revision.to_string().as_str()));
            let baseline: AgentStatisticsSnapshot = serde_json::from_value(data)?;
            assert_eq!(baseline.totals, snapshot.totals);
            assert_eq!(baseline.revision, snapshot.revision);
            drop(parts);
            state.shutdown.cancel();
            let closed = tokio::time::timeout(
                Duration::from_secs(10),
                next_frame(&mut body, &mut buffered),
            )
            .await;
            match closed {
                Ok(Ok(Some((event, _, _)))) => assert_eq!(event, "closed"),
                // shutdown 之后服务端可能先于终态标记结束连接；两种终态都算正常收束。
                Ok(Ok(None)) => {}
                Ok(Err(error)) => return Err(error),
                Err(_) => anyhow::bail!("the agent feed did not end after shutdown"),
            }
            Ok(())
        }
        .await;
        state.shutdown.cancel();
        let shutdown = runtime.shutdown_runtime().await;
        result?;
        shutdown?;
        Ok(())
    }
}
