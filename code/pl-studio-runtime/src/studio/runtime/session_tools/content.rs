//! Thread-tool reads over unified ConversationFeed and immutable History ports.

use super::{SessionReadOwner, acp, output};
use crate::timeline::ConversationFeed;
use crate::{ChatScope, ContentRange, ReadDemand};
use anyhow::{Context, Result, ensure};
use base64::Engine;
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};
use tokio::sync::{Mutex, OwnedSemaphorePermit, RwLock, Semaphore};
use tokio_util::sync::CancellationToken;

mod acp_history;

const MAX_READ_SCOPES: usize = 16;

pub(super) struct ReadOwners {
    readers: Mutex<BTreeMap<String, Arc<ReadResource>>>,
    permits: Arc<Semaphore>,
    stopping: CancellationToken,
    opens: RwLock<()>,
}

struct ReadResource {
    feed: ConversationFeed,
    history: crate::history::HistoryReader,
    cancel: CancellationToken,
    closing: AtomicBool,
    _permit: OwnedSemaphorePermit,
}

impl ReadResource {
    fn request_close(&self) {
        self.closing.store(true, Ordering::Release);
        self.cancel.cancel();
        self.feed.request_close();
        self.history.request_close();
    }

    async fn close(&self) -> Result<()> {
        self.request_close();
        tokio::join!(self.feed.close(), self.history.close());
        Ok(())
    }
}

impl Default for ReadOwners {
    fn default() -> Self {
        Self {
            readers: Mutex::new(BTreeMap::new()),
            permits: Arc::new(Semaphore::new(MAX_READ_SCOPES)),
            stopping: CancellationToken::new(),
            opens: RwLock::new(()),
        }
    }
}

fn stale_scope() -> anyhow::Error {
    crate::StudioError::new(
        crate::StudioErrorCode::StaleRevision,
        "Tool read scope is unknown or retired",
        false,
    )
    .with_reason(
        crate::StudioErrorReason::StaleReadScope,
        serde_json::Value::Null,
    )
    .into()
}

fn search_cancelled() -> anyhow::Error {
    anyhow::anyhow!("search cancelled")
}

fn operation_and_cleanup<T>(operation: Result<T>, cleanup: Result<()>) -> Result<T> {
    match (operation, cleanup) {
        (Err(error), Err(cleanup)) => Err(error.context(format!(
            "read scope cleanup failed; original owner retains retry responsibility: {cleanup:#}"
        ))),
        (Err(error), Ok(())) => Err(error),
        (Ok(_), Err(error)) => Err(error),
        (Ok(value), Ok(())) => Ok(value),
    }
}

async fn search_read<T, E: Into<anyhow::Error>>(
    cancel: &CancellationToken,
    read: impl std::future::Future<Output = std::result::Result<T, E>>,
) -> Result<T> {
    tokio::select! { biased;
        _=cancel.cancelled()=>Err(search_cancelled()),
        result=read=>result.map_err(Into::into),
    }
}

impl ReadOwners {
    async fn open(
        &self,
        product: &SessionReadOwner,
        session: &str,
        demand: ReadDemand,
    ) -> Result<(String, Arc<ReadResource>)> {
        let _open = tokio::select! { biased;
            _=self.stopping.cancelled()=>return Err(stale_scope()),
            open=self.opens.read()=>open
        };
        ensure!(!self.stopping.is_cancelled(), stale_scope());
        let permit = self.permits.clone().try_acquire_owned().map_err(|_| {
            pl_studio_session::chat::ChatError::Overloaded(
                "close an existing tool read scope before opening another".into(),
            )
        })?;
        let feed = tokio::select! { biased;
            _=self.stopping.cancelled()=>return Err(stale_scope()),
            result=product.open_conversation_feed(session, demand.max_items)=>result?
        };
        let history_result = tokio::select! { biased;
            _=self.stopping.cancelled()=>return Err(stale_scope()),
            result=product.domain.open_history_reader(session, crate::history::HISTORY_PROTOCOL_VERSION)=>result
        };
        let history = match history_result {
            Ok(history) => history,
            Err(error) => {
                feed.close().await;
                return Err(error);
            }
        };
        let resource = Arc::new(ReadResource {
            feed: feed.clone(),
            history: history.clone(),
            cancel: feed.cancellation_token(),
            closing: AtomicBool::new(false),
            _permit: permit,
        });
        let id = crate::studio::new_id("read");
        self.readers
            .lock()
            .await
            .insert(id.clone(), resource.clone());
        Ok((id, resource))
    }

