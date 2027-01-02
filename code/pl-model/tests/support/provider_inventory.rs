//! Compose the fixture from the public model registry, without binding any production encoders.

use pl_model::{
    config::{AccountTemplate, builtin_account_catalog},
    model::{CatalogModel, ModelModality, ModelTransportProfile},
    protocol::{ConnectionMode, ProtocolId, WireApi, providers},
};
use pl_provider_fixture::providers::{
    Behavior, Dialect, Model, Operation, Provider, ProviderSet, Services, Usage,
};

pub struct Deployment {
    pub template: AccountTemplate,
    pub models: Vec<CatalogModel>,
    pub provider: Provider,
}

pub fn deployments(behavior: Behavior) -> Vec<Deployment> {
    let registry = builtin_account_catalog().expect("builtin provider registry");
    registry
        .validate()
        .expect("valid builtin provider registry");
    registry
        .templates
        .iter()
        .map(|template| {
            let id = template.id.as_str();
            let dialect = dialect(&template.account.protocol, id);
            let catalog = registry
                .model_catalog(&template.model_catalog)
                .expect("template catalog");
            let mut models = catalog.models.clone();
            if models.is_empty() {
                models.push(CatalogModel::compatible(&format!("fixture-{id}-chat")));
                if dialect == Dialect::OpenAiCompatible {
                    let mut responses =
                        CatalogModel::compatible(&format!("fixture-{id}-responses"));
                    responses
                        .spec
                        .binding
                        .set_transport(ModelTransportProfile::responses_websocket());
                    models.push(responses);
                }
            }
            let images = template.service_capabilities.image_generation.as_ref();
            if let Some(images) = images {
                let mut image_ids = images.preferred_models.clone();
                if image_ids.is_empty()
                    && !models.iter().any(|model| {
                        images
                            .model_prefixes
                            .iter()
                            .any(|prefix| model.spec.metadata.model_id.starts_with(prefix))
                    })
                {
                    let prefix = images
                        .model_prefixes
                        .first()
                        .expect("declared image model prefix");
                    image_ids.push(format!("{prefix}fixture"));
                }
                for model_id in &image_ids {
                    if !models
                        .iter()
                        .any(|model| model.spec.metadata.model_id == *model_id)
                    {
                        let mut model = CatalogModel::compatible(model_id);
                        model.spec.capabilities.output = vec![ModelModality::Image];
                        models.push(model);
                    }
                }
            }
            let mut provider = Provider::new(
                id,
                dialect,
                models
                    .iter()
                    .map(|model| {
                        let spec = &model.spec;
                        let image = images.is_some_and(|capabilities| {
                            capabilities
                                .model_prefixes
                                .iter()
                                .any(|prefix| spec.metadata.model_id.starts_with(prefix))
                        });
                        let operations = operations(model, image);
                        Model {
                            id: spec.metadata.model_id.clone(),
                            api_model: spec.binding.request.api_model.clone(),
                            operations,
                            display_name: spec.metadata.display_name.clone(),
                            context_window: spec.metadata.context_window,
                            max_output_tokens: spec.max_output_tokens,
                            reasoning: spec.capabilities.reasoning,
                        }
                    })
                    .collect(),
            );
            provider.discovery = catalog.discovery.is_some();
            provider.behavior = behavior;
            provider.services = Services {
                speech: false,
                upload: template.service_capabilities.files
                    != pl_model::protocol::FileUploadCapability::NONE,
                standalone_search: template
                    .service_capabilities
                    .web_search
                    .standalone
                    .is_some(),
                remote_compaction: template.service_capabilities.remote_compaction,
                usage: providers::minimax::account_template(id).map(|(_, kind)| match kind {
                    providers::minimax::AccountKind::Api => Usage::Balance,
                    providers::minimax::AccountKind::MPlan => Usage::Subscription,
                }),
            };
            Deployment {
                template: template.clone(),
                models,
                provider,
            }
        })
        .collect()
}

pub fn provider_set(deployments: &[Deployment]) -> ProviderSet {
    ProviderSet::new(
        deployments
            .iter()
            .map(|deployment| deployment.provider.clone()),
    )
    .expect("all registered models map to fixture wire operations")
}

fn dialect(protocol: &ProtocolId, deployment: &str) -> Dialect {
    match protocol {
        id if id == &providers::openai::ID => Dialect::OpenAi,
        id if id == &providers::openai::COMPATIBLE_ID => Dialect::OpenAiCompatible,
        id if id == &providers::deepseek::ID => Dialect::DeepSeek,
        id if id == &providers::glm::ID => Dialect::Glm,
        id if id == &providers::mimo::ID => Dialect::MiMo,
        id if id == &providers::minimax::ID => Dialect::MiniMax,
        id if id == &providers::xai::ID => Dialect::Xai,
        id if id == &providers::gemini::ID && deployment == "vertex-ai" => Dialect::VertexAi,
        id if id == &providers::gemini::ID => Dialect::Gemini,
        id => panic!("provider fixture has no wire dialect for {id}"),
    }
}

fn operations(model: &CatalogModel, image: bool) -> Vec<Operation> {
    let spec = &model.spec;
    let mut operations = Vec::new();
    if spec
        .capabilities
        .supports_input_modality(ModelModality::Text)
        && spec.capabilities.output.contains(&ModelModality::Text)
    {
        operations.extend(spec.binding.supported_connection_modes.iter().map(|mode| {
            match (spec.binding.api(), mode) {
                (WireApi::ChatCompletions, ConnectionMode::Http) => Operation::ChatCompletions,
                (WireApi::Responses, ConnectionMode::Http) => Operation::ResponsesHttp,
                (WireApi::Responses, ConnectionMode::WebSocket) => Operation::ResponsesWebSocket,
                (WireApi::GeminiGenerateContent, ConnectionMode::Http) => Operation::Gemini,
                (api, mode) => panic!(
                    "unsupported fixture transport for {}: {api:?}/{mode:?}",
                    spec.metadata.model_id
                ),
            }
        }));
    }
    if image {
        operations.push(Operation::Images);
    }
    operations
}
