//! One explicit OpenSSH connection owns one foreground executor.
use crate::workspace_file::ExecutorWorkspaceFileBackend;
mod asset;
mod connection;
mod shutdown;
mod ssh;
use super::{SshConfigEntry, SshConfigFile, SshError, SshWorkspaceBinding};
use asset::file_helper_assets;
pub use asset::{RemoteHelperAssets, RemoteHelperTarget};
use pl_remote_helper::{Executor, ExecutorId};
use serde::{Deserialize, Serialize};
use ssh::validate_profile;
use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    path::PathBuf,
    sync::Arc,
};
use tokio::sync::{Mutex, RwLock, watch};
use tokio_util::{sync::CancellationToken, task::TaskTracker};
/// 不含 secret 的 SSH 服务器配置；别名即身份，对应 `~/.ssh/config` 的 Host。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SshServerProfile {
    pub alias: String,
    pub host_name: String,
    pub port: u16,
    pub username: String,
    pub identity_file: Option<String>,
}

/// 单个 SSH 服务器的 canonical 连接快照。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SshConnectionSnapshot {
    pub alias: String,
    pub state: SshConnectionState,
}

/// Changes that invalidate bindings to an earlier SSH profile.
#[derive(Debug, Default)]
pub struct SshReloadReport {
    /// Aliases whose existing profile changed or was removed, in sorted order.
    pub changed_aliases: Vec<String>,
    /// Failed closure observations, keyed by alias. These aliases still need invalidation.
    pub disconnect_errors: BTreeMap<String, SshError>,
}

/// A committed SSH configuration edit, with a separate observation of connection cleanup.
#[derive(Debug)]
#[must_use = "the SSH configuration commit includes the separate connection cleanup result"]
pub struct SshConfigCommit<T> {
    pub value: T,
    pub changed: bool,
    pub disconnect_error: Option<SshError>,
}

impl<T> SshConfigCommit<T> {
    /// Requires cleanup success after the caller has handled the committed edit.
    pub fn into_result(self) -> Result<T, SshError> {
        match self.disconnect_error {
            Some(error) => Err(error),
            None => Ok(self.value),
        }
    }
}

/// SSH transport 与 helper bootstrap 的穷尽状态。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum SshConnectionState {
    Disconnected,
    Connecting,
    Ready {
        helper_version: String,
        architecture: String,
    },
    Closing,
    Failed {
        code: String,
        message: String,
    },
}

type ServerControl = Arc<Mutex<()>>;
type CloseObservation = watch::Receiver<Option<Result<(), SshError>>>;
type ReadyConnections = Arc<std::sync::Mutex<HashMap<String, watch::Sender<Option<ExecutorId>>>>>;

struct SshConnection {
    profile: Arc<SshServerProfile>,
    executor: Executor,
    retiring: CancellationToken,
    process: Mutex<Box<dyn process_wrap::tokio::ChildWrapper>>,
    close: Mutex<Option<CloseObservation>>,
}
impl SshConnection {
    fn is_available(&self) -> bool {
        !self.retiring.is_cancelled() && !self.executor.is_closed()
    }
}
impl std::fmt::Debug for SshConnection {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SshConnection")
            .field("executor", &self.executor)
            .finish_non_exhaustive()
    }
}
#[derive(Clone, Default)]
struct SshPasswordStore(Arc<std::sync::Mutex<HashMap<String, CachedPassword>>>);
impl SshPasswordStore {
    /// 表锁只覆盖同步内存更新：闭包内没有 `.await`，因此不会跨钥匙串 I/O 或挂起持有，
    /// 一个别名的凭据读写不会阻塞其他别名。
    fn with<R>(&self, work: impl FnOnce(&mut HashMap<String, CachedPassword>) -> R) -> R {
        let mut passwords = self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        work(&mut passwords)
    }
}
impl std::fmt::Debug for SshPasswordStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("SshPasswordStore(..)")
    }
}

enum CachedPassword {
    Settled(Arc<String>),
    Attempt {
        installed: Arc<String>,
        previous: Option<Arc<String>>,
    },
}

impl CachedPassword {
    fn value(&self) -> &str {
        match self {
            Self::Settled(password)
            | Self::Attempt {
                installed: password,
                ..
            } => password,
        }
    }

    fn settled(&self) -> Option<Arc<String>> {
        match self {
            Self::Settled(password) => Some(password.clone()),
            Self::Attempt { previous, .. } => previous.clone(),
        }
    }
}