    async fn get(&self, id: &str, session: &str) -> Result<Arc<ReadResource>> {
        if self.stopping.is_cancelled() {
            return Err(stale_scope());
        }
        let resource = self
            .readers
            .lock()
            .await
            .get(id)
            .cloned()
            .ok_or_else(stale_scope)?;
        ensure!(
            !resource.closing.load(Ordering::Acquire) && resource.feed.thread_id() == session,
            stale_scope()
        );
        Ok(resource)
    }

    async fn close(&self, id: &str) -> Result<()> {
        let resource = self
            .readers
            .lock()
            .await
            .get(id)
            .cloned()
            .ok_or_else(stale_scope)?;
        resource.close().await?;
        let mut readers = self.readers.lock().await;
        if readers
            .get(id)
            .is_some_and(|current| Arc::ptr_eq(current, &resource))
        {
            readers.remove(id);
        }
        Ok(())
    }

    async fn close_target(&self, id: &str, session: &str) -> Result<()> {
        let resource = self.get(id, session).await?;
        ensure!(resource.feed.thread_id() == session, stale_scope());
        self.close(id).await
    }

    pub(super) async fn close_all(&self) -> Result<()> {
        self.stopping.cancel();
        let _opens = self.opens.write().await;
        let resources = self
            .readers
            .lock()
            .await
            .iter()
            .map(|(id, resource)| (id.clone(), resource.clone()))
            .collect::<Vec<_>>();
        for (_, resource) in &resources {
            resource.request_close();
        }
        let mut failure = None;
        for (id, _) in resources {
            if let Err(error) = self.close(&id).await
                && failure.is_none()
            {
                failure = Some(error);
            }
        }
        match failure {
            Some(error) => Err(error),
            None => Ok(()),
        }
    }
}

#[derive(Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct ReadInput {
    session_id: String,
    scope: Option<ChatScope>,
    read_scope: Option<String>,
    before: Option<String>,
    #[schemars(with = "Option<serde_json::Value>")]
    demand: Option<ReadDemand>,
    item_id: Option<String>,
    continuation: Option<String>,
    resource_id: Option<String>,
    #[schemars(with = "Option<serde_json::Value>")]
    range: Option<ContentRange>,
    #[serde(default)]
    read_business_refs: bool,
    #[serde(default)]
    close_read_scope: bool,
}

pub(super) fn read_schema() -> serde_json::Value {
    let mut schema = pl_agent_tool::typed::input_schema_for::<ReadInput>();
    schema["properties"]["demand"] = serde_json::json!({"anyOf":[{"type":"object","required":["maxItems","maxBytes"],"additionalProperties":false,"properties":{
        "maxItems":{"type":"integer","minimum":1,"maximum":100},
        "maxBytes":{"type":"integer","minimum":1,"maximum":crate::CHAT_BATCH_MAX_BYTES}}},{"type":"null"}]});
    schema["properties"]["resourceId"]["description"] =
        serde_json::json!("Copy resourceId from a visible history event.");
    schema["properties"]["scope"]["description"] = serde_json::json!(
        "History original scope for a new read. Existing readScope continues the same immutable cut."
    );
    schema["properties"]["readBusinessRefs"]["description"] = serde_json::json!(
        "Read the current Plan and interaction snapshots; no history or demand is required."
    );
    schema
}

pub(super) fn encode(value: &impl Serialize) -> Result<String> {
    Ok(base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(serde_json::to_vec(value)?))
}

