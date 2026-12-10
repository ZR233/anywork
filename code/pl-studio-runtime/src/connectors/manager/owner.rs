//! 机器人产品 owner：配置 CAS、凭据、注册代次、连接启动与入站/查询/发送共享同一状态。
//!
//! 每个机器人的配置/凭据操作由 `operation` owner 串行推进；本文件保留 runtime
//! 装配、快照投影与入站 host。

use super::config::{BotConfigFile, validate_bot_id};
use super::connect::BotConnectionOwner;
use super::occupancy::OccupancyTasks;
use super::operation::BotDiagnosticSet;
use super::registration::ActiveRegistration;
use super::registry::BotRegistry;
use super::storage::BotStateStore;
use crate::config::ConfigRuntime;
use crate::connectors::platforms::feishu::protocol::endpoint::EndpointPolicy;
use crate::connectors::platforms::feishu::protocol::error::{FeishuError, FeishuErrorKind};
use crate::connectors::platforms::feishu::protocol::http::FeishuHttp;
use crate::connectors::platforms::feishu::protocol::token::TokenLease;
use crate::connectors::port::InboundHost;
use crate::connectors::types::InboundDecision;
use crate::protocol::{
    BotsCommandReply, CommandDisposition, CommandEffectPoint, ResourceStamp, StudioCommandReceipt,
};
use crate::studio::StudioPaths;
use crate::studio::StudioRuntime;
use crate::studio::runtime::SessionInteractionOwner;
use crate::studio::runtime::SessionReadOwner;
use crate::studio::runtime::{ConnectorTurnResources, latest_observation::LatestObservation};
use crate::studio::unix_seconds;
use crate::{
    BotCredentialAvailability, BotCredentialOperation, BotPairingRequest, BotPlatform, BotSnapshot,
    BotsStateSnapshot,
};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Weak};
use tokio::sync::{Mutex, Notify};
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

pub struct ConnectorManager {
    pub(crate) inner: Arc<ConnectorManagerInner>,
}

/// 已封闭、资源记录仍在，可供失败后再次回收。
pub(crate) const BOTS_RUNTIME_SEALED: u64 = 1;
/// 成功关闭完成，运行时资源记录已释放。
pub(crate) const BOTS_RUNTIME_RELEASED: u64 = 2;

/// 配对列表读取失败的安全诊断文案：用于说明保留旧列表，也用于合并时去重。
const PAIRING_UNREADABLE: &str =
    "bot pairing requests are unreadable; last published list retained";

pub(crate) struct ConnectorManagerInner {
    pub(crate) paths: StudioPaths,
    pub(crate) config: ConfigRuntime,
    pub(super) credentials: crate::config::BotCredentialCapability,
    pub(crate) http: FeishuHttp,
    pub(super) bots: Mutex<BotRegistry>,
    publication: BotPublication,
    pub(super) registration: BotRegistrationOwner,
    host: std::sync::Mutex<Option<ConnectorHostBindings>>,
    publication_stop: CancellationToken,
    pub(super) lanes: crate::connectors::session::ConversationLanes,
    pub(super) occupancy: OccupancyTasks,
    pub(super) sealed: AtomicU64,
}

struct ConnectorHostBindings {
    // Still required by the cross-session send command until its own command owner exists.
    session_tools: Weak<StudioRuntime>,
    // Cross-session reads resolve the narrow owner and never the Runtime.
    session_reads: Weak<SessionReadOwner>,
    // Cross-session interaction decisions resolve the narrow interaction owner.
    session_interactions: Weak<SessionInteractionOwner>,
    turn_resources: Weak<ConnectorTurnResources>,
}

struct BotPublication {
    canonical: Mutex<BotsStateSnapshot>,
    publish_gate: Mutex<()>,
    updates: tokio::sync::watch::Sender<()>,
    publish_notify: Arc<Notify>,
    publisher: Mutex<Option<JoinHandle<()>>>,
    // Once exhausted, never issue another frame with a reused revision.
    publish_exhausted: AtomicBool,
}

