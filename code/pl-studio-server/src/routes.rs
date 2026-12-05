use axum::Json;
use axum::body::Bytes;
use axum::extract::DefaultBodyLimit;
use axum::extract::rejection::JsonRejection;
use axum::extract::rejection::QueryRejection;
use axum::extract::{FromRequest, FromRequestParts, Multipart, Path, Query, Request, State};
use axum::http::request::Parts;
use axum::http::{StatusCode, header};
use axum::response::IntoResponse;
use futures::StreamExt;
use pl_studio_runtime::mode::{ThreadModeDocument, ThreadModeId, WorkflowPreviewRequest};
use pl_studio_runtime::{
    AccountDomainFrame, AccountObservationTarget, AcpAccountCatalog, AcpAuthCommandReply,
    AcpAuthSnapshot, AcpInstallCommandReply, AcpInstallSnapshot, AcpLocalDetectionCommandReply,
    AcpLocalDetectionSnapshot, CancelAcpAuthRequest, CancelAcpInstallRequest,
    CancelAcpLocalDetectionRequest, CheckAcpInstallUpdateRequest, ContinuationOperationView,
    ContinueAcpAuthRequest, ContinueThreadRequest, ContinueThreadResponse, CreateAccountRequest,
    CreateMcpDocumentRequest, CreateThreadRequest, DelegationModelDetail, DelegationModelDetails,
    DelegationModelList, DeleteMcpDocumentRequest, GetDelegationModelRequest,
    GetDelegationModelsRequest, HealthResponse, ListDelegationModelsRequest, LspResetRequest,
    McpCatalogSnapshot, McpDocumentCommitReceipt, McpDocumentContent, McpDocumentRef, McpScope,
    NativeAgentInfoSnapshot, OpenProjectRequest, PatchAccountRequest, ReconnectThreadMcpRequest,
    RemoveAccountModelRequest, RemoveAccountRequest, RemoveAcpAccountRequest,
    ResolveInteractionRequest, SessionDraft, SessionDraftContent, SetAccountBillingPolicyRequest,
    SetAccountModelAutoCompactRequest, SetAccountModelConnectionRequest,
    SetAccountModelEnabledRequest, SetDefaultAccountRequest, SetThreadModeRequest,
    SetThreadModelRouteRequest, SettingsCommandReply, SettingsStateResponse, StagedAttachmentRef,
    StartAcpAuthRequest, StartAcpInstallRequest, StartAcpLocalDetectionRequest, StopThreadRequest,
    StopThreadResponse, StudioError, SubmitPromptRequest, SyncAccountModelsReply,
    SyncAccountModelsRequest, ThreadLspResetRequest, ThreadMcpStateSnapshot,
    ThreadModelRouteCommandReply, UpdateAcpAccountRequest, UpdateMcpDocumentRequest,
    UpdatePermissionSettingsRequest, UpdateSettingsFieldRequest,
};
use utoipa::{IntoResponses, OpenApi};
use utoipa_axum::{router::OpenApiRouter, routes};

use crate::AppState;
use crate::error::ApiError;
use crate::sse;
use crate::timeline;
use pl_studio_runtime::{
    CancelChatGptLoginRequest, ChatGptLoginCommandReply, StartChatGptLoginRequest,
};

#[derive(OpenApi)]
#[openapi(
    info(
        title = "anywork Runtime API",
        version = "0.1.0",
        description = "Loopback adapter over the canonical StudioRuntime"
    ),
    components(schemas(
        StudioError,
        pl_studio_runtime::ChatScope,
        pl_studio_runtime::ModelDescriptor
    ))
)]
struct StudioApi;

const MAX_COMPOSER_UPLOAD_BYTES: usize = 200 * 1024 * 1024;

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, PartialEq, Eq, utoipa::ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ThreadPageQuery {
    cursor: Option<String>,
    limit: Option<u32>,
}

impl ThreadPageQuery {
    const DEFAULT_LIMIT: u32 = 50;
    const MAX_LIMIT: u32 = 200;

    fn limit(&self) -> usize {
        self.limit
            .unwrap_or(Self::DEFAULT_LIMIT)
            .clamp(1, Self::MAX_LIMIT) as usize
    }
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, PartialEq, Eq, utoipa::ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct RenameProjectRequest {
    name: String,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, PartialEq, Eq, utoipa::ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct SearchSkillsRequest {
    query: String,
    limit: Option<usize>,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, PartialEq, Eq, utoipa::ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct RenameThreadRequest {
    operation_id: String,
    title: String,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, PartialEq, Eq, utoipa::ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ExpectedRevisionRequest {
    expected_revision: u64,
}

#[derive(serde::Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct SaveSessionDraftRequest {
    expected_revision: u64,
    content: SessionDraftContent,
}

#[derive(serde::Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct AddSessionDraftAttachmentsRequest {
    expected_revision: u64,
    upload_operation: String,
    inputs: Vec<pl_studio_runtime::ComposerAttachmentSource>,
}

#[derive(serde::Deserialize, utoipa::IntoParams)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct AcpInitialConfigurationQuery {
    expected_connection_revision: u64,
    #[serde(default)]
    refresh: bool,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, PartialEq, Eq, utoipa::ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct StudioCommandRequest {
    operation_id: String,
}

#[derive(Debug, serde::Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct SaveThreadModeDefinitionRequest {
    operation_id: String,
    expected_revision: u64,
    #[schema(value_type = Object)]
    document: ThreadModeDocument,
}

#[derive(Debug, serde::Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ModeDefinitionCommandRequest {
    operation_id: String,
    expected_revision: u64,
}

#[derive(Debug, serde::Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ValidateThreadModeDefinitionRequest {
    json: String,
}

#[allow(dead_code)]
#[derive(IntoResponses)]
pub(crate) enum StudioApiErrors {
    #[response(status = 400, description = "Invalid request or protocol data")]
    BadRequest(StudioError),
    #[response(status = 403, description = "Permission denied")]
    Forbidden(StudioError),
    #[response(status = 404, description = "Resource not found")]
    NotFound(StudioError),
    #[response(status = 409, description = "Busy, conflict, stale, or cancelled")]
    Conflict(StudioError),
    #[response(status = 429, description = "Concurrency limit exceeded")]
    Overloaded(StudioError),
    #[response(
        status = 503,
        description = "Runtime, storage, update, or dependency unavailable"
    )]
    Unavailable(StudioError),
    #[response(status = 500, description = "Internal failure")]
    Internal(StudioError),
}

pub(crate) struct ApiJson<T>(pub T);

impl<S, T> FromRequest<S> for ApiJson<T>
where
    S: Send + Sync,
    T: serde::de::DeserializeOwned,
{
    type Rejection = ApiError;

    async fn from_request(request: Request, state: &S) -> Result<Self, Self::Rejection> {
        Json::<T>::from_request(request, state)
            .await
            .map(|Json(value)| Self(value))
            .map_err(json_rejection)
    }
}

fn json_rejection(rejection: JsonRejection) -> ApiError {
    tracing::debug!(error = %rejection, "rejected Studio HTTP JSON body");
    ApiError(StudioError::invalid_argument("invalid JSON request body"))
}

pub(crate) struct ApiQuery<T>(pub(crate) T);

impl<S, T> FromRequestParts<S> for ApiQuery<T>
where
    S: Send + Sync,
    T: serde::de::DeserializeOwned,
{
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, state: &S) -> Result<Self, Self::Rejection> {
        Query::<T>::from_request_parts(parts, state)
            .await
            .map(|Query(value)| Self(value))
            .map_err(query_rejection)
    }
}

fn query_rejection(rejection: QueryRejection) -> ApiError {
    tracing::debug!(error = %rejection, "rejected Studio HTTP query");
    ApiError(StudioError::invalid_argument("invalid query parameters"))
}

/// typed 产品 topic 的查询参数；作用域身份只服务对应的带作用域 topic。
///
/// 字段按 camelCase 反序列化并与 OpenAPI 文档一致；未知查询参数直接 400，
/// 不允许以 snake_case 或多余身份静默扩大输入。
#[derive(Debug, serde::Deserialize, utoipa::IntoParams)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct ProductTopicQuery {
    pub(crate) topic: String,
    pub(crate) workspace_id: Option<String>,
    pub(crate) root_thread_id: Option<String>,
    pub(crate) host_thread_id: Option<String>,
    pub(crate) scope: Option<String>,
    pub(crate) ssh_alias: Option<String>,
    pub(crate) thread_id: Option<String>,
}

/// 把 HTTP 查询参数解析为 typed 产品 topic。
///
/// 未知 topic、缺失/多余的作用域身份都是 400 协议错误，不静默落到全局订阅。
pub(crate) fn parse_product_topic(
    query: &ProductTopicQuery,
) -> Result<pl_studio_runtime::StudioProductTopic, ApiError> {
    use pl_studio_runtime::StudioProductTopic;
    let invalid =
        |message: &str| ApiError(pl_studio_runtime::StudioError::invalid_argument(message));
    let topic = match query.topic.trim() {
        "projectDirectory" => StudioProductTopic::ProjectDirectory,
        "threadDirectory" => StudioProductTopic::ThreadDirectory,
        "agentDirectory" => StudioProductTopic::AgentDirectory,
        "settingsConfig" => StudioProductTopic::SettingsConfig,
        "modelCatalog" => StudioProductTopic::ModelCatalog,
        "recovery" => StudioProductTopic::Recovery,
        "mcpCatalog" => {
            let scope = match (query.scope.as_deref(), query.ssh_alias.as_ref()) {
                (Some("host"), None) => McpScope::Host,
                (Some("ssh"), Some(ssh_alias)) => McpScope::Ssh {
                    ssh_alias: ssh_alias.clone(),
                },
                _ => {
                    return Err(invalid(
                        "mcpCatalog topic requires scope=host or scope=ssh&sshAlias=<alias>",
                    ));
                }
            };
            StudioProductTopic::McpCatalog { scope }
        }
        "threadMcp" => StudioProductTopic::ThreadMcp {
            thread_id: query.thread_id.clone().unwrap_or_default(),
        },
        "threadLsp" => StudioProductTopic::ThreadLsp {
            thread_id: query.thread_id.clone().unwrap_or_default(),
        },
        "lsp" => StudioProductTopic::Lsp,
        "skills" => StudioProductTopic::Skills {
            // scope 身份原样保留（不 trim），与 runtime / FRB 保持同一身份；`validate()` 只用
            // trim 判定 blank，不做归一化，也不扩大允许的输入。
            workspace_id: query.workspace_id.clone().unwrap_or_default(),
        },
        "threadModeCatalog" => StudioProductTopic::ThreadModeCatalog,
        "acpAuth" => StudioProductTopic::AcpAuth,
        "acpInstall" => StudioProductTopic::AcpInstall,
        "acpLocalDetection" => StudioProductTopic::AcpLocalDetection,
        "modelPerformance" => StudioProductTopic::ModelPerformance,
        "sessionCosts" => StudioProductTopic::SessionCosts {
            root_thread_id: query.root_thread_id.clone().unwrap_or_default(),
        },
        "updater" => StudioProductTopic::Updater,
        "persistence" => StudioProductTopic::Persistence,
        "persistenceQueue" => StudioProductTopic::PersistenceQueue,
        "agentProfiles" => StudioProductTopic::AgentProfiles,
        "bots" => StudioProductTopic::Bots,
        "childInteractions" => StudioProductTopic::ChildInteractions {
            host_thread_id: query.host_thread_id.clone().unwrap_or_default(),
        },
        other => {
            return Err(invalid(&format!("unknown product topic: {other}")));
        }
    };
    let has_mcp_scope = query.scope.is_some() || query.ssh_alias.is_some();
    match (
        &topic,
        query.workspace_id.is_some(),
        query.root_thread_id.is_some(),
        query.host_thread_id.is_some(),
        has_mcp_scope,
        query.thread_id.is_some(),
    ) {
        (StudioProductTopic::Skills { .. }, true, false, false, false, false) => {}
        (StudioProductTopic::SessionCosts { .. }, false, true, false, false, false) => {}
        (StudioProductTopic::ChildInteractions { .. }, false, false, true, false, false) => {}
        (StudioProductTopic::McpCatalog { .. }, false, false, false, true, false) => {}
        (StudioProductTopic::ThreadMcp { .. }, false, false, false, false, true) => {}
        (StudioProductTopic::ThreadLsp { .. }, false, false, false, false, true) => {}
        (
            StudioProductTopic::Skills { .. }
            | StudioProductTopic::SessionCosts { .. }
            | StudioProductTopic::ChildInteractions { .. }
            | StudioProductTopic::McpCatalog { .. }
            | StudioProductTopic::ThreadMcp { .. }
            | StudioProductTopic::ThreadLsp { .. },
            _,
            _,
            _,
            _,
            _,
        ) => {
            return Err(invalid(
                "scoped product topic requires only its matching scope parameters",
            ));
        }
        (_, false, false, false, false, false) => {}
        _ => {
            return Err(invalid(
                "global product topics do not accept scope parameters",
            ));
        }
    }
    if topic.validate().is_err() {
        return Err(invalid("product topic scope must be a non-empty identity"));
    }
    Ok(topic)
}

