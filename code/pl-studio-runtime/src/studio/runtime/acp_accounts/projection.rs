//! ACP 的只读投影：官方模板目录与 Settings 中的接入视图。
//!
//! 这里**不创建、也不退役**接入记录：唯一的创建/退役路径是 Settings 提交观察者驱动的
//! [`super::registry::AcpAccountInner::observe_committed`]。Settings 投影必须与同一 Settings revision
//! 的已观察事实完全匹配；缺失、退役或身份不符一律是陈旧快照，返回类型化 `StaleRevision` 由调用
//! 方在 Settings command 边界内重读，而不是由投影补造或借用另一个身份的 revision。

use crate::{
    AcpAccountCatalog, AcpAccountSettings, AcpAccountTemplate, AcpProvider as AcpProviderWire,
    StudioErrorCode,
};
use anyhow::Result;
use std::path::Path;

use super::admission::AcpAccountRuntime;
use super::mapping::acp_error;
use super::registry::ConnectionIdentity;
use crate::config::{AcpDefinitionsSnapshot, AcpLaunch, AcpProvider};

/// Antigravity 品牌标识：受管模板目录与已识别的 AGY 命令共用同一份键值。
const ANTIGRAVITY_ICON_KEY: &str = "antigravity";

/// 本阶段的接入模板；只读默认值，不启动程序。
///
/// `supported_version` 与内部启动资格消费同一份产品固定清单，因此客户端不需要、
/// 也不允许硬编码第二份版本选择表；模板里既没有默认 argv，也没有本地程序路径。这里不做普通 CLI
/// 检测、不自动安装，也不提供平台或版本回退（design/28 §28.5）。
pub(crate) fn acp_account_catalog() -> AcpAccountCatalog {
    AcpAccountCatalog {
        templates: vec![AcpAccountTemplate {
            provider: AcpProviderWire::Antigravity,
            display_name: "Antigravity".to_string(),
            description: "通过官方 ACP server 连接 Antigravity，并使用其自身登录凭据。".to_string(),
            icon_key: ANTIGRAVITY_ICON_KEY.to_string(),
            supported_version: super::super::acp_install::SUPPORTED_VERSION_RANGE.to_string(),
            install_url: "https://antigravity.google/docs/ide/extensions".to_string(),
            terms_url: "https://antigravity.google/terms".to_string(),
            automatic_install: super::super::acp_install::automatic_install_availability(),
        }],
    }
}

/// Projects a display-only brand key from the declared template or recognized AGY command.
///
/// This does not grant usage-query, installation, version, or measurement capabilities.
pub(crate) fn account_brand_key(settings: &AcpAccountSettings) -> Option<String> {
    if let Some(template) = &settings.template {
        return acp_account_catalog()
            .templates
            .into_iter()
            .find(|entry| entry.provider == *template)
            .map(|entry| entry.icon_key);
    }

    let command_name = Path::new(settings.command.as_deref()?)
        .file_name()?
        .to_str()?;
    let command_name = command_name.to_ascii_lowercase();
    match command_name.as_str() {
        "agy" | "agy.exe" if settings.args.first().is_some_and(|arg| arg == "acp") => {
            Some(ANTIGRAVITY_ICON_KEY.to_owned())
        }
        "agy_acp_server" | "agy_acp_server.par" | "agy_acp_server.exe" => {
            Some(ANTIGRAVITY_ICON_KEY.to_owned())
        }
        _ => None,
    }
}

impl AcpAccountRuntime {
    /// 单一策略事实源：当前 ACP 定义是否支持账户级额度查询。
    pub(crate) fn definition_supports_usage(
        definition: &crate::config::AcpServiceDefinition,
    ) -> bool {
        super::strategy::AcpAgentStrategy::for_definition(definition).supports_usage()
    }

    /// canonical Settings 中的 ACP 接入投影。
    ///
    /// 只能在 [`crate::config::ConfigRuntime`] 的 Settings command 边界内调用：`settings_revision`
    /// 必须等于 owner 已观察的水位，且每条接入都有同身份、未退役的记录，否则返回类型化
    /// `StaleRevision`（调用方重读设置，而不是重试轮询或补造条目）。
    pub(crate) fn settings_view(
        &self,
        settings_revision: u64,
        config: &AcpDefinitionsSnapshot,
    ) -> Result<Vec<AcpAccountSettings>> {
        let registry = self.inner.lock();
        if registry.settings_revision != settings_revision {
            return Err(stale_settings_error());
        }
        let mut accounts = Vec::with_capacity(config.definitions.len());
        for (account_id, account) in &config.definitions {
            accounts.push(Self::project_settings(&registry, account_id, account)?);
        }
        Ok(accounts)
    }