#[derive(Default)]
pub(super) struct BotRegistrationOwner {
    pub(super) current: Mutex<Option<ActiveRegistration>>,
    pub(super) start: Mutex<()>,
}

impl BotPublication {
    fn new() -> Self {
        Self {
            canonical: Mutex::new(BotsStateSnapshot {
                revision: 1,
                updated_at: unix_seconds(),
                bots: Vec::new(),
                registration: None,
                pending_credential_operations: Vec::new(),
            }),
            publish_gate: Mutex::new(()),
            updates: tokio::sync::watch::Sender::new(()),
            publish_notify: Arc::new(Notify::new()),
            publisher: Mutex::new(None),
            publish_exhausted: AtomicBool::new(false),
        }
    }
}

pub(crate) struct ManagedBot {
    pub(crate) config: Mutex<BotConfigFile>,
    pub(crate) store: BotStateStore,
    pub(crate) connection: BotConnectionOwner,
    pub(crate) credential: Mutex<BotCredentialAvailability>,
    pub(crate) credential_operation: Mutex<BotCredentialOperation>,
    pub(super) diagnostic: Mutex<BotDiagnosticSet>,
    pub(crate) generation: Arc<AtomicU64>,
    pub(crate) token: Arc<TokenLease>,
    pub(crate) send_rate: Arc<super::SendRate>,
    /// One file-delivery owner through ledger read, both HTTP stages and durable drain.
    pub(crate) file_delivery: Mutex<()>,
    pub(crate) admission: tokio::sync::Mutex<()>,
    pub(crate) admission_closed: AtomicBool,
    pub(super) deleting: AtomicBool,
    pub(crate) submitting: AtomicBool,
}

impl ManagedBot {
    pub(super) fn reject_if_deleting(&self) -> Result<(), FeishuError> {
        if self.deleting.load(Ordering::Acquire) {
            return Err(FeishuError::new(
                FeishuErrorKind::Conflict,
                "bot deletion is in progress; refresh and retry deletion",
                true,
                None,
            ));
        }
        Ok(())
    }
}

impl Clone for ConnectorManager {
    fn clone(&self) -> Self {
        Self {
            inner: self.inner.clone(),
        }
    }
}

impl ConnectorManager {
    pub(crate) fn observe_bots(
        &self,
        owner_epoch: &str,
        cancellation: CancellationToken,
        runtime_cancellation: CancellationToken,
    ) -> LatestObservation<crate::BotsStateSnapshot> {
        let signal = self.subscribe_state();
        let owner = self.clone();
        LatestObservation::open(
            signal,
            owner_epoch,
            cancellation,
            runtime_cancellation,
            move |_| {
                let owner = owner.clone();
                async move { Ok(Some(owner.snapshot().await)) }
            },
            |value| value.revision,
        )
    }

    pub fn new(paths: StudioPaths, config: ConfigRuntime) -> Result<Self, FeishuError> {
        let http = FeishuHttp::new(EndpointPolicy::for_studio(paths.home())?)?;
        Ok(Self {
            inner: Arc::new(ConnectorManagerInner {
                paths,
                credentials: config.bot_credentials(),
                config,
                http,
                bots: Mutex::new(BotRegistry::default()),
                publication: BotPublication::new(),
                registration: BotRegistrationOwner::default(),
                host: std::sync::Mutex::new(None),
                publication_stop: CancellationToken::new(),
                lanes: Default::default(),
                occupancy: OccupancyTasks::new(),
                sealed: AtomicU64::new(0),
            }),
        })
    }

    pub(crate) fn attach_host(
        &self,
        session_tools: Weak<StudioRuntime>,
        session_reads: Weak<SessionReadOwner>,
        session_interactions: Weak<SessionInteractionOwner>,
        turn_resources: Weak<ConnectorTurnResources>,
    ) {
        *self
            .inner
            .host
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(ConnectorHostBindings {
            session_tools,
            session_reads,
            session_interactions,
            turn_resources,
        });
    }

    pub(crate) fn clear_host(&self) {
        *self
            .inner
            .host
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = None;
    }

