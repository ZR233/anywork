mod acp;
mod catalog;
mod mcp;
mod mode_definitions;
mod profiles;
pub use mode_definitions::ModeDefinitionCommandOutcome;

use std::sync::{Arc, Mutex, RwLock};
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;

use crate::paths::unix_seconds;
use crate::ports::ThreadModeRegistry;
use crate::{PureError, Result};

use crate::StudioModelCatalogStatus;
use crate::agent_profile::NativeProfileCheck;
use crate::catalog_probe::{self, Observation};
use crate::{AgentProfilesResource, ConfigStore, McpCatalogResource, StudioConfig};
use pl_model::config::{AccountConfig, AccountId};
use pl_model::protocol::{StandaloneWebSearchDialect, providers};
use pl_studio_protocol::mode_types::ThreadModeDocument;
use pl_studio_protocol::thread_mode_id::ThreadModeId;
use std::collections::{BTreeMap, BTreeSet};

/// Settings desired state 的唯一进程内 owner。
///
/// 查询只克隆内存 snapshot；磁盘读写只发生在构造、显式 reload 或 CAS update command。
#[derive(Clone)]
pub struct ConfigRuntime {
    store: ConfigStore,
    command_lock: Arc<Mutex<()>>,
    state: Arc<RwLock<RuntimeState>>,
    settings_updates: watch::Sender<u64>,
    catalog_updates: watch::Sender<u64>,
    /// canonical Settings 提交的同步观察者（ACP 身份与账号用量 owner）。
    ///
    /// 配置 owner 强持有该观察者，观察者自身只以 `Weak` 引用运行时 owner，因此不会形成
    /// ConfigRuntime ↔ 运行时 owner 的 `Arc` 环。
    settings_observer: Arc<Mutex<Vec<Arc<dyn SettingsCommitObserver>>>>,
    /// 配置 owner 持有的 canonical Agent Profiles 资源；命令路径扫描，查询只读缓存。
    profiles: AgentProfilesResource,
    disable_subagents: bool,
    run_budget: Option<pl_model::runtime::RunBudget>,
    acp: super::AcpDefinitionsResource,
    /// 配置 owner 持有的按环境作用域组织的单文件 MCP 配置目录资源。
    mcp_catalog: McpCatalogResource,
    /// 账号或设置提交刷新 MCP 目录后待通知活跃会话协调的作用域集合。
    pending_mcp_reconcile: Arc<Mutex<BTreeSet<crate::McpScope>>>,
    /// 配置 owner 独占的 Mode 注册表；注册表类型由工作模式领域持有，配置域只经端口发布。
    modes: Arc<dyn ThreadModeRegistry>,
    mode_updates: Arc<watch::Sender<()>>,
    /// 文件定义的完整编辑文档；查询只读该缓存，不扫描目录。
    mode_documents: Arc<RwLock<BTreeMap<ThreadModeId, ThreadModeDocument>>>,
}

type NativeModelKey = pl_model::config::AccountModelKey;

struct RuntimeState {
    native_revision: u64,
    native_tools: watch::Sender<u64>,
    native_models: BTreeMap<(NativeModelKey, bool), watch::Sender<u64>>,
    #[cfg(test)]
    native_search_plan_calls: usize,
    desired: StudioConfig,
    snapshot: ConfigRuntimeSnapshot,
    catalog: ModelCatalogRuntimeSnapshot,
    observations: BTreeMap<AccountId, Observation>,
    closing: bool,
    /// Target delivery metadata from the original settings/catalog clocks; no business mirror.
    account_projection_revisions: BTreeMap<crate::AccountIdentity, (u64, u64)>,
}

impl RuntimeState {
    fn observe_native_config(&mut self, next: &StudioConfig) {
        let current = &self.snapshot.config;
        let tools_changed = current.runtime != next.runtime
            || current.skills != next.skills
            || current.web_search != next.web_search
            || current.deepseek_web_search != next.deepseek_web_search;
        if current.models != next.models || tools_changed {
            self.native_revision = self.native_revision.saturating_add(1);
        }
        // Images is a shared tool, but its only account dependency is the selected backend.
        // Use the same resolver as Thread assembly and ignore declarations with no usable backend.
        let accounts_changed = current.models.accounts != next.models.accounts;
        let image_changed = accounts_changed
            && match (
                current.models.image_generation_backend(),
                next.models.image_generation_backend(),
            ) {
                (Ok(before), Ok(after)) => before.backend != after.backend,
                (Err(_), Err(_)) => false,
                _ => true,
            };
        if tools_changed || image_changed {
            self.native_tools.send_modify(|revision| *revision += 1);
        }
        self.native_models
            .retain(|_, updates| updates.receiver_count() != 0);
        if !accounts_changed || self.native_models.is_empty() {
            return;
        }
        let before = &current.models.accounts;
        let after = &next.models.accounts;
        let changed_accounts: BTreeSet<_> = before
            .iter()
            .filter_map(|(account, config)| (after.get(account) != Some(config)).then_some(account))
            .chain(
                after
                    .keys()
                    .filter(|account| !before.contains_key(*account)),
            )
            .collect();
        let search_dialects = changed_search_dialects(
            changed_accounts
                .iter()
                .flat_map(|account| [before.get(*account), after.get(*account)])
                .flatten(),
        );
        for ((key, primary), updates) in &self.native_models {
            let Ok(account) = AccountId::new(key.account_id.clone()) else {
                continue;
            };
            let search_dialects = if *primary {
                search_dialects.as_slice()
            } else {
                &[]
            };
            if (changed_accounts.contains(&account) || !search_dialects.is_empty())
                && native_model_changed(
                    current,
                    next,
                    account,
                    &key.model_id,
                    search_dialects,
                    #[cfg(test)]
                    &mut self.native_search_plan_calls,
                )
            {
                updates.send_modify(|revision| *revision += 1);
            }
        }
    }
}