pub(crate) fn api_router() -> OpenApiRouter<AppState> {
    let attachment_upload = OpenApiRouter::new()
        .routes(routes!(stage_composer_attachment))
        .layer(DefaultBodyLimit::max(MAX_COMPOSER_UPLOAD_BYTES));
    let mut router = OpenApiRouter::with_openapi(StudioApi::openapi())
        .routes(routes!(health))
        .routes(routes!(read_state))
        .routes(routes!(read_product_baseline))
        .routes(routes!(open_project))
        .routes(routes!(prepare_standalone_workspace))
        .routes(routes!(activate_project))
        .routes(routes!(archive_project))
        .routes(routes!(rename_project))
        .routes(routes!(list_threads))
        .routes(routes!(create_thread))
        .routes(routes!(get_or_create_session_draft))
        .routes(routes!(read_session_retry_input))
        .routes(routes!(discard_session_retry_input))
        .routes(routes!(submit_session_draft))
        .routes(routes!(read_session_draft_start))
        .routes(routes!(cancel_session_draft_start))
        .routes(routes!(save_session_draft, discard_session_draft))
        .routes(routes!(reopen_session_draft))
        .routes(routes!(add_session_draft_attachments))
        .routes(routes!(
            read_session_draft_attachment,
            remove_session_draft_attachment
        ))
        .routes(routes!(read_thread))
        .routes(routes!(read_thread_agent_info))
        .routes(routes!(archive_thread))
        .routes(routes!(delete_thread))
        .routes(routes!(query_threads))
        .routes(routes!(restore_thread))
        .routes(routes!(rename_thread))
        .routes(routes!(set_thread_mode))
        .routes(routes!(read_thread_mode_definition))
        .routes(routes!(save_thread_mode_definition))
        .routes(routes!(delete_thread_mode_definition))
        .routes(routes!(reload_thread_mode_definitions))
        .routes(routes!(validate_thread_mode_definition))
        .routes(routes!(thread_mode_definition_schema))
        .routes(routes!(preview_thread_mode_workflow))
        .routes(routes!(set_thread_model_route))
        .routes(routes!(timeline::open_history))
        .routes(routes!(timeline::capture))
        .routes(routes!(timeline::timeline))
        .routes(routes!(timeline::work_range))
        .routes(routes!(timeline::turns))
        .routes(routes!(timeline::events))
        .routes(routes!(timeline::event))
        .routes(routes!(timeline::bodies))
        .routes(routes!(timeline::body))
        .routes(routes!(timeline::accounting))
        .routes(routes!(timeline::changed))
        .routes(routes!(timeline::close_history))
        .routes(routes!(timeline::open_feed))
        .routes(routes!(timeline::feed_events))
        .routes(routes!(timeline::feed_older))
        .routes(routes!(timeline::feed_work_group))
        .routes(routes!(timeline::feed_work_member))
        .routes(routes!(timeline::feed_event_contents))
        .routes(routes!(timeline::feed_boundary_detail))
        .routes(routes!(timeline::feed_body))
        .routes(routes!(timeline::feed_detail))
        .routes(routes!(timeline::feed_reset))
        .routes(routes!(timeline::feed_meta))
        .routes(routes!(timeline::close_feed))
        .routes(routes!(submit_prompt))
        .routes(routes!(cancel_composer_upload))
        .routes(routes!(read_thread_attachment))
        .routes(routes!(resolve_interaction))
        .routes(routes!(continue_thread))
        .routes(routes!(stop_thread))
        .routes(routes!(read_continuation_operation))
        .routes(routes!(account_catalog))
        .routes(routes!(start_chatgpt_login))
        .routes(routes!(cancel_chatgpt_login))
        .routes(routes!(list_delegation_models))
        .routes(routes!(get_delegation_model))
        .routes(routes!(get_delegation_models))
        .routes(routes!(read_settings))
        .routes(routes!(reload_settings))
        .routes(routes!(remove_account_model))
        .routes(routes!(set_account_model_enabled))
        .routes(routes!(set_account_billing_policy))
        .routes(routes!(save_permission_settings))
        .routes(routes!(create_account))
        .routes(routes!(patch_account))
        .routes(routes!(set_account_model_auto_compact))
        .routes(routes!(set_account_model_connection))
        .routes(routes!(sync_account_models))
        .routes(routes!(read_account_domain))
        .routes(routes!(set_default_account))
        .routes(routes!(remove_account))
        .routes(routes!(apply_settings_field))
        .routes(routes!(acp_account_catalog))
        .routes(routes!(save_acp_account))
        .routes(routes!(remove_acp_account))
        .routes(routes!(read_account_usage))
        .routes(routes!(check_account_usage))
        .routes(routes!(read_acp_auth))
        .routes(routes!(read_acp_initial_configuration))
        .routes(routes!(start_acp_auth))
        .routes(routes!(continue_acp_auth))
        .routes(routes!(cancel_acp_auth))
        .routes(routes!(read_acp_install))
        .routes(routes!(start_acp_install))
        .routes(routes!(cancel_acp_install))
        .routes(routes!(check_acp_install_update))
        .routes(routes!(read_acp_local_detection))
        .routes(routes!(start_acp_local_detection))
        .routes(routes!(cancel_acp_local_detection))
        .routes(routes!(read_recovery, retry_recovery))
        .routes(routes!(retry_persistence))
        .routes(routes!(retry_thread_history))
        .routes(routes!(resume_thread_history))
        .routes(routes!(read_persistence_queue))
        .routes(routes!(read_skills))
        .routes(routes!(discover_skills))
        .routes(routes!(search_skills))
        .routes(routes!(read_mcp_catalog))
        .routes(routes!(reload_mcp_catalog))
        .routes(routes!(read_mcp_document))
        .routes(routes!(create_mcp_document))
        .routes(routes!(update_mcp_document))
        .routes(routes!(delete_mcp_document))
        .routes(routes!(read_thread_mcp))
        .routes(routes!(reconnect_thread_mcp))
        .routes(routes!(read_thread_lsp_state))
        .routes(routes!(reset_thread_lsp_server))
        .routes(routes!(read_lsp))
        .routes(routes!(probe_lsp))
        .routes(routes!(reset_lsp))
        .routes(routes!(read_update))
        .routes(routes!(check_update))
        .routes(routes!(sse::product_events))
        .merge(crate::bots::bot_routes())
        .merge(crate::acp_business::routes())
        .merge(crate::statistics::routes())
        .merge(attachment_upload);
    crate::billing_schema::complete(router.get_openapi_mut());
    router
}

#[utoipa::path(get, path = "/health", operation_id = "health", responses(StudioApiErrors, (status = 200, body = HealthResponse)))]
async fn health(State(_state): State<AppState>) -> Result<Json<HealthResponse>, ApiError> {
    Ok(Json(HealthResponse {
        status: "ok".to_string(),
    }))
}

#[utoipa::path(get, path = "/api/v1/state", operation_id = "studio.readState", responses(StudioApiErrors, (status = 200, description = "Canonical Studio state with optional sessionCostErrors for failed session cost reads")))]
async fn read_state(State(state): State<AppState>) -> Result<impl IntoResponse, ApiError> {
    Ok(Json(
        state.runtime.read_state().await.map_err(ApiError::from)?,
    ))
}

/// 读取一个 typed 产品 topic 的当前 canonical 基线；纯查询，无生命周期副作用。
#[utoipa::path(
    get,
    path = "/api/v1/state/product",
    operation_id = "studio.readProductBaseline",
    params(
        ("topic" = String, Query, description = "typed 产品 topic（camelCase 标签）"),
        ("workspaceId" = Option<String>, Query, description = "Skills topic 的项目作用域"),
        ("rootThreadId" = Option<String>, Query, description = "SessionCosts topic 的会话身份（兼容字段名）"),
        ("hostThreadId" = Option<String>, Query, description = "ChildInteractions topic 的宿主会话作用域")
    ),
    responses(StudioApiErrors, (status = 200, description = "Canonical topic baseline"))
)]
async fn read_product_baseline(
    State(state): State<AppState>,
    ApiQuery(query): ApiQuery<ProductTopicQuery>,
) -> Result<impl IntoResponse, ApiError> {
    let topic = parse_product_topic(&query)?;
    Ok(Json(
        state
            .runtime
            .read_product_baseline(&topic)
            .await
            .map_err(ApiError::from)?,
    ))
}

#[utoipa::path(post, path = "/api/v1/projects", operation_id = "project.open", request_body = OpenProjectRequest, responses(StudioApiErrors, (status = 200, description = "Opened Project")))]
async fn open_project(
    State(state): State<AppState>,
    ApiJson(request): ApiJson<OpenProjectRequest>,
) -> Result<impl IntoResponse, ApiError> {
    Ok(Json(
        state
            .runtime
            .open_project(request.path)
            .await
            .map_err(ApiError::from)?,
    ))
}

#[utoipa::path(post, path = "/api/v1/standalone-workspace", operation_id = "workspace.prepareStandalone", responses(StudioApiErrors, (status = 200, description = "Prepared standalone workspace")))]
async fn prepare_standalone_workspace(
    State(state): State<AppState>,
) -> Result<impl IntoResponse, ApiError> {
    Ok(Json(
        state
            .runtime
            .prepare_standalone_workspace()
            .await
            .map_err(ApiError::from)?,
    ))
}

#[utoipa::path(post, path = "/api/v1/projects/{workspace_id}/activation", operation_id = "project.activate", params(("workspace_id" = String, Path)), responses(StudioApiErrors, (status = 204)))]
async fn activate_project(
    State(state): State<AppState>,
    Path(workspace_id): Path<String>,
) -> Result<StatusCode, ApiError> {
    state
        .runtime
        .activate_project(&workspace_id)
        .await
        .map_err(ApiError::from)?;
    Ok(StatusCode::NO_CONTENT)
}

#[utoipa::path(delete, path = "/api/v1/projects/{workspace_id}", operation_id = "project.archive", params(("workspace_id" = String, Path)), responses(StudioApiErrors, (status = 200)))]
async fn archive_project(
    State(state): State<AppState>,
    Path(workspace_id): Path<String>,
) -> Result<impl IntoResponse, ApiError> {
    let project = state
        .runtime
        .archive_project(&workspace_id)
        .await
        .map_err(ApiError::from)?
        .ok_or_else(|| ApiError(StudioError::not_found("Project")))?;
    Ok(Json(project))
}

#[utoipa::path(put, path = "/api/v1/projects/{workspace_id}/name", operation_id = "project.rename", params(("workspace_id" = String, Path)), request_body = RenameProjectRequest, responses(StudioApiErrors, (status = 200)))]
async fn rename_project(
    State(state): State<AppState>,
    Path(workspace_id): Path<String>,
    ApiJson(request): ApiJson<RenameProjectRequest>,
) -> Result<impl IntoResponse, ApiError> {
    Ok(Json(
        state
            .runtime
            .rename_project(&workspace_id, &request.name)
            .await
            .map_err(ApiError::from)?,
    ))
}