/// The cache update installed for one authentication attempt.
pub struct SshPasswordAttempt {
    alias: String,
    installed: Arc<String>,
}
#[derive(Debug, Default)]
struct ConnectionIntent {
    cancelled: CancellationToken,
}
#[derive(Debug, Clone)]
struct ConnectionAttempt {
    intent: Arc<ConnectionIntent>,
    result: watch::Receiver<Option<Result<(), SshError>>>,
}
struct BrowseCursor {
    alias: String,
    executor: ExecutorId,
    path: String,
    parent: Option<String>,
    reader: Mutex<BrowseReader>,
    stop: CancellationToken,
}
struct BrowseReader {
    reader: Option<pl_remote_helper::fs::DirectoryReader>,
    pending: Option<pl_remote_helper::fs::DirectoryEntry>,
}
impl std::fmt::Debug for BrowseCursor {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BrowseCursor")
            .field("executor", &self.executor)
            .finish_non_exhaustive()
    }
}
#[derive(Debug, Clone)]
pub struct SshManager {
    servers: Arc<RwLock<HashMap<String, SshConfigEntry>>>,
    passwords: SshPasswordStore,
    ssh_config: SshConfigFile,
    helper_assets: Option<Arc<dyn RemoteHelperAssets>>,
    connections: Arc<Mutex<HashMap<String, Arc<SshConnection>>>>,
    connecting: Arc<Mutex<HashMap<String, ConnectionAttempt>>>,
    desired_connections: Arc<RwLock<HashMap<String, Arc<ConnectionIntent>>>>,
    states: Arc<RwLock<HashMap<String, watch::Sender<SshConnectionState>>>>,
    ready_connections: ReadyConnections,
    directories: Arc<Mutex<HashMap<String, Arc<BrowseCursor>>>>,
    controls: Arc<Mutex<HashMap<String, ServerControl>>>,
    admission: Arc<Mutex<bool>>,
    closing: CancellationToken,
    operations: TaskTracker,
}
impl SshManager {
    pub fn new(aarch64_helper: Option<PathBuf>, x86_64_helper: Option<PathBuf>) -> Self {
        Self::with_optional_helper_assets(file_helper_assets(aarch64_helper, x86_64_helper))
    }
    pub fn with_helper_assets(assets: Arc<dyn RemoteHelperAssets>) -> Self {
        Self::with_optional_helper_assets(Some(assets))
    }
    pub fn with_ssh_config(mut self, config: SshConfigFile) -> Self {
        self.ssh_config = config;
        self
    }
    fn with_optional_helper_assets(helper_assets: Option<Arc<dyn RemoteHelperAssets>>) -> Self {
        Self {
            servers: Default::default(),
            passwords: Default::default(),
            ssh_config: SshConfigFile::user_default().unwrap_or_else(|error| {
                tracing::warn!(%error, "falling back to default ssh config location");
                SshConfigFile::default_location(".ssh/config")
            }),
            helper_assets,
            connections: Default::default(),
            connecting: Default::default(),
            desired_connections: Default::default(),
            states: Default::default(),
            ready_connections: Default::default(),
            directories: Default::default(),
            controls: Default::default(),
            admission: Arc::new(Mutex::new(true)),
            closing: Default::default(),
            operations: TaskTracker::new(),
        }
    }
    /// Loads saved credentials only for a configured alias with an empty cache.
    pub async fn hydrate_server_password<E>(
        &self,
        alias: &str,
        load: impl FnOnce(&str) -> Result<Option<String>, E> + Send,
    ) -> Result<(), E>
    where
        E: From<SshError>,
    {
        let _guard = self.control(alias).await.lock_owned().await;
        self.profile(alias).await?;
        if self
            .passwords
            .with(|passwords| passwords.contains_key(alias))
        {
            return Ok(());
        }
        // 别名锁让同一别名的读取、替换与删除保持有序；共享密码表在钥匙串读取期间保持
        // 未锁定，其他别名继续推进。读取与写入缓存之间没有 `.await`，调用方被取消时
        // 迟到的读取结果不会在删除之后恢复密码。
        run_blocking(|| {
            let loaded = load(alias)?;
            if let Some(password) = loaded.filter(|secret| !secret.is_empty()) {
                self.passwords.with(|passwords| {
                    passwords
                        .entry(alias.to_owned())
                        .or_insert_with(|| CachedPassword::Settled(Arc::new(password)));
                });
            }
            Ok(())
        })
    }

    /// Installs proposed credentials and records the exact update for conditional completion.
    pub async fn begin_password_attempt(
        &self,
        alias: &str,
        password: String,
    ) -> Result<SshPasswordAttempt, SshError> {
        if password.is_empty() {
            return Err(SshError::Protocol("SSH password must not be empty".into()));
        }
        let _guard = self.control(alias).await.lock_owned().await;
        self.profile(alias).await?;
        let installed = Arc::new(password);
        self.passwords.with(|passwords| {
            let previous = passwords.get(alias).and_then(CachedPassword::settled);
            passwords.insert(
                alias.to_owned(),
                CachedPassword::Attempt {
                    installed: installed.clone(),
                    previous,
                },
            );
        });
        Ok(SshPasswordAttempt {
            alias: alias.to_owned(),
            installed,
        })
    }

    /// Restores the previous password only while this attempt still owns the cache entry.
    pub async fn rollback_password_attempt(&self, attempt: SshPasswordAttempt) -> bool {
        let _guard = self.control(&attempt.alias).await.lock_owned().await;
        self.passwords.with(|passwords| {
            if let Some(CachedPassword::Attempt {
                installed,
                previous,
            }) = passwords.get(&attempt.alias)
                && Arc::ptr_eq(installed, &attempt.installed)
            {
                match previous.clone() {
                    Some(password) => {
                        passwords.insert(attempt.alias.clone(), CachedPassword::Settled(password));
                    }
                    None => {
                        passwords.remove(&attempt.alias);
                    }
                }
                true
            } else {
                false
            }
        })
    }

    /// Accepts the password only if this attempt still owns it. The persistence callback can
    /// be a no-op for session-only credentials. `false` means the attempt was superseded.
    pub async fn persist_password_attempt<E>(
        &self,
        attempt: SshPasswordAttempt,
        persist: impl FnOnce(&str) -> Result<(), E> + Send,
    ) -> Result<bool, E> {
        let _guard = self.control(&attempt.alias).await.lock_owned().await;
        let owned = self.passwords.with(|passwords| {
            if !matches!(passwords.get(&attempt.alias), Some(CachedPassword::Attempt { installed, .. }) if Arc::ptr_eq(installed, &attempt.installed))
            {
                return false;
            }
            passwords.insert(
                attempt.alias.clone(),
                CachedPassword::Settled(attempt.installed.clone()),
            );
            true
        });
        if !owned {
            return Ok(false);
        }
        // 钥匙串写入在阻塞执行环境完成，期间不持有密码表锁。
        run_blocking(|| persist(attempt.installed.as_str()))?;
        Ok(true)
    }

    fn supersede_password_attempt(&self, alias: &str) {
        self.passwords.with(|passwords| {
            if let Some(CachedPassword::Attempt { previous, .. }) = passwords.get(alias) {
                match previous.clone() {
                    Some(password) => {
                        passwords.insert(alias.to_owned(), CachedPassword::Settled(password));
                    }
                    None => {
                        passwords.remove(alias);
                    }
                }
            }
        });
    }

    /// Persists a password update and retires the connection using the previous credentials.
    /// `persist` reports whether the stored password changed. `on_changed` runs before
    /// disconnect while this alias still excludes new connections.
    pub async fn update_server_password<E>(
        &self,
        expected: &SshServerProfile,
        password: Option<String>,
        persist: impl FnOnce(Option<&str>) -> Result<bool, E> + Send,
        on_changed: impl FnOnce(&str) + Send,
    ) -> Result<SshConfigCommit<()>, E>
    where
        E: From<SshError>,
    {
        let alias = &expected.alias;
        let _guard = self.control(alias).await.lock_owned().await;
        if self.profile(alias).await? != *expected {
            return Err(
                SshError::Protocol("SSH profile changed before password update".into()).into(),
            );
        }
        let password = password.filter(|secret| !secret.is_empty());
        // 钥匙串写入在阻塞执行环境完成，期间不持有密码表锁。
        let stored_changed = run_blocking(|| persist(password.as_deref()))?;
        let cached_changed = self.passwords.with(|passwords| {
            let changed = passwords
                .get(alias)
                .is_some_and(|previous| Some(previous.value()) != password.as_deref());
            match password {
                Some(password) => {
                    passwords.insert(alias.clone(), CachedPassword::Settled(Arc::new(password)));
                }
                None => {
                    passwords.remove(alias);
                }
            }
            changed
        });
        let changed = stored_changed || cached_changed;
        let disconnect_error = if changed {
            on_changed(alias);
            self.disconnect_server_inner(alias, None).await.err()
        } else {
            None
        };
        Ok(SshConfigCommit {
            value: (),
            changed,
            disconnect_error,
        })
    }

