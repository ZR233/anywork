use pl_model_wire::{
    adapter::Adapter,
    discovery::{DiscoveryPolicy, ModelCatalogQueryError, ParsedCatalogPage, Record},
    model::{ModelRequestProfile, ProtocolModel},
    protocol::{ApiKeyHeaderScheme, InstructionWireRole, ProtocolEndpoint},
};

pub static ADAPTER: Adapter = Adapter {
    id: crate::endpoint::ID,
    codec: &pl_model_openai_wire::OpenAiWireCodec::chat_only(crate::chat::body_policy),
    error_policy: &crate::error::MiniMaxErrorPolicy,
    api_key_header: ApiKeyHeaderScheme::AuthorizationBearer,
    responses_instruction_role: InstructionWireRole::System,
    discovery: DiscoveryPolicy::COMPATIBLE,
    discovery_query_params: &[],
    discovery_page_token_param: None,
    files: &crate::media::MiniMaxFiles,
    file_upload: Some(&crate::upload::FILE_UPLOAD),
    prepare_request: Some(prepare_request),
    hosted_search_label: None,
    on_base_url_override: None,
    parse_catalog_page,
};

fn prepare_request(_: &ProtocolEndpoint, request: &mut ModelRequestProfile) {
    if matches!(request.protocol, ProtocolModel::ChatCompletions(_)) {
        request.protocol = crate::models::chat_options();
    }
}

fn parse_catalog_page(bytes: &[u8]) -> Result<ParsedCatalogPage, ModelCatalogQueryError> {
    #[derive(serde::Deserialize)]
    struct Models {
        data: Vec<Model>,
        error: Option<serde::de::IgnoredAny>,
    }

    #[derive(serde::Deserialize)]
    struct Model {
        id: String,
    }

    let models: Models =
        serde_json::from_slice(bytes).map_err(|_| ModelCatalogQueryError::Protocol)?;
    if models.error.is_some() {
        return Err(ModelCatalogQueryError::Protocol);
    }
    let records = models
        .data
        .into_iter()
        .map(|model| {
            if model.id.trim().is_empty() {
                return Err(ModelCatalogQueryError::Protocol);
            }
            // MiniMax's standard catalog does not declare capabilities or prices.
            let fields = serde_json::Map::from_iter([("id".into(), model.id.clone().into())]);
            Ok(Record {
                id: model.id,
                ..Default::default()
            }
            .with_native(pl_model_wire::model::CatalogFormat::MiniMax, fields))
        })
        .collect::<Result<_, _>>()?;
    Ok(ParsedCatalogPage {
        records,
        next_page_token: None,
    })
}