fn changed_search_dialects<'a>(
    accounts: impl Iterator<Item = &'a AccountConfig>,
) -> Vec<StandaloneWebSearchDialect> {
    let supported = [
        providers::openai::SEARCH_DIALECT,
        providers::deepseek::SEARCH_DIALECT,
    ];
    let mut changed = Vec::new();
    for account in accounts {
        match pl_tool::search::standalone_search_candidate_dialect(account) {
            Ok(Some(dialect)) if supported.contains(&dialect) && !changed.contains(&dialect) => {
                changed.push(dialect);
            }
            Ok(_) => {}
            Err(_) => return supported.into(),
        }
    }
    changed
}

fn native_model_changed(
    before: &StudioConfig,
    after: &StudioConfig,
    account_id: AccountId,
    model_id: &str,
    search_dialects: &[StandaloneWebSearchDialect],
    #[cfg(test)] search_plan_calls: &mut usize,
) -> bool {
    let selector = pl_model::config::ModelRouteConfig {
        account_id,
        model_id: model_id.to_owned(),
        effort: None,
    };
    let role = crate::desired::root_agent_route_id();
    match (
        before.models.resolve_route(role.clone(), &selector),
        after.models.resolve_route(role, &selector),
    ) {
        (Ok(previous), Ok(next)) => {
            previous.endpoint != next.endpoint
                || previous.model != next.model
                || previous.context != next.context
                || previous.billing_context != next.billing_context
                || (previous.model.spec.capabilities.supports_function_calling()
                    && search_dialects.iter().any(|dialect| {
                        #[cfg(test)]
                        {
                            *search_plan_calls += 2;
                        }
                        search_tool_changed(before, after, &previous, &next, dialect)
                    }))
        }
        (Err(_), Err(_)) => false,
        _ => true,
    }
}

fn search_tool_changed(
    before: &StudioConfig,
    after: &StudioConfig,
    previous: &pl_model::config::ResolvedModelRoute,
    next: &pl_model::config::ResolvedModelRoute,
    dialect: &StandaloneWebSearchDialect,
) -> bool {
    let plan = |config: &StudioConfig, route: &pl_model::config::ResolvedModelRoute| {
        if *dialect == providers::openai::SEARCH_DIALECT {
            pl_tool::search::plan_openai_web_search(&config.models, route, &config.web_search)
        } else {
            pl_tool::search::plan_deepseek_web_search(
                &config.models,
                route,
                &crate::desired::deepseek_search_options(config),
            )
        }
    };
    match (plan(before, previous), plan(after, next)) {
        (Ok(before), Ok(after)) => !before.same_tool_backend(&after),
        (Err(_), Err(_)) => false,
        _ => true,
    }
}

/// canonical Settings 提交的同步观察者。
///
/// 在 Settings command 锁内、状态发布之后被调用：实现必须是同步、非阻塞的，不得等待 IO、
/// 用户输入或进程退出，也不得重入配置 owner。它把"已提交的 canonical revision"交给需要与该
/// revision 严格对齐的 owner（例如 ACP 接入身份），因此同一 revision 的读取与准入不会与提交
/// 交错。
pub trait SettingsCommitObserver: Send + Sync {
    /// 已提交的 canonical 设置 revision 与其内容。
    fn settings_committed(&self, snapshot: &ConfigRuntimeSnapshot);
}

/// 已校验 Studio 配置及其单调 revision。
///
/// `config` 是带当前目录 overlay 的运行时解析配置，供模型路由和执行路径使用。
/// `canonical_config` 是持久化的配置事实源，目录刷新不会修改它，也不会提升这个
/// snapshot 的 revision。
#[derive(Debug, Clone, PartialEq)]
pub struct ConfigRuntimeSnapshot {
    pub revision: u64,
    pub updated_at: i64,
    pub config: StudioConfig,
    /// Read-only ACP resource snapshot from the same command publication boundary.
    pub acp: super::AcpDefinitionsSnapshot,
    canonical_config: StudioConfig,
    usage_query_revisions: BTreeMap<AccountId, u64>,
}

impl ConfigRuntimeSnapshot {
    pub fn canonical_config(&self) -> &StudioConfig {
        &self.canonical_config
    }

    pub fn usage_query_revision(&self, account: &AccountId) -> Option<u64> {
        self.usage_query_revisions.get(account).copied()
    }
}

/// 独立的模型目录 canonical snapshot。
///
/// 目录刷新只推进这个 revision；配置写入可以同时更新目录内容，但不会把两个时钟
/// 合并到同一个快照中。
#[derive(Debug, Clone, PartialEq)]
pub struct ModelCatalogRuntimeSnapshot {
    pub revision: u64,
    pub updated_at: i64,
    pub catalogs: BTreeMap<AccountId, StudioModelCatalogStatus>,
}

/// Parameters resolved from one configuration revision for a newly created product Agent.
#[derive(Clone)]
pub struct ResolvedAgentProfile {
    /// The same snapshot used for Profile and route resolution, for coherent resource assembly.
    pub config: StudioConfig,
    pub revision: u64,
    pub profile: crate::AgentProfileSnapshot,
    pub definition: crate::AgentDefinitionSnapshot,
    pub binding: crate::AgentBinding,
    pub route: pl_model::config::ResolvedModelRoute,
    /// Same snapshot's usage query revision for `route.account_id`, frozen at resolution time.
    pub usage_query_revision: Option<u64>,
}