    /// 读取当前进程内缓存的服务器 SSH 密码。
    pub async fn server_password(&self, server_id: &str) -> Option<String> {
        self.passwords.with(|passwords| {
            passwords
                .get(server_id)
                .map(|password| password.value().to_owned())
        })
    }

    /// 判断当前进程内是否持有该服务器的非空 SSH 密码。
    pub async fn has_server_password(&self, server_id: &str) -> bool {
        self.passwords.with(|passwords| {
            passwords
                .get(server_id)
                .is_some_and(|secret| !secret.value().is_empty())
        })
    }

    /// Reloads SSH config and retires connections to profiles that changed or disappeared.
    /// Read errors leave the config untouched. Closure errors accompany the applied changes.
    pub async fn reload_servers(&self) -> Result<SshReloadReport, SshError> {
        let observed = self.read_server_entries().await?;
        let candidates: BTreeSet<_> = {
            let current = self.servers.read().await;
            current
                .keys()
                .chain(observed.keys())
                .filter(|alias| current.get(*alias) != observed.get(*alias))
                .cloned()
                .collect()
        };
        let mut report = SshReloadReport::default();
        if candidates.is_empty() {
            return Ok(report);
        }
        // Acquire multiple alias locks in stable order. Save and delete hold only their own lock.
        let mut controls = Vec::with_capacity(candidates.len());
        for alias in candidates {
            let control = self.control(&alias).await.lock_owned().await;
            controls.push((alias, control));
        }
        // A concurrent save or delete may have advanced the first snapshot. Re-read under the
        // affected locks and publish only those aliases, leaving concurrent updates elsewhere intact.
        let mut observed = self.read_server_entries().await?;
        let mut updates = Vec::new();
        for (alias, _control) in &controls {
            let previous = self.servers.read().await.get(alias).cloned();
            let next = observed.remove(alias);
            if previous == next {
                continue;
            }
            if let Some(previous) = &previous
                && next.as_ref().map(|entry| &entry.profile) != Some(&previous.profile)
            {
                self.supersede_password_attempt(alias);
                // Until publication the selected connection still belongs to the old profile.
                if let Err(error) = self.disconnect_server_inner(alias, None).await {
                    report.disconnect_errors.insert(alias.clone(), error);
                }
                report.changed_aliases.push(alias.clone());
            }
            updates.push((alias.clone(), next));
        }
        let mut current = self.servers.write().await;
        for (alias, next) in updates {
            match next {
                Some(entry) => {
                    current.insert(alias, entry);
                }
                None => {
                    current.remove(&alias);
                }
            }
        }
        Ok(report)
    }

    async fn read_server_entries(&self) -> Result<HashMap<String, SshConfigEntry>, SshError> {
        Ok(self
            .ssh_config
            .read()
            .await?
            .into_iter()
            .map(|entry| (entry.profile.alias.clone(), entry))
            .collect())
    }

    /// 返回按别名稳定排序的服务器条目（含是否为 anywork 管理块）。
    pub async fn list_servers(&self) -> Vec<SshConfigEntry> {
        let mut servers = self
            .servers
            .read()
            .await
            .values()
            .cloned()
            .collect::<Vec<_>>();
        servers.sort_by(|left, right| left.profile.alias.cmp(&right.profile.alias));
        servers
    }

    /// Commits a managed SSH profile. A changed profile is announced with the alias
    /// lock held, before disconnect. Rejected edits leave the current profile untouched.
    pub async fn save_server(
        &self,
        profile: SshServerProfile,
        on_changed: impl FnOnce(&str) + Send,
    ) -> Result<SshConfigCommit<SshServerProfile>, SshError> {
        validate_profile(&profile)?;
        let _guard = self.control(&profile.alias).await.lock_owned().await;
        let previous = self
            .servers
            .read()
            .await
            .get(&profile.alias)
            .map(|entry| entry.profile.clone());
        self.ssh_config
            .upsert_managed(std::slice::from_ref(&profile))
            .await?;
        let changed = previous.as_ref() != Some(&profile);
        let disconnect_error = if changed {
            self.supersede_password_attempt(&profile.alias);
            on_changed(&profile.alias);
            self.disconnect_server_inner(&profile.alias, None)
                .await
                .err()
        } else {
            None
        };
        self.ensure_state(&profile.alias).await;
        self.servers.write().await.insert(
            profile.alias.clone(),
            SshConfigEntry {
                profile: profile.clone(),
                managed: true,
            },
        );
        Ok(SshConfigCommit {
            value: profile,
            changed,
            disconnect_error,
        })
    }

    /// Clears saved credentials before publishing removal of a managed SSH profile.
    /// `clear_password` reports whether saved credentials actually changed. After a change,
    /// `on_changed` runs once and the old connection is retired even if the config write fails.
    pub async fn delete_server<E>(
        &self,
        server_id: &str,
        clear_password: impl FnOnce(&str) -> Result<bool, E> + Send,
        on_changed: impl FnOnce(&str) + Send,
    ) -> Result<SshConfigCommit<()>, E>
    where
        E: From<SshError>,
    {
        let _guard = self.control(server_id).await.lock_owned().await;
        let removal = self.ssh_config.prepare_remove_managed(server_id).await?;
        // 清除钥匙串与撤销缓存之间没有 `.await`，取消不会留下“凭据已清除但仍授权”的
        // 缓存；密码表锁在钥匙串清除期间保持未锁定，其他别名继续推进。
        let (stored_changed, cached_changed) = run_blocking(|| {
            let stored_changed = clear_password(server_id)?;
            let cached_changed = self
                .passwords
                .with(|passwords| passwords.remove(server_id).is_some());
            Ok::<_, E>((stored_changed, cached_changed))
        })?;
        let credentials_changed = stored_changed || cached_changed;
        let mut on_changed = Some(on_changed);
        if credentials_changed && let Some(notify) = on_changed.take() {
            notify(server_id);
        }
        if let Err(error) = removal.commit().await {
            if credentials_changed
                && let Err(cleanup) = self.disconnect_server_inner(server_id, None).await
            {
                tracing::warn!(alias = server_id, %cleanup, "SSH cleanup failed after clearing credentials");
            }
            return Err(error.into());
        }
        if let Some(notify) = on_changed {
            notify(server_id);
        }
        let disconnect_error = self.disconnect_server_inner(server_id, None).await.err();
        self.servers.write().await.remove(server_id);
        if disconnect_error.is_none() {
            self.states.write().await.remove(server_id);
        }
        Ok(SshConfigCommit {
            value: (),
            changed: true,
            disconnect_error,
        })
    }