#[utoipa::path(get, path = "/api/v1/threads", operation_id = "thread.listPage", params(("cursor" = Option<String>, Query), ("limit" = Option<u32>, Query)), responses(StudioApiErrors, (status = 200)))]
async fn list_threads(
    State(state): State<AppState>,
    ApiQuery(query): ApiQuery<ThreadPageQuery>,
) -> Result<impl IntoResponse, ApiError> {
    Ok(Json(
        state
            .runtime
            .list_threads_page(query.cursor.as_deref(), query.limit())
            .await
            .map_err(ApiError::from)?,
    ))
}

#[utoipa::path(post, path = "/api/v1/threads/query", operation_id = "thread.query", params(("cursor" = Option<String>, Query), ("limit" = Option<u32>, Query)), request_body = pl_studio_runtime::ThreadDirectoryQuery, responses(StudioApiErrors, (status = 200)))]
async fn query_threads(
    State(state): State<AppState>,
    ApiQuery(page): ApiQuery<ThreadPageQuery>,
    ApiJson(query): ApiJson<pl_studio_runtime::ThreadDirectoryQuery>,
) -> Result<impl IntoResponse, ApiError> {
    Ok(Json(
        state
            .runtime
            .query_threads(&query, page.cursor.as_deref(), page.limit())
            .await
            .map_err(ApiError::from)?,
    ))
}

#[utoipa::path(post, path = "/api/v1/threads/{thread_id}/restore", operation_id = "thread.restore", params(("thread_id" = String, Path)), responses(StudioApiErrors, (status = 200)))]
async fn restore_thread(
    State(state): State<AppState>,
    Path(thread_id): Path<String>,
) -> Result<impl IntoResponse, ApiError> {
    Ok(Json(
        state
            .runtime
            .restore_thread(thread_id)
            .await
            .map_err(ApiError::from)?,
    ))
}

#[utoipa::path(post, path = "/api/v1/projects/{workspace_id}/threads", operation_id = "thread.create", params(("workspace_id" = String, Path)), request_body = CreateThreadRequest, responses(StudioApiErrors, (status = 200)))]
async fn create_thread(
    State(state): State<AppState>,
    Path(workspace_id): Path<String>,
    ApiJson(request): ApiJson<CreateThreadRequest>,
) -> Result<impl IntoResponse, ApiError> {
    Ok(Json(
        state
            .runtime
            .create_thread_command(workspace_id, request, None)
            .await
            .map_err(ApiError::from)?,
    ))
}

#[utoipa::path(post, path = "/api/v1/session-drafts", operation_id = "sessionDraft.open", responses(StudioApiErrors, (status = 200, body = SessionDraft)))]
async fn get_or_create_session_draft(
    State(state): State<AppState>,
) -> Result<Json<SessionDraft>, ApiError> {
    Ok(Json(state.runtime.get_or_create_session_draft().await?))
}

#[utoipa::path(get, path = "/api/v1/threads/{thread_id}/retry-input", operation_id = "sessionDraft.retryInput", params(("thread_id" = String, Path)), responses(StudioApiErrors, (status = 200, body = SessionDraft)))]
async fn read_session_retry_input(
    State(state): State<AppState>,
    Path(thread_id): Path<String>,
) -> Result<Json<Option<SessionDraft>>, ApiError> {
    Ok(Json(
        state
            .runtime
            .read_session_retry_input(
                pl_studio_runtime::ThreadId::new(thread_id)
                    .map_err(|error| StudioError::invalid_argument(error.to_string()))?,
            )
            .await?,
    ))
}

#[utoipa::path(delete, path = "/api/v1/threads/{thread_id}/retry-input/{operation_id}", operation_id = "sessionDraft.discardRetryInput", params(("thread_id" = String, Path), ("operation_id" = String, Path)), responses(StudioApiErrors, (status = 204)))]
async fn discard_session_retry_input(
    State(state): State<AppState>,
    Path((thread_id, operation_id)): Path<(String, String)>,
) -> Result<StatusCode, ApiError> {
    state
        .runtime
        .discard_session_retry_input(
            pl_studio_runtime::ThreadId::new(thread_id)
                .map_err(|error| StudioError::invalid_argument(error.to_string()))?,
            operation_id,
        )
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

#[utoipa::path(post, path = "/api/v1/session-drafts/start", operation_id = "sessionDraft.start", request_body = pl_studio_runtime::DraftStartRequest, responses(StudioApiErrors, (status = 200, body = Object)))]
async fn submit_session_draft(
    State(state): State<AppState>,
    ApiJson(request): ApiJson<pl_studio_runtime::DraftStartRequest>,
) -> Result<Json<pl_studio_runtime::DraftStartState>, ApiError> {
    Ok(Json(
        state.runtime.submit_session_draft(request, None).await?,
    ))
}

#[utoipa::path(post, path = "/api/v1/session-drafts/start/status", operation_id = "sessionDraft.startStatus", request_body = pl_studio_runtime::DraftStartRequest, responses(StudioApiErrors, (status = 200, body = Object)))]
async fn read_session_draft_start(
    State(state): State<AppState>,
    ApiJson(request): ApiJson<pl_studio_runtime::DraftStartRequest>,
) -> Result<Json<Option<pl_studio_runtime::DraftStartState>>, ApiError> {
    Ok(Json(state.runtime.read_draft_start(request).await?))
}

#[utoipa::path(post, path = "/api/v1/session-drafts/start/cancel", operation_id = "sessionDraft.cancelStart", request_body = pl_studio_runtime::DraftStartRequest, responses(StudioApiErrors, (status = 200, body = bool)))]
async fn cancel_session_draft_start(
    State(state): State<AppState>,
    ApiJson(request): ApiJson<pl_studio_runtime::DraftStartRequest>,
) -> Json<bool> {
    Json(state.runtime.cancel_session_draft_start(&request))
}

#[utoipa::path(put, path = "/api/v1/session-drafts/{thread_id}", operation_id = "sessionDraft.save", params(("thread_id" = String, Path)), request_body = SaveSessionDraftRequest, responses(StudioApiErrors, (status = 200, body = SessionDraft)))]
async fn save_session_draft(
    State(state): State<AppState>,
    Path(thread_id): Path<String>,
    ApiJson(request): ApiJson<SaveSessionDraftRequest>,
) -> Result<Json<SessionDraft>, ApiError> {
    Ok(Json(
        state
            .runtime
            .save_session_draft(
                parse_draft_thread_id(thread_id)?,
                request.expected_revision,
                request.content,
            )
            .await?,
    ))
}

#[utoipa::path(post, path = "/api/v1/session-drafts/reopen", operation_id = "sessionDraft.reopen", request_body = pl_studio_runtime::DraftStartRequest, responses(StudioApiErrors, (status = 200, body = SessionDraft)))]
async fn reopen_session_draft(
    State(state): State<AppState>,
    ApiJson(request): ApiJson<pl_studio_runtime::DraftStartRequest>,
) -> Result<Json<SessionDraft>, ApiError> {
    Ok(Json(state.runtime.reopen_session_draft(request).await?))
}

#[utoipa::path(delete, path = "/api/v1/session-drafts/{thread_id}", operation_id = "sessionDraft.discard", params(("thread_id" = String, Path)), request_body = ExpectedRevisionRequest, responses(StudioApiErrors, (status = 204)))]
async fn discard_session_draft(
    State(state): State<AppState>,
    Path(thread_id): Path<String>,
    ApiJson(request): ApiJson<ExpectedRevisionRequest>,
) -> Result<StatusCode, ApiError> {
    state
        .runtime
        .discard_session_draft(parse_draft_thread_id(thread_id)?, request.expected_revision)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

#[utoipa::path(post, path = "/api/v1/session-drafts/{thread_id}/attachments", operation_id = "sessionDraft.addAttachments", params(("thread_id" = String, Path)), request_body = AddSessionDraftAttachmentsRequest, responses(StudioApiErrors, (status = 200, body = SessionDraft)))]
async fn add_session_draft_attachments(
    State(state): State<AppState>,
    Path(thread_id): Path<String>,
    ApiJson(request): ApiJson<AddSessionDraftAttachmentsRequest>,
) -> Result<Json<SessionDraft>, ApiError> {
    Ok(Json(
        state
            .runtime
            .add_session_draft_attachments(
                parse_draft_thread_id(thread_id)?,
                request.expected_revision,
                request.upload_operation,
                request.inputs,
            )
            .await?,
    ))
}

#[utoipa::path(delete, path = "/api/v1/session-drafts/{thread_id}/attachments/{attachment_id}", operation_id = "sessionDraft.removeAttachment", params(("thread_id" = String, Path), ("attachment_id" = String, Path)), request_body = ExpectedRevisionRequest, responses(StudioApiErrors, (status = 200, body = SessionDraft)))]
async fn remove_session_draft_attachment(
    State(state): State<AppState>,
    Path((thread_id, attachment_id)): Path<(String, String)>,
    ApiJson(request): ApiJson<ExpectedRevisionRequest>,
) -> Result<Json<SessionDraft>, ApiError> {
    Ok(Json(
        state
            .runtime
            .remove_session_draft_attachment(
                parse_draft_thread_id(thread_id)?,
                request.expected_revision,
                attachment_id,
            )
            .await?,
    ))
}

#[utoipa::path(get, path = "/api/v1/session-drafts/{thread_id}/attachments/{attachment_id}", operation_id = "sessionDraft.readAttachment", params(("thread_id" = String, Path), ("attachment_id" = String, Path)), responses(StudioApiErrors, (status = 200, content_type = "application/octet-stream")))]
async fn read_session_draft_attachment(
    State(state): State<AppState>,
    Path((thread_id, attachment_id)): Path<(String, String)>,
) -> Result<impl IntoResponse, ApiError> {
    let bytes = state
        .runtime
        .read_session_draft_attachment(parse_draft_thread_id(thread_id)?, attachment_id)
        .await?;
    Ok(([(header::CONTENT_TYPE, "application/octet-stream")], bytes))
}

fn parse_draft_thread_id(value: String) -> Result<pl_studio_runtime::ThreadId, ApiError> {
    pl_studio_runtime::ThreadId::new(value).map_err(|_| {
        ApiError(StudioError::invalid_argument(
            "invalid draft Thread identity",
        ))
    })
}

#[utoipa::path(get, path = "/api/v1/threads/{thread_id}", operation_id = "thread.read", params(("thread_id" = String, Path)), responses(StudioApiErrors, (status = 200)))]
async fn read_thread(
    State(state): State<AppState>,
    Path(thread_id): Path<String>,
) -> Result<impl IntoResponse, ApiError> {
    Ok(Json(
        state
            .runtime
            .thread_snapshot(&thread_id)
            .await
            .map_err(ApiError::from)?,
    ))
}

#[utoipa::path(get, path = "/api/v1/threads/{thread_id}/agent-info", operation_id = "thread.agentInfo",
    params(("thread_id" = String, Path)),
    responses(StudioApiErrors, (status = 200, body = NativeAgentInfoSnapshot)))]
async fn read_thread_agent_info(
    State(state): State<AppState>,
    Path(thread_id): Path<String>,
) -> Result<Json<NativeAgentInfoSnapshot>, ApiError> {
    Ok(Json(
        state.runtime.read_thread_agent_info(&thread_id).await?,
    ))
}

#[utoipa::path(delete, path = "/api/v1/threads/{thread_id}", operation_id = "thread.archive", params(("thread_id" = String, Path)), request_body = StudioCommandRequest, responses(StudioApiErrors, (status = 200)))]
async fn archive_thread(
    State(state): State<AppState>,
    Path(thread_id): Path<String>,
    ApiJson(request): ApiJson<StudioCommandRequest>,
) -> Result<impl IntoResponse, ApiError> {
    let result = state
        .runtime
        .archive_thread(request.operation_id, thread_id)
        .await
        .map_err(ApiError::from)?
        .ok_or_else(|| ApiError(StudioError::not_found("Thread")))?;
    Ok(Json(result))
}

