use std::convert::Infallible;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use axum::extract::State;
use axum::http::HeaderMap;
use axum::response::sse::{Event, KeepAlive, Sse};
use futures::{Stream, StreamExt};
use serde::Serialize;
use tokio::sync::mpsc;
use tokio_stream::wrappers::ReceiverStream;
use tokio_util::sync::CancellationToken;

use crate::AppState;
use crate::error::ApiError;
use crate::product_observation::{self, Frame, ServerProductTopic, unix_seconds};
use crate::routes::{ApiQuery, ProductTopicQuery, StudioApiErrors, parse_product_topic};

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct StaleEvent<'a> {
    reason: &'static str,
    dropped: Option<u64>,
    resync: &'a str,
}

/// Product 事件是可合并的目录/状态更新：缓冲满时丢弃该条并经一次 `stale` 让客户端
/// 从 `/api/v1/state` 重同步。`stale` 等待容量后送达，因此慢消费者不会因为缓冲满被
/// 静默断开；连接本身的终态由流的关闭表达。
enum Delivery {
    Sent,
    /// 缓冲已满：该条更新被合并，需要先送达一次 `stale` 标记。
    Stalled,
    /// 该帧无法送达：接收端已关闭，或事件无法编码。调用方应结束该流，让客户端重连重同步，
    /// 不把未送达的观测当成已送达。
    Closed,
}

/// typed 产品 topic 订阅：先登记接收者，再由 runtime 读取该领域基线。
///
/// 首帧是 `baseline` 事件（含 topic 与领域 revision），其后只交付该 topic 的领域
/// 事件；缓冲合并后以一次 `stale` 通知客户端仅重读该 topic 的基线。SSE 没有 durable
/// replay：带 `Last-Event-ID` 重连同样先收到 `stale`。
#[utoipa::path(
    get,
    path = "/api/v1/events/product",
    operation_id = "studio.subscribeProduct",
    params(
        ("topic" = String, Query, description = "typed 产品 topic（camelCase 标签）"),
        ("workspaceId" = Option<String>, Query, description = "Skills topic 的项目作用域"),
        ("sessionId" = Option<String>, Query, description = "SessionAgents 与 SessionCosts topic 的会话身份"),
        ("hostThreadId" = Option<String>, Query, description = "ChildInteractions topic 的宿主会话作用域")
    ),
    responses(StudioApiErrors, (status = 200, description = "Product topic event stream; sessionCosts carries StudioSessionCostSnapshot", body = String, content_type = "text/event-stream"))
)]
pub(crate) async fn product_events(
    State(state): State<AppState>,
    ApiQuery(query): ApiQuery<ProductTopicQuery>,
    headers: HeaderMap,
) -> Result<Sse<impl Stream<Item = Result<Event, Infallible>>>, ApiError> {
    let topic = parse_product_topic(&query)?;
    let permit = state
        .streams
        .clone()
        .try_acquire_owned()
        .map_err(|_| ApiError::overloaded())?;
    let shutdown = state.shutdown.child_token();
    let mut events = product_observation::open(&state.runtime, &topic, shutdown.clone()).await?;
    let baseline = product_observation::baseline(&topic, &mut events).await?;
    let has_cursor = headers.contains_key("last-event-id");
    let resync = topic_resync_path(&topic);
    let pulls_costs = matches!(topic, ServerProductTopic::SessionCosts { .. });
    let capacity = if pulls_costs { 1 } else { 64 };
    let (sender, receiver) = mpsc::channel(capacity);
    tokio::spawn(async move {
        let _permit = permit;
        let stale = |reason, dropped| StaleEvent {
            reason,
            dropped,
            resync: &resync,
        };
        if has_cursor && !flush_stale(&sender, &shutdown, stale("replayUnsupported", None)).await {
            return;
        }
        let baseline_id = format!("topic:{}", baseline.revision);
        if !send_json(
            &sender,
            &shutdown,
            "baseline",
            Some(&baseline_id),
            &baseline,
        )
        .await
        {
            return;
        }
        loop {
            let mut next = std::pin::pin!(events.next());
            let frame = tokio::select! {
                _ = sender.closed() => {
                    shutdown.cancel();
                    let _ = next.await;
                    break;
                }
                frame = &mut next => match frame {
                    Some(Ok(frame)) => frame,
                    None => break,
                    Some(Err(_)) => {
                        if pulls_costs {
                            let _ = flush_stale(
                                &sender, &shutdown, stale("queryUnavailable", None),
                            ).await;
                        }
                        break;
                    }
                },
            };
            match frame {
                Frame::Snapshot { value, .. } | Frame::Patch(value) => {
                    let event = UpdateEvent::new(topic.update_token(), value);
                    if pulls_costs {
                        if !send_json(&sender, &shutdown, "event", Some(&event.event_id), &event)
                            .await
                        {
                            return;
                        }
                    } else {
                        match try_send_json(&sender, "event", Some(&event.event_id), &event) {
                            Delivery::Sent => {}
                            Delivery::Stalled => {
                                if !flush_stale(&sender, &shutdown, stale("slowConsumer", None))
                                    .await
                                {
                                    return;
                                }
                            }
                            Delivery::Closed => return,
                        }
                    }
                }
                Frame::Lagged(missed) => {
                    if !flush_stale(&sender, &shutdown, stale("lagged", Some(missed))).await {
                        return;
                    }
                }
            }
        }
        // 终态标记是尽力而为：shutdown 必须立即结束连接，不能用等待容量阻塞优雅关闭。
        let _ = sender.try_send(Ok(Event::default().event("closed").data("{}")));
    });
    Ok(Sse::new(ReceiverStream::new(receiver))
        .keep_alive(KeepAlive::new().interval(Duration::from_secs(15)).text("")))
}