    /// 读取服务器的 canonical 连接状态。
    pub async fn connection_snapshot(
        &self,
        server_id: &str,
    ) -> Result<SshConnectionSnapshot, SshError> {
        let sender = self.ensure_state(server_id).await;
        let state = sender.borrow().clone();
        Ok(SshConnectionSnapshot {
            alias: server_id.to_string(),
            state,
        })
    }

    /// 订阅服务器连接状态；订阅本身不会建立连接。
    pub async fn subscribe_state(&self, server_id: &str) -> watch::Receiver<SshConnectionState> {
        self.ensure_state(server_id).await.subscribe()
    }

    /// Observe successful transport publication for one alias without opening a connection.
    pub async fn subscribe_executor(&self, alias: &str) -> watch::Receiver<Option<ExecutorId>> {
        let connections = self.connections.lock().await;
        let mut updates = self
            .ready_connections
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        updates.retain(|_, sender| sender.receiver_count() != 0);
        updates
            .entry(alias.to_owned())
            .or_insert_with(|| {
                watch::Sender::new(
                    connections
                        .get(alias)
                        .filter(|entry| entry.is_available())
                        .map(|entry| entry.executor.id()),
                )
            })
            .subscribe()
    }

    /// 完成架构探测、helper bootstrap 与协议握手。
    pub async fn test_connection(
        &self,
        server_id: &str,
    ) -> Result<SshConnectionSnapshot, SshError> {
        self.connect_server(server_id).await?;
        self.connection_snapshot(server_id).await
    }

    /// Explicit Connect/open actions coalesce one in-flight initialization.
    pub async fn connect_server(&self, server_id: &str) -> Result<(), SshError> {
        let _admitted = self.admit_connection().await?;
        let control = self.control(server_id).await;
        let guard = tokio::select! {guard=control.lock_owned()=>guard,_=self.closing.cancelled()=>return Err(SshError::ManagerClosing)};
        if self
            .connections
            .lock()
            .await
            .get(server_id)
            .is_some_and(|connection| connection.is_available())
        {
            return Ok(());
        }
        let intent = self
            .desired_connections
            .write()
            .await
            .entry(server_id.into())
            .or_default()
            .clone();
        let mut result = {
            let mut connecting = self.connecting.lock().await;
            if let Some(attempt) = connecting.get(server_id) {
                attempt.result.clone()
            } else {
                let (send, receive) = watch::channel(None);
                connecting.insert(
                    server_id.into(),
                    ConnectionAttempt {
                        intent: intent.clone(),
                        result: receive.clone(),
                    },
                );
                let manager = self.clone();
                let alias = server_id.to_owned();
                let intent = intent.clone();
                self.operations.spawn(async move {
                    let result = manager.connect_once(&alias, intent).await;
                    manager.connecting.lock().await.remove(&alias);
                    send.send_replace(Some(result));
                });
                receive
            }
        };
        drop(guard);
        tokio::select! {
            _=self.closing.cancelled()=>Err(SshError::ManagerClosing),
            _=intent.cancelled.cancelled()=>Err(SshError::Cancelled),
            result=result.wait_for(Option::is_some)=>result.map_err(|_|SshError::Disconnected)?.as_ref().cloned().unwrap_or(Err(SshError::Disconnected)),
        }
    }
    async fn set_intent_state(
        &self,
        alias: &str,
        intent: &Arc<ConnectionIntent>,
        state: SshConnectionState,
    ) {
        let desired = self.desired_connections.read().await;
        if desired
            .get(alias)
            .is_some_and(|current| Arc::ptr_eq(current, intent))
            && !intent.cancelled.is_cancelled()
        {
            self.ensure_state(alias).await.send_replace(state);
        }
    }
    async fn control(&self, alias: &str) -> ServerControl {
        self.controls
            .lock()
            .await
            .entry(alias.into())
            .or_default()
            .clone()
    }
    pub async fn disconnect_server(&self, alias: &str) -> Result<(), SshError> {
        let _guard = self.control(alias).await.lock_owned().await;
        self.disconnect_server_inner(alias, None).await
    }

    /// Disconnects only the current connection with this executor ID.
    /// An absent connection or a different generation leaves the alias untouched.
    pub async fn disconnect_server_if_executor(
        &self,
        alias: &str,
        executor: ExecutorId,
    ) -> Result<(), SshError> {
        let _guard = self.control(alias).await.lock_owned().await;
        self.disconnect_server_inner(alias, Some(executor)).await
    }

    async fn disconnect_server_inner(
        &self,
        alias: &str,
        expected: Option<ExecutorId>,
    ) -> Result<(), SshError> {
        let (intent, connection) = {
            // Connection publication holds a read lock on the intent through insertion.
            // Compare the generation and remove the intent before releasing the write lock.
            let mut desired = self.desired_connections.write().await;
            let connections = self.connections.lock().await;
            let connection = connections.get(alias).cloned();
            if let Some(expected) = expected
                && connection
                    .as_ref()
                    .is_none_or(|connection| connection.executor.id() != expected)
            {
                return Ok(());
            }
            if let Some(connection) = &connection {
                self.retire_executor(alias, connection, &connections);
            }
            (desired.remove(alias), connection)
        };
        if let Some(intent) = intent {
            intent.cancelled.cancel();
        }
        let attempt = self.connecting.lock().await.get(alias).cloned();
        if let Some(attempt) = attempt {
            attempt.intent.cancelled.cancel();
            let mut result = attempt.result;
            let _ = result.wait_for(Option::is_some).await;
        }
        self.set_state(alias, SshConnectionState::Closing).await;
        let cursors: Vec<_> = self
            .directories
            .lock()
            .await
            .iter()
            .filter(|(_, cursor)| cursor.alias == alias)
            .map(|(key, _)| key.clone())
            .collect();
        for key in cursors {
            self.close_directory(alias, key).await?;
        }
        if let Some(connection) = connection {
            self.close_owned_connection(alias, connection).await?;
        }
        self.set_state(alias, SshConnectionState::Disconnected)
            .await;
        Ok(())
    }
    /// The button creates a fresh server; old handles remain closed.
    pub async fn reconnect_server(&self, alias: &str) -> Result<(), SshError> {
        self.disconnect_server(alias).await?;
        self.connect_server(alias).await
    }
    async fn active_connection(&self, alias: &str) -> Result<Arc<SshConnection>, SshError> {
        self.connections
            .lock()
            .await
            .get(alias)
            .cloned()
            .filter(|connection| connection.is_available())
            .ok_or(SshError::Disconnected)
    }
    pub async fn open_workspace(
        &self,
        alias: &str,
        path: String,
    ) -> Result<ExecutorWorkspaceFileBackend, SshError> {
        Ok(self.open_workspace_binding(alias, path).await?.files())
    }
    pub async fn open_workspace_binding(
        &self,
        alias: &str,
        path: String,
    ) -> Result<SshWorkspaceBinding, SshError> {
        let _admitted = self.admit_connection().await?;
        self.connect_server(alias).await?;
        let connection = self.active_connection(alias).await?;
        self.workspace_binding(connection, path).await
    }
    /// Resolves a path on the current connection without starting a new transport.
    pub async fn active_workspace_binding(
        &self,
        alias: &str,
        path: String,
    ) -> Result<SshWorkspaceBinding, SshError> {
        let _admitted = self.admit_connection().await?;
        let connection = self.active_connection(alias).await?;
        self.workspace_binding(connection, path).await
    }

