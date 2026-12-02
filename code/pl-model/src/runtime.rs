//! Product model assembly over the shared invocation runtime.
use crate::{
    Result, config::ResolvedModelRoute, model::ModelDefinition, protocol::ProtocolEndpoint,
};
pub use pl_model_runtime::runtime::*;

/// OpenAI 独立搜索端点的公共选用接口。
pub mod openai_search {
    pub use pl_model_openai::endpoint::SEARCH_DIALECT;
    pub use pl_model_openai::search::{
        ExternalWebAccess, ExternalWebAccessMode, SearchAllowedCaller, SearchEndpoint,
        SearchRequest, SearchSettings, WebSearchClient, WebSearchError,
    };
}

/// Creates the runtime for the account and model selected by the product.
pub fn from_route(route: &ResolvedModelRoute) -> Result<ModelRuntime> {
    let registry = crate::protocol::builtin_protocols();
    let mut route = route.clone();
    let adapter = registry.resolve(&route.endpoint.protocol)?;
    adapter.bind(&mut route.endpoint, &mut route.model);
    let upload = registry.file_upload(&route.endpoint.service_capabilities.files)?;
    ModelRuntime::bind_route(route, adapter.codec, adapter.error_policy, upload)
}

/// Binds an explicit account endpoint and model to their protocol services.
pub fn new_with_account_id(
    account_id: impl Into<String>,
    endpoint: ProtocolEndpoint,
    model: ModelDefinition,
) -> Result<ModelRuntime> {
    new_with_registry(
        account_id,
        endpoint,
        model,
        crate::protocol::builtin_protocols(),
    )
}

pub fn new_with_registry(
    account_id: impl Into<String>,
    mut endpoint: ProtocolEndpoint,
    mut model: ModelDefinition,
    registry: crate::protocol::ProtocolRegistry<'_>,
) -> Result<ModelRuntime> {
    let adapter = registry.resolve(&endpoint.protocol)?;
    adapter.bind(&mut endpoint, &mut model);
    let upload = registry.file_upload(&endpoint.service_capabilities.files)?;
    ModelRuntime::bind(
        account_id,
        endpoint,
        model,
        adapter.codec,
        adapter.error_policy,
        upload,
    )
}

/// Constructs the host-facing completion client using the selected protocol.
pub fn turn_client_from_route(route: &ResolvedModelRoute) -> Result<ModelTurnClient> {
    from_route(route).map(ModelTurnClient::new)
}
