//! Builds standalone search authors from the frozen service configuration.

use crate::binding::{ToolCallPolicy, prepare_native_tool, prepare_registration};
use crate::search::WebSearchConfig;
use any_agent::tool::opaque::Registration;
use pl_model_openai_deepseek::tools::{ToolsClient, ToolsError, ToolsOptions};

use super::plan::{WebSearchPath, WebSearchPlans};
use super::thread::{
    ThreadDeepSeekWebFetchTool, ThreadDeepSeekWebSearchTool, ThreadSearchOptions,
    ThreadWebSearchTool,
};
use pl_model_openai::search::{SearchEndpoint, WebSearchClient};

/// 公共搜索装配错误；产品调用方负责映射到自身错误域。
///
/// 该类型刻意不引用任何 Studio 专属错误，以便 Studio 与 mai-team 等调用方共用。
#[derive(Debug, thiserror::Error)]
pub enum SearchBindingError {
    #[error("standalone search is missing its resolved backend")]
    MissingBackend,
    #[error(transparent)]
    Config(#[from] pl_protocol::PureError),
    #[error(transparent)]
    Binding(#[from] crate::binding::BindingError),
    #[error(transparent)]
    Tools(#[from] ToolsError),
}

/// Frozen set of standalone search authors.
#[derive(Debug)]
pub struct ThreadSearchBinding {
    pub tools: Vec<Registration>,
}

impl WebSearchPlans {
    /// Projects every available provider capability using the same configuration snapshot as the route.
    ///
    /// # Errors
    /// Returns missing backend, declaration or registration errors.
    pub fn build_thread(
        &self,
        config: &WebSearchConfig,
    ) -> std::result::Result<ThreadSearchBinding, SearchBindingError> {
        let mut binding = ThreadSearchBinding { tools: Vec::new() };
        for plan in self.plans() {
            if plan.resolution.path == Some(WebSearchPath::Standalone) {
                let backend = plan
                    .backend
                    .as_ref()
                    .ok_or(SearchBindingError::MissingBackend)?;
                match &backend.dialect {
                    id if *id == pl_model_openai::endpoint::SEARCH_DIALECT => {
                        let native = prepare_native_tool::<ThreadWebSearchTool>()
                            .and_then(|native| {
                                native.with_output_schema(
                                    pl_tool_search::tools::web_search::output_schema(),
                                )
                            })
                            .map_err(crate::binding::BindingError::from)?;
                        let prepared = prepare_registration(
                            super::TOOL_WEB_SEARCH,
                            native.definition(),
                            ToolCallPolicy::DirectOnly,
                        )?;
                        let client = WebSearchClient::new(&SearchEndpoint {
                            base_url: backend.endpoint.base_url.clone(),
                            bearer_token: backend.endpoint.bearer_token.clone(),
                            http_headers: backend.endpoint.http_headers.clone(),
                        })?;
                        let model = backend.model.clone().ok_or_else(|| {
                            pl_protocol::PureError::ConfigError(
                                "openai standalone web search requires a resolved service model"
                                    .into(),
                            )
                        })?;
                        let tool = ThreadWebSearchTool::new(
                            client,
                            ThreadSearchOptions {
                                model,
                                settings: super::standalone::settings_from_config(config),
                                max_output_tokens: backend.max_output_tokens,
                            },
                        );
                        binding.tools.push(
                            prepared
                                .attach(pl_agent_tool::ToolHandle::new(native.attach(tool)))
                                .with_presentation_contract(
                                    any_agent::model::ToolPresentationContract::new(
                                        "builtin.web_search@1",
                                    ),
                                ),
                        );
                    }
                    id if *id == pl_model_openai_deepseek::endpoint::SEARCH_DIALECT => {
                        let search = self
                            .deepseek_options
                            .enabled
                            .then(|| {
                                let native = prepare_native_tool::<ThreadDeepSeekWebSearchTool>()?
                                    .with_output_schema(
                                        pl_tool_search::tools::deepseek_web_search::output_schema(),
                                    )?;
                                let prepared = prepare_registration(
                                    super::TOOL_DEEPSEEK_WEB_SEARCH,
                                    native.definition(),
                                    ToolCallPolicy::DirectOnly,
                                )?;
                                Ok::<_, crate::binding::BindingError>((native, prepared))
                            })
                            .transpose()?;
                        let fetch = self
                            .deepseek_options
                            .fetch_enabled
                            .then(|| {
                                let native = prepare_native_tool::<ThreadDeepSeekWebFetchTool>()?
                                    .with_output_schema(
                                    pl_tool_search::tools::deepseek_web_fetch::output_schema(),
                                )?;
                                let prepared = prepare_registration(
                                    super::TOOL_DEEPSEEK_WEB_FETCH,
                                    native.definition(),
                                    ToolCallPolicy::DirectOnly,
                                )?;
                                Ok::<_, crate::binding::BindingError>((native, prepared))
                            })
                            .transpose()?;
                        let client = ToolsClient::new(&backend.endpoint, ToolsOptions::default())?;
                        if let Some((native, prepared)) = search {
                            let tool = ThreadDeepSeekWebSearchTool::new(client.clone());
                            binding.tools.push(
                                prepared
                                    .attach(pl_agent_tool::ToolHandle::new(native.attach(tool)))
                                    .with_presentation_contract(
                                        any_agent::model::ToolPresentationContract::new(
                                            "builtin.deepseek_web_search@1",
                                        ),
                                    ),
                            );
                        }
                        if let Some((native, prepared)) = fetch {
                            let tool = ThreadDeepSeekWebFetchTool::new(client);
                            binding.tools.push(
                                prepared
                                    .attach(pl_agent_tool::ToolHandle::new(native.attach(tool)))
                                    .with_presentation_contract(
                                        any_agent::model::ToolPresentationContract::new(
                                            "builtin.deepseek_web_fetch@1",
                                        ),
                                    ),
                            );
                        }
                    }
                    _ => return Err(SearchBindingError::MissingBackend),
                }
            }
        }
        Ok(binding)
    }
}
