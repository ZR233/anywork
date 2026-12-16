//! Studio built-in MCP directory and credential selection.
use pl_tool::approval::ToolEffect;
use pl_tool::mcp::config::*;
use std::collections::BTreeMap;
pub const ZHIPU_SEARCH_MCP_ID: &str = "zhipu_search";
pub const ZHIPU_READER_MCP_ID: &str = "zhipu_reader";
pub const ZHIPU_ZREAD_MCP_ID: &str = "zhipu_zread";
pub const ZHIPU_VISION_MCP_ID: &str = "zhipu_vision";

const BUILTIN_MCP_SERVERS: &[BuiltinMcpServerDefinition] = &[
    BuiltinMcpServerDefinition {
        id: ZHIPU_SEARCH_MCP_ID,
        transport: McpServerTransport::StreamableHttp,
        url: Some("https://open.bigmodel.cn/api/mcp/web_search_prime/mcp"),
        command: None,
        args: &[],
        credential: ZHIPU_CREDENTIAL,
        source_detail: "Zhipu Coding Plan",
        tool_effect: Some(ToolEffect::Read),
        env: &[],
        credential_env_var: None,
        startup_timeout_secs: None,
        tool_timeout_secs: None,
    },
    BuiltinMcpServerDefinition {
        id: ZHIPU_READER_MCP_ID,
        transport: McpServerTransport::StreamableHttp,
        url: Some("https://open.bigmodel.cn/api/mcp/web_reader/mcp"),
        command: None,
        args: &[],
        credential: ZHIPU_CREDENTIAL,
        source_detail: "Zhipu Coding Plan",
        tool_effect: Some(ToolEffect::Read),
        env: &[],
        credential_env_var: None,
        startup_timeout_secs: None,
        tool_timeout_secs: None,
    },
    BuiltinMcpServerDefinition {
        id: ZHIPU_ZREAD_MCP_ID,
        transport: McpServerTransport::StreamableHttp,
        url: Some("https://open.bigmodel.cn/api/mcp/zread/mcp"),
        command: None,
        args: &[],
        credential: ZHIPU_CREDENTIAL,
        source_detail: "Zhipu Coding Plan",
        tool_effect: Some(ToolEffect::Read),
        env: &[],
        credential_env_var: None,
        startup_timeout_secs: None,
        tool_timeout_secs: None,
    },
    BuiltinMcpServerDefinition {
        id: ZHIPU_VISION_MCP_ID,
        transport: McpServerTransport::Stdio,
        url: None,
        command: Some("npx"),
        args: &["-y", "@z_ai/mcp-server"],
        credential: ZHIPU_CREDENTIAL,
        source_detail: "Zhipu Coding Plan",
        tool_effect: Some(ToolEffect::Read),
        env: &[
            ("Z_AI_MODE", "ZHIPU"),
            // npm server 默认 32768，会显著放大简单图片冒烟的延迟和上下文。
            ("Z_AI_VISION_MODEL_MAX_TOKENS", "4096"),
        ],
        credential_env_var: Some("Z_AI_API_KEY"),
        // 首次运行可能需要由 npx 下载内置 server；后续 generation 会复用 npm cache。
        startup_timeout_secs: Some(60),
        // 上游 vision server 自身的默认请求超时为 300 秒；仅对该 server 放宽，
        // 不改变其他 MCP 的快速失败语义。
        tool_timeout_secs: Some(360),
    },
];

const ZHIPU_CREDENTIAL: BuiltinMcpCredentialSource = BuiltinMcpCredentialSource::Account {
    template_ids: &["zhipu-coding-plan"],
};

pub fn builtin_mcp_server_ids() -> Vec<&'static str> {
    BUILTIN_MCP_SERVERS
        .iter()
        .map(|definition| definition.id)
        .collect()
}

pub fn is_builtin_mcp_server_id(server_id: &str) -> bool {
    BUILTIN_MCP_SERVERS
        .iter()
        .any(|definition| definition.id == server_id)
}