    /// Resolve on the observed live generation, without opening or adopting a newer connection.
    pub async fn active_workspace_binding_for_executor(
        &self,
        alias: &str,
        path: String,
        executor: ExecutorId,
    ) -> Result<SshWorkspaceBinding, SshError> {
        let _admitted = self.admit_connection().await?;
        let connection = self.active_connection(alias).await?;
        if connection.executor.id() != executor {
            return Err(SshError::Disconnected);
        }
        let binding = self.workspace_binding(connection.clone(), path).await?;
        if !Arc::ptr_eq(&self.active_connection(alias).await?, &connection) {
            return Err(SshError::Disconnected);
        }
        Ok(binding)
    }

    async fn install_connection(&self, alias: &str, connection: Arc<SshConnection>) {
        let mut connections = self.connections.lock().await;
        let executor = connection.executor.id();
        connections.insert(alias.to_owned(), connection);
        self.publish_executor(alias, Some(executor));
    }

    fn retire_executor(
        &self,
        alias: &str,
        connection: &Arc<SshConnection>,
        connections: &HashMap<String, Arc<SshConnection>>,
    ) {
        connection.retiring.cancel();
        if connections
            .get(alias)
            .is_some_and(|current| Arc::ptr_eq(current, connection))
        {
            self.publish_executor(alias, None);
        }
    }

    // Called while the connection table is locked; publication and subscribing use that order.
    fn publish_executor(&self, alias: &str, executor: Option<ExecutorId>) {
        if let Some(updates) = self
            .ready_connections
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(alias)
        {
            updates.send_if_modified(|current| {
                if *current == executor {
                    return false;
                }
                *current = executor;
                true
            });
        }
    }

    pub async fn open_workspace_binding_on_connection(
        &self,
        alias: &str,
        frozen: &ExecutorWorkspaceFileBackend,
        path: String,
    ) -> Result<SshWorkspaceBinding, SshError> {
        let _admitted = self.admit_connection().await?;
        let connection = self.active_connection(alias).await?;
        if frozen.executor().id() != connection.executor.id() {
            return Err(SshError::Disconnected);
        }
        self.workspace_binding(connection, path).await
    }
    async fn workspace_binding(
        &self,
        connection: Arc<SshConnection>,
        path: String,
    ) -> Result<SshWorkspaceBinding, SshError> {
        let executor = connection.executor.clone();
        let root = executor.path(&path)?;
        let root = executor.fs().canonicalize(&root).await?;
        if !executor
            .fs()
            .metadata(&root)
            .await?
            .is_some_and(|metadata| metadata.is_dir)
        {
            return Err(SshError::Protocol(
                "workspace root is not a directory".into(),
            ));
        }
        let environment = execution_environment(executor.target_info())?;
        Ok(SshWorkspaceBinding {
            profile: connection.profile.clone(),
            execution: crate::command::WorkspaceExecutionBinding::new(executor, root.as_str())?,
            execution_environment: environment,
        })
    }
    pub async fn browse_directories(
        &self,
        alias: &str,
        path: Option<String>,
        cursor: Option<String>,
    ) -> Result<crate::remote::RemoteDirectoryListing, SshError> {
        let _admitted = self.admit_connection().await?;
        let (key, state) = if let Some(key) = cursor {
            let state = self
                .directories
                .lock()
                .await
                .get(&key)
                .cloned()
                .ok_or_else(|| SshError::Protocol("directory cursor is closed".into()))?;
            let active = self.active_connection(alias).await?;
            if state.alias != alias
                || state.executor != active.executor.id()
                || path.as_ref().is_some_and(|path| path != &state.path)
            {
                return Err(SshError::Protocol(
                    "directory cursor belongs to another connection or path".into(),
                ));
            }
            (key, state)
        } else {
            self.connect_server(alias).await?;
            let connection = self.active_connection(alias).await?;
            let path = path
                .or_else(|| connection.executor.target_info().home.clone())
                .unwrap_or_else(|| connection.executor.target_info().initial_directory.clone());
            let target = connection
                .executor
                .fs()
                .canonicalize(&connection.executor.path(path)?)
                .await?;
            let reader = connection.executor.fs().read_dir(&target).await?;
            static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
            let key = format!(
                "directory-{}",
                NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
            );
            let state = Arc::new(BrowseCursor {
                alias: alias.into(),
                executor: connection.executor.id(),
                path: target.as_str().into(),
                parent: connection
                    .executor
                    .parent_path(&target)?
                    .map(|path| path.as_str().into()),
                reader: Mutex::new(BrowseReader {
                    reader: Some(reader),
                    pending: None,
                }),
                stop: CancellationToken::new(),
            });
            self.directories
                .lock()
                .await
                .insert(key.clone(), state.clone());
            (key, state)
        };
        let work = async {
            let mut held = state.reader.lock().await;
            let mut entries = Vec::new();
            loop {
                let entry = match held.pending.take() {
                    Some(entry) => Some(entry),
                    None => match held.reader.as_mut() {
                        Some(reader) => reader.next().await?,
                        None => return Err(SshError::Cancelled),
                    },
                };
                let Some(entry) = entry else {
                    return Ok((entries, false));
                };
                if !entry.is_dir {
                    continue;
                }
                if entries.len() == 128 {
                    held.pending = Some(entry);
                    return Ok((entries, true));
                }
                entries.push(crate::remote::RemoteDirectoryEntry {
                    name: entry.name,
                    path: entry.path,
                    is_directory: true,
                    is_symlink: entry.is_symlink,
                });
            }
        };
        let result = tokio::select! {result=work=>result,_=state.stop.cancelled()=>Err(SshError::Cancelled),_=self.closing.cancelled()=>Err(SshError::ManagerClosing)};
        let (mut entries, more) = match result {
            Ok(result) => result,
            Err(error) => {
                self.close_directory(alias, key).await?;
                return Err(error);
            }
        };
        entries.sort_by(|left, right| left.name.cmp(&right.name));
        let next_cursor = if more {
            Some(key)
        } else {
            self.close_directory(alias, key).await?;
            None
        };
        Ok(crate::remote::RemoteDirectoryListing {
            parent: state.parent.clone(),
            path: state.path.clone(),
            entries,
            next_cursor,
        })
    }
    pub async fn close_directory(&self, alias: &str, key: String) -> Result<(), SshError> {
        let cursor = {
            let mut cursors = self.directories.lock().await;
            if cursors
                .get(&key)
                .is_some_and(|cursor| cursor.alias != alias)
            {
                return Err(SshError::Protocol(
                    "directory cursor belongs to another server".into(),
                ));
            }
            cursors.remove(&key)
        };
        if let Some(cursor) = cursor {
            cursor.stop.cancel();
            let mut held = cursor.reader.lock().await;
            held.reader.take();
            held.pending.take();
        }
        Ok(())
    }
    async fn profile(&self, alias: &str) -> Result<SshServerProfile, SshError> {
        self.servers
            .read()
            .await
            .get(alias)
            .map(|entry| entry.profile.clone())
            .ok_or_else(|| SshError::Protocol("SSH server is not configured".into()))
    }
    async fn ensure_state(&self, alias: &str) -> watch::Sender<SshConnectionState> {
        self.states
            .write()
            .await
            .entry(alias.into())
            .or_insert_with(|| watch::channel(SshConnectionState::Disconnected).0)
            .clone()
    }
    async fn set_state(&self, alias: &str, state: SshConnectionState) {
        self.ensure_state(alias).await.send_replace(state);
    }
}
/// 在阻塞执行环境完成钥匙串等同步 I/O，运行时继续服务其他任务。
///
/// 调用方传入的是借用型闭包，无法满足 `spawn_blocking` 的 `'static` 要求；多线程运行时
/// 下用 `block_in_place` 让出当前 worker，单线程运行时没有其他任务需要保护，直接执行。
/// 闭包内没有 `.await`，因此调用方取消不会打断“凭据副作用 + 缓存更新”这一整体。
fn run_blocking<T>(work: impl FnOnce() -> T) -> T {
    match tokio::runtime::Handle::try_current() {
        Ok(handle)
            if matches!(
                handle.runtime_flavor(),
                tokio::runtime::RuntimeFlavor::MultiThread
            ) =>
        {
            tokio::task::block_in_place(work)
        }
        _ => work(),
    }
}