impl std::fmt::Debug for ResolvedAgentProfile {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("ResolvedAgentProfile")
            .field("revision", &self.revision)
            .field("profile_id", &self.profile.profile_id)
            .finish_non_exhaustive()
    }
}

/// Stable Settings owner failures used by transport adapters.
///
/// 错误类别由配置域持有；Runtime 只消费，不再保留第二份定义。
pub use pl_studio_config::ConfigRuntimeError;

type ConfigRuntimeResult<T> = std::result::Result<T, ConfigRuntimeError>;

impl ConfigRuntime {
    /// Apply the invocation's delegation policy before distributing runtime handles.
    pub fn with_subagents_disabled(mut self, disabled: bool) -> Self {
        self.disable_subagents = disabled;
        self
    }

    pub fn subagents_disabled(&self) -> bool {
        self.disable_subagents
    }

    /// Keep execution limits out of the persisted settings and model route identity.
    pub fn with_run_budget(mut self, budget: Option<pl_model::runtime::RunBudget>) -> Self {
        self.run_budget = budget;
        self
    }

    /// Binds each new provider request to the current account/model admission state.
    /// Existing in-flight requests retain their frozen route; only new requests are rejected.
    pub fn bind_model_route(
        &self,
        route: &pl_model::config::ResolvedModelRoute,
    ) -> anyhow::Result<pl_model::runtime::ModelRuntime> {
        let state = self.state.clone();
        let account_id = route.account_id.clone();
        let model_id = route.model.spec.metadata.model_id.clone();
        let mut runtime = pl_model::runtime::from_route(route)?;
        if let Some(budget) = &self.run_budget {
            runtime = runtime.with_run_budget(budget.clone());
        }
        Ok(runtime.with_request_admission(Arc::new(move || {
            let state = state.read().map_err(|_| config_runtime_poisoned())?;
            state
                .snapshot
                .config
                .models
                .validate_model_selection(&account_id, &model_id)
        })))
    }

    /// 本 owner 使用的内置 Agent 目录端口；保留 ID 与系统 Profile 判定共用同一份事实。
    pub fn agents(&self) -> &dyn crate::ports::AgentDefinitionCatalog {
        self.store.agents()
    }

    /// 本 owner 持有的内置 Agent 目录句柄。
    pub fn agent_catalog(&self) -> Arc<dyn crate::ports::AgentDefinitionCatalog> {
        self.store.agent_catalog()
    }

    /// Test fixture entry: read current configuration documents without startup schema maintenance.
    ///
    /// 只供隔离夹具使用：它不做启动期 schema 维护，也不写回历史资源。
    pub fn initialize_current_for_test(
        store: ConfigStore,
        modes: Arc<dyn ThreadModeRegistry>,
    ) -> ConfigRuntimeResult<Self> {
        Self::initialize_with_native_check(
            store,
            NativeProfileCheck::OnScan,
            ConfigStore::load_current_for_initialization,
            modes,
        )
    }

    /// Only Studio startup, while holding the existing instance lock, may write
    /// historical configuration resources or resume a schema migration journal.
    pub fn initialize_for_startup(
        store: ConfigStore,
        defer_native_profile_check: bool,
        modes: Arc<dyn ThreadModeRegistry>,
    ) -> ConfigRuntimeResult<Self> {
        let native_check = if defer_native_profile_check {
            NativeProfileCheck::OnDispatch
        } else {
            NativeProfileCheck::OnScan
        };
        Self::initialize_with_native_check(
            store,
            native_check,
            ConfigStore::load_for_startup,
            modes,
        )
    }

    fn initialize_with_native_check(
        store: ConfigStore,
        native_check: NativeProfileCheck,
        load: fn(&ConfigStore) -> ConfigRuntimeResult<StudioConfig>,
        modes: Arc<dyn ThreadModeRegistry>,
    ) -> ConfigRuntimeResult<Self> {
        store
            .agents()
            .validate_startup_entries()
            .map_err(ConfigRuntimeError::BundledAgentCatalog)?;
        let desired = load(&store)?;
        let user_profiles =
            super::AgentProfileCatalog::load_validated(store.paths(), store.agents())?;
        let observations = reconcile_model_catalog(
            store.paths(),
            &desired,
            &BTreeMap::new(),
            1,
            store.cached_model_migration(),
        )?;
        let mut config = effective_runtime_config(&desired, &observations, None)?;
        config.validate_declarations(|| store.agents().child_ids())?;
        // All startup overlays have been validated before any routes are handed out.
        commit_staged_catalogs(&mut config)?;
        // canonical Agent Profiles 资源：启动装载一次扫描，之后查询/订阅只读缓存。
        let acp = super::AcpDefinitionsResource::new(
            store.paths().acp_dir(),
            store.paths().reads_user_configuration(),
        );
        let acp_snapshot = acp.read();
        let profiles = AgentProfilesResource::with_catalog(
            super::AgentProfileCatalog::from_validated(
                user_profiles,
                &config,
                &acp_snapshot,
                native_check,
                store.agents(),
            ),
            native_check,
            store.agent_catalog(),
        );
        let mcp_catalog = McpCatalogResource::new(store.paths(), &config.models);
        let mode_documents = mode_definitions::initialize(store.paths(), modes.as_ref())
            .map_err(ConfigRuntimeError::ModeDefinitions)?;
        Ok(Self {
            store,
            command_lock: Arc::new(Mutex::new(())),
            settings_updates: watch::Sender::new(1),
            catalog_updates: watch::Sender::new(1),
            settings_observer: Arc::new(Mutex::new(Vec::new())),
            pending_mcp_reconcile: Arc::new(Mutex::new(BTreeSet::new())),
            state: Arc::new(RwLock::new(RuntimeState {
                native_revision: 1,
                native_tools: watch::Sender::new(1),
                native_models: BTreeMap::new(),
                #[cfg(test)]
                native_search_plan_calls: 0,
                account_projection_revisions: initial_account_projection_revisions(
                    &desired,
                    &acp_snapshot,
                ),
                desired: desired.clone(),
                closing: false,
                snapshot: ConfigRuntimeSnapshot {
                    revision: 1,
                    updated_at: unix_seconds(),
                    config: config.clone(),
                    acp: acp_snapshot,
                    usage_query_revisions: config
                        .models
                        .accounts
                        .keys()
                        .cloned()
                        .map(|id| (id, 1))
                        .collect(),
                    canonical_config: desired,
                },
                catalog: ModelCatalogRuntimeSnapshot {
                    revision: 1,
                    updated_at: unix_seconds(),
                    catalogs: statuses(&observations),
                },
                observations,
            })),
            profiles,
            disable_subagents: false,
            run_budget: None,
            acp,
            mcp_catalog,
            modes,
            mode_updates: Arc::new(watch::Sender::new(())),
            mode_documents: Arc::new(RwLock::new(mode_documents)),
        })
    }