pub fn build_builtin_effective_config(
    builtin_id: &str,
    enabled: bool,
    required: bool,
    cwd: Option<String>,
    models: &pl_model::config::AgentModelConfig,
) -> Option<EffectiveMcpServerConfig> {
    let definition = BUILTIN_MCP_SERVERS
        .iter()
        .find(|def| def.id == builtin_id)?;
    let token = definition.credential.resolve(models);
    let status_kind = if token.is_none() {
        McpServerStatusKind::MissingCredential
    } else if !enabled {
        McpServerStatusKind::Disabled
    } else {
        McpServerStatusKind::Enabled
    };
    let mut config = definition.config(token.as_deref());
    config.enabled = enabled;
    config.required = required;
    if definition.transport == McpServerTransport::Stdio {
        config.cwd = cwd;
    }
    Some(EffectiveMcpServerConfig {
        id: definition.id.to_string(),
        config,
        source_kind: McpServerSourceKind::BuiltIn,
        source_label: "Built-in".to_string(),
        source_detail: Some(definition.source_detail.to_string()),
        status_kind,
        status_message: match status_kind {
            McpServerStatusKind::Enabled => {
                Some("Using the configured Zhipu Coding Plan account token".to_string())
            }
            McpServerStatusKind::MissingCredential => Some(
                "Enable a Zhipu Coding Plan account with a valid token to use this server"
                    .to_string(),
            ),
            McpServerStatusKind::Disabled => None,
        },
        mutation_policy: McpServerMutationPolicy::LockedIdentity,
        bearer_token: token,
        tool_effect: definition.tool_effect,
        execution_context: pl_tool::mcp::config::McpExecutionContext::Host,
    })
}

#[derive(Debug, Clone, Copy)]
struct BuiltinMcpServerDefinition {
    id: &'static str,
    transport: McpServerTransport,
    url: Option<&'static str>,
    command: Option<&'static str>,
    args: &'static [&'static str],
    credential: BuiltinMcpCredentialSource,
    source_detail: &'static str,
    tool_effect: Option<ToolEffect>,
    env: &'static [(&'static str, &'static str)],
    credential_env_var: Option<&'static str>,
    startup_timeout_secs: Option<u64>,
    tool_timeout_secs: Option<u64>,
}

#[derive(Debug, Clone, Copy)]
enum BuiltinMcpCredentialSource {
    Account {
        template_ids: &'static [&'static str],
    },
}

impl BuiltinMcpCredentialSource {
    fn resolve(self, models: &pl_model::config::AgentModelConfig) -> Option<String> {
        let Self::Account { template_ids } = self;
        models
            .accounts
            .values()
            .filter(|account| {
                account.enabled
                    && account
                        .template_id()
                        .is_some_and(|template| template_ids.contains(&template.as_str()))
            })
            .find_map(pl_model::config::AccountConfig::resolved_bearer_token)
    }
}

impl BuiltinMcpServerDefinition {
    fn config(&self, zhipu_token: Option<&str>) -> McpServerConfig {
        let mut env = self
            .env
            .iter()
            .map(|(key, value)| ((*key).to_string(), (*value).to_string()))
            .collect::<BTreeMap<_, _>>();
        if let (Some(key), Some(token)) = (self.credential_env_var, zhipu_token) {
            env.insert(key.to_string(), token.to_string());
        }
        McpServerConfig {
            enabled: true,
            required: false,
            transport: self.transport,
            startup_mode: Default::default(),
            command: self.command.map(ToOwned::to_owned),
            args: self.args.iter().map(|arg| (*arg).to_string()).collect(),
            env,
            cwd: None,
            url: self.url.map(ToOwned::to_owned),
            bearer_token_env_var: None,
            headers: BTreeMap::new(),
            startup_timeout_secs: self.startup_timeout_secs,
            tool_timeout_secs: self.tool_timeout_secs,
            enabled_tools: None,
            disabled_tools: Vec::new(),
        }
    }
}