    pub async fn load(&self) -> Result<(), FeishuError> {
        self.ensure_publisher().await?;
        let root = self.inner.paths.bots_dir();
        let entries = match std::fs::read_dir(&root) {
            Ok(entries) => entries,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Ok(());
            }
            Err(error) => {
                return Err(FeishuError::new(
                    FeishuErrorKind::Unavailable,
                    format!("failed to read bots directory: {error}"),
                    true,
                    None,
                ));
            }
        };
        for entry in entries {
            let entry = match entry {
                Ok(entry) => entry,
                Err(error) => {
                    tracing::warn!(%error, "failed to read bots directory entry");
                    continue;
                }
            };
            if !entry.file_type().map(|kind| kind.is_dir()).unwrap_or(false) {
                continue;
            }
            let bot_id = entry.file_name().to_string_lossy().into_owned();
            if validate_bot_id(&bot_id).is_err() {
                // 无效目录名不构造可操作身份，也不回显原始名字/路径。
                tracing::warn!("skipping invalid bot directory; entry isolated");
                continue;
            }
            match self.recover_bot_dir(&bot_id).await {
                Ok(()) => {}
                Err(_) => {
                    // 不输出底层错误：损坏配置的解析文本可能携带文件正文。保留原目录，
                    // 用 pending/诊断投影让它可见并可明确本地重试。
                    tracing::warn!(
                        bot_id,
                        "bot directory is unreadable; retained for local retry"
                    );
                    self.note_unreadable_directory(&bot_id).await;
                }
            }
        }
        self.publish().await;
        Ok(())
    }

    pub(crate) fn request_publish(&self) {
        self.inner.publication.publish_notify.notify_one();
    }

    pub(crate) async fn ensure_publisher(&self) -> Result<(), FeishuError> {
        if self.runtime_released() {
            return Ok(());
        }
        let mut slot = self.inner.publication.publisher.lock().await;
        if self.runtime_released() {
            return Ok(());
        }
        if slot.as_ref().is_some_and(|handle| !handle.is_finished()) {
            return Ok(());
        }
        join_publisher(&mut slot).await?;
        if self.inner.sealed.load(Ordering::SeqCst) != 0 {
            return Err(FeishuError::new(
                FeishuErrorKind::Unavailable,
                "bot runtime is sealed",
                true,
                None,
            ));
        }
        let runtime = self.clone();
        let cancel = self.inner.publication_stop.clone();
        let notify = self.inner.publication.publish_notify.clone();
        let handle = tokio::spawn(async move {
            loop {
                let notified = notify.notified();
                tokio::pin!(notified);
                tokio::select! {
                    _ = cancel.cancelled() => return,
                    _ = &mut notified => {}
                }
                if runtime.inner.sealed.load(Ordering::SeqCst) != 0 {
                    return;
                }
                runtime.publish().await;
            }
        });
        *slot = Some(handle);
        if self.inner.sealed.load(Ordering::SeqCst) != 0 {
            self.inner.publication.publish_notify.notify_one();
            return join_publisher(&mut slot).await;
        }
        Ok(())
    }

    pub(crate) async fn close_publisher(&self) -> Result<(), FeishuError> {
        let mut slot = self.inner.publication.publisher.lock().await;
        join_publisher(&mut slot).await
    }

    pub(crate) fn subscribe_state(&self) -> tokio::sync::watch::Receiver<()> {
        self.inner.publication.updates.subscribe()
    }

    pub async fn snapshot(&self) -> BotsStateSnapshot {
        self.inner.publication.canonical.lock().await.clone()
    }

    pub(crate) fn default_model_route(&self) -> Result<crate::BotModelRoute, FeishuError> {
        let settings = self.inner.config.read().map_err(|error| {
            FeishuError::new(FeishuErrorKind::Unavailable, error.to_string(), false, None)
        })?;
        let route = settings
            .config
            .mode_model_route(&crate::mode::ThreadModeId::auto())
            .map_err(|error| {
                FeishuError::new(FeishuErrorKind::Rejected, error.to_string(), false, None)
            })?;
        Ok(crate::BotModelRoute {
            account_id: route.account_id.as_str().into(),
            model_id: route.model_id.clone(),
            effort: route.effort.as_ref().map(|effort| effort.as_str().into()),
        })
    }

    pub(crate) async fn is_legacy_session(&self, thread_id: &str) -> Result<bool, FeishuError> {
        let (bots, retired): (Vec<_>, Vec<_>) = {
            let registry = self.inner.bots.lock().await;
            (
                registry
                    .values()
                    .filter_map(|item| item.published.clone())
                    .collect(),
                registry.retired_legacy_stores().cloned().collect(),
            )
        };
        for bot in bots {
            if bot.store.owns_legacy_thread(thread_id).await? {
                return Ok(true);
            }
        }
        for store in retired {
            if store.owns_legacy_thread(thread_id).await? {
                return Ok(true);
            }
        }
        Ok(false)
    }

    pub(crate) fn runtime_released(&self) -> bool {
        self.inner.sealed.load(Ordering::SeqCst) == BOTS_RUNTIME_RELEASED
    }

    /// 成功关闭末尾：在 publish_gate→bots 锁序内标记已释放并清空运行时资源登记。
    /// 已进入 publish 且通过 released 检查的调用先完成；后继 publish 在门内复查必退出。
    pub(crate) async fn release_runtime_records(&self) {
        let _gate = self.inner.publication.publish_gate.lock().await;
        let mut bots = self.inner.bots.lock().await;
        if self.inner.sealed.load(Ordering::SeqCst) == BOTS_RUNTIME_RELEASED {
            return;
        }
        self.inner
            .sealed
            .store(BOTS_RUNTIME_RELEASED, Ordering::SeqCst);
        bots.clear();
    }

    pub(crate) async fn publish(&self) {
        if self.runtime_released() {
            return;
        }
        let _gate = self.inner.publication.publish_gate.lock().await;
        if self.runtime_released() {
            return;
        }
        if self
            .inner
            .publication
            .publish_exhausted
            .load(Ordering::SeqCst)
        {
            return;
        }
        // 读取上一次已发布的 canonical：配对列表读取失败时保留该 bot 的已发布列表。
        let previous = self.inner.publication.canonical.lock().await.clone();
        let bots = self.list_snapshots(&previous).await;
        let registration = self
            .inner
            .registration
            .current
            .lock()
            .await
            .as_ref()
            .map(Self::registration_snapshot);
        let pending_credential_operations = self.pending_projections().await;
        let mut canonical = self.inner.publication.canonical.lock().await;
        if bots == canonical.bots
            && registration == canonical.registration
            && pending_credential_operations == canonical.pending_credential_operations
        {
            return;
        }
        let Some(revision) = canonical.revision.checked_add(1) else {
            // 水位耗尽：保留最后合法 canonical，不发射复用 revision 的新 frame。
            if !self
                .inner
                .publication
                .publish_exhausted
                .swap(true, Ordering::SeqCst)
            {
                tracing::error!(
                    "bot canonical revision is exhausted; further state frames are not published"
                );
            }
            return;
        };
        *canonical = BotsStateSnapshot {
            revision,
            updated_at: unix_seconds(),
            bots,
            registration,
            pending_credential_operations,
        };
        self.inner.publication.updates.send_replace(());
    }

    pub(crate) async fn list_snapshots(&self, previous: &BotsStateSnapshot) -> Vec<BotSnapshot> {
        let records = self.inner.bots.lock().await;
        let published = records
            .iter()
            .filter_map(|(id, record)| {
                record
                    .published
                    .as_ref()
                    .map(|bot| (id.clone(), bot.clone()))
            })
            .collect::<Vec<_>>();
        drop(records);
        let mut snapshots = Vec::new();
        for (id, bot) in published {
            let prior = previous.bots.iter().find(|snapshot| snapshot.id == id);
            snapshots.push(self.snapshot_managed(&id, &bot, prior).await);
        }
        snapshots.sort_by(|left, right| left.id.cmp(&right.id));
        snapshots
    }

    async fn snapshot_managed(
        &self,
        id: &str,
        bot: &ManagedBot,
        previous: Option<&BotSnapshot>,
    ) -> BotSnapshot {
        let config = bot.config.lock().await.clone();
        let diagnostics = bot.diagnostic.lock().await.clone();
        let mut pairing_fault = None;
        let pairing = match bot.store.list_pairings().await {
            Ok(rows) => rows
                .into_iter()
                .map(|row| BotPairingRequest {
                    request_id: row.request_id,
                    bot_id: id.to_string(),
                    open_id: row.open_id,
                    display_name: row.display_name,
                    created_at: row.created_at,
                })
                .collect(),
            Err(_) => {
                // 读取失败不等于“没有待确认”：保留上次已发布的列表，并把配对不可读
                // 显式并入诊断（既有其它诊断不得遮住它）。既有不可恢复分类不被弱化，
                // 不追加底层错误或载荷，也不阻断其他 bot 的投影。
                pairing_fault = Some(
                    FeishuError::new(FeishuErrorKind::Unavailable, PAIRING_UNREADABLE, true, None)
                        .diagnostic(),
                );
                previous
                    .map(|snapshot| snapshot.pairing.clone())
                    .unwrap_or_default()
            }
        };
        let can_change_app_id = matches!(bot.store.has_app_identity().await, Ok(false))
            && config.feishu().trusted_open_ids.is_empty()
            && config.feishu().trusted_chat_ids.is_empty();
        let last_activity_at = match bot.store.last_activity_at().await {
            Ok(at) => at,
            Err(error) => {
                tracing::warn!(%error, "bot activity is unavailable");
                None
            }
        };
        BotSnapshot {
            last_activity_at,
            workspace_path: self
                .inner
                .paths
                .bot_dir(&config.id)
                .join("workspace")
                .to_string_lossy()
                .into_owned(),
            model_route: config.model_route.clone(),
            id: config.id.clone(),
            name: config.name.clone(),
            workspace_id: config.workspace_id.clone(),
            app_id: config.feishu().app_id.clone(),
            platform: BotPlatform::FeishuChina,
            enabled: config.enabled,
            tools_enabled: config.tools_enabled,
            config_revision: config.config_revision,
            trusted_open_ids: config.feishu().trusted_open_ids.iter().cloned().collect(),
            trusted_chat_ids: config.feishu().trusted_chat_ids.iter().cloned().collect(),
            connection: bot.connection.snapshot(),
            credential: *bot.credential.lock().await,
            credential_operation: bot.credential_operation.lock().await.clone(),
            pairing,
            diagnostic: diagnostics.project_with_pairing_read(pairing_fault),
            can_change_app_id,
            created_at: config.created_at,
            updated_at: config.updated_at,
        }
    }
}