    pub fn uses_user_configuration(&self) -> bool {
        self.store.paths().reads_user_configuration()
    }

    /// 返回内存 canonical snapshot，不访问磁盘。
    pub fn read(&self) -> ConfigRuntimeResult<ConfigRuntimeSnapshot> {
        self.state
            .read()
            .map(|state| state.snapshot.clone())
            .map_err(|_| config_runtime_poisoned())
    }

    /// The qualification and the public payload's source revision share one committed cut.
    pub fn with_account_projection<T>(
        &self,
        identity: &crate::AccountIdentity,
        cancellation: &[&CancellationToken],
        read: impl FnOnce(
            &ConfigRuntimeSnapshot,
            &ModelCatalogRuntimeSnapshot,
            Option<(u64, u64)>,
        ) -> anyhow::Result<Option<T>>,
    ) -> anyhow::Result<Option<T>> {
        self.with_configuration_observation(cancellation, |state| {
            read(
                &state.snapshot,
                &state.catalog,
                state.account_projection_revisions.get(identity).copied(),
            )
        })
    }

    /// Qualification for credential claims, including callers already inside a Settings command.
    pub fn account_configuration_revision(
        &self,
        identity: &crate::AccountIdentity,
    ) -> ConfigRuntimeResult<Option<u64>> {
        let state = self.state.read().map_err(|_| config_runtime_poisoned())?;
        Ok(state
            .account_projection_revisions
            .get(identity)
            .map(|revisions| revisions.0))
    }

    /// Coherent configuration and directory watermarks from one owner read lock.
    pub fn read_with_catalog(
        &self,
    ) -> ConfigRuntimeResult<(ConfigRuntimeSnapshot, ModelCatalogRuntimeSnapshot)> {
        let state = self.state.read().map_err(|_| config_runtime_poisoned())?;
        Ok((state.snapshot.clone(), state.catalog.clone()))
    }

    pub fn subscribe_native_tools(&self) -> ConfigRuntimeResult<watch::Receiver<u64>> {
        let state = self.state.read().map_err(|_| config_runtime_poisoned())?;
        Ok(state.native_tools.subscribe())
    }

    pub fn subscribe_native_model(
        &self,
        key: NativeModelKey,
        primary: bool,
    ) -> ConfigRuntimeResult<watch::Receiver<u64>> {
        let mut state = self.state.write().map_err(|_| config_runtime_poisoned())?;
        state
            .native_models
            .retain(|_, updates| updates.receiver_count() != 0);
        Ok(state
            .native_models
            .entry((key, primary))
            .or_insert_with(|| watch::Sender::new(1))
            .subscribe())
    }

    #[cfg(test)]
    pub fn native_search_plan_calls(&self) -> ConfigRuntimeResult<usize> {
        let state = self.state.read().map_err(|_| config_runtime_poisoned())?;
        Ok(state.native_search_plan_calls)
    }

    pub fn native_configuration(&self) -> ConfigRuntimeResult<(StudioConfig, u64)> {
        let state = self.state.read().map_err(|_| config_runtime_poisoned())?;
        Ok((state.snapshot.config.clone(), state.native_revision))
    }

    /// Snapshot and Native runtime revision read from one lock cut so callers can
    /// freeze `usage_query_revision` alongside the resolved route credentials.
    pub fn native_snapshot(&self) -> ConfigRuntimeResult<(ConfigRuntimeSnapshot, u64)> {
        let state = self.state.read().map_err(|_| config_runtime_poisoned())?;
        Ok((state.snapshot.clone(), state.native_revision))
    }

    pub fn native_runtime_revision(&self) -> ConfigRuntimeResult<u64> {
        let state = self.state.read().map_err(|_| config_runtime_poisoned())?;
        Ok(state.native_revision)
    }

    /// 安装 Settings 提交观察者，并在同一 command 边界内立即观察当前 canonical 快照。
    ///
    /// 安装与首次观察都在 command 锁内完成，因此不会出现"提交已发生但观察者还没装上"的缺口。
    pub fn install_settings_observer(
        &self,
        observer: Arc<dyn SettingsCommitObserver>,
    ) -> ConfigRuntimeResult<()> {
        let _command = self
            .command_lock
            .lock()
            .map_err(|_| config_runtime_poisoned())?;
        let snapshot = {
            let state = self.state.read().map_err(|_| config_runtime_poisoned())?;
            state.snapshot.clone()
        };
        self.settings_observer
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(Arc::clone(&observer));
        observer.settings_committed(&snapshot);
        Ok(())
    }

