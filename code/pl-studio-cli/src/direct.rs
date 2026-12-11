//! One-run account assembly over the product's existing provider templates.
use anyhow::{Context, Result, ensure};
use clap::{Args, ValueEnum};
use pl_model::config::{
    AccountId, AccountModelCatalogConfig, ModelRouteConfig, builtin_account_catalog,
};
use pl_model::model::{ModelDefinition, ModelTransportProfile};
use pl_studio_runtime::StudioConfig;

#[derive(Clone, Copy, ValueEnum)]
pub enum Api {
    ChatCompletions,
    Responses,
}

#[derive(Args)]
pub struct DirectArgs {
    /// 使用内置设置和临时供应商参数，跳过 Studio 用户配置与凭据。
    #[arg(long, conflicts_with = "account", requires = "model")]
    pub no_user_config: bool,
    /// 产品内置账号模板 ID，例如 openai、deepseek、gemini、openai-compatible。
    #[arg(long, requires = "no_user_config", value_name = "ID")]
    pub provider: Option<String>,
    /// 临时供应商地址；省略 --provider 时使用 openai-compatible。
    #[arg(long, requires = "no_user_config", value_name = "URL")]
    pub base_url: Option<String>,
    /// 仅本次运行使用的密钥，不保存；也可用 --api-key-env。
    #[arg(
        long,
        requires = "no_user_config",
        conflicts_with = "api_key_env",
        value_name = "KEY"
    )]
    pub api_key: Option<String>,
    /// 从指定的非空环境变量读取本次密钥。
    #[arg(long, requires = "no_user_config", value_name = "NAME")]
    pub api_key_env: Option<String>,
    /// 兼容服务的线协议；省略时沿用模板默认值。
    #[arg(long, requires = "no_user_config", value_enum)]
    pub api: Option<Api>,
}

impl DirectArgs {
    pub fn prepare(self, model_id: &str, effort: Option<&str>) -> Result<StudioConfig> {
        let provider = self.provider.as_deref().unwrap_or("openai-compatible");
        let template = builtin_account_catalog()?
            .templates
            .into_iter()
            .find(|template| template.id.as_str() == provider)
            .context("未知供应商模板；请使用糊来帮内置账号模板 ID")?;
        ensure!(
            provider != "openai-compatible" || self.base_url.is_some(),
            "openai-compatible 必须提供 --base-url"
        );
        ensure!(
            self.api.is_none() || provider == "openai-compatible",
            "--api 只用于 openai-compatible；其他供应商沿用原生协议"
        );
        let mut account = template.account;
        if let Some(url) = self.base_url {
            account.base_url = url;
        }
        account.bearer_token_env = self.api_key_env.or(template.credential_env);
        if let Some(key) = self.api_key {
            ensure!(!key.trim().is_empty(), "--api-key 不能为空");
            account.bearer_token = Some(key);
        } else if let Some(name) = &account.bearer_token_env {
            // Freeze only the named value. Errors never include credential contents.
            account.bearer_token = Some(
                std::env::var(name)
                    .ok()
                    .filter(|value| !value.trim().is_empty())
                    .context("凭据环境变量不存在或为空")?,
            );
        }
        let mut model = account
            .effective_models(None)?
            .into_iter()
            .find(|model| model.base.slug == model_id)
            .unwrap_or_else(|| ModelDefinition::compatible(model_id));
        if let Some(api) = self.api {
            model.extra.binding.set_transport(match api {
                Api::ChatCompletions => ModelTransportProfile::chat_completions_http(),
                Api::Responses => ModelTransportProfile::responses_http(),
            });
        } else if !account
            .effective_models(None)?
            .iter()
            .any(|model| model.base.slug == model_id)
            && let Some(discovery) = account.discovery_profile()?
        {
            model.extra.binding.set_transport(discovery.transport);
        }
        match &mut account.catalog {
            AccountModelCatalogConfig::Bundled {
                additional_models, ..
            } => additional_models.push(model.into()),
            AccountModelCatalogConfig::Explicit { models, .. } => models.push(model.into()),
        }
        // Automatic delegation can only choose the explicitly requested model in this run.
        for model in account.effective_models(None)? {
            account.set_model_enabled(&model.base.slug, model.base.slug == model_id)?;
        }
        let id = AccountId::new(format!("run-{}", uuid::Uuid::new_v4()))?;
        account.validate_declarations(&id)?;
        let route = ModelRouteConfig {
            account_id: id.clone(),
            model_id: model_id.into(),
            effort: effort.map(pl_model::config::ReasoningEffort::new),
        };
        let mut config = StudioConfig::default_config()?;
        config.models.accounts.clear();
        config.models.accounts.insert(id, account);
        for selected in config
            .models
            .routes
            .values_mut()
            .chain(config.mode_model_routes.values_mut())
        {
            *selected = route.clone();
        }
        config.validate_declarations(|| {
            pl_studio_runtime::config::system_profile_ids(
                &pl_studio_runtime::config::BuiltinAgentIds,
            )
        })?;
        Ok(config)
    }
}