pub use pl_tool::mcp::config::{COMPUTER_USE_ID, COMPUTER_USE_TOOLS};

/// Only a managed Host document can opt into desktop consent. A server with the same
/// name, command or advertised tools never acquires this privilege.
pub fn computer_use_config(
    command: String,
    enabled: bool,
    version: &str,
) -> EffectiveMcpServerConfig {
    EffectiveMcpServerConfig {
        id: COMPUTER_USE_ID.into(),
        config: McpServerConfig {
            enabled,
            command: Some(command),
            args: vec!["--profile".into(), "cua-mcp".into()],
            startup_mode: McpServerStartupMode::Initialize,
            startup_timeout_secs: Some(120),
            tool_timeout_secs: Some(600),
            enabled_tools: Some(COMPUTER_USE_TOOLS.map(String::from).into()),
            env: BTreeMap::from([
                ("DSH_CUA_CONSENT".into(), "elicit".into()),
                ("DSH_PERMISSION_MODE".into(), "workspace-write".into()),
            ]),
            ..Default::default()
        },
        source_kind: McpServerSourceKind::ComputerUse,
        source_label: "DeepSeek Computer Use".into(),
        source_detail: Some(version.into()),
        status_kind: if enabled {
            McpServerStatusKind::Enabled
        } else {
            McpServerStatusKind::Disabled
        },
        status_message: Some(version.into()),
        mutation_policy: McpServerMutationPolicy::LockedIdentity,
        bearer_token: None,
        tool_effect: Some(ToolEffect::Process),
        execution_context: McpExecutionContext::Host,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mcp_document::McpFileV1;
    use crate::mcp_resource::canonical_mcp_filename;
    use crate::ports::{AgentDefinitionCatalog, BuiltinChildAgent, ThreadModeRegistry};
    use crate::{
        ConfigEnvironment, ConfigPaths, ConfigRuntime, ConfigStore, McpConfigStatusKind, McpScope,
        StudioConfig,
    };
    use pl_model::config::{AccountId, AgentModelConfig, builtin_account_catalog};
    use pl_studio_protocol::mode_types::{
        ThreadModeCatalogSnapshot, ThreadModeDefinition, ThreadModeDescriptor, ThreadModeDocument,
        ThreadModeValidationIssue, ThreadModeValidationResult,
    };
    use pl_studio_protocol::thread_mode_id::ThreadModeId;
    use std::collections::BTreeSet;
    use std::path::Path;
    use std::sync::Arc;

    struct EmptyAgents;

    impl AgentDefinitionCatalog for EmptyAgents {
        fn validate_startup_entries(&self) -> anyhow::Result<()> {
            Ok(())
        }
        fn child_ids(&self) -> crate::Result<BTreeSet<String>> {
            Ok(BTreeSet::new())
        }
        fn children(&self) -> crate::Result<Vec<BuiltinChildAgent>> {
            Ok(Vec::new())
        }
        fn child(&self, _agent_id: &str) -> crate::Result<Option<BuiltinChildAgent>> {
            Ok(None)
        }
        fn is_root_definition_id(&self, _agent_id: &str) -> bool {
            false
        }
    }

    struct EmptyModes;

    impl ThreadModeRegistry for EmptyModes {
        fn register_builtins(&self) -> anyhow::Result<()> {
            Ok(())
        }
        fn catalog(&self) -> ThreadModeCatalogSnapshot {
            ThreadModeCatalogSnapshot {
                revision: 0,
                modes: Vec::new(),
            }
        }
        fn descriptor(&self, _mode_id: &ThreadModeId) -> Option<ThreadModeDescriptor> {
            None
        }
        fn definition(&self, _mode_id: &ThreadModeId) -> Option<ThreadModeDefinition> {
            None
        }
        fn replace_user_modes(
            &self,
            _source_id: &str,
            _definitions: Vec<ThreadModeDefinition>,
        ) -> anyhow::Result<()> {
            Ok(())
        }
        fn remove_user_modes(&self, _source_id: &str) -> anyhow::Result<()> {
            Ok(())
        }
        fn validate_document(
            &self,
            document: ThreadModeDocument,
        ) -> std::result::Result<ThreadModeDocument, Vec<ThreadModeValidationIssue>> {
            Ok(document)
        }
        fn validate_json(&self, _json: &str) -> ThreadModeValidationResult {
            ThreadModeValidationResult {
                document: None,
                issues: Vec::new(),
            }
        }
    }

    fn template_account(
        template_id: &str,
        enabled: bool,
        token: Option<&str>,
    ) -> pl_model::config::AccountConfig {
        let catalog = builtin_account_catalog().expect("builtin account catalog");
        let mut account = catalog
            .templates
            .iter()
            .find(|candidate| candidate.id.as_str() == template_id)
            .unwrap_or_else(|| panic!("missing template {template_id}"))
            .account
            .clone();
        account.enabled = enabled;
        account.bearer_token_env = None;
        account.bearer_token = token.map(ToOwned::to_owned);
        account
    }

    #[test]
    fn zhipu_builtin_requires_enabled_zhipu_coding_plan_account() {
        let mut models = AgentModelConfig::default();
        // 1. No accounts -> MissingCredential, preserving saved enabled preference.
        let no_account_on =
            build_builtin_effective_config(ZHIPU_SEARCH_MCP_ID, true, false, None, &models)
                .expect("zhipu_search");
        assert_eq!(
            no_account_on.status_kind,
            McpServerStatusKind::MissingCredential
        );
        assert!(no_account_on.bearer_token.is_none());
        assert!(no_account_on.config.enabled);

        let no_account_off =
            build_builtin_effective_config(ZHIPU_VISION_MCP_ID, false, false, None, &models)
                .expect("zhipu_vision");
        assert_eq!(
            no_account_off.status_kind,
            McpServerStatusKind::MissingCredential
        );
        assert!(!no_account_off.config.enabled);

        // 2. Ordinary zhipu template does not unlock Coding Plan built-ins.
        models.accounts.insert(
            AccountId::new("zhipu-standard").unwrap(),
            template_account("zhipu", true, Some("standard-token")),
        );
        let standard_only =
            build_builtin_effective_config(ZHIPU_SEARCH_MCP_ID, true, false, None, &models)
                .expect("zhipu_search");
        assert_eq!(
            standard_only.status_kind,
            McpServerStatusKind::MissingCredential
        );

        // 3. Disabled zhipu-coding-plan account with a token -> still MissingCredential.
        models.accounts.insert(
            AccountId::new("plan-a").unwrap(),
            template_account("zhipu-coding-plan", false, Some("disabled-token")),
        );
        let disabled_plan =
            build_builtin_effective_config(ZHIPU_SEARCH_MCP_ID, true, false, None, &models)
                .expect("zhipu_search");
        assert_eq!(
            disabled_plan.status_kind,
            McpServerStatusKind::MissingCredential
        );
        assert!(disabled_plan.bearer_token.is_none());

        // 4. Enabled zhipu-coding-plan with blank token -> still MissingCredential.
        models.accounts.insert(
            AccountId::new("plan-blank").unwrap(),
            template_account("zhipu-coding-plan", true, Some("   ")),
        );
        let blank_token =
            build_builtin_effective_config(ZHIPU_SEARCH_MCP_ID, true, false, None, &models)
                .expect("zhipu_search");
        assert_eq!(
            blank_token.status_kind,
            McpServerStatusKind::MissingCredential
        );

        // 5. Adding a second enabled zhipu-coding-plan account unlocks built-ins and respects saved enabled flag.
        models.accounts.insert(
            AccountId::new("plan-b").unwrap(),
            template_account("zhipu-coding-plan", true, Some("active-token")),
        );
        let unlocked =
            build_builtin_effective_config(ZHIPU_SEARCH_MCP_ID, true, false, None, &models)
                .expect("zhipu_search");
        assert_eq!(unlocked.status_kind, McpServerStatusKind::Enabled);
        assert_eq!(unlocked.bearer_token.as_deref(), Some("active-token"));

        let unlocked_off =
            build_builtin_effective_config(ZHIPU_VISION_MCP_ID, false, false, None, &models)
                .expect("zhipu_vision");
        assert_eq!(unlocked_off.status_kind, McpServerStatusKind::Disabled);
        assert!(!unlocked_off.config.enabled);
        assert_eq!(unlocked_off.bearer_token.as_deref(), Some("active-token"));
    }

    #[test]
    fn thread_resolution_and_account_transitions_omit_unavailable_zhipu_builtins() {
        let temp = tempfile::tempdir().expect("tempdir");
        let paths = ConfigPaths::from_config_dir(temp.path());
        let environment = ConfigEnvironment::new(Arc::new(EmptyAgents), |_path: &Path| Ok(()), Ok);
        let store = ConfigStore::new(paths.clone(), environment);
        let mut initial = StudioConfig::default_config().expect("default config");
        initial.models.accounts.insert(
            AccountId::new("plan-a").unwrap(),
            template_account("zhipu-coding-plan", false, Some("token-a")),
        );
        store.save(&initial).expect("save initial config");
        std::fs::create_dir_all(paths.mcp_host_dir()).expect("create host mcp dir");
        for doc in McpFileV1::default_host_builtins() {
            let filename = canonical_mcp_filename(&doc.id).expect("canonical filename");
            std::fs::write(
                paths.mcp_host_dir().join(filename),
                doc.encode().expect("encode builtin"),
            )
            .expect("write builtin");
        }

        // Keep zhipu_vision explicitly disabled on disk so we verify preference preservation.
        let vision_doc = McpFileV1::new_builtin(ZHIPU_VISION_MCP_ID, false, None);
        let vision_filename = canonical_mcp_filename(ZHIPU_VISION_MCP_ID).expect("vision filename");
        std::fs::write(
            paths.mcp_host_dir().join(vision_filename),
            vision_doc.encode().expect("serialize vision"),
        )
        .expect("write vision");

        // Also add a custom required server missing its bearer token env var.
        let custom_filename = canonical_mcp_filename("custom_req").expect("custom filename");
        std::fs::write(
            paths.mcp_host_dir().join(custom_filename),
            "schema_version = 1\nid = \"custom_req\"\nkind = \"server\"\ntransport = \"streamableHttp\"\nurl = \"http://127.0.0.1:9999/mcp\"\nbearer_token_env_var = \"ANYWORK_TEST_MISSING_CUSTOM_MCP_TOKEN\"\nrequired = true\n",
        )
        .expect("write custom_req");

        let runtime = ConfigRuntime::initialize_current_for_test(store, Arc::new(EmptyModes))
            .expect("initialize config runtime");

        let ssh_scope = McpScope::Ssh {
            ssh_alias: "gpu-box".to_owned(),
        };
        let workspace = temp.path().join("workspace");
        std::fs::create_dir_all(&workspace).expect("workspace");

        // Track both Host and SSH scopes so account transitions report both.
        let host_catalog = runtime
            .mcp_catalog_snapshot(&McpScope::Host)
            .expect("host catalog");
        let ssh_catalog = runtime
            .mcp_catalog_snapshot(&ssh_scope)
            .expect("ssh catalog");
        for catalog in [&host_catalog, &ssh_catalog] {
            for id in builtin_mcp_server_ids() {
                let entry = catalog
                    .entries
                    .iter()
                    .find(|item| item.id == id)
                    .unwrap_or_else(|| panic!("missing {id}"));
                assert!(entry.built_in);
                assert_eq!(entry.config_status, McpConfigStatusKind::MissingPrereq);
            }
        }

        // Disabled account: all 4 built-ins omitted from Host and SSH Thread snapshots,
        // while custom MissingPrereq required server remains so fail-closed still works.
        for scope in [&McpScope::Host, &ssh_scope] {
            let resolved = runtime
                .resolve_thread_mcp_snapshot(scope, &workspace, &workspace, None, false)
                .expect("resolve thread snapshot");
            for id in builtin_mcp_server_ids() {
                assert!(
                    !resolved.servers.contains_key(id),
                    "{id} must be omitted for {scope:?}"
                );
            }
            assert!(resolved.servers.contains_key("custom_req"));
        }

        // Enable Zhipu account -> pending reconcile includes Host + SSH, enabled built-ins appear,
        // and zhipu_vision stays Disabled (not started).
        let rev = runtime.read().expect("read").revision;
        let rev = runtime
            .update(rev, |current| {
                let mut next = current.clone();
                next.models
                    .accounts
                    .get_mut(&AccountId::new("plan-a").unwrap())
                    .unwrap()
                    .enabled = true;
                Ok(next)
            })
            .expect("enable account")
            .revision;
        let pending = runtime.take_pending_mcp_reconcile_scopes();
        assert!(pending.contains(&McpScope::Host));
        assert!(pending.contains(&ssh_scope));
        assert!(runtime.take_pending_mcp_reconcile_scopes().is_empty());

        let host_resolved = runtime
            .resolve_thread_mcp_snapshot(&McpScope::Host, &workspace, &workspace, None, false)
            .expect("host resolved");
        assert!(host_resolved.servers.contains_key(ZHIPU_SEARCH_MCP_ID));
        assert!(host_resolved.servers.contains_key(ZHIPU_READER_MCP_ID));
        assert!(host_resolved.servers.contains_key(ZHIPU_ZREAD_MCP_ID));
        assert!(!host_resolved.servers.contains_key(ZHIPU_VISION_MCP_ID));
        let host_catalog = runtime
            .mcp_catalog_snapshot(&McpScope::Host)
            .expect("host catalog");
        assert_eq!(
            host_catalog
                .entries
                .iter()
                .find(|item| item.id == ZHIPU_VISION_MCP_ID)
                .unwrap()
                .config_status,
            McpConfigStatusKind::Disabled
        );

        // Disable Zhipu account -> pending reconcile includes Host + SSH and built-ins disappear again.
        let rev = runtime
            .update(rev, |current| {
                let mut next = current.clone();
                next.models
                    .accounts
                    .get_mut(&AccountId::new("plan-a").unwrap())
                    .unwrap()
                    .enabled = false;
                Ok(next)
            })
            .expect("disable account")
            .revision;
        let pending = runtime.take_pending_mcp_reconcile_scopes();
        assert!(pending.contains(&McpScope::Host));
        assert!(pending.contains(&ssh_scope));
        let host_resolved = runtime
            .resolve_thread_mcp_snapshot(&McpScope::Host, &workspace, &workspace, None, false)
            .expect("host resolved after disable");
        for id in builtin_mcp_server_ids() {
            assert!(!host_resolved.servers.contains_key(id));
        }

        // Removing the already-disabled account keeps all built-ins MissingPrereq and omitted.
        runtime
            .update(rev, |current| {
                let mut next = current.clone();
                next.models
                    .accounts
                    .remove(&AccountId::new("plan-a").unwrap());
                Ok(next)
            })
            .expect("remove account");
        let host_catalog = runtime
            .mcp_catalog_snapshot(&McpScope::Host)
            .expect("host catalog");
        for id in builtin_mcp_server_ids() {
            assert_eq!(
                host_catalog
                    .entries
                    .iter()
                    .find(|item| item.id == id)
                    .unwrap()
                    .config_status,
                McpConfigStatusKind::MissingPrereq
            );
        }
    }
}