/// 该 topic 基线端点的查询串；`stale` 的 resync 指令指向它。
///
/// 作用域值经 form-urlencoded 百分号编码：身份不假设为 UUID 等安全字符集。
fn topic_resync_path(topic: &ServerProductTopic) -> String {
    use ServerProductTopic::*;
    let mut query = url::form_urlencoded::Serializer::new(String::new());
    query.append_pair("topic", topic.token());
    match topic {
        Skills { workspace_id } => {
            query.append_pair("workspaceId", workspace_id);
        }
        SessionCosts { session_id } | SessionAgents { session_id } => {
            query.append_pair("sessionId", session_id);
        }
        ChildInteractions { host_thread_id } => {
            query.append_pair("hostThreadId", host_thread_id);
        }
        McpCatalog { scope } => match scope {
            pl_studio_runtime::McpScope::Host => {
                query.append_pair("scope", "host");
            }
            pl_studio_runtime::McpScope::Ssh { ssh_alias } => {
                query.append_pair("scope", "ssh");
                query.append_pair("sshAlias", ssh_alias);
            }
        },
        ThreadMcp { thread_id } | ThreadLsp { thread_id } => {
            query.append_pair("threadId", thread_id);
        }
        _ => {}
    }
    format!("/api/v1/state/product?{}", query.finish())
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct UpdateEvent {
    event_id: String,
    sequence: u64,
    created_at: u64,
    kind: std::collections::BTreeMap<&'static str, serde_json::Value>,
}

impl UpdateEvent {
    fn new(kind: &'static str, value: serde_json::Value) -> Self {
        // A transport delivery sequence, independent from owner revisions.
        static SEQUENCE: AtomicU64 = AtomicU64::new(0);
        let sequence = SEQUENCE.fetch_add(1, Ordering::Relaxed) + 1;
        Self {
            event_id: format!("studio-product-{sequence}"),
            sequence,
            created_at: unix_seconds(),
            kind: [(kind, value)].into(),
        }
    }
}

/// Lossless send for baseline and non-coalescable frames.
pub(crate) async fn send_json(
    sender: &mpsc::Sender<Result<Event, Infallible>>,
    shutdown: &CancellationToken,
    event_name: &'static str,
    event_id: Option<&str>,
    value: &impl Serialize,
) -> bool {
    let Ok(event) = encode_event(event_name, event_id, value) else {
        return false;
    };
    tokio::select! {
        biased;
        () = shutdown.cancelled() => false,
        sent = sender.send(Ok(event)) => sent.is_ok(),
    }
}

/// Best-effort send for coalescable product updates. A full buffer is reported so the
/// caller can deliver one `stale` marker instead of silently treating the update as sent.
fn try_send_json(
    sender: &mpsc::Sender<Result<Event, Infallible>>,
    event_name: &'static str,
    event_id: Option<&str>,
    value: &impl Serialize,
) -> Delivery {
    let Ok(event) = encode_event(event_name, event_id, value) else {
        return Delivery::Closed;
    };
    match sender.try_send(Ok(event)) {
        Ok(()) => Delivery::Sent,
        Err(mpsc::error::TrySendError::Full(_)) => Delivery::Stalled,
        Err(mpsc::error::TrySendError::Closed(_)) => Delivery::Closed,
    }
}

/// Wait for room and deliver a `stale` marker without dropping the resynchronization signal.
async fn flush_stale(
    sender: &mpsc::Sender<Result<Event, Infallible>>,
    shutdown: &CancellationToken,
    stale: StaleEvent<'_>,
) -> bool {
    let permit = tokio::select! {
        biased;
        () = shutdown.cancelled() => return false,
        permit = sender.reserve() => match permit {
            Ok(permit) => permit,
            Err(_) => return false,
        },
    };
    let Ok(event) = encode_event("stale", None, &stale) else {
        return false;
    };
    permit.send(Ok(event));
    true
}

fn encode_event(
    event_name: &'static str,
    event_id: Option<&str>,
    value: &impl Serialize,
) -> Result<Event, axum::Error> {
    let mut event = Event::default().event(event_name);
    if let Some(event_id) = event_id {
        event = event.id(event_id);
    }
    event.json_data(value)
}

#[cfg(test)]
mod tests {
    use anyhow::{Context, Result};
    use axum::{extract::FromRequestParts, http::Request};
    use pl_studio_runtime::StudioErrorCode;

    use super::*;

    async fn product_topic(uri: &str) -> Result<ServerProductTopic, ApiError> {
        let (mut parts, _) = Request::builder().uri(uri).body(()).unwrap().into_parts();
        let ApiQuery(query) =
            ApiQuery::<ProductTopicQuery>::from_request_parts(&mut parts, &()).await?;
        parse_product_topic(&query)
    }

    #[tokio::test]
    async fn configuration_sse_reconnects_with_a_fresh_baseline_and_closes_with_runtime()
    -> Result<()> {
        use axum::response::IntoResponse;
        use futures::StreamExt;
        use pl_studio_runtime::{
            ConfigPaths, ConfigStore, StudioConfig, StudioHostKind, StudioRuntime,
            StudioRuntimeOptions,
        };

        let home = tempfile::tempdir()?;
        let store = ConfigStore::new(ConfigPaths::from_config_dir(home.path()));
        store.save(&StudioConfig::default_config()?)?;
        let runtime = StudioRuntime::initialize_acp_cli(StudioRuntimeOptions {
            studio_home: Some(home.path().to_owned()),
            host: StudioHostKind::Cli,
            ..StudioRuntimeOptions::desktop()
        })
        .await?;
        let state = AppState::new(runtime.clone(), CancellationToken::new());
        let open = |headers| async {
            let query = ProductTopicQuery {
                session_id: None,
                topic: "settingsConfig".into(),
                workspace_id: None,
                host_thread_id: None,
                scope: None,
                ssh_alias: None,
                thread_id: None,
            };
            let stream = product_events(State(state.clone()), ApiQuery(query), headers)
                .await
                .map_err(|error| anyhow::anyhow!("configuration stream rejected: {}", error.0))?;
            Ok::<_, anyhow::Error>(stream.into_response().into_body().into_data_stream())
        };
        let mut first = open(HeaderMap::new()).await?;
        let baseline = first.next().await.context("first baseline")??;
        assert!(std::str::from_utf8(&baseline)?.contains("event: baseline"));
        let initial = runtime.read_settings()?;
        let reloaded = runtime.reload_settings(initial.config.revision).await?;
        let event = first.next().await.context("updated settings")??;
        assert!(std::str::from_utf8(&event)?.contains("event: event"));
        drop(first);

        let mut headers = HeaderMap::new();
        headers.insert("last-event-id", "previous-delivery".parse()?);
        let mut reconnected = open(headers).await?;
        let stale = reconnected
            .next()
            .await
            .context("reconnect stale marker")??;
        assert!(std::str::from_utf8(&stale)?.contains("event: stale"));
        let baseline = reconnected.next().await.context("reconnect baseline")??;
        let encoded = std::str::from_utf8(&baseline)?;
        assert!(encoded.contains("event: baseline"));
        assert!(encoded.contains(&format!("id: topic:{}", reloaded.config.revision)));
        runtime.shutdown_runtime().await?;
        let closed = tokio::time::timeout(Duration::from_secs(5), reconnected.next()).await?;
        assert!(
            std::str::from_utf8(&closed.context("terminal event")??)?.contains("event: closed")
        );
        assert!(reconnected.next().await.is_none());
        Ok(())
    }

    #[tokio::test]
    async fn product_resync_preserves_topic_and_encoded_scope() {
        let identity = " 宿主 /?&=+#% ";
        assert_eq!(
            topic_resync_path(&ServerProductTopic::SessionCosts {
                session_id: identity.into(),
            }),
            "/api/v1/state/product?topic=sessionCosts&sessionId=+%E5%AE%BF%E4%B8%BB+%2F%3F%26%3D%2B%23%25+"
        );
        for topic in [
            ServerProductTopic::ProjectDirectory,
            ServerProductTopic::AcpLocalDetection,
            ServerProductTopic::Skills {
                workspace_id: identity.into(),
            },
            ServerProductTopic::SessionCosts {
                session_id: identity.into(),
            },
            ServerProductTopic::SessionAgents {
                session_id: identity.into(),
            },
            ServerProductTopic::ChildInteractions {
                host_thread_id: identity.into(),
            },
            ServerProductTopic::McpCatalog {
                scope: pl_studio_runtime::McpScope::Host,
            },
            ServerProductTopic::McpCatalog {
                scope: pl_studio_runtime::McpScope::Ssh {
                    ssh_alias: identity.into(),
                },
            },
            ServerProductTopic::ThreadMcp {
                thread_id: identity.into(),
            },
        ] {
            let resync = topic_resync_path(&topic);
            let uri: axum::http::Uri = resync.parse().unwrap();
            assert_eq!(uri.path(), "/api/v1/state/product");
            let parsed = product_topic(&resync)
                .await
                .unwrap_or_else(|error| panic!("invalid resync URI {resync}: {}", error.0));
            assert_eq!(parsed, topic);
        }
    }

    #[tokio::test]
    async fn product_query_rejects_missing_or_unrelated_scope_parameters() {
        assert_eq!(
            product_topic("/?topic=mcpCatalog&mcpScope=ssh&sshAlias=remote")
                .await
                .unwrap_or_else(|error| panic!("invalid MCP scope: {}", error.0)),
            ServerProductTopic::McpCatalog {
                scope: pl_studio_runtime::McpScope::Ssh {
                    ssh_alias: "remote".into()
                },
            },
        );
        let valid = "/?topic=childInteractions&hostThreadId=host-a";
        assert!(matches!(
            product_topic(valid).await,
            Ok(ServerProductTopic::ChildInteractions { host_thread_id }) if host_thread_id == "host-a"
        ));
        // `sessionCosts` 的作用域身份由 `sessionId` 承载，与 `sessionAgents` 同一查询参数名。
        assert!(matches!(
            product_topic("/?topic=sessionCosts&sessionId=root-a").await,
            Ok(ServerProductTopic::SessionCosts { session_id }) if session_id == "root-a"
        ));
        for uri in [
            "/?topic=childInteractions",
            "/?topic=childInteractions&hostThreadId=",
            "/?topic=childInteractions&hostThreadId=%20%09",
            "/?topic=childInteractions&workspaceId=host-a",
            "/?topic=childInteractions&rootThreadId=host-a",
            "/?topic=childInteractions&hostThreadId=host-a&workspaceId=workspace-a",
            "/?topic=childInteractions&hostThreadId=host-a&rootThreadId=root-a",
            "/?topic=childInteractions&hostThreadId=host-a&hostThreadId=host-b",
            "/?topic=childInteractions&host_thread_id=host-a",
            "/?topic=sessionAgents",
            "/?topic=sessionAgents&sessionId=%20",
            "/?topic=sessionAgents&rootThreadId=root-a",
            "/?topic=sessionAgents&sessionId=session-a&workspaceId=workspace-a",
            "/?topic=agentDirectory&sessionId=session-a",
            "/?topic=projectDirectory&hostThreadId=host-a",
            "/?topic=skills&workspaceId=workspace-a&hostThreadId=host-a",
            "/?topic=sessionCosts",
            "/?topic=sessionCosts&sessionId=%20",
            // 旧查询名不再作为该查询生效；与新名并存同样按未知参数拒绝。
            "/?topic=sessionCosts&rootThreadId=root-a",
            "/?topic=sessionCosts&sessionId=root-a&rootThreadId=root-a",
            "/?topic=sessionCosts&sessionId=root-a&hostThreadId=host-a",
        ] {
            let Err(error) = product_topic(uri).await else {
                panic!("invalid topic scope was admitted: {uri}");
            };
            assert_eq!(error.0.code, StudioErrorCode::InvalidArgument, "{uri}");
        }
    }

    #[test]
    fn openapi_has_history_and_unified_feed_ports_without_legacy_current() -> Result<()> {
        let document = serde_json::to_value(crate::openapi_document())?;
        let paths = document["paths"].as_object().context("missing paths")?;
        for path in [
            "/api/v1/threads/{thread_id}/history/open",
            "/api/v1/threads/{thread_id}/history/timeline",
            "/api/v1/threads/{thread_id}/history/turns",
            "/api/v1/threads/{thread_id}/history/event",
            "/api/v1/threads/{thread_id}/history/changed",
            "/api/v1/threads/{thread_id}/history/close",
            "/api/v1/threads/{thread_id}/feed/open",
            "/api/v1/threads/{thread_id}/feed/{feed_id}/older",
            "/api/v1/threads/{thread_id}/feed/{feed_id}/work-group",
            "/api/v1/threads/{thread_id}/feed/{feed_id}/work-member",
            "/api/v1/threads/{thread_id}/feed/{feed_id}/boundary-detail",
            "/api/v1/threads/{thread_id}/feed/{feed_id}/resource-window",
            "/api/v1/threads/{thread_id}/feed/{feed_id}/detail",
            "/api/v1/threads/{thread_id}/feed/{feed_id}/reset",
            "/api/v1/threads/{thread_id}/feed/{feed_id}/close",
        ] {
            assert!(
                paths
                    .get(path)
                    .is_some_and(|value| value["post"].is_object()),
                "missing POST {path}"
            );
        }
        for path in [
            "/api/v1/threads/{thread_id}/feed/{feed_id}/events",
            "/api/v1/threads/{thread_id}/feed/{feed_id}/meta",
        ] {
            assert!(
                paths
                    .get(path)
                    .is_some_and(|value| value["get"].is_object()),
                "missing GET {path}"
            );
        }
        for path in [
            "/api/v1/threads/{thread_id}/history/body",
            "/api/v1/threads/{thread_id}/feed/{feed_id}/body",
        ] {
            assert!(
                !paths.contains_key(path),
                "retired body route remains: {path}"
            );
        }
        assert!(
            paths.keys().all(|path| !path.contains("/current/")),
            "legacy CurrentReader routes remain in OpenAPI"
        );
        assert!(
            paths.keys().all(|path| !path.contains("/timeline/")),
            "legacy timeline pipeline remains in OpenAPI"
        );
        assert!(
            paths.keys().all(|path| !path.ends_with("/state/events")),
            "legacy State feed remains in OpenAPI"
        );
        let schemas = &document["components"]["schemas"];
        for removed in ["ViewUpdate", "TailUpdate", "TailSnapshot", "HistoryDelta"] {
            assert!(
                schemas.get(removed).is_none(),
                "{removed} remains in OpenAPI"
            );
        }
        Ok(())
    }

    #[tokio::test]
    async fn full_sse_send_ends_on_shutdown_or_receiver_close() {
        use std::task::Poll;

        for disconnect in [false, true] {
            let shutdown = CancellationToken::new();
            let (sender, receiver) = mpsc::channel(1);
            assert!(send_json(&sender, &shutdown, "baseline", None, &"held").await);
            let send = send_json(&sender, &shutdown, "batch", None, &"blocked");
            tokio::pin!(send);
            assert!(matches!(futures::poll!(send.as_mut()), Poll::Pending));
            if disconnect {
                drop(receiver);
            } else {
                shutdown.cancel();
            }
            assert!(matches!(futures::poll!(send.as_mut()), Poll::Ready(false)));
        }
    }
}