    /// Reads only the requested entry at the same ACP admission cut as the full Settings view.
    pub(crate) fn account_settings_view(
        &self,
        settings_revision: u64,
        config: &AcpDefinitionsSnapshot,
        account_id: &str,
    ) -> Result<Option<AcpAccountSettings>> {
        let registry = self.inner.lock();
        if registry.settings_revision != settings_revision {
            return Err(stale_settings_error());
        }
        config
            .definitions
            .get(account_id)
            .map(|account| Self::project_settings(&registry, account_id, account))
            .transpose()
    }

    fn project_settings(
        registry: &super::registry::Registry,
        account_id: &str,
        account: &crate::config::AcpDefinitionEntry,
    ) -> Result<AcpAccountSettings> {
        let Some(slot) = registry.slots.get(account_id) else {
            return Err(stale_settings_error());
        };
        if slot.retired || slot.identity != ConnectionIdentity::of(account) {
            return Err(stale_settings_error());
        }
        Ok(AcpAccountSettings {
            account_id: account_id.to_owned(),
            name: account.definition.display_name.clone(),
            template: account.definition.template_kind().map(provider_dto),
            enabled: account.definition.enabled,
            billing_policy: account.definition.billing_policy.clone(),
            command: match &account.definition.launch {
                AcpLaunch::Command { command, .. } => Some(command.clone()),
                _ => None,
            },
            args: match &account.definition.launch {
                AcpLaunch::Command { args, .. } => args.clone(),
                _ => Vec::new(),
            },
            env: account.definition.env.clone(),
            document_revision: account.document_revision,
            connection_revision: slot.revision,
        })
    }
}

fn stale_settings_error() -> anyhow::Error {
    acp_error(
        StudioErrorCode::StaleRevision,
        "ACP 设置投影已过期，请重新读取设置",
        true,
    )
}

fn provider_dto(provider: AcpProvider) -> AcpProviderWire {
    provider.into()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn settings(command: Option<String>, args: &[&str]) -> AcpAccountSettings {
        AcpAccountSettings {
            account_id: "test".into(),
            name: "Test".into(),
            template: None,
            enabled: true,
            billing_policy: None,
            command,
            args: args.iter().map(|arg| (*arg).to_owned()).collect(),
            env: Default::default(),
            document_revision: 0,
            connection_revision: 0,
        }
    }

    #[test]
    fn account_brand_key_projects_templates_and_recognized_agy_commands_only() {
        let mut template = settings(None, &[]);
        template.template = Some(AcpProviderWire::Antigravity);
        assert_eq!(account_brand_key(&template).as_deref(), Some("antigravity"));

        let path = |name: &str| Path::new("bin").join(name).to_string_lossy().into_owned();
        for (command, args) in [
            ("agy", vec!["acp"]),
            ("agy.exe", vec!["acp"]),
            ("AGY", vec!["acp", "--disable-telemetry"]),
            ("agy_acp_server", vec![]),
            ("agy_acp_server.par", vec!["anything"]),
            ("agy_acp_server.exe", vec![]),
            ("AGY_ACP_SERVER.EXE", vec!["anything"]),
        ] {
            let full_path = path(command);
            let account = settings(Some(full_path), &args);
            assert_eq!(
                account_brand_key(&account).as_deref(),
                Some("antigravity"),
                "command {command} with args {args:?}"
            );
        }

        for (command, args) in [
            ("agy", vec!["--version"]),
            ("agy", vec![]),
            ("other", vec!["acp"]),
            ("agy_acp_server_other", vec![]),
        ] {
            let account = settings(Some(path(command)), &args);
            assert_eq!(
                account_brand_key(&account),
                None,
                "command {command} with args {args:?}"
            );
        }

        let no_command = settings(None, &["acp"]);
        assert_eq!(account_brand_key(&no_command), None);

        #[cfg(windows)]
        {
            let account = settings(Some(r"C:\tools\AGY.EXE".into()), &["acp"]);
            assert_eq!(account_brand_key(&account).as_deref(), Some("antigravity"));
        }
    }
}