    /// 同一 command 边界内借用已提交切面。回调不得执行 IO 或重入配置 owner。
    pub fn with_consistent_snapshot<T>(
        &self,
        run: impl FnOnce(&ConfigRuntimeSnapshot, &ModelCatalogRuntimeSnapshot) -> T,
    ) -> ConfigRuntimeResult<T> {
        self.with_committed_state(|state| run(&state.snapshot, &state.catalog))
    }

    pub fn with_observed_snapshot<T>(
        &self,
        cancellation: &[&CancellationToken],
        read: impl FnOnce(
            &ConfigRuntimeSnapshot,
            &ModelCatalogRuntimeSnapshot,
        ) -> anyhow::Result<Option<T>>,
    ) -> anyhow::Result<Option<T>> {
        self.with_configuration_observation(cancellation, |state| {
            read(&state.snapshot, &state.catalog)
        })
    }

    fn with_configuration_observation<T>(
        &self,
        cancellation: &[&CancellationToken],
        read: impl FnOnce(&RuntimeState) -> anyhow::Result<Option<T>>,
    ) -> anyhow::Result<Option<T>> {
        self.with_committed_state(|state| {
            // The close command takes this same lock, after the runtime seals observations.
            if !cancellation.is_empty()
                && (state.closing || cancellation.iter().any(|token| token.is_cancelled()))
            {
                return Ok(None);
            }
            read(state)
        })?
    }

    fn with_committed_state<T>(
        &self,
        read: impl FnOnce(&RuntimeState) -> T,
    ) -> ConfigRuntimeResult<T> {
        let _command = self
            .command_lock
            .lock()
            .map_err(|_| config_runtime_poisoned())?;
        let state = self.state.read().map_err(|_| config_runtime_poisoned())?;
        Ok(read(&state))
    }

    /// Settings and ACP are read within the command cut, using the existing redacted projection.
    pub fn subscribe_settings(&self) -> watch::Receiver<u64> {
        self.settings_updates.subscribe()
    }

    /// 在 command 锁内同步通知已提交的 canonical revision。
    fn notify_settings_committed(&self, snapshot: &ConfigRuntimeSnapshot) {
        let observers = self
            .settings_observer
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        for observer in observers {
            observer.settings_committed(snapshot);
        }
        self.settings_updates.send_replace(snapshot.revision);
    }

    /// Commits an in-memory observation at the same boundary as input invalidation.
    /// The callback must not await, perform IO, or re-enter this config owner.
    pub fn if_usage_query_current(
        &self,
        account: &AccountId,
        revision: u64,
        commit: impl FnOnce(),
    ) -> ConfigRuntimeResult<bool> {
        let state = self.state.read().map_err(|_| config_runtime_poisoned())?;
        if state.closing || state.snapshot.usage_query_revision(account) != Some(revision) {
            return Ok(false);
        }
        commit();
        Ok(true)
    }

    /// 返回独立的模型目录 snapshot，不访问磁盘。
    pub fn read_catalog(&self) -> ConfigRuntimeResult<ModelCatalogRuntimeSnapshot> {
        self.state
            .read()
            .map(|state| state.catalog.clone())
            .map_err(|_| config_runtime_poisoned())
    }

    /// 读取系统凭据库或当前进程租约中的 SSH 主机密码。
    pub fn load_ssh_password(&self, alias: &str) -> Result<Option<String>> {
        self.store.load_ssh_password(alias)
    }

    /// 将 SSH 主机密码保存到系统凭据库。
    pub fn save_ssh_password(&self, alias: &str, secret: &str) -> Result<()> {
        self.store.save_ssh_password(alias, secret)
    }

    /// 从系统凭据库删除指定 SSH 主机密码。
    pub fn delete_ssh_password(&self, alias: &str) -> Result<()> {
        self.store.delete_ssh_password(alias)
    }

    pub fn bot_credentials(&self) -> crate::bot_credentials::BotCredentialCapability {
        self.store.bot_credentials()
    }

    pub fn chatgpt_host_id(&self) -> Result<String> {
        self.store.document.chatgpt_host_id()
    }

    pub fn chatgpt_login_state(
        &self,
        account_id: &str,
        generation: &str,
    ) -> Result<pl_model_auth::chatgpt::ChatGptCredentialState> {
        self.store
            .document
            .chatgpt_login_state(account_id, generation)
    }

    pub fn load_chatgpt_pending_registration(
        &self,
        account_id: &str,
    ) -> Result<Option<pl_model_auth::chatgpt::ChatGptCredentialRecord>> {
        self.store
            .document
            .load_chatgpt_pending_registration(account_id)
    }

    pub fn save_chatgpt_pending_registration(
        &self,
        account_id: &str,
        record: &pl_model_auth::chatgpt::ChatGptCredentialRecord,
    ) -> Result<()> {
        self.store
            .document
            .save_chatgpt_pending_registration(account_id, record)
    }

    pub fn discard_chatgpt_pending_registration(
        &self,
        account_id: &str,
        expected_generation: &str,
    ) -> Result<()> {
        self.store
            .document
            .discard_chatgpt_pending_registration(account_id, expected_generation)
    }

    pub fn chatgpt_session(
        &self,
        id: &str,
        record: &pl_model_auth::chatgpt::ChatGptCredentialRecord,
    ) -> Result<pl_model_auth::chatgpt::ChatGptSession> {
        self.store.document.chatgpt_session(id, record)
    }

    /// 使用 expected revision 原子保存完整 desired config。
    pub fn replace(
        &self,
        expected_revision: u64,
        config: StudioConfig,
    ) -> ConfigRuntimeResult<ConfigRuntimeSnapshot> {
        self.update(expected_revision, |_| Ok(config))
    }