#[utoipa::path(post, path = "/api/v1/threads/{thread_id}/delete", operation_id = "thread.delete", params(("thread_id" = String, Path)), request_body = StudioCommandRequest, responses(StudioApiErrors, (status = 200)))]
async fn delete_thread(
    State(state): State<AppState>,
    Path(thread_id): Path<String>,
    ApiJson(request): ApiJson<StudioCommandRequest>,
) -> Result<impl IntoResponse, ApiError> {
    let result = state
        .runtime
        .delete_thread(request.operation_id, thread_id)
        .await
        .map_err(ApiError::from)?
        .ok_or_else(|| ApiError(StudioError::not_found("Thread")))?;
    Ok(Json(result))
}

#[utoipa::path(put, path = "/api/v1/threads/{thread_id}/title", operation_id = "thread.rename", params(("thread_id" = String, Path)), request_body = RenameThreadRequest, responses(StudioApiErrors, (status = 200)))]
async fn rename_thread(
    State(state): State<AppState>,
    Path(thread_id): Path<String>,
    ApiJson(request): ApiJson<RenameThreadRequest>,
) -> Result<impl IntoResponse, ApiError> {
    Ok(Json(
        state
            .runtime
            .rename_thread(request.operation_id, thread_id, request.title)
            .await
            .map_err(ApiError::from)?,
    ))
}

#[utoipa::path(put, path = "/api/v1/threads/{thread_id}/mode", operation_id = "thread.setMode", params(("thread_id" = String, Path)), request_body = SetThreadModeRequest, responses(StudioApiErrors, (status = 200, body = pl_studio_runtime::ThreadModeCommandReply)))]
async fn set_thread_mode(
    State(state): State<AppState>,
    Path(thread_id): Path<String>,
    ApiJson(request): ApiJson<SetThreadModeRequest>,
) -> Result<impl IntoResponse, ApiError> {
    let reply = state
        .runtime
        .set_thread_mode(request.operation_id, &thread_id, parse_mode(&request.mode)?)
        .await
        .map_err(ApiError::from)?;
    Ok(Json(reply))
}

#[utoipa::path(get, path = "/api/v1/thread-modes/{mode_id}", operation_id = "threadMode.readDefinition", params(("mode_id" = String, Path)), responses(StudioApiErrors, (status = 200)))]
async fn read_thread_mode_definition(
    State(state): State<AppState>,
    Path(mode_id): Path<String>,
) -> Result<impl IntoResponse, ApiError> {
    Ok(Json(
        state
            .runtime
            .read_thread_mode_definition(&parse_mode(&mode_id)?)
            .map_err(ApiError::from)?,
    ))
}

#[utoipa::path(put, path = "/api/v1/thread-modes/{mode_id}", operation_id = "threadMode.saveDefinition", params(("mode_id" = String, Path)), request_body = SaveThreadModeDefinitionRequest, responses(StudioApiErrors, (status = 200)))]
async fn save_thread_mode_definition(
    State(state): State<AppState>,
    Path(mode_id): Path<String>,
    ApiJson(request): ApiJson<SaveThreadModeDefinitionRequest>,
) -> Result<impl IntoResponse, ApiError> {
    let mode_id = parse_mode(&mode_id)?;
    if request.document.id != mode_id {
        return Err(ApiError(StudioError::invalid_argument(
            "Thread Mode path ID must match document.id",
        )));
    }
    Ok(Json(
        state
            .runtime
            .save_thread_mode_definition(
                &request.operation_id,
                request.expected_revision,
                request.document,
            )
            .map_err(ApiError::from)?,
    ))
}

#[utoipa::path(delete, path = "/api/v1/thread-modes/{mode_id}", operation_id = "threadMode.deleteDefinition", params(("mode_id" = String, Path)), request_body = ModeDefinitionCommandRequest, responses(StudioApiErrors, (status = 200)))]
async fn delete_thread_mode_definition(
    State(state): State<AppState>,
    Path(mode_id): Path<String>,
    ApiJson(request): ApiJson<ModeDefinitionCommandRequest>,
) -> Result<impl IntoResponse, ApiError> {
    Ok(Json(
        state
            .runtime
            .delete_thread_mode_definition(
                &request.operation_id,
                request.expected_revision,
                &parse_mode(&mode_id)?,
            )
            .map_err(ApiError::from)?,
    ))
}

#[utoipa::path(post, path = "/api/v1/thread-modes/reload", operation_id = "threadMode.reloadDefinitions", request_body = ModeDefinitionCommandRequest, responses(StudioApiErrors, (status = 200)))]
async fn reload_thread_mode_definitions(
    State(state): State<AppState>,
    ApiJson(request): ApiJson<ModeDefinitionCommandRequest>,
) -> Result<impl IntoResponse, ApiError> {
    Ok(Json(
        state
            .runtime
            .reload_thread_mode_definitions(&request.operation_id, request.expected_revision)
            .map_err(ApiError::from)?,
    ))
}

#[utoipa::path(post, path = "/api/v1/thread-modes/validate", operation_id = "threadMode.validateDefinition", request_body = ValidateThreadModeDefinitionRequest, responses(StudioApiErrors, (status = 200)))]
async fn validate_thread_mode_definition(
    State(state): State<AppState>,
    ApiJson(request): ApiJson<ValidateThreadModeDefinitionRequest>,
) -> Result<Json<pl_studio_runtime::mode::ThreadModeValidationResult>, ApiError> {
    Ok(Json(
        state.runtime.validate_thread_mode_definition(&request.json),
    ))
}

#[utoipa::path(get, path = "/api/v1/thread-modes/schema", operation_id = "threadMode.definitionSchema", responses(StudioApiErrors, (status = 200)))]
async fn thread_mode_definition_schema(
    State(state): State<AppState>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let schema = serde_json::from_str(&state.runtime.thread_mode_definition_schema())
        .map_err(|_| ApiError(StudioError::internal()))?;
    Ok(Json(schema))
}

#[utoipa::path(post, path = "/api/v1/thread-modes/preview", operation_id = "threadMode.previewWorkflow", responses(StudioApiErrors, (status = 200)))]
async fn preview_thread_mode_workflow(
    State(state): State<AppState>,
    ApiJson(request): ApiJson<WorkflowPreviewRequest>,
) -> Result<Json<pl_studio_runtime::mode::WorkflowPreviewSnapshot>, ApiError> {
    Ok(Json(
        state
            .runtime
            .preview_thread_mode_workflow(request)
            .map_err(ApiError::from)?,
    ))
}

#[utoipa::path(post, path = "/api/v1/threads/{thread_id}/prompts", operation_id = "prompt.submit", params(("thread_id" = String, Path)), request_body = SubmitPromptRequest, responses(StudioApiErrors, (status = 200)))]
async fn submit_prompt(
    State(state): State<AppState>,
    Path(thread_id): Path<String>,
    ApiJson(request): ApiJson<SubmitPromptRequest>,
) -> Result<impl IntoResponse, ApiError> {
    Ok(Json(
        state
            .runtime
            .submit_prompt_command(thread_id, request)
            .await
            .map_err(ApiError::from)?,
    ))
}

/// 用户无内容继续主会话。子会话目标由后端拒绝，不依赖客户端隐藏入口。
#[utoipa::path(post, path = "/api/v1/threads/{thread_id}/continue", operation_id = "thread.continue", params(("thread_id" = String, Path)), request_body = ContinueThreadRequest, responses(StudioApiErrors, (status = 200, body = ContinueThreadResponse)))]
async fn continue_thread(
    State(state): State<AppState>,
    Path(thread_id): Path<String>,
    ApiJson(request): ApiJson<ContinueThreadRequest>,
) -> Result<impl IntoResponse, ApiError> {
    Ok(Json(
        state
            .runtime
            .continue_thread(thread_id, request)
            .await
            .map_err(ApiError::from)?,
    ))
}