fn execution_environment(
    info: &pl_remote_helper::TargetInfo,
) -> Result<crate::environment::ExecutionEnvironment, SshError> {
    use crate::environment::{ExecutionEnvironment, ExecutionOs, ShellDialect};
    if info.os != "linux" {
        return Err(SshError::Protocol("SSH target must be Linux".into()));
    }
    let shell = info
        .shell
        .as_deref()
        .ok_or_else(|| SshError::Protocol("target shell is unavailable".into()))?;
    let dialect = match shell.rsplit('/').next() {
        Some("bash") => ShellDialect::Bash,
        Some("sh" | "dash" | "ash") => ShellDialect::Sh,
        _ => {
            return Err(SshError::Protocol(
                "unsupported target command shell".into(),
            ));
        }
    };
    let mut environment = ExecutionEnvironment::for_ssh(ExecutionOs::Linux, dialect, shell);
    environment.arch = Some(info.arch.clone());
    Ok(environment)
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    async fn failing_connection(
        manager: &SshManager,
        profile: &SshServerProfile,
    ) -> anyhow::Result<Executor> {
        let executor = Executor::local()?;
        let mut command = tokio::process::Command::new("/bin/sh");
        command.args(["-c", "exit 17"]);
        let process = pl_remote_helper::process::wrap_parent_bound_command(command).spawn()?;
        manager
            .install_connection(
                &profile.alias,
                Arc::new(SshConnection {
                    profile: Arc::new(profile.clone()),
                    executor: executor.clone(),
                    retiring: CancellationToken::new(),
                    process: Mutex::new(process),
                    close: Mutex::new(None),
                }),
            )
            .await;
        Ok(executor)
    }

    #[tokio::test]
    async fn executor_binding_tracks_replacement_without_ready_display() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let manager = SshManager::new(None, None)
            .with_ssh_config(SshConfigFile::at(dir.path().join("config")));
        let profile = SshServerProfile {
            alias: "fixture".into(),
            host_name: "localhost".into(),
            port: 22,
            username: "fixture".into(),
            identity_file: None,
        };
        let path = dir.path().to_string_lossy().into_owned();
        let mut generations = manager.subscribe_executor(&profile.alias).await;
        let display = manager.subscribe_state(&profile.alias).await;
        let mut previous = None;
        for port in [22, 23, 22] {
            let executor = failing_connection(
                &manager,
                &SshServerProfile {
                    port,
                    ..profile.clone()
                },
            )
            .await?;
            let connection = manager.active_connection(&profile.alias).await?;
            assert!(generations.has_changed()?);
            assert_eq!(*generations.borrow_and_update(), Some(executor.id()));
            assert_eq!(*display.borrow(), SshConnectionState::Disconnected);
            let binding = manager
                .active_workspace_binding_for_executor(&profile.alias, path.clone(), executor.id())
                .await?;
            assert_eq!(binding.execution.executor().id(), executor.id());
            if let Some(previous) = previous {
                assert!(matches!(
                    manager
                        .active_workspace_binding_for_executor(
                            &profile.alias,
                            path.clone(),
                            previous
                        )
                        .await,
                    Err(SshError::Disconnected)
                ));
            }
            assert!(
                manager
                    .close_owned_connection(&profile.alias, connection)
                    .await
                    .is_err()
            );
            assert!(generations.has_changed()?);
            assert_eq!(*generations.borrow_and_update(), None);
            previous = Some(executor.id());
        }
        manager.shutdown().await?;
        Ok(())
    }

    #[tokio::test]
    async fn edits_publish_before_returning_connection_cleanup_errors() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let config = SshConfigFile::at(dir.path().join("config"));
        let manager = SshManager::new(None, None).with_ssh_config(config.clone());
        let profile = SshServerProfile {
            alias: "commit-fixture".into(),
            host_name: "localhost".into(),
            port: 22,
            username: "fixture".into(),
            identity_file: None,
        };
        manager
            .save_server(profile.clone(), |_| {})
            .await?
            .into_result()?;
        let old = failing_connection(&manager, &profile).await?;
        let unchanged = manager
            .save_server(profile.clone(), |_| panic!("unchanged profile revoked"))
            .await?;
        assert!(!unchanged.changed && !old.is_closed());
        unchanged.into_result()?;

        let invalidated = AtomicBool::new(false);
        let changed = SshServerProfile {
            port: 23,
            ..profile
        };
        let saved = manager
            .save_server(changed.clone(), |alias| {
                assert_eq!(alias, changed.alias);
                assert!(!old.is_closed());
                invalidated.store(true, Ordering::Relaxed);
            })
            .await?;
        assert!(invalidated.load(Ordering::Relaxed) && old.is_closed());
        assert!(saved.changed && saved.disconnect_error.is_some());
        assert_eq!(saved.value, changed);
        assert_eq!(manager.profile(&changed.alias).await?, changed);
        assert_eq!(config.read().await?[0].profile, changed);

        let old = failing_connection(&manager, &changed).await?;
        let failed = manager
            .update_server_password(
                &changed,
                Some("fixture-only".into()),
                |_| Err(SshError::Protocol("credential store failed".into())),
                |_| panic!("failed persistence revoked the binding"),
            )
            .await;
        assert!(failed.is_err());
        assert!(!old.is_closed());
        assert!(!manager.has_server_password(&changed.alias).await);

        invalidated.store(false, Ordering::Relaxed);
        let persisted = AtomicBool::new(false);
        let credentials = manager
            .update_server_password(
                &changed,
                Some("fixture-only".into()),
                |value| {
                    assert_eq!(value, Some("fixture-only"));
                    persisted.store(true, Ordering::Relaxed);
                    Ok::<_, SshError>(true)
                },
                |_| {
                    assert!(persisted.load(Ordering::Relaxed));
                    assert!(!old.is_closed());
                    invalidated.store(true, Ordering::Relaxed);
                },
            )
            .await?;
        assert!(invalidated.load(Ordering::Relaxed) && old.is_closed());
        assert!(credentials.changed && credentials.disconnect_error.is_some());
        assert!(manager.has_server_password(&changed.alias).await);

        let old = failing_connection(&manager, &changed).await?;
        let notifications = AtomicUsize::new(0);
        let deleted = manager
            .delete_server(
                &changed.alias,
                |_| Ok::<_, SshError>(true),
                |alias| {
                    assert_eq!(alias, changed.alias);
                    assert!(!old.is_closed());
                    notifications.fetch_add(1, Ordering::Relaxed);
                },
            )
            .await?;
        assert_eq!(notifications.load(Ordering::Relaxed), 1);
        assert!(old.is_closed());
        assert!(deleted.changed && deleted.disconnect_error.is_some());
        assert!(manager.list_servers().await.is_empty());
        assert!(config.read().await?.is_empty());
        assert!(!manager.has_server_password(&changed.alias).await);
        manager.shutdown().await?;
        Ok(())
    }

    #[tokio::test]
    async fn deleting_a_profile_requires_credential_clear_and_retires_on_config_write_failure()
    -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let config = SshConfigFile::at(dir.path().join("config"));
        let manual = b"Host manual\n  HostName manual.invalid\n  User nobody\n";
        std::fs::write(config.path(), manual)?;
        let manager = SshManager::new(None, None).with_ssh_config(config.clone());
        let profile = SshServerProfile {
            alias: "delete-fixture".into(),
            host_name: "localhost".into(),
            port: 22,
            username: "fixture".into(),
            identity_file: None,
        };
        manager
            .save_server(profile.clone(), |_| {})
            .await?
            .into_result()?;
        let rejected = manager
            .delete_server::<SshError>(
                "manual",
                |_| panic!("manual alias reached the credential store"),
                |_| panic!("manual alias was invalidated"),
            )
            .await;
        assert!(rejected.unwrap_err().to_string().contains("hand-written"));

        let old = failing_connection(&manager, &profile).await?;
        let persisted = std::sync::Mutex::new(Some("synthetic-password".to_owned()));
        manager
            .hydrate_server_password(&profile.alias, |_| {
                Ok::<_, SshError>(persisted.lock().unwrap().clone())
            })
            .await?;
        let original = std::fs::read(config.path())?;
        let failed = manager
            .delete_server(
                &profile.alias,
                |_| Err(SshError::Protocol("credential store unavailable".into())),
                |_| panic!("failed credential deletion revoked a live binding"),
            )
            .await
            .unwrap_err();
        assert!(failed.to_string().contains("credential store unavailable"));
        assert_eq!(std::fs::read(config.path())?, original);
        assert_eq!(manager.profile(&profile.alias).await?, profile);
        assert!(!old.is_closed() && manager.has_server_password(&profile.alias).await);
        assert!(persisted.lock().unwrap().is_some());

        let notifications = AtomicUsize::new(0);
        let saved_config = dir.path().join("saved-config");
        let failed = manager
            .delete_server(
                &profile.alias,
                |_| {
                    std::fs::rename(config.path(), &saved_config)?;
                    std::fs::create_dir(config.path())?;
                    Ok::<_, SshError>(persisted.lock().unwrap().take().is_some())
                },
                |_| {
                    assert!(!old.is_closed());
                    notifications.fetch_add(1, Ordering::Relaxed);
                },
            )
            .await
            .unwrap_err();
        assert!(matches!(failed, SshError::HostIo(_)), "{failed}");
        assert_eq!(notifications.load(Ordering::Relaxed), 1);
        assert!(old.is_closed());
        assert!(!manager.has_server_password(&profile.alias).await);
        assert!(persisted.lock().unwrap().is_none());
        assert_eq!(manager.profile(&profile.alias).await?, profile);

        std::fs::remove_dir(config.path())?;
        std::fs::rename(saved_config, config.path())?;
        manager
            .delete_server(&profile.alias, |_| Ok::<_, SshError>(false), |_| {})
            .await?
            .into_result()?;
        assert_eq!(std::fs::read(config.path())?, manual);
        manager.shutdown().await?;
        Ok(())
    }

    #[tokio::test]
    async fn password_attempts_cannot_rollback_or_persist_over_a_newer_update() -> anyhow::Result<()>
    {
        let dir = tempfile::tempdir()?;
        let manager = SshManager::new(None, None)
            .with_ssh_config(SshConfigFile::at(dir.path().join("config")));
        let profile = SshServerProfile {
            alias: "auth-fixture".into(),
            host_name: "localhost".into(),
            port: 22,
            username: "fixture".into(),
            identity_file: None,
        };
        let alias = &profile.alias;
        manager
            .save_server(profile.clone(), |_| {})
            .await?
            .into_result()?;
        manager
            .hydrate_server_password(alias, |_| Ok::<_, SshError>(Some("original".into())))
            .await?;

        let older = manager.begin_password_attempt(alias, "same".into()).await?;
        let newer = manager.begin_password_attempt(alias, "same".into()).await?;
        assert!(!manager.rollback_password_attempt(older).await);
        assert!(manager.rollback_password_attempt(newer).await);
        assert_eq!(
            manager.server_password(alias).await.as_deref(),
            Some("original")
        );

        let stale = manager.begin_password_attempt(alias, "old".into()).await?;
        manager
            .update_server_password(
                &profile,
                Some("replacement".into()),
                |_| Ok::<_, SshError>(true),
                |_| {},
            )
            .await?
            .into_result()?;
        assert!(
            !manager
                .persist_password_attempt::<SshError>(stale, |_| panic!(
                    "superseded password persisted"
                ))
                .await?
        );
        assert_eq!(
            manager.server_password(alias).await.as_deref(),
            Some("replacement")
        );
        Ok(())
    }

    fn ordered_profile(alias: &str) -> SshServerProfile {
        SshServerProfile {
            alias: alias.into(),
            host_name: "localhost".into(),
            port: 22,
            username: "fixture".into(),
            identity_file: None,
        }
    }

    /// 一个别名卡在钥匙串读取时，另一个别名的凭据读写仍可完成。
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn credential_read_for_one_alias_does_not_block_another_alias() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let manager = SshManager::new(None, None)
            .with_ssh_config(SshConfigFile::at(dir.path().join("config")));
        for alias in ["slow", "fast"] {
            manager
                .save_server(ordered_profile(alias), |_| {})
                .await?
                .into_result()?;
        }
        let (entered_tx, entered_rx) = tokio::sync::oneshot::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
        let slow_manager = manager.clone();
        let slow = tokio::spawn(async move {
            slow_manager
                .hydrate_server_password("slow", move |_| {
                    let _ = entered_tx.send(());
                    let _ = release_rx.recv();
                    Ok::<_, SshError>(Some("slow-secret".into()))
                })
                .await
        });
        entered_rx.await?;
        // 读取仍在钥匙串内阻塞；此时另一个别名必须能独立完成。
        let fast = tokio::time::timeout(
            std::time::Duration::from_secs(10),
            manager
                .hydrate_server_password("fast", |_| Ok::<_, SshError>(Some("fast-secret".into()))),
        )
        .await;
        release_tx.send(()).ok();
        slow.await??;
        fast.expect("另一个别名被钥匙串读取阻塞")?;
        assert_eq!(
            manager.server_password("slow").await.as_deref(),
            Some("slow-secret")
        );
        assert_eq!(
            manager.server_password("fast").await.as_deref(),
            Some("fast-secret")
        );
        Ok(())
    }

    /// 同别名有序：删除等待迟到的读取，且迟到的读取不能恢复已删除的密码。
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn late_credential_read_cannot_restore_a_deleted_password() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let manager = SshManager::new(None, None)
            .with_ssh_config(SshConfigFile::at(dir.path().join("config")));
        manager
            .save_server(ordered_profile("ordered"), |_| {})
            .await?
            .into_result()?;
        let store = Arc::new(std::sync::Mutex::new(Some("stored".to_owned())));
        let events = Arc::new(std::sync::Mutex::new(Vec::<&'static str>::new()));
        let (entered_tx, entered_rx) = tokio::sync::oneshot::channel();
        let (cleared_tx, cleared_rx) = std::sync::mpsc::channel::<()>();

        let hydrate_manager = manager.clone();
        let hydrate_store = store.clone();
        let hydrate_events = events.clone();
        let hydrate = tokio::spawn(async move {
            hydrate_manager
                .hydrate_server_password("ordered", move |_| {
                    let loaded = hydrate_store
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .clone();
                    hydrate_events
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .push("read-start");
                    let _ = entered_tx.send(());
                    // 正确实现下删除必须等本别名锁，信号不会到达；限时等待只是失败兜底。
                    let _ = cleared_rx.recv_timeout(std::time::Duration::from_millis(500));
                    hydrate_events
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .push("read-return");
                    Ok::<_, SshError>(loaded)
                })
                .await
        });
        entered_rx.await?;

        let delete_manager = manager.clone();
        let delete_store = store.clone();
        let delete_events = events.clone();
        let delete = tokio::spawn(async move {
            delete_manager
                .delete_server(
                    "ordered",
                    move |_| {
                        delete_events
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner)
                            .push("clear");
                        let _ = cleared_tx.send(());
                        let had = delete_store
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner)
                            .take()
                            .is_some();
                        Ok::<_, SshError>(had)
                    },
                    |_| {},
                )
                .await
        });

        hydrate.await??;
        delete.await??.into_result()?;
        assert_eq!(
            *events
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
            vec!["read-start", "read-return", "clear"]
        );
        assert!(!manager.has_server_password("ordered").await);
        assert!(
            store
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .is_none()
        );
        Ok(())
    }

    /// 临时 askpass 目录随命令句柄释放，不遗留脚本。
    #[tokio::test]
    async fn askpass_directory_is_removed_with_the_prepared_command() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let config = SshConfigFile::at(dir.path().join("config"));
        let mut prepared =
            super::ssh::ssh_command(&ordered_profile("askpass"), &config, Some("secret")).await?;
        let script = prepared
            .command
            .command_mut()
            .as_std()
            .get_envs()
            .find(|(key, _)| key.to_str() == Some("SSH_ASKPASS"))
            .and_then(|(_, value)| value.map(std::path::PathBuf::from))
            .expect("SSH_ASKPASS is configured");
        assert!(script.is_file());
        let directory = script
            .parent()
            .expect("askpass script lives in a directory")
            .to_path_buf();
        drop(prepared);
        assert!(!directory.exists());
        Ok(())
    }
}