    /// 在串行 command 边界内变换、校验、持久化并发布配置。
    pub fn update(
        &self,
        expected_revision: u64,
        edit: impl FnOnce(&StudioConfig) -> Result<StudioConfig>,
    ) -> ConfigRuntimeResult<ConfigRuntimeSnapshot> {
        self.update_with_effective(expected_revision, |desired, _effective| edit(desired))
    }

    /// 在编辑 canonical desired config 时同时暴露当前 effective runtime
    /// config。模型目录观察是独立资源，路由选择必须能校验刚发现的模型，
    /// 但提交到磁盘的配置仍只能来自 desired，不能把目录 overlay 写回配置。
    pub fn update_with_effective(
        &self,
        expected_revision: impl Into<Option<u64>>,
        edit: impl FnOnce(&StudioConfig, &StudioConfig) -> Result<StudioConfig>,
    ) -> ConfigRuntimeResult<ConfigRuntimeSnapshot> {
        self.update_with_credential_intents(
            expected_revision,
            super::credential_commit::CredentialIntents::default(),
            edit,
        )
    }

    pub fn update_with_credential_intents(
        &self,
        expected_revision: impl Into<Option<u64>>,
        intents: super::credential_commit::CredentialIntents,
        edit: impl FnOnce(&StudioConfig, &StudioConfig) -> Result<StudioConfig>,
    ) -> ConfigRuntimeResult<ConfigRuntimeSnapshot> {
        let _command = self
            .command_lock
            .lock()
            .map_err(|_| config_runtime_poisoned())?;
        let before = self.snapshot_for_commit()?;
        if let Some(expected) = expected_revision.into() {
            ensure_revision(expected, before.snapshot.revision)?;
        }
        self.store.paths().ensure_user_configuration()?;
        let mut next_config = edit(&before.desired, &before.snapshot.config)?;
        crate::account_names::validate_native_names(
            &before.desired,
            &next_config,
            &before.snapshot.acp,
        )?;
        for account in next_config.models.accounts.values_mut() {
            account.clear_model_catalog_overlay();
        }
        let next_observations = reconcile_model_catalog(
            self.store.paths(),
            &next_config,
            &before.observations,
            before.snapshot.revision.saturating_add(1),
            self.store.cached_model_migration(),
        )?;
        let effective = effective_runtime_config(&next_config, &next_observations, Some(&before))?;
        effective.validate_declarations(|| self.store.agents().child_ids())?;
        validate_changed_selections(&before.desired, &effective)?;

        self.commit_and_publish_snapshot(
            before,
            PreparedConfig {
                desired: next_config,
                effective,
                observations: next_observations,
            },
            ConfigCommit::Update(intents),
        )
    }

    /// 显式从磁盘重新加载配置；普通 read 永不调用此方法。
    pub fn reload_from_disk(
        &self,
        expected_revision: u64,
    ) -> ConfigRuntimeResult<ConfigRuntimeSnapshot> {
        let _command = self
            .command_lock
            .lock()
            .map_err(|_| config_runtime_poisoned())?;
        let before = self.snapshot_for_commit()?;
        ensure_revision(expected_revision, before.snapshot.revision)?;
        let desired = self.store.load_current_for_initialization()?;
        let next_observations = reconcile_model_catalog(
            self.store.paths(),
            &desired,
            &before.observations,
            before.snapshot.revision.saturating_add(1),
            self.store.cached_model_migration(),
        )?;
        let config = effective_runtime_config(&desired, &next_observations, Some(&before))?;
        config.validate_declarations(|| self.store.agents().child_ids())?;
        let profiles =
            super::AgentProfileCatalog::load_validated(self.store.paths(), self.store.agents())?;
        self.commit_and_publish_snapshot(
            before,
            PreparedConfig {
                desired,
                effective: config,
                observations: next_observations,
            },
            ConfigCommit::Reload(profiles),
        )
    }

    fn snapshot_for_commit(&self) -> ConfigRuntimeResult<ConfigBeforeCommit> {
        let state = self.state.read().map_err(|_| config_runtime_poisoned())?;
        if state.closing {
            return Err(PureError::ConfigError("settings owner is closing".into()).into());
        }
        Ok(ConfigBeforeCommit {
            snapshot: state.snapshot.clone(),
            catalog: state.catalog.clone(),
            desired: state.desired.clone(),
            observations: state.observations.clone(),
        })
    }