/// 精确停止：目标执行由调用方观察并显式命名，用户可停止主会话或指定子成员。
#[utoipa::path(post, path = "/api/v1/threads/{thread_id}/stop", operation_id = "thread.stop", params(("thread_id" = String, Path)), request_body = StopThreadRequest, responses(StudioApiErrors, (status = 200, body = StopThreadResponse)))]
async fn stop_thread(
    State(state): State<AppState>,
    Path(thread_id): Path<String>,
    ApiJson(request): ApiJson<StopThreadRequest>,
) -> Result<impl IntoResponse, ApiError> {
    Ok(Json(
        state
            .runtime
            .stop_thread(thread_id, request)
            .await
            .map_err(ApiError::from)?,
    ))
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ReadContinuationQuery {
    expected_continuation_token: String,
}

/// 只读回查一次继续操作；查询不激活执行，也不解除后来发生的停止。
#[utoipa::path(get, path = "/api/v1/threads/{thread_id}/continuations/{operation_id}", operation_id = "thread.readContinuation", params(("thread_id" = String, Path), ("operation_id" = String, Path), ("expectedContinuationToken" = String, Query)), responses(StudioApiErrors, (status = 200, body = ContinuationOperationView)))]
async fn read_continuation_operation(
    State(state): State<AppState>,
    Path((thread_id, operation_id)): Path<(String, String)>,
    Query(query): Query<ReadContinuationQuery>,
) -> Result<impl IntoResponse, ApiError> {
    Ok(Json(
        state
            .runtime
            .read_continuation_operation(thread_id, operation_id, query.expected_continuation_token)
            .await
            .map_err(ApiError::from)?,
    ))
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct AttachmentUploadQuery {
    filename: Option<String>,
}

#[utoipa::path(put, path = "/api/v1/composer/operations/{operation_id}/attachments/{slot}", operation_id = "attachment.stageComposer", params(("operation_id" = String, Path), ("slot" = usize, Path), ("filename" = Option<String>, Query)), responses(StudioApiErrors, (status = 200, body = StagedAttachmentRef)))]
async fn stage_composer_attachment(
    State(state): State<AppState>,
    Path((operation_id, slot)): Path<(String, usize)>,
    Query(query): Query<AttachmentUploadQuery>,
    request: Request,
) -> Result<Json<StagedAttachmentRef>, ApiError> {
    let multipart = request
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|header| header.to_str().ok())
        .is_some_and(|media| {
            media
                .split(';')
                .next()
                .is_some_and(|kind| kind.trim().eq_ignore_ascii_case("multipart/form-data"))
        });
    let mut upload = state
        .runtime
        .begin_composer_attachment_upload(operation_id, slot)
        .await
        .map_err(ApiError::from)?;
    let cancellation = upload.cancellation();
    let receive = async {
        let mut written = 0;
        let filename = if multipart {
            let mut multipart = Multipart::from_request(request, &state)
                .await
                .map_err(|_| invalid_upload("invalid multipart attachment body"))?;
            let mut field = multipart
                .next_field()
                .await
                .map_err(|_| invalid_upload("invalid multipart attachment body"))?
                .filter(|field| field.name() == Some("file"))
                .ok_or_else(|| invalid_upload("multipart attachment requires one file field"))?;
            let filename = field.file_name().map(str::to_owned).or(query.filename);
            while let Some(chunk) = field
                .chunk()
                .await
                .map_err(|_| invalid_upload("invalid multipart attachment body"))?
            {
                write_upload_chunk(&mut upload, &mut written, &chunk).await?;
            }
            // The field retains the parser lease after its body has been consumed.
            drop(field);
            if multipart
                .next_field()
                .await
                .map_err(|_| invalid_upload("invalid multipart attachment body"))?
                .is_some()
            {
                return Err(invalid_upload(
                    "multipart attachment requires one file field",
                ));
            }
            filename
        } else {
            let mut chunks = request.into_body().into_data_stream();
            while let Some(chunk) = chunks.next().await {
                let chunk = chunk.map_err(|_| invalid_upload("attachment upload stream failed"))?;
                write_upload_chunk(&mut upload, &mut written, &chunk).await?;
            }
            query.filename
        };
        let filename = filename
            .filter(|name| !name.trim().is_empty())
            .unwrap_or_else(|| "attachment".into());
        upload
            .finish(filename)
            .await
            .map(Json)
            .map_err(ApiError::from)
    };
    tokio::select! {
        biased;
        _ = cancellation.cancelled() => Err(invalid_upload("attachment upload cancelled or expired")),
        _ = state.shutdown.cancelled() => Err(invalid_upload("Studio is closing")),
        result = receive => result,
    }
}

async fn write_upload_chunk(
    upload: &mut pl_studio_runtime::ComposerAttachmentUpload,
    written: &mut usize,
    chunk: &[u8],
) -> Result<(), ApiError> {
    *written = written.saturating_add(chunk.len());
    if *written > MAX_COMPOSER_UPLOAD_BYTES {
        return Err(invalid_upload("attachment upload exceeds the server limit"));
    }
    upload.write(chunk).await.map_err(ApiError::from)
}

#[utoipa::path(delete, path = "/api/v1/composer/operations/{operation_id}/attachments", operation_id = "attachment.cancelComposer", params(("operation_id" = String, Path)), request_body = StagedAttachmentRef, responses(StudioApiErrors, (status = 204)))]
async fn cancel_composer_upload(
    State(state): State<AppState>,
    Path(operation_id): Path<String>,
    ApiJson(reference): ApiJson<StagedAttachmentRef>,
) -> Result<StatusCode, ApiError> {
    if state
        .runtime
        .cancel_composer_upload(&operation_id, &reference.source_ref)
    {
        Ok(StatusCode::NO_CONTENT)
    } else {
        Err(ApiError(StudioError::not_found(
            "staged attachment operation",
        )))
    }
}

fn invalid_upload(message: &'static str) -> ApiError {
    ApiError(StudioError::invalid_argument(message))
}

#[utoipa::path(get, path = "/api/v1/threads/{thread_id}/attachments/{attachment_id}", operation_id = "attachment.readThread", params(("thread_id" = String, Path), ("attachment_id" = String, Path)), responses(StudioApiErrors, (status = 200, content_type = "application/octet-stream")))]
async fn read_thread_attachment(
    State(state): State<AppState>,
    Path((thread_id, attachment_id)): Path<(String, String)>,
) -> Result<impl IntoResponse, ApiError> {
    let bytes = state
        .runtime
        .read_thread_attachment(thread_id, attachment_id)
        .await
        .map_err(ApiError::from)?;
    Ok((
        [(header::CONTENT_TYPE, "application/octet-stream")],
        Bytes::from(bytes),
    ))
}

#[utoipa::path(put, path = "/api/v1/interactions/{interaction_id}/resolution", operation_id = "interaction.respond", params(("interaction_id" = String, Path)), request_body = ResolveInteractionRequest, responses(StudioApiErrors, (status = 200)))]
async fn resolve_interaction(
    State(state): State<AppState>,
    Path(interaction_id): Path<String>,
    ApiJson(request): ApiJson<ResolveInteractionRequest>,
) -> Result<impl IntoResponse, ApiError> {
    Ok(Json(
        state
            .runtime
            .resolve_interaction(
                request.operation_id,
                request.host_thread_id,
                request.expected_revision,
                interaction_id,
                request.resolution,
            )
            .await
            .map_err(ApiError::from)?,
    ))
}

#[utoipa::path(post, path = "/api/v1/delegation/models/query", operation_id = "delegation.listModels", request_body = ListDelegationModelsRequest, responses(StudioApiErrors, (status = 200, body = DelegationModelList)))]
async fn list_delegation_models(
    State(state): State<AppState>,
    ApiJson(request): ApiJson<ListDelegationModelsRequest>,
) -> Result<Json<DelegationModelList>, ApiError> {
    Ok(Json(
        state
            .runtime
            .list_delegation_models(request)
            .await
            .map_err(ApiError::from)?,
    ))
}

#[utoipa::path(post, path = "/api/v1/delegation/models/detail", operation_id = "delegation.getModel", request_body = GetDelegationModelRequest, responses(StudioApiErrors, (status = 200, body = DelegationModelDetail)))]
async fn get_delegation_model(
    State(state): State<AppState>,
    ApiJson(request): ApiJson<GetDelegationModelRequest>,
) -> Result<Json<DelegationModelDetail>, ApiError> {
    Ok(Json(
        state
            .runtime
            .get_delegation_model(request)
            .await
            .map_err(ApiError::from)?,
    ))
}

#[utoipa::path(post, path = "/api/v1/delegation/models/details", operation_id = "delegation.getModels", request_body = GetDelegationModelsRequest, responses(StudioApiErrors, (status = 200, body = DelegationModelDetails)))]
async fn get_delegation_models(
    State(state): State<AppState>,
    ApiJson(request): ApiJson<GetDelegationModelsRequest>,
) -> Result<Json<DelegationModelDetails>, ApiError> {
    Ok(Json(
        state
            .runtime
            .get_delegation_models(request)
            .await
            .map_err(ApiError::from)?,
    ))
}

#[utoipa::path(get, path = "/api/v1/settings/account-catalog", operation_id = "settings.loadAccountCatalog", responses(StudioApiErrors, (status = 200)))]
async fn account_catalog(State(state): State<AppState>) -> Result<impl IntoResponse, ApiError> {
    let snapshot = state
        .runtime
        .load_account_catalog()
        .map_err(ApiError::from)?;
    Ok(Json(snapshot))
}

#[utoipa::path(get, path = "/api/v1/settings", operation_id = "settings.read", responses(StudioApiErrors, (status = 200, body = SettingsStateResponse)))]
async fn read_settings(
    State(state): State<AppState>,
) -> Result<Json<SettingsStateResponse>, ApiError> {
    Ok(Json(state.runtime.read_settings().map_err(ApiError::from)?))
}

#[utoipa::path(post, path = "/api/v1/settings/reload", operation_id = "settings.reload", request_body = ExpectedRevisionRequest, responses(StudioApiErrors, (status = 200, body = SettingsStateResponse)))]
async fn reload_settings(
    State(state): State<AppState>,
    ApiJson(request): ApiJson<ExpectedRevisionRequest>,
) -> Result<Json<SettingsStateResponse>, ApiError> {
    Ok(Json(
        state
            .runtime
            .reload_settings(request.expected_revision)
            .await
            .map_err(ApiError::from)?,
    ))
}

#[utoipa::path(delete, path = "/api/v1/settings/account-models", operation_id = "settings.removeAccountModel", request_body = RemoveAccountModelRequest, responses(StudioApiErrors, (status = 200, body = SettingsCommandReply)))]
async fn remove_account_model(
    State(state): State<AppState>,
    ApiJson(request): ApiJson<RemoveAccountModelRequest>,
) -> Result<Json<SettingsCommandReply>, ApiError> {
    Ok(Json(
        state
            .runtime
            .remove_account_model(request)
            .map_err(ApiError::from)?,
    ))
}

#[utoipa::path(put, path = "/api/v1/settings/permission", operation_id = "settings.savePermission", request_body = UpdatePermissionSettingsRequest, responses(StudioApiErrors, (status = 200, body = SettingsCommandReply)))]
async fn save_permission_settings(
    State(state): State<AppState>,
    ApiJson(request): ApiJson<UpdatePermissionSettingsRequest>,
) -> Result<Json<SettingsCommandReply>, ApiError> {
    Ok(Json(
        state
            .runtime
            .save_permission_settings(request)
            .map_err(ApiError::from)?,
    ))
}

#[utoipa::path(put, path = "/api/v1/settings/account-model-enabled", operation_id = "settings.setAccountModelEnabled", request_body = SetAccountModelEnabledRequest, responses(StudioApiErrors, (status = 200, body = SettingsCommandReply)))]
async fn set_account_model_enabled(
    State(state): State<AppState>,
    ApiJson(request): ApiJson<SetAccountModelEnabledRequest>,
) -> Result<impl IntoResponse, ApiError> {
    Ok(Json(
        state
            .runtime
            .set_account_model_enabled(request)
            .map_err(ApiError::from)?,
    ))
}

#[utoipa::path(put, path = "/api/v1/settings/account-billing-policy", operation_id = "settings.setAccountBillingPolicy", request_body = SetAccountBillingPolicyRequest, responses(StudioApiErrors, (status = 200, body = SettingsCommandReply)))]
async fn set_account_billing_policy(
    State(state): State<AppState>,
    ApiJson(request): ApiJson<SetAccountBillingPolicyRequest>,
) -> Result<impl IntoResponse, ApiError> {
    Ok(Json(
        state
            .runtime
            .set_account_billing_policy(request)
            .map_err(ApiError::from)?,
    ))
}

#[utoipa::path(post, path = "/api/v1/accounts/chatgpt-login", operation_id = "accounts.startChatGptLogin", request_body = StartChatGptLoginRequest, responses(StudioApiErrors, (status = 200, body = ChatGptLoginCommandReply)))]
async fn start_chatgpt_login(
    State(state): State<AppState>,
    ApiJson(request): ApiJson<StartChatGptLoginRequest>,
) -> Result<Json<ChatGptLoginCommandReply>, ApiError> {
    Ok(Json(state.runtime.start_chatgpt_login(request).await?))
}

#[utoipa::path(post, path = "/api/v1/accounts/chatgpt-login/cancel", operation_id = "accounts.cancelChatGptLogin", request_body = CancelChatGptLoginRequest, responses(StudioApiErrors, (status = 200, body = ChatGptLoginCommandReply)))]
async fn cancel_chatgpt_login(
    State(state): State<AppState>,
    ApiJson(request): ApiJson<CancelChatGptLoginRequest>,
) -> Result<Json<ChatGptLoginCommandReply>, ApiError> {
    Ok(Json(state.runtime.cancel_chatgpt_login(request).await?))
}

#[utoipa::path(post, path = "/api/v1/accounts", operation_id = "accounts.create", request_body = CreateAccountRequest, responses(StudioApiErrors, (status = 200, body = SettingsCommandReply)))]
async fn create_account(
    State(state): State<AppState>,
    ApiJson(request): ApiJson<CreateAccountRequest>,
) -> Result<Json<SettingsCommandReply>, ApiError> {
    Ok(Json(
        state
            .runtime
            .create_account(request)
            .await
            .map_err(ApiError::from)?,
    ))
}

#[utoipa::path(patch, path = "/api/v1/accounts", operation_id = "accounts.patch", request_body = PatchAccountRequest, responses(StudioApiErrors, (status = 200, body = SettingsCommandReply)))]
async fn patch_account(
    State(state): State<AppState>,
    ApiJson(request): ApiJson<PatchAccountRequest>,
) -> Result<Json<SettingsCommandReply>, ApiError> {
    Ok(Json(state.runtime.patch_account(request).await?))
}

#[utoipa::path(put, path = "/api/v1/accounts/model-auto-compact", operation_id = "accounts.setModelAutoCompact", request_body = SetAccountModelAutoCompactRequest, responses(StudioApiErrors, (status = 200, body = SettingsCommandReply)))]
async fn set_account_model_auto_compact(
    State(state): State<AppState>,
    ApiJson(request): ApiJson<SetAccountModelAutoCompactRequest>,
) -> Result<Json<SettingsCommandReply>, ApiError> {
    Ok(Json(state.runtime.set_account_model_auto_compact(request)?))
}

#[utoipa::path(put, path = "/api/v1/accounts/model-connection", operation_id = "accounts.setModelConnection", request_body = SetAccountModelConnectionRequest, responses(StudioApiErrors, (status = 200, body = SettingsCommandReply)))]
async fn set_account_model_connection(
    State(state): State<AppState>,
    ApiJson(request): ApiJson<SetAccountModelConnectionRequest>,
) -> Result<Json<SettingsCommandReply>, ApiError> {
    Ok(Json(state.runtime.set_account_model_connection(request)?))
}

#[utoipa::path(post, path = "/api/v1/accounts/sync-models", operation_id = "accounts.syncModels", request_body = SyncAccountModelsRequest, responses(StudioApiErrors, (status = 200, body = SyncAccountModelsReply)))]
async fn sync_account_models(
    State(state): State<AppState>,
    ApiJson(request): ApiJson<SyncAccountModelsRequest>,
) -> Result<Json<SyncAccountModelsReply>, ApiError> {
    Ok(Json(state.runtime.sync_account_models(request).await?))
}

#[utoipa::path(post, path = "/api/v1/accounts/read", operation_id = "accounts.read", request_body = AccountObservationTarget, responses(StudioApiErrors, (status = 200, body = AccountDomainFrame)))]
async fn read_account_domain(
    State(state): State<AppState>,
    ApiJson(target): ApiJson<AccountObservationTarget>,
) -> Result<Json<AccountDomainFrame>, ApiError> {
    Ok(Json(state.runtime.read_account_domain(&target)?))
}

#[utoipa::path(put, path = "/api/v1/settings/default-account", operation_id = "settings.setDefaultAccount", request_body = SetDefaultAccountRequest, responses(StudioApiErrors, (status = 200, body = SettingsCommandReply)))]
async fn set_default_account(
    State(state): State<AppState>,
    ApiJson(request): ApiJson<SetDefaultAccountRequest>,
) -> Result<Json<SettingsCommandReply>, ApiError> {
    Ok(Json(
        state
            .runtime
            .set_default_account(request)
            .map_err(ApiError::from)?,
    ))
}

#[utoipa::path(delete, path = "/api/v1/settings/accounts", operation_id = "settings.removeAccount", request_body = RemoveAccountRequest, responses(StudioApiErrors, (status = 200, body = SettingsCommandReply)))]
async fn remove_account(
    State(state): State<AppState>,
    ApiJson(request): ApiJson<RemoveAccountRequest>,
) -> Result<Json<SettingsCommandReply>, ApiError> {
    Ok(Json(
        state
            .runtime
            .remove_account(request)
            .await
            .map_err(ApiError::from)?,
    ))
}

#[utoipa::path(put, path = "/api/v1/settings/field", operation_id = "settings.applyField", request_body = UpdateSettingsFieldRequest, responses(StudioApiErrors, (status = 200, body = SettingsCommandReply)))]
async fn apply_settings_field(
    State(state): State<AppState>,
    ApiJson(request): ApiJson<UpdateSettingsFieldRequest>,
) -> Result<Json<SettingsCommandReply>, ApiError> {
    Ok(Json(
        state
            .runtime
            .apply_settings_field(request)
            .await
            .map_err(ApiError::from)?,
    ))
}

#[utoipa::path(get, path = "/api/v1/acp-account-catalog", operation_id = "settings.loadAcpAccountCatalog", responses(StudioApiErrors, (status = 200, body = AcpAccountCatalog)))]
async fn acp_account_catalog(
    State(state): State<AppState>,
) -> Result<Json<AcpAccountCatalog>, ApiError> {
    Ok(Json(state.runtime.load_acp_account_catalog()))
}

#[utoipa::path(put, path = "/api/v1/settings/acp-account", operation_id = "settings.saveAcpAccount", request_body = UpdateAcpAccountRequest, responses(StudioApiErrors, (status = 200, body = SettingsCommandReply)))]
async fn save_acp_account(
    State(state): State<AppState>,
    ApiJson(request): ApiJson<UpdateAcpAccountRequest>,
) -> Result<Json<SettingsCommandReply>, ApiError> {
    Ok(Json(
        state
            .runtime
            .save_acp_account(request)
            .map_err(ApiError::from)?,
    ))
}

#[utoipa::path(delete, path = "/api/v1/settings/acp-account", operation_id = "settings.removeAcpAccount", request_body = RemoveAcpAccountRequest, responses(StudioApiErrors, (status = 200, body = SettingsCommandReply)))]
async fn remove_acp_account(
    State(state): State<AppState>,
    ApiJson(request): ApiJson<RemoveAcpAccountRequest>,
) -> Result<Json<SettingsCommandReply>, ApiError> {
    Ok(Json(
        state
            .runtime
            .remove_acp_account(request)
            .map_err(ApiError::from)?,
    ))
}

#[utoipa::path(get, path = "/api/v1/runtime/acp-auth", operation_id = "acpAuth.read", responses(StudioApiErrors, (status = 200, body = AcpAuthSnapshot)))]
async fn read_acp_auth(State(state): State<AppState>) -> Result<Json<AcpAuthSnapshot>, ApiError> {
    Ok(Json(state.runtime.read_acp_auth_state()))
}

#[utoipa::path(post, path = "/api/v1/runtime/acp-configuration/{account_id}", operation_id = "acpConfig.read", params(("account_id" = String, Path), AcpInitialConfigurationQuery), responses(StudioApiErrors, (status = 200, body = pl_studio_runtime::AcpConfigCacheState)))]
async fn read_acp_initial_configuration(
    State(state): State<AppState>,
    Path(account_id): Path<String>,
    ApiQuery(query): ApiQuery<AcpInitialConfigurationQuery>,
) -> Result<Json<pl_studio_runtime::AcpConfigCacheState>, ApiError> {
    Ok(Json(
        state
            .runtime
            .read_acp_initial_configuration(
                &account_id,
                query.expected_connection_revision,
                query.refresh,
            )
            .await?,
    ))
}

#[utoipa::path(post, path = "/api/v1/runtime/acp-auth/start", operation_id = "acpAuth.start", request_body = StartAcpAuthRequest, responses(StudioApiErrors, (status = 200, body = AcpAuthCommandReply)))]
async fn start_acp_auth(
    State(state): State<AppState>,
    ApiJson(request): ApiJson<StartAcpAuthRequest>,
) -> Result<Json<AcpAuthCommandReply>, ApiError> {
    Ok(Json(
        state
            .runtime
            .start_acp_auth(request)
            .map_err(ApiError::from)?,
    ))
}

#[utoipa::path(post, path = "/api/v1/runtime/acp-auth/continue", operation_id = "acpAuth.continue", request_body = ContinueAcpAuthRequest, responses(StudioApiErrors, (status = 200, body = AcpAuthCommandReply)))]
async fn continue_acp_auth(
    State(state): State<AppState>,
    ApiJson(request): ApiJson<ContinueAcpAuthRequest>,
) -> Result<Json<AcpAuthCommandReply>, ApiError> {
    Ok(Json(
        state
            .runtime
            .continue_acp_auth(request)
            .map_err(ApiError::from)?,
    ))
}

#[utoipa::path(post, path = "/api/v1/runtime/acp-auth/cancel", operation_id = "acpAuth.cancel", request_body = CancelAcpAuthRequest, responses(StudioApiErrors, (status = 200, body = AcpAuthCommandReply)))]
async fn cancel_acp_auth(
    State(state): State<AppState>,
    ApiJson(request): ApiJson<CancelAcpAuthRequest>,
) -> Result<Json<AcpAuthCommandReply>, ApiError> {
    Ok(Json(
        state
            .runtime
            .cancel_acp_auth(request)
            .map_err(ApiError::from)?,
    ))
}

#[utoipa::path(get, path = "/api/v1/runtime/acp-install", operation_id = "acpInstall.read", responses(StudioApiErrors, (status = 200, body = AcpInstallSnapshot)))]
async fn read_acp_install(
    State(state): State<AppState>,
) -> Result<Json<AcpInstallSnapshot>, ApiError> {
    Ok(Json(state.runtime.read_acp_install_state()))
}

#[utoipa::path(post, path = "/api/v1/runtime/acp-install/start", operation_id = "acpInstall.start", request_body = StartAcpInstallRequest, responses(StudioApiErrors, (status = 200, body = AcpInstallCommandReply)))]
async fn start_acp_install(
    State(state): State<AppState>,
    ApiJson(request): ApiJson<StartAcpInstallRequest>,
) -> Result<Json<AcpInstallCommandReply>, ApiError> {
    Ok(Json(
        state
            .runtime
            .start_acp_install(request)
            .map_err(ApiError::from)?,
    ))
}

#[utoipa::path(post, path = "/api/v1/runtime/acp-install/cancel", operation_id = "acpInstall.cancel", request_body = CancelAcpInstallRequest, responses(StudioApiErrors, (status = 200, body = AcpInstallCommandReply)))]
async fn cancel_acp_install(
    State(state): State<AppState>,
    ApiJson(request): ApiJson<CancelAcpInstallRequest>,
) -> Result<Json<AcpInstallCommandReply>, ApiError> {
    Ok(Json(
        state
            .runtime
            .cancel_acp_install(request)
            .map_err(ApiError::from)?,
    ))
}

#[utoipa::path(post, path = "/api/v1/runtime/acp-install/check-update", operation_id = "acpInstall.checkUpdate", request_body = CheckAcpInstallUpdateRequest, responses(StudioApiErrors, (status = 200, body = AcpInstallCommandReply)))]
async fn check_acp_install_update(
    State(state): State<AppState>,
    ApiJson(request): ApiJson<CheckAcpInstallUpdateRequest>,
) -> Result<Json<AcpInstallCommandReply>, ApiError> {
    Ok(Json(
        state
            .runtime
            .check_acp_install_update(request)
            .map_err(ApiError::from)?,
    ))
}

#[utoipa::path(get, path = "/api/v1/acp/local-detection", operation_id = "acpLocalDetection.read", responses(StudioApiErrors, (status = 200, body = AcpLocalDetectionSnapshot)))]
async fn read_acp_local_detection(
    State(state): State<AppState>,
) -> Result<Json<AcpLocalDetectionSnapshot>, ApiError> {
    Ok(Json(state.runtime.read_acp_local_detection_state()))
}

#[utoipa::path(post, path = "/api/v1/acp/local-detection/start", operation_id = "acpLocalDetection.start", request_body = StartAcpLocalDetectionRequest, responses(StudioApiErrors, (status = 200, body = AcpLocalDetectionCommandReply)))]
async fn start_acp_local_detection(
    State(state): State<AppState>,
    ApiJson(request): ApiJson<StartAcpLocalDetectionRequest>,
) -> Result<Json<AcpLocalDetectionCommandReply>, ApiError> {
    Ok(Json(
        state
            .runtime
            .start_acp_local_detection(request)
            .map_err(ApiError::from)?,
    ))
}

#[utoipa::path(post, path = "/api/v1/acp/local-detection/cancel", operation_id = "acpLocalDetection.cancel", request_body = CancelAcpLocalDetectionRequest, responses(StudioApiErrors, (status = 200, body = AcpLocalDetectionCommandReply)))]
async fn cancel_acp_local_detection(
    State(state): State<AppState>,
    ApiJson(request): ApiJson<CancelAcpLocalDetectionRequest>,
) -> Result<Json<AcpLocalDetectionCommandReply>, ApiError> {
    Ok(Json(
        state
            .runtime
            .cancel_acp_local_detection(request)
            .map_err(ApiError::from)?,
    ))
}

#[utoipa::path(put, path = "/api/v1/threads/{thread_id}/model-route", operation_id = "thread.setModelRoute", params(("thread_id" = String, Path)), request_body = SetThreadModelRouteRequest, responses(StudioApiErrors, (status = 200, body = ThreadModelRouteCommandReply)))]
async fn set_thread_model_route(
    State(state): State<AppState>,
    Path(thread_id): Path<String>,
    ApiJson(request): ApiJson<SetThreadModelRouteRequest>,
) -> Result<impl IntoResponse, ApiError> {
    Ok(Json(
        state
            .runtime
            .save_thread_model_route(&thread_id, request)
            .await
            .map_err(ApiError::from)?,
    ))
}

#[utoipa::path(get, path = "/api/v1/runtime/account-usage", operation_id = "accountUsage.read", responses(StudioApiErrors, (status = 200)))]
async fn read_account_usage(State(state): State<AppState>) -> Result<impl IntoResponse, ApiError> {
    Ok(Json(
        state
            .runtime
            .read_account_domain(&AccountObservationTarget::Usage)?,
    ))
}

#[utoipa::path(post, path = "/api/v1/runtime/account-usage/{account_id}/check", operation_id = "accountUsage.check", params(("account_id" = String, Path)), responses(StudioApiErrors, (status = 200)))]
async fn check_account_usage(
    State(state): State<AppState>,
    Path(account_id): Path<String>,
) -> Result<impl IntoResponse, ApiError> {
    state.runtime.check_account_usage(&account_id).await?;
    Ok(Json(
        state
            .runtime
            .read_account_domain(&AccountObservationTarget::Usage)?,
    ))
}

#[utoipa::path(post, path = "/api/v1/runtime/persistence/retry", operation_id = "persistence.retry", responses(StudioApiErrors, (status = 200)))]
async fn retry_persistence(State(state): State<AppState>) -> Result<impl IntoResponse, ApiError> {
    Ok(Json(
        state
            .runtime
            .retry_persistence()
            .await
            .map_err(ApiError::from)?,
    ))
}

#[utoipa::path(post, path = "/api/v1/runtime/threads/{thread_id}/history/retry/{fault_generation}", operation_id = "persistence.retryThreadHistory", params(("thread_id" = String, Path), ("fault_generation" = u64, Path)), responses(StudioApiErrors, (status = 200)))]
async fn retry_thread_history(
    State(state): State<AppState>,
    Path((thread_id, fault_generation)): Path<(String, u64)>,
) -> Result<impl IntoResponse, ApiError> {
    Ok(Json(
        state
            .runtime
            .retry_thread_history(&thread_id, fault_generation)
            .await
            .map_err(ApiError::from)?,
    ))
}

/// 硬故障恢复后的显式继续；与“重试保存”分开，核验代数与水位后才解除准入闩。
#[utoipa::path(post, path = "/api/v1/runtime/threads/{thread_id}/history/resume/{fault_generation}", operation_id = "persistence.resumeThreadHistory", params(("thread_id" = String, Path), ("fault_generation" = u64, Path)), responses(StudioApiErrors, (status = 200)))]
async fn resume_thread_history(
    State(state): State<AppState>,
    Path((thread_id, fault_generation)): Path<(String, u64)>,
) -> Result<impl IntoResponse, ApiError> {
    Ok(Json(
        state
            .runtime
            .resume_thread_history(&thread_id, fault_generation)
            .await
            .map_err(ApiError::from)?,
    ))
}

/// 进程级持久化队列压力与逐 Thread 水位；纯读取，不触发写入、重试或恢复。
#[utoipa::path(get, path = "/api/v1/runtime/persistence/queue", operation_id = "persistence.readQueue", responses(StudioApiErrors, (status = 200)))]
async fn read_persistence_queue(
    State(state): State<AppState>,
) -> Result<impl IntoResponse, ApiError> {
    Ok(Json(state.runtime.persistence_queue_snapshot()))
}

#[utoipa::path(get, path = "/api/v1/runtime/projects/{workspace_id}/skills", operation_id = "skills.read", params(("workspace_id" = String, Path)), responses(StudioApiErrors, (status = 200, body = crate::skills_schema::SkillsStateSnapshotSchema)))]
async fn read_skills(
    State(state): State<AppState>,
    Path(workspace_id): Path<String>,
) -> Result<impl IntoResponse, ApiError> {
    Ok(Json(state.runtime.read_skills_state(&workspace_id).await))
}

#[utoipa::path(post, path = "/api/v1/runtime/projects/{workspace_id}/skills/discover", operation_id = "skills.discover", params(("workspace_id" = String, Path)), responses(StudioApiErrors, (status = 200, body = crate::skills_schema::SkillsStateSnapshotSchema)))]
async fn discover_skills(
    State(state): State<AppState>,
    Path(workspace_id): Path<String>,
) -> Result<impl IntoResponse, ApiError> {
    let snapshot = state
        .runtime
        .discover_skills(&workspace_id)
        .await
        .map_err(ApiError::from)?;
    Ok(Json(pl_studio_runtime::StudioSkillsStateSnapshot::from(
        snapshot,
    )))
}

#[utoipa::path(post, path = "/api/v1/runtime/projects/{workspace_id}/skills/search", operation_id = "skills.search", params(("workspace_id" = String, Path)), request_body = SearchSkillsRequest, responses(StudioApiErrors, (status = 200, body = crate::skills_schema::SkillSearchResultSchema)))]
async fn search_skills(
    State(state): State<AppState>,
    Path(workspace_id): Path<String>,
    ApiJson(request): ApiJson<SearchSkillsRequest>,
) -> Result<impl IntoResponse, ApiError> {
    Ok(Json(
        state
            .runtime
            .search_skills(&workspace_id, &request.query, request.limit.unwrap_or(50))
            .await
            .map_err(ApiError::from)?,
    ))
}

#[derive(Debug, serde::Deserialize, utoipa::IntoParams)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct McpScopeQuery {
    scope: String,
    ssh_alias: Option<String>,
}

