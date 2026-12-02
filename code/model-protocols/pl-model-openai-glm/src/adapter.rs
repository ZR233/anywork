use pl_model_wire::{
    adapter::Adapter,
    discovery::DiscoveryPolicy,
    protocol::{ApiKeyHeaderScheme, InstructionWireRole},
};

pub const CATALOG: DiscoveryPolicy = DiscoveryPolicy::COMPATIBLE;

static CODEC: pl_model_openai_wire::OpenAiWireCodec =
    pl_model_openai_wire::OpenAiWireCodec::with_responses_argument_normalizer(
        crate::arguments::normalize,
    );

pub static ADAPTER: Adapter = Adapter {
    id: crate::endpoint::ID,
    codec: &CODEC,
    error_policy: &crate::error::GlmErrorPolicy,
    api_key_header: ApiKeyHeaderScheme::AuthorizationBearer,
    responses_instruction_role: InstructionWireRole::Developer,
    discovery: CATALOG,
    discovery_query_params: &[],
    discovery_page_token_param: None,
    files: &pl_model_openai_wire::files::OPENAI_FILES,
    file_upload: None,
    prepare_request: None,
    hosted_search_label: None,
    on_base_url_override: None,
    parse_catalog_page: pl_model_wire::generic_catalog::page,
};