pub(super) fn decode<T: serde::de::DeserializeOwned>(token: &str) -> Result<T> {
    ensure!(token.len() <= 16 * 1024, "tool continuation is too large");
    Ok(serde_json::from_slice(
        &base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(token)?,
    )?)
}

fn demand(limit: u32) -> Result<ReadDemand> {
    ensure!(
        (1..=100).contains(&limit),
        "limit must be between 1 and 100"
    );
    Ok(ReadDemand {
        max_items: limit,
        max_bytes: 128 * 1024,
    })
}

pub(super) async fn get(
    product: &SessionReadOwner,
    owners: &ReadOwners,
    session: &str,
) -> Result<any_agent::tool::ToolOutput> {
    if let Some(row) = acp::directory_row(product, session)?.filter(acp::is_acp) {
        acp::check_read(product, &row)?;
        let resident = acp::resident(product, &row)?;
        let snapshot = match &resident {
            Some(resident) => Some(resident.snapshot(product).await?),
            None => None,
        };
        let mut pending = Vec::new();
        let mut recent = Vec::new();
        let mut status = row.projected_status();
        if let (Some(resident), Some(snapshot)) = (&resident, &snapshot) {
            pending = acp::pending_summary(product, resident, snapshot)?;
            if snapshot.ready && !snapshot.closing {
                recent = acp_history::recent(product, resident)?;
            }
            status = Some(resident.status(snapshot, !pending.is_empty())?);
        }
        let workflow = snapshot
            .as_ref()
            .and_then(|snapshot| snapshot.workflow_state.as_ref());
        let model_route = match (&row.backend, snapshot.as_ref()) {
            (crate::AgentBackend::Acp { reference }, Some(snapshot)) => snapshot
                .info_snapshot
                .as_ref()
                .and_then(|info| {
                    info.active_config
                        .iter()
                        .find(|option| option.category.as_deref() == Some("model"))
                })
                .map(|option| {
                    serde_json::json!({
                        "accountId": reference.account_id,
                        "modelId": option.value_id,
                        "available": snapshot.ready && !snapshot.closing,
                    })
                }),
            _ => None,
        };
        return output(&serde_json::json!({
            "readScope": null,
            "directory": row,
            "current": {
                "threadId": row.thread_id,
                "status": status,
                "title": row.title,
                "mode": workflow.and_then(|workflow| workflow.mode_id.as_ref()).or(row.mode.as_ref()),
                "workflow": workflow.and_then(|workflow| workflow.run.as_ref()),
                "plan": workflow.and_then(|workflow| workflow.plan.as_ref()).map(plan_summary),
                "modelRoute": model_route,
                "interactions": pending,
                "pendingInteractionCount": pending.len(),
                "executionPresent": resident.is_some(),
            },
            "pending": pending,
            "recentMessages": recent,
            "pendingHasMore": pending.is_empty() && status == Some(crate::ThreadStatus::WaitingInteraction),
            "availability": resident.is_none().then_some(COLD_HISTORY),
        }));
    }
    let (id, resource) = owners.open(product, session, demand(16)?).await?;
    let result = (|| {
        let meta = resource.feed.session_meta_snapshot();
        let pending = meta
            .interactions
            .iter()
            .map(super::pending_summary)
            .collect::<Vec<_>>();
        let mut current = serde_json::to_value(&meta)?;
        current["interactions"] = serde_json::json!(pending);
        if let Some(plan) = &meta.plan {
            current["plan"] = plan_summary(plan);
        }
        output(&serde_json::json!({
            "readScope": id,
            "current": current,
            "pending": pending,
            "pendingHasMore": false,
        }))
    })();
    operation_and_cleanup(result, owners.close(&id).await)
}

fn plan_summary(plan: &crate::plan_tool::AgentSessionPlanRuntimeSnapshot) -> serde_json::Value {
    serde_json::json!({
        "revision": plan.revision,
        "state": plan.state,
        "updatedAt": plan.updated_at,
        "document": plan.document.as_ref().map(|document| serde_json::json!({
            "version": document.version,
            "contentHash": document.content_hash,
        })),
    })
}