fn parse_mcp_scope_query(query: &McpScopeQuery) -> Result<McpScope, ApiError> {
    let invalid =
        |message: &str| ApiError(pl_studio_runtime::StudioError::invalid_argument(message));
    match (query.scope.as_str(), query.ssh_alias.as_ref()) {
        ("host", None) => Ok(McpScope::Host),
        ("ssh", Some(ssh_alias)) if !ssh_alias.trim().is_empty() => Ok(McpScope::Ssh {
            ssh_alias: ssh_alias.clone(),
        }),
        _ => Err(invalid(
            "MCP scope query requires scope=host or scope=ssh&sshAlias=<alias>",
        )),
    }
}

#[utoipa::path(
    get,
    path = "/api/v1/mcp/catalog",
    operation_id = "mcp.readCatalog",
    params(
        ("scope" = String, Query, description = "host 或 ssh"),
        ("sshAlias" = Option<String>, Query, description = "scope=ssh 时的 SSH 服务器别名")
    ),
    responses(StudioApiErrors, (status = 200, body = McpCatalogSnapshot))
)]
async fn read_mcp_catalog(
    State(state): State<AppState>,
    ApiQuery(query): ApiQuery<McpScopeQuery>,
) -> Result<Json<McpCatalogSnapshot>, ApiError> {
    let scope = parse_mcp_scope_query(&query)?;
    Ok(Json(
        state
            .runtime
            .read_mcp_catalog(&scope)
            .map_err(ApiError::from)?,
    ))
}