pub(crate) struct RuntimeInboundHost {
    pub(crate) runtime: ConnectorManager,
    pub(crate) current: Arc<AtomicU64>,
    pub(crate) expected: u64,
}

impl InboundHost for RuntimeInboundHost {
    fn is_current(&self) -> bool {
        self.current.load(Ordering::Acquire) == self.expected
    }

    async fn admit(&self, bot_id: &str, decision: InboundDecision) -> bool {
        self.runtime
            .admit_connector_message(bot_id, self.expected, decision)
            .await
            .is_ok()
    }
}

async fn join_publisher(slot: &mut Option<JoinHandle<()>>) -> Result<(), FeishuError> {
    super::join_owned_task(slot).await.map_err(|_| {
        FeishuError::new(
            FeishuErrorKind::Unavailable,
            "bot background task terminated abnormally",
            true,
            None,
        )
    })
}

pub(super) enum ReceiptDurability {
    Durable,
    Ephemeral,
}

impl ConnectorManager {
    pub(super) fn reject_closed_admission(&self, managed: &ManagedBot) -> Result<(), FeishuError> {
        if managed.admission_closed.load(Ordering::Acquire)
            || managed.deleting.load(Ordering::Acquire)
            || managed.submitting.load(Ordering::Acquire)
            || self.inner.sealed.load(Ordering::SeqCst) != 0
        {
            Err(FeishuError::new(
                FeishuErrorKind::Unavailable,
                "bot admission is closed",
                true,
                None,
            ))
        } else {
            Ok(())
        }
    }