#[derive(Clone, Copy, Serialize)]
#[serde(rename_all = "camelCase")]
struct HistoryAvailability {
    code: &'static str,
    message: &'static str,
}

const COLD_HISTORY: HistoryAvailability = HistoryAvailability {
    code: "sessionNotOpen",
    message: "History is held by the session's external service. Reopen the session to restore available history.",
};
const INCOMPLETE_ACP_HISTORY: HistoryAvailability = HistoryAvailability {
    code: "historyIncomplete",
    message: "The external service resumed this session without replaying its earlier history.",
};

pub(super) async fn read(
    product: &SessionReadOwner,
    owners: &ReadOwners,
    args: ReadInput,
) -> Result<any_agent::tool::ToolOutput> {
    if args.close_read_scope {
        let id = args
            .read_scope
            .context("readScope is required with closeReadScope")?;
        if let Some(row) = acp::directory_row(product, &args.session_id)?.filter(acp::is_acp) {
            acp::check_read(product, &row)?;
            acp_history::close_scope(&row.thread_id, &id)?;
        } else {
            owners.close_target(&id, &args.session_id).await?;
        }
        return output(&serde_json::json!({"readScope":id,"closed":true}));
    }
    let page_demand = args.demand.unwrap_or(ReadDemand {
        max_items: 1,
        max_bytes: 64 * 1024,
    });
    page_demand.validate(1)?;
    ensure!(
        page_demand.max_items <= 100,
        "limit must be between 1 and 100"
    );
    if let Some(row) = acp::directory_row(product, &args.session_id)?.filter(acp::is_acp) {
        acp::check_read(product, &row)?;
        if let Some(resource_id) = &args.resource_id {
            let range = args
                .range
                .context("range is required for a resource read")?;
            let window = product
                .read_resource_window(&row.thread_id, resource_id, range.offset, range.max_bytes)
                .await?;
            return output(&serde_json::json!({"readScope": args.read_scope, "window": window}));
        }
        let Some(resident) = acp::resident(product, &row)? else {
            return output(&serde_json::json!({
                "readScope": null, "historyPage": null, "availability": COLD_HISTORY,
            }));
        };
        if args.read_business_refs {
            let snapshot = resident.snapshot(product).await?;
            let pending = acp::pending_summary(product, &resident, &snapshot)?;
            let plan = snapshot.workflow_state.and_then(|workflow| workflow.plan);
            return output(&serde_json::json!({
                "readScope": null,
                "businessRefs": { "plan": plan.as_ref().map(plan_summary), "interactions": pending },
                "currentRevision": plan.map(|plan| plan.revision),
            }));
        }
        return acp_history::read(product, &resident, args, page_demand);
    }
    let (id, resource, created) = if let Some(id) = args.read_scope.clone() {
        (id.clone(), owners.get(&id, &args.session_id).await?, false)
    } else {
        ensure!(
            args.scope.is_some()
                || args.read_business_refs
                || args.resource_id.is_some()
                || args.item_id.is_some(),
            "scope is required when opening a history read"
        );
        let (id, resource) = owners.open(product, &args.session_id, page_demand).await?;
        (id, resource, true)
    };
    let result = async {
        if args.read_business_refs {
            let meta = resource.feed.session_meta_snapshot();
            return output(&serde_json::json!({
                "readScope": id,
                "businessRefs": { "plan": meta.plan, "interactions": meta.interactions },
                "currentRevision": meta.revision,
            }));
        }
        if let Some(resource_id) = args.resource_id {
            let range = args
                .range
                .context("range is required for a resource read")?;
            let window = resource
                .feed
                .read_resource_window(&resource_id, range.offset, range.max_bytes)
                .await?;
            return output(&serde_json::json!({"readScope": id, "window": window}));
        }
        if let Some(item_id) = args.item_id {
            ensure!(
                args.continuation.is_none(),
                "an event has no further content pages"
            );
            let event = resource
                .history
                .read_event(
                    item_id,
                    crate::history::HistoryDemand {
                        max_rows: 1,
                        max_bytes: 1024 * 1024,
                    },
                )
                .await?;
            return output(&serde_json::json!({"readScope": id, "event": event}));
        }
        let scope = args.scope.unwrap_or(ChatScope::conversation(None));
        let page = resource
            .history
            .events_page(
                crate::history::HistoryEventsQuery::Originals { scope },
                None,
                args.before,
                crate::history::HistoryDemand {
                    max_rows: page_demand.max_items,
                    max_bytes: page_demand.max_bytes,
                },
            )
            .await?;
        output(&serde_json::json!({"readScope":id,"historyPage":page}))
    }
    .await;
    if result.is_err() && created {
        return operation_and_cleanup(result, owners.close(&id).await);
    }
    result
}