#[utoipa::path(
    post,
    path = "/api/v1/mcp/catalog/reload",
    operation_id = "mcp.reloadCatalog",
    request_body = McpScope,
    responses(StudioApiErrors, (status = 200, body = McpCatalogSnapshot))
)]
async fn reload_mcp_catalog(
    State(state): State<AppState>,
    ApiJson(scope): ApiJson<McpScope>,
) -> Result<Json<McpCatalogSnapshot>, ApiError> {
    Ok(Json(
        state
            .runtime
            .reload_mcp_catalog(&scope)
            .await
            .map_err(ApiError::from)?,
    ))
}

#[utoipa::path(
    post,
    path = "/api/v1/mcp/documents/read",
    operation_id = "mcp.readDocument",
    request_body = McpDocumentRef,
    responses(StudioApiErrors, (status = 200, body = McpDocumentContent))
)]
async fn read_mcp_document(
    State(state): State<AppState>,
    ApiJson(document): ApiJson<McpDocumentRef>,
) -> Result<Json<McpDocumentContent>, ApiError> {
    Ok(Json(state.runtime.read_mcp_document(&document)?))
}

#[utoipa::path(
    post,
    path = "/api/v1/mcp/documents",
    operation_id = "mcp.createDocument",
    request_body = CreateMcpDocumentRequest,
    responses(StudioApiErrors, (status = 200, body = McpDocumentCommitReceipt))
)]
async fn create_mcp_document(
    State(state): State<AppState>,
    ApiJson(request): ApiJson<CreateMcpDocumentRequest>,
) -> Result<Json<McpDocumentCommitReceipt>, ApiError> {
    Ok(Json(state.runtime.create_mcp_document(&request).await?))
}

#[utoipa::path(
    put,
    path = "/api/v1/mcp/documents",
    operation_id = "mcp.updateDocument",
    request_body = UpdateMcpDocumentRequest,
    responses(StudioApiErrors, (status = 200, body = McpDocumentCommitReceipt))
)]
async fn update_mcp_document(
    State(state): State<AppState>,
    ApiJson(request): ApiJson<UpdateMcpDocumentRequest>,
) -> Result<Json<McpDocumentCommitReceipt>, ApiError> {
    Ok(Json(state.runtime.update_mcp_document(&request).await?))
}

#[utoipa::path(
    delete,
    path = "/api/v1/mcp/documents",
    operation_id = "mcp.deleteDocument",
    request_body = DeleteMcpDocumentRequest,
    responses(StudioApiErrors, (status = 200, body = McpDocumentCommitReceipt))
)]
async fn delete_mcp_document(
    State(state): State<AppState>,
    ApiJson(request): ApiJson<DeleteMcpDocumentRequest>,
) -> Result<Json<McpDocumentCommitReceipt>, ApiError> {
    Ok(Json(state.runtime.delete_mcp_document(&request).await?))
}

#[utoipa::path(
    get,
    path = "/api/v1/threads/{thread_id}/mcp",
    operation_id = "thread.readMcp",
    params(("thread_id" = String, Path)),
    responses(StudioApiErrors, (status = 200, body = ThreadMcpStateSnapshot))
)]
async fn read_thread_mcp(
    State(state): State<AppState>,
    Path(thread_id): Path<String>,
) -> Result<Json<ThreadMcpStateSnapshot>, ApiError> {
    Ok(Json(
        state
            .runtime
            .read_thread_mcp(&thread_id)
            .await
            .map_err(ApiError::from)?,
    ))
}

#[utoipa::path(
    post,
    path = "/api/v1/threads/{thread_id}/mcp/reconnect",
    operation_id = "thread.reconnectMcp",
    params(("thread_id" = String, Path)),
    request_body = ReconnectThreadMcpRequest,
    responses(StudioApiErrors, (status = 200, body = ThreadMcpStateSnapshot))
)]
async fn reconnect_thread_mcp(
    State(state): State<AppState>,
    Path(thread_id): Path<String>,
    ApiJson(request): ApiJson<ReconnectThreadMcpRequest>,
) -> Result<Json<ThreadMcpStateSnapshot>, ApiError> {
    if request.thread_id != thread_id {
        return Err(ApiError(StudioError::invalid_argument(
            "Thread MCP reconnect path ID must match request.threadId",
        )));
    }
    Ok(Json(
        state
            .runtime
            .reconnect_thread_mcp(request)
            .await
            .map_err(ApiError::from)?,
    ))
}

#[derive(serde::Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ThreadLspResetBody {
    binding_id: String,
    server_id: String,
}

#[derive(utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
#[expect(
    dead_code,
    reason = "OpenAPI response schema fields are consumed by utoipa"
)]
struct ThreadLspStateSchema {
    thread_id: String,
    revision: u64,
    binding_id: Option<String>,
    servers: Vec<ThreadLspServerSchema>,
}

#[derive(utoipa::ToSchema)]
#[serde(rename_all = "camelCase")]
#[expect(
    dead_code,
    reason = "OpenAPI response schema fields are consumed by utoipa"
)]
struct ThreadLspServerSchema {
    id: String,
    configuration_path: Option<String>,
    phase: String,
    display_name: String,
    extensions: Vec<String>,
    language_ids: Vec<String>,
    #[schema(value_type = Object)]
    state: serde_json::Value,
}

#[utoipa::path(
    get,
    path = "/api/v1/threads/{thread_id}/lsp",
    operation_id = "thread.readLspState",
    params(("thread_id" = String, Path)),
    responses(StudioApiErrors, (status = 200, body = ThreadLspStateSchema))
)]
async fn read_thread_lsp_state(
    State(state): State<AppState>,
    Path(thread_id): Path<String>,
) -> Result<Json<pl_studio_runtime::StudioThreadLspStateSnapshot>, ApiError> {
    Ok(Json(state.runtime.read_thread_lsp_state(&thread_id).await?))
}