    pub async fn shutdown(&self) -> Result<(), FeishuError> {
        if self.runtime_released() {
            return Ok(());
        }
        let previous = self
            .inner
            .sealed
            .fetch_max(super::owner::BOTS_RUNTIME_SEALED, Ordering::SeqCst);
        if previous == super::owner::BOTS_RUNTIME_RELEASED {
            return Ok(());
        }
        // 占用任务必须在取消发布器之前收束：reply_cancel.cancel() 会让 publisher
        // 自行退出，之后再等待就无法保证任务终态通知被真实发布。收束后先经既有
        // publish_gate 做一次真实重建，再冻结并关闭发布器与其余任务。
        self.drain_occupancy().await?;
        self.inner.publication_stop.cancel();
        self.inner.publication.publish_notify.notify_one();
        self.close_registration().await?;
        self.close_publisher().await?;
        self.close_operations().await?;
        self.close_connection_watches().await?;
        let records = self.inner.bots.lock().await;
        let published = records
            .values()
            .filter_map(|record| record.published.clone())
            .collect::<Vec<_>>();
        drop(records);
        for bot in published {
            if let Err(error) = bot.connection.close().await {
                // 及时上报已观察错误：不再 await 其他资源，剩余连接保持登记可重试。
                return Err(FeishuError::new(
                    FeishuErrorKind::Unavailable,
                    format!("bot connection close failed: {error}"),
                    true,
                    None,
                ));
            }
        }
        self.inner.lanes.close().await.map_err(|error| {
            FeishuError::new(FeishuErrorKind::Unavailable, error.to_string(), true, None)
        })?;
        self.publish().await;
        self.release_runtime_records().await;
        self.clear_host();
        Ok(())
    }