    /// Caller holds the command lock until derived resources and synchronous observers settle.
    fn commit_and_publish_snapshot(
        &self,
        before: ConfigBeforeCommit,
        prepared: PreparedConfig,
        commit: ConfigCommit,
    ) -> ConfigRuntimeResult<ConfigRuntimeSnapshot> {
        let ConfigBeforeCommit {
            snapshot: current,
            catalog: current_catalog,
            desired: previous,
            observations,
        } = before;
        let PreparedConfig {
            desired,
            effective: mut config,
            observations: next_observations,
        } = prepared;
        let catalogs = statuses(&next_observations);
        let reload = matches!(&commit, ConfigCommit::Reload(_));
        // File and credential work completes before runtime state, leases or observers change.
        let (acp, validated_profiles) = match commit {
            ConfigCommit::Update(intents) => {
                self.store.document.commit(&previous, &desired, &intents)?;
                (current.acp.clone(), None)
            }
            ConfigCommit::Reload(profiles) => (self.acp.reload(), Some(profiles)),
        };
        let mut state = self.state.write().map_err(|_| config_runtime_poisoned())?;
        commit_staged_catalogs(&mut config)?;
        let accounts_changed = config.models.accounts != current.config.models.accounts;
        let catalog_changed = reload || catalogs != current_catalog.catalogs || accounts_changed;
        let refresh_mcp = reload || accounts_changed;
        if !reload && desired == previous && !catalog_changed {
            return Ok(current);
        }
        let now = unix_seconds();
        let next = ConfigRuntimeSnapshot {
            revision: current.revision.saturating_add(1),
            updated_at: now,
            usage_query_revisions: next_usage_query_revisions(&current, &config),
            config,
            acp,
            canonical_config: desired.clone(),
        };
        let catalog = ModelCatalogRuntimeSnapshot {
            revision: current_catalog
                .revision
                .saturating_add(u64::from(catalog_changed)),
            updated_at: if catalog_changed {
                now
            } else {
                current_catalog.updated_at
            },
            catalogs,
        };
        let catalog_revision = catalog.revision;
        revoke_replaced_chatgpt_sessions(&previous, &desired);
        invalidate_observations(&observations, &next_observations);
        update_account_projection_revisions(&mut state, &next, &catalog);
        state.observe_native_config(&next.config);
        state.desired = desired;
        state.observations = next_observations;
        state.snapshot = next.clone();
        state.catalog = catalog;
        drop(state);

        if let Some(profiles) = validated_profiles {
            self.profiles
                .adopt_validated(profiles, &next.config, &next.acp);
        } else {
            self.profiles
                .adopt_scan(self.store.paths(), &next.config, &next.acp);
        }
        if refresh_mcp {
            let affected = self
                .mcp_catalog
                .refresh_all_scopes(self.store.paths(), &next.config.models);
            if !affected.is_empty() {
                self.pending_mcp_reconcile
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .extend(affected);
            }
        }
        self.notify_settings_committed(&next);
        if catalog_changed {
            self.catalog_updates.send_replace(catalog_revision);
        }
        Ok(next)
    }
}

struct ConfigBeforeCommit {
    snapshot: ConfigRuntimeSnapshot,
    catalog: ModelCatalogRuntimeSnapshot,
    desired: StudioConfig,
    observations: BTreeMap<AccountId, Observation>,
}

struct PreparedConfig {
    desired: StudioConfig,
    effective: StudioConfig,
    observations: BTreeMap<AccountId, Observation>,
}

enum ConfigCommit {
    Update(super::credential_commit::CredentialIntents),
    Reload(Vec<crate::AgentProfile>),
}

fn revoke_replaced_chatgpt_sessions(previous: &StudioConfig, next: &StudioConfig) {
    for (id, account) in &previous.models.accounts {
        if let Some(session) = &account.chatgpt_session {
            let retained = next
                .models
                .accounts
                .get(id)
                .and_then(|account| account.chatgpt_session.as_ref());
            if retained != Some(session) {
                session.revoke_local();
            }
        }
    }
}

fn initial_account_projection_revisions(
    config: &StudioConfig,
    acp: &super::AcpDefinitionsSnapshot,
) -> BTreeMap<crate::AccountIdentity, (u64, u64)> {
    use crate::AccountIdentity;
    config
        .models
        .accounts
        .keys()
        .map(|id| AccountIdentity::Native {
            account_id: id.to_string(),
        })
        .chain(acp.definitions.keys().map(|id| AccountIdentity::Acp {
            account_id: id.clone(),
        }))
        .map(|identity| (identity, (1, 1)))
        .collect()
}

fn update_account_projection_revisions(
    state: &mut RuntimeState,
    next: &ConfigRuntimeSnapshot,
    catalog: &ModelCatalogRuntimeSnapshot,
) {
    use crate::AccountIdentity;
    let mut revisions = BTreeMap::new();
    for (id, account) in &next.canonical_config.models.accounts {
        let identity = AccountIdentity::Native {
            account_id: id.to_string(),
        };
        let old = state.account_projection_revisions.get(&identity).copied();
        let same_config = state.desired.models.accounts.get(id) == Some(account)
            && default_account_model(&state.desired, id)
                == default_account_model(&next.canonical_config, id)
            && state.snapshot.usage_query_revision(id) == next.usage_query_revision(id);
        let same_catalog = state.snapshot.config.models.accounts.get(id)
            == next.config.models.accounts.get(id)
            && state.catalog.catalogs.get(id) == catalog.catalogs.get(id);
        revisions.insert(
            identity,
            (
                old.filter(|_| same_config)
                    .map_or(next.revision, |value| value.0),
                old.filter(|_| same_catalog)
                    .map_or(catalog.revision, |value| value.1),
            ),
        );
    }
    for (id, account) in &next.acp.definitions {
        let identity = AccountIdentity::Acp {
            account_id: id.clone(),
        };
        let revision = state
            .account_projection_revisions
            .get(&identity)
            .filter(|_| state.snapshot.acp.definitions.get(id) == Some(account))
            .map_or(next.revision, |value| value.0);
        revisions.insert(identity, (revision, 0));
    }
    state.account_projection_revisions = revisions;
}

fn default_account_model<'a>(
    config: &'a StudioConfig,
    id: &AccountId,
) -> (Option<&'a str>, Option<&'a str>) {
    let auto = config
        .mode_model_routes
        .get(&ThreadModeId::auto())
        .filter(|route| &route.account_id == id)
        .map(|route| route.model_id.as_str());
    let role = config
        .models
        .routes
        .values()
        .find(|route| &route.account_id == id)
        .map(|route| route.model_id.as_str());
    (auto, role)
}