#[utoipa::path(
    post,
    path = "/api/v1/threads/{thread_id}/lsp/reset",
    operation_id = "thread.resetLspServer",
    params(("thread_id" = String, Path)),
    request_body = ThreadLspResetBody,
    responses(StudioApiErrors, (status = 200, body = ThreadLspStateSchema))
)]
async fn reset_thread_lsp_server(
    State(state): State<AppState>,
    Path(thread_id): Path<String>,
    ApiJson(body): ApiJson<ThreadLspResetBody>,
) -> Result<Json<pl_studio_runtime::StudioThreadLspStateSnapshot>, ApiError> {
    Ok(Json(
        state
            .runtime
            .reset_thread_lsp_server(ThreadLspResetRequest {
                thread_id,
                binding_id: body.binding_id,
                server_id: body.server_id,
            })
            .await?,
    ))
}

#[utoipa::path(get, path = "/api/v1/runtime/lsp", operation_id = "lsp.read", responses(StudioApiErrors, (status = 200)))]
async fn read_lsp(State(state): State<AppState>) -> Result<impl IntoResponse, ApiError> {
    Ok(Json(state.runtime.read_lsp_state().await))
}

#[utoipa::path(post, path = "/api/v1/runtime/projects/{workspace_id}/lsp/probe", operation_id = "lsp.probe", params(("workspace_id" = String, Path)), responses(StudioApiErrors, (status = 200)))]
async fn probe_lsp(
    State(state): State<AppState>,
    Path(workspace_id): Path<String>,
) -> Result<impl IntoResponse, ApiError> {
    state
        .runtime
        .probe_lsp_server(&workspace_id)
        .await
        .map_err(ApiError::from)?;
    Ok(Json(state.runtime.read_lsp_state().await))
}

#[utoipa::path(post, path = "/api/v1/runtime/lsp/reset", operation_id = "lsp.reset", request_body = LspResetRequest, responses(StudioApiErrors, (status = 200)))]
async fn reset_lsp(
    State(state): State<AppState>,
    ApiJson(request): ApiJson<LspResetRequest>,
) -> Result<impl IntoResponse, ApiError> {
    state
        .runtime
        .reset_lsp_request(request)
        .await
        .map_err(ApiError::from)?;
    Ok(Json(state.runtime.read_lsp_state().await))
}

#[utoipa::path(get, path = "/api/v1/runtime/update", operation_id = "update.read", responses(StudioApiErrors, (status = 200)))]
async fn read_update(State(state): State<AppState>) -> Result<impl IntoResponse, ApiError> {
    Ok(Json(state.runtime.read_update_state().await))
}

#[utoipa::path(post, path = "/api/v1/runtime/update/check", operation_id = "update.check", responses(StudioApiErrors, (status = 200)))]
async fn check_update(State(state): State<AppState>) -> Result<impl IntoResponse, ApiError> {
    Ok(Json(
        state
            .runtime
            .check_studio_update(&pl_studio_update::StudioUpdateCancellation::new())
            .await
            .map_err(ApiError::from)?,
    ))
}

fn parse_mode(mode: &str) -> Result<ThreadModeId, ApiError> {
    ThreadModeId::new(mode.trim()).map_err(|_| {
        ApiError(StudioError::invalid_argument(format!(
            "unsupported Thread mode: {}",
            mode.trim()
        )))
    })
}

#[utoipa::path(get, path = "/api/v1/runtime/recovery", operation_id = "recovery.read", responses(StudioApiErrors, (status = 200)))]
async fn read_recovery(State(state): State<AppState>) -> Result<impl IntoResponse, ApiError> {
    Ok(Json(state.runtime.read_recovery_state()))
}

#[utoipa::path(post, path = "/api/v1/runtime/recovery/retry", operation_id = "recovery.retry", responses(StudioApiErrors, (status = 200)))]
async fn retry_recovery(State(state): State<AppState>) -> Result<impl IntoResponse, ApiError> {
    Ok(Json(
        state
            .runtime
            .retry_recovery()
            .await
            .map_err(ApiError::from)?,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::{Body, to_bytes};
    use axum::http::Request;
    use pl_studio_runtime::{AcpProvider, StudioErrorCode};

    async fn extract<T: serde::de::DeserializeOwned>(
        body: serde_json::Value,
    ) -> Result<T, ApiError> {
        let request = Request::builder()
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(body.to_string()))
            .unwrap();
        ApiJson::<T>::from_request(request, &())
            .await
            .map(|ApiJson(value)| value)
    }

    #[tokio::test]
    async fn billing_policy_http_intent_distinguishes_missing_null_and_unknown() {
        use pl_studio_runtime::BillingPolicy;
        use serde_json::json;

        let mut request = json!({"operationId": "billing", "accountId": "account-a"});
        assert!(
            extract::<SetAccountBillingPolicyRequest>(request.clone())
                .await
                .is_err()
        );
        request["billingPolicy"] = json!({"kind": "unknown"});
        let set = extract::<SetAccountBillingPolicyRequest>(request.clone())
            .await
            .unwrap_or_else(|error| panic!("{:?}", error.0));
        assert_eq!(set.billing_policy.value(), Some(BillingPolicy::Unknown));
        request["billingPolicy"] = serde_json::Value::Null;
        let clear = extract::<SetAccountBillingPolicyRequest>(request)
            .await
            .unwrap_or_else(|error| panic!("{:?}", error.0));
        assert_eq!(clear.billing_policy.value(), None);
    }

    #[tokio::test]
    async fn billing_policy_clear_restores_runtime_inference() -> anyhow::Result<()> {
        use anyhow::Context as _;
        use pl_studio_runtime::{
            BillingPolicy, StudioHostKind, StudioRuntime, StudioRuntimeOptions,
        };
        use tower::ServiceExt;

        let home = tempfile::tempdir()?;
        let runtime = StudioRuntime::initialize(StudioRuntimeOptions {
            host: StudioHostKind::Test,
            ..StudioRuntimeOptions::http_server(Some(home.path().to_path_buf()))
        })
        .await?;
        let result: anyhow::Result<()> = async {
            let account = runtime
                .read_settings()?
                .config
                .settings
                .accounts
                .into_iter()
                .next()
                .context("the test runtime needs its bundled account")?;
            assert!(account.billing_policy_override.is_none());
            assert_ne!(account.inferred_billing_policy, BillingPolicy::Unknown);
            let (router, _) = api_router()
                .with_state(AppState::new(
                    runtime.clone(),
                    tokio_util::sync::CancellationToken::new(),
                ))
                .split_for_parts();
            for (operation, policy, expected_override) in [
                (
                    "override",
                    serde_json::json!({"kind": "unknown"}),
                    Some(BillingPolicy::Unknown),
                ),
                ("restore", serde_json::Value::Null, None),
            ] {
                let response = router
                    .clone()
                    .oneshot(
                        Request::builder()
                            .method("PUT")
                            .uri("/api/v1/settings/account-billing-policy")
                            .header(header::CONTENT_TYPE, "application/json")
                            .body(Body::from(
                                serde_json::json!({
                                    "operationId": operation,
                                    "accountId": account.account_id,
                                    "billingPolicy": policy,
                                })
                                .to_string(),
                            ))?,
                    )
                    .await?;
                let status = response.status();
                let bytes = to_bytes(response.into_body(), 2_097_152).await?;
                assert_eq!(
                    status,
                    StatusCode::OK,
                    "{}",
                    String::from_utf8_lossy(&bytes)
                );
                let reply: SettingsCommandReply = serde_json::from_slice(&bytes)?;
                let saved = reply
                    .snapshot
                    .config
                    .settings
                    .accounts
                    .into_iter()
                    .find(|item| item.account_id == account.account_id)
                    .context("missing saved account")?;
                assert_eq!(
                    saved.inferred_billing_policy,
                    account.inferred_billing_policy
                );
                assert_eq!(
                    saved.billing_policy,
                    expected_override
                        .clone()
                        .unwrap_or_else(|| account.inferred_billing_policy.clone())
                );
                assert_eq!(saved.billing_policy_override, expected_override);
            }
            Ok(())
        }
        .await;
        let shutdown = runtime.shutdown_runtime().await;
        result?;
        shutdown?;
        Ok(())
    }

    #[tokio::test]
    async fn acp_account_http_input_preserves_sources_launch_literals_and_document_cas() {
        let request = extract::<UpdateAcpAccountRequest>(serde_json::json!({
            "operationId": "save-op",
            "expectedDocumentRevision": 19,
            "account": {
                "accountId": "custom-agent",
                "name": "Custom",
                "template": null,
                "command": "/a path/agent",
                "args": ["two words", "$(literal)", ""],
                "env": {"KEY": " raw value "},
                "enabled": false
            }
        }))
        .await
        .unwrap_or_else(|_| panic!("valid generic account rejected"));
        assert_eq!(request.operation_id, "save-op");
        assert_eq!(request.expected_document_revision, Some(19));
        assert_eq!(request.account.template, None);
        assert_eq!(request.account.command.as_deref(), Some("/a path/agent"));
        assert_eq!(
            request.account.args,
            Some(vec!["two words".into(), "$(literal)".into(), "".into()])
        );
        assert_eq!(request.account.env["KEY"], " raw value ");
        assert!(!request.account.enabled);

        let managed = extract::<UpdateAcpAccountRequest>(serde_json::json!({
            "operationId": "create-op",
            "expectedDocumentRevision": null,
            "account": {
                "accountId": "managed",
                "name": "Managed",
                "template": "antigravity"
            }
        }))
        .await
        .unwrap_or_else(|_| panic!("valid managed account rejected"));
        assert_eq!(managed.expected_document_revision, None);
        assert_eq!(managed.account.template, Some(AcpProvider::Antigravity));
        assert_eq!(managed.account.command, None);
        assert_eq!(managed.account.args, None);

        let remove = extract::<RemoveAcpAccountRequest>(serde_json::json!({
            "operationId": "remove-op",
            "accountId": "custom-agent",
            "expectedDocumentRevision": 19
        }))
        .await
        .unwrap_or_else(|_| panic!("valid removal rejected"));
        assert_eq!(remove.account_id, "custom-agent");
        assert_eq!(remove.expected_document_revision, 19);
    }

    #[tokio::test]
    async fn acp_detection_http_input_keeps_cancel_target_and_safe_error_envelope() {
        let target = extract::<AccountObservationTarget>(serde_json::json!({
            "kind": "acpLocalDetection"
        }))
        .await
        .unwrap_or_else(|_| panic!("valid detection observation rejected"));
        assert_eq!(target, AccountObservationTarget::AcpLocalDetection);

        let cancel = extract::<CancelAcpLocalDetectionRequest>(serde_json::json!({
            "operationId": "cancel-op",
            "targetOperationId": "target-op"
        }))
        .await
        .unwrap_or_else(|_| panic!("valid cancel rejected"));
        assert_eq!(cancel.operation_id, "cancel-op");
        assert_eq!(cancel.target_operation_id, "target-op");

        let error = match extract::<CancelAcpLocalDetectionRequest>(serde_json::json!({
            "operationId": "cancel-op",
            "targetOperationId": "target-op",
            "rawPayload": "not-for-error-output"
        }))
        .await
        {
            Err(error) => error,
            Ok(_) => panic!("unknown request field accepted"),
        };
        let response = error.into_response();
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        let correlation_id = response.headers()["x-correlation-id"].clone();
        let body = to_bytes(response.into_body(), 4096).await.unwrap();
        let error: StudioError = serde_json::from_slice(&body).unwrap();
        assert_eq!(error.code, StudioErrorCode::InvalidArgument);
        assert_eq!(error.message, "invalid JSON request body");
        assert_eq!(error.correlation_id, correlation_id.to_str().unwrap());
        assert!(!String::from_utf8_lossy(&body).contains("not-for-error-output"));
    }
}