    pub(crate) async fn managed(&self, bot_id: &str) -> Result<Arc<ManagedBot>, FeishuError> {
        self.inner
            .bots
            .lock()
            .await
            .get(bot_id)
            .and_then(|record| record.published.clone())
            .ok_or_else(|| {
                FeishuError::new(FeishuErrorKind::NotFound, "bot not found", false, None)
            })
    }

    pub(super) async fn reply(
        &self,
        operation_id: String,
        changed: bool,
        owner_epoch: &str,
        durability: ReceiptDurability,
    ) -> BotsCommandReply {
        let snapshot = self.snapshot().await;
        BotsCommandReply {
            stamp: Some(ResourceStamp {
                resource_key: "bots".to_string(),
                owner_epoch: owner_epoch.to_string(),
                revision: snapshot.revision,
            }),
            receipt: StudioCommandReceipt {
                operation_id,
                disposition: if changed {
                    CommandDisposition::Applied
                } else {
                    CommandDisposition::NoChange
                },
                targets: vec![ResourceStamp {
                    resource_key: "bots".to_string(),
                    owner_epoch: owner_epoch.to_string(),
                    revision: snapshot.revision,
                }],
                effect: CommandEffectPoint::Immediate,
                effective: true,
                durable: matches!(durability, ReceiptDurability::Durable),
                requires_identity_observation: false,
            },
            snapshot,
        }
    }
}

impl ConnectorManager {
    pub(crate) fn studio_host(&self) -> Option<Arc<StudioRuntime>> {
        self.inner
            .host
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .as_ref()
            .and_then(|bindings| bindings.session_tools.upgrade())
    }

    pub(crate) fn session_reads(&self) -> Option<Arc<SessionReadOwner>> {
        self.inner
            .host
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .as_ref()
            .and_then(|bindings| bindings.session_reads.upgrade())
    }

    pub(crate) fn session_interactions(&self) -> Option<Arc<SessionInteractionOwner>> {
        self.inner
            .host
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .as_ref()
            .and_then(|bindings| bindings.session_interactions.upgrade())
    }

    pub(super) fn turn_resources(&self) -> Option<Arc<ConnectorTurnResources>> {
        self.inner
            .host
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .as_ref()
            .and_then(|bindings| bindings.turn_resources.upgrade())
    }
}
