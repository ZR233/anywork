mod binding;
mod config;
mod plan;
mod standalone;
mod thread;

pub use binding::{SearchBindingError, ThreadSearchBinding};
pub use config::{WebSearchConfig, WebSearchLocation, WebSearchMode};
pub use pl_model_openai::search::{
    SearchEndpoint, SearchSettings, WebSearchClient, WebSearchError,
};
pub use plan::{
    WebSearchAvailability, WebSearchBackend, WebSearchDeepSeekOptions, WebSearchPath,
    WebSearchPlan, WebSearchPlans, WebSearchResolution, WebSearchService, WebSearchServices,
    plan_deepseek_web_search, plan_openai_web_search, plan_web_search_services, plan_web_searches,
    standalone_search_candidate_dialect,
};
pub use thread::{
    ThreadDeepSeekWebFetchTool, ThreadDeepSeekWebSearchTool, ThreadSearchOptions,
    ThreadWebSearchTool,
};

pub const TOOL_WEB_SEARCH: &str = "web_search";
pub const TOOL_DEEPSEEK_WEB_SEARCH: &str = "deepseek_web_search";
pub const TOOL_DEEPSEEK_WEB_FETCH: &str = "deepseek_web_fetch";
pub const DEEPSEEK_SEARCH_MAX_QUERIES: usize =
    pl_tool_search::tools::deepseek_web_search::MAX_QUERIES;