#[derive(Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct SearchInput {
    query: String,
    #[serde(
        default,
        deserialize_with = "pl_agent_tool::typed::deserialize_present"
    )]
    #[schemars(with = "String")]
    workspace_id: Option<String>,
    #[serde(
        default,
        deserialize_with = "pl_agent_tool::typed::deserialize_present"
    )]
    #[schemars(with = "String")]
    session_id: Option<String>,
    #[serde(default)]
    archived: bool,
    #[serde(
        default,
        deserialize_with = "pl_agent_tool::typed::deserialize_present"
    )]
    #[schemars(with = "String")]
    cursor: Option<String>,
}

#[derive(Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Cursor {
    fingerprint: String,
    directory_cursor: Option<String>,
    directory_done: bool,
    session_id: Option<String>,
    history: Option<SearchHistoryBoundary>,
    #[serde(default)]
    acp: Option<AcpSearchBoundary>,
    #[serde(default)]
    coverage_incomplete: bool,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct SearchHistoryBoundary {
    database_id: String,
    through: u64,
    before: u64,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Match {
    session_id: String,
    event_id: String,
    snippet: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct SearchPage {
    matches: Vec<Match>,
    #[serde(skip_serializing_if = "Option::is_none")]
    cursor: Option<String>,
    complete: bool,
    coverage_complete: bool,
    unscanned_sessions: Vec<UnscannedSession>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct UnscannedSession {
    session_id: String,
    availability: HistoryAvailability,
}

pub(super) async fn search(
    product: &SessionReadOwner,
    args: SearchInput,
    cancel: &CancellationToken,
) -> Result<any_agent::tool::ToolOutput> {
    ensure!(
        !args.query.trim().is_empty() && args.query.chars().count() <= 200,
        "query must contain 1 to 200 characters"
    );
    let fingerprint = crate::canonical_content_hash(&serde_json::to_vec(&(
        &args.query,
        &args.workspace_id,
        &args.session_id,
        args.archived,
    ))?);
    let mut cursor = match args.cursor {
        Some(token) => {
            let cursor: Cursor = decode(&token)?;
            ensure!(
                cursor.fingerprint == fingerprint,
                "search cursor belongs to another query"
            );
            cursor
        }
        None => Cursor {
            fingerprint,
            directory_done: args.session_id.is_some(),
            session_id: args.session_id,
            ..Default::default()
        },
    };
    let needle = args.query.to_lowercase();
    let mut matches = Vec::new();
    let mut unscanned_sessions = Vec::new();
    for _ in 0..32 {
        ensure!(!cancel.is_cancelled(), "search cancelled");
        if cursor.session_id.is_none() {
            if cursor.directory_done {
                break;
            }
            let page = search_read(
                cancel,
                product.query_threads(
                    &crate::ThreadDirectoryQuery {
                        workspace_id: args.workspace_id.clone(),
                        archived: args.archived,
                        ..Default::default()
                    },
                    cursor.directory_cursor.as_deref(),
                    1,
                ),
            )
            .await?;
            let directory = page
                .state
                .value()
                .context("session directory is unavailable")?;
            cursor.directory_cursor = directory.next_cursor.clone();
            cursor.directory_done = directory.next_cursor.is_none();
            cursor.session_id = directory.rows.first().map(|row| row.thread_id.clone());
            if cursor.session_id.is_none() {
                continue;
            }
        }
        let session = cursor
            .session_id
            .clone()
            .context("search session missing")?;
        if let Some(row) = acp::directory_row(product, &session)?.filter(acp::is_acp) {
            acp::check_read(product, &row)?;
            ensure!(cursor.history.is_none(), "search history owner changed");
            let Some(resident) = acp::resident(product, &row)? else {
                unscanned_sessions.push(UnscannedSession {
                    session_id: session,
                    availability: COLD_HISTORY,
                });
                cursor.coverage_incomplete = true;
                cursor.session_id = None;
                cursor.acp = None;
                continue;
            };
            let boundary = match cursor.acp.take() {
                Some(boundary) => boundary,
                None => {
                    let page = product
                        .acp_history_page(&resident.target, None, None, 1)
                        .map_err(acp::business_error)?;
                    if product
                        .acp_history_replay_incomplete(&resident.target)
                        .await
                        .map_err(acp::business_error)?
                    {
                        unscanned_sessions.push(UnscannedSession {
                            session_id: session.clone(),
                            availability: INCOMPLETE_ACP_HISTORY,
                        });
                        cursor.coverage_incomplete = true;
                    }
                    let Some(head) = page.entries.first() else {
                        cursor.session_id = None;
                        continue;
                    };
                    AcpSearchBoundary {
                        cut: acp_history::Cut::new(
                            &resident,
                            page.cut,
                            ChatScope::conversation(None),
                        ),
                        index: head.index,
                        offset: 0,
                        tail: String::new(),
                    }
                }
            };
            let (next, hit) = boundary.scan(product, &resident, &session, &needle)?;
            cursor.acp = next;
            matches.extend(hit);
            if cursor.acp.is_none() {
                cursor.session_id = None;
            }
            if matches.len() >= 10 {
                break;
            }
            continue;
        }
        ensure!(cursor.acp.is_none(), "search history owner changed");
        let reader = search_read(
            cancel,
            product
                .domain
                .open_history_reader(&session, crate::history::HISTORY_PROTOCOL_VERSION),
        )
        .await?;
        let observed = async {
            // Public History tokens are scoped to one reader. This tool reopens readers
            // between pages, so pass the existing internal, database-qualified window.
            let boundary = cursor.history.as_ref();
            ensure!(
                boundary.is_none_or(|page| page.database_id == reader.database_id()),
                "search cursor belongs to another history database"
            );
            let (through, mut rows, more) = search_read(
                cancel,
                reader.events_window(
                    crate::history::HistoryEventsQuery::TextOriginals,
                    boundary.map(|page| page.through),
                    boundary.map(|page| page.before),
                    false,
                    crate::history::HistoryDemand {
                        max_rows: 1,
                        max_bytes: 1024 * 1024,
                    },
                ),
            )
            .await?;
            let mut next = None;
            if let Some(detail) = rows.pop() {
                if let Some(text) = search_read(
                    cancel,
                    search_text(&product.session_resources(&session)?, &detail),
                )
                .await?
                    && let Some(snippet) = matched_snippet(&text, &needle)
                {
                    matches.push(Match {
                        session_id: session.clone(),
                        event_id: detail.event_id,
                        snippet,
                    });
                }
                if more {
                    next = Some(SearchHistoryBoundary {
                        database_id: reader.database_id().to_owned(),
                        through,
                        before: detail.seq,
                    });
                }
            }
            Ok::<_, anyhow::Error>(next)
        }
        .await;
        reader.close().await;
        cursor.history = observed?;
        if cursor.history.is_none() {
            cursor.session_id = None;
        }
        if matches.len() >= 10 {
            break;
        }
    }
    let complete = cursor.directory_done && cursor.session_id.is_none();
    let token = (!complete).then(|| encode(&cursor)).transpose()?;
    output(&SearchPage {
        matches,
        cursor: token,
        complete,
        coverage_complete: complete && !cursor.coverage_incomplete,
        unscanned_sessions,
    })
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct AcpSearchBoundary {
    cut: acp_history::Cut,
    index: usize,
    offset: usize,
    tail: String,
}

impl AcpSearchBoundary {
    fn scan(
        mut self,
        product: &SessionReadOwner,
        resident: &acp::Resident,
        session: &str,
        needle: &str,
    ) -> Result<(Option<Self>, Option<Match>)> {
        self.cut.validate(resident)?;
        let overlap = needle.chars().count().saturating_sub(1);
        ensure!(
            self.tail.chars().count() <= overlap,
            "invalid search overlap"
        );
        let window = product
            .acp_history_text(
                &resident.target,
                self.cut.sdk(),
                self.index,
                self.offset,
                32 * 1024,
            )
            .map_err(acp::business_error)?;
        self.tail.push_str(&window.text.to_lowercase());
        let hit = matched_folded_snippet(&self.tail, needle)
            .map(|snippet| -> Result<Match> {
                Ok(Match {
                    session_id: session.into(),
                    event_id: acp_history::event_id(resident, self.index)?,
                    snippet,
                })
            })
            .transpose()?;
        if hit.is_none()
            && let Some(offset) = window.next
        {
            self.offset = offset;
            let start = self
                .tail
                .char_indices()
                .rev()
                .nth(overlap.saturating_sub(1))
                .map_or(0, |(offset, _)| offset);
            if overlap == 0 {
                self.tail.clear();
            } else {
                self.tail.drain(..start);
            }
            return Ok((Some(self), None));
        }
        let Some(previous) = self.index.checked_sub(1) else {
            return Ok((None, hit));
        };
        self.index = previous;
        self.offset = 0;
        self.tail.clear();
        Ok((Some(self), hit))
    }
}

async fn search_text(
    resources: &pl_studio_storage::resource_store::FileResourceStore,
    detail: &crate::history::HistoryEventRecord,
) -> Result<Option<String>> {
    if detail.payload_schema != crate::history::EVENT_SCHEMA {
        return Ok(None);
    }
    let envelope = crate::history::decode_event_envelope(detail)?;
    if envelope.item_type != "text" {
        return Ok(None);
    }
    let Some(value) = envelope.fields.get("text") else {
        return Ok(None);
    };
    pl_studio_storage::thread_writer::resources::read_material(resources, value, Some(800_000))
        .await?
        .map(|bytes| String::from_utf8(bytes).map_err(anyhow::Error::from))
        .transpose()
}

fn matched_snippet(text: &str, needle: &str) -> Option<String> {
    matched_folded_snippet(&text.to_lowercase(), needle)
}

fn matched_folded_snippet(folded: &str, needle: &str) -> Option<String> {
    let offset = folded.find(needle)?;
    let before = folded[..offset]
        .chars()
        .rev()
        .take(80)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect::<String>();
    let after: String = folded[offset..].chars().take(240).collect();
    Some(format!("{before}{after}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn read_schema_exposes_resource_and_business_references() {
        let schema = read_schema();
        assert!(schema["properties"]["resourceId"].is_object());
        assert!(schema["properties"]["readBusinessRefs"].is_object());
    }

    #[test]
    fn cursor_token_round_trips_without_accepting_foreign_payloads() {
        let cursor = Cursor {
            fingerprint: "f".into(),
            directory_cursor: None,
            directory_done: false,
            session_id: Some("s".into()),
            history: Some(SearchHistoryBoundary {
                database_id: "h".into(),
                through: 100,
                before: 90,
            }),
            acp: None,
            coverage_incomplete: true,
        };
        let token = encode(&cursor).unwrap();
        let decoded: Cursor = decode(&token).unwrap();
        assert_eq!(decoded.session_id.as_deref(), Some("s"));
        assert!(decoded.coverage_incomplete);
        let window = decoded.history.unwrap();
        assert_eq!(window.database_id, "h");
        assert_eq!((window.through, window.before), (100, 90));
        let foreign = encode(&Match {
            session_id: "other".into(),
            event_id: "e".into(),
            snippet: "not a cursor".into(),
        })
        .unwrap();
        assert!(decode::<Cursor>(&foreign).is_err());
        assert!(decode::<Cursor>("not-a-token").is_err());
    }
}