fn next_usage_query_revisions(
    previous: &ConfigRuntimeSnapshot,
    config: &StudioConfig,
) -> BTreeMap<AccountId, u64> {
    config
        .models
        .accounts
        .iter()
        .map(|(id, account)| {
            let unchanged = previous.config.models.accounts.get(id).is_some_and(|old| {
                old.protocol == account.protocol
                    && old.authentication == account.authentication
                    && old.chatgpt_session == account.chatgpt_session
                    && old.template_id() == account.template_id()
                    && old.base_url == account.base_url
                    && old.http_headers == account.http_headers
                    && old.resolved_bearer_token() == account.resolved_bearer_token()
            });
            let revision = if unchanged {
                previous
                    .usage_query_revision(id)
                    .unwrap_or(previous.revision)
            } else {
                // Use a fresh owner-local waterline also after delete/recreate,
                // so an old request cannot match a new instance with the same id.
                previous.revision.saturating_add(1)
            };
            (id.clone(), revision)
        })
        .collect()
}

fn statuses(
    observations: &BTreeMap<AccountId, Observation>,
) -> BTreeMap<AccountId, StudioModelCatalogStatus> {
    observations
        .iter()
        .map(|(id, observation)| (id.clone(), observation.status.clone()))
        .collect()
}

/// 构造执行路径与 settings 视图使用的 effective 配置。
///
/// 只应用目录 overlay 与产品固定策略；`canonical_config`/desired 仍是持久化事实源。
fn reconcile_model_catalog(
    paths: &crate::ConfigPaths,
    desired: &StudioConfig,
    previous: &BTreeMap<AccountId, catalog_probe::Observation>,
    generation: u64,
    migration: crate::ports::CachedModelMigration,
) -> Result<BTreeMap<AccountId, catalog_probe::Observation>> {
    let directory = paths
        .reads_user_configuration()
        .then(|| paths.model_catalogs_dir());
    crate::model_catalog::reconcile(
        directory.as_deref(),
        desired,
        previous,
        generation,
        migration,
    )
}

fn effective_runtime_config(
    desired: &StudioConfig,
    observations: &BTreeMap<AccountId, Observation>,
    before: Option<&ConfigBeforeCommit>,
) -> Result<StudioConfig> {
    let mut config = crate::model_catalog::stage_effective(desired, observations, |id| {
        let next = observations.get(id)?;
        let Some(before) = before else {
            // A transient host has no discovery cache. Only retain a supplied
            // subscription inventory validated against the current registration.
            let account = desired.models.accounts.get(id)?;
            return (!next.status.supported && account.has_model_catalog_overlay())
                .then_some(account);
        };
        let previous = before.observations.get(id)?;
        if previous.generation != next.generation
            || previous.identity != next.identity
            || before.desired.models.accounts.get(id) != desired.models.accounts.get(id)
        {
            return None;
        }
        before.snapshot.config.models.accounts.get(id)
    })?;
    config.runtime.enforce_fixed_permission_mode();
    Ok(config)
}

fn commit_staged_catalogs(config: &mut StudioConfig) -> Result<()> {
    for account in config.models.accounts.values_mut() {
        account.commit_chatgpt_catalog_overlay()?;
    }
    Ok(())
}

fn invalidate_observations(
    old: &BTreeMap<AccountId, Observation>,
    next: &BTreeMap<AccountId, Observation>,
) {
    for (id, observation) in old {
        if next
            .get(id)
            .is_none_or(|next| next.generation != observation.generation)
        {
            observation.cancellation.cancel();
        }
    }
}

fn validate_changed_selections(old: &StudioConfig, next: &StudioConfig) -> Result<()> {
    use pl_model::config::{AgentRoleId, ModelRouteAvailability, ModelRouteConfig};

    crate::speech::SpeechService::Input.validate_changed_selection(old, next)?;
    crate::speech::SpeechService::ReadAloud.validate_changed_selection(old, next)?;

    let validate_route = |role: AgentRoleId, route: &ModelRouteConfig| -> Result<()> {
        if next
            .models
            .accounts
            .get(&route.account_id)
            .is_some_and(AccountConfig::uses_chatgpt_subscription)
        {
            // Validate selection against the staged declarations without constructing a
            // runtime binding (which may only be created after durable publication).
            if next.models.route_availability(route)? != ModelRouteAvailability::Available {
                return Err(PureError::ConfigError(format!(
                    "role {role} selects an unavailable ChatGPT model: {}.{}",
                    route.account_id, route.model_id
                )));
            }
        } else {
            next.models.resolve_route(role, route)?;
        }
        Ok(())
    };
    for (role, route) in &next.models.routes {
        if old.models.routes.get(role) != Some(route) {
            validate_route(role.clone(), route)?;
        }
    }
    for (mode, route) in &next.mode_model_routes {
        if old.mode_model_routes.get(mode) != Some(route) {
            validate_route(super::root_agent_route_id(), route)?;
        }
    }
    for (id, account) in &next.models.accounts {
        let models = account.effective_models(None)?;
        for (model_id, mode) in &account.connection_overrides() {
            if old.models.accounts.get(id).and_then(|old| {
                old.catalog
                    .models
                    .get(model_id)
                    .and_then(|m| m.connection.as_ref())
            }) == Some(mode)
            {
                continue;
            }
            let model = models
                .iter()
                .find(|model| model.spec.metadata.model_id == *model_id)
                .ok_or_else(|| {
                    PureError::ConfigError(
                        "new connection override references unavailable model".into(),
                    )
                })?;
            if !model.spec.binding.supported_connection_modes.contains(mode) {
                return Err(PureError::ConfigError(
                    "new connection override is unsupported".into(),
                ));
            }
        }
    }
    Ok(())
}

fn ensure_revision(expected: u64, actual: u64) -> ConfigRuntimeResult<()> {
    if expected != actual {
        return Err(ConfigRuntimeError::StaleRevision { expected, actual });
    }
    Ok(())
}

fn config_runtime_poisoned() -> ConfigRuntimeError {
    PureError::ConfigError("ConfigRuntime state lock is poisoned".to_string()).into()
}
