use pl_model_gemini_schema::{
    STREAM_GENERATE_CONTENT,
    catalog::{GENERATE_CONTENT, Model, Page, model_id},
};
use pl_model_wire::discovery::{
    ModelCatalogQueryError, ParsedCatalogPage, Record, presentation_name,
};
use pl_model_wire::model::CatalogFormat;
use serde_json::{Map, Value};

fn required_id(raw: Option<String>) -> Result<String, ModelCatalogQueryError> {
    raw.map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty())
        .ok_or(ModelCatalogQueryError::Protocol)
}

fn into_record(model: Model) -> Result<Record, ModelCatalogQueryError> {
    let id = required_id(model.name.as_deref().map(|name| model_id(name).to_owned()))?;
    let (input_modalities, output_modalities) = match model.supported_generation_methods {
        Some(methods) => {
            if methods
                .iter()
                .any(|m| matches!(m.as_str(), GENERATE_CONTENT | STREAM_GENERATE_CONTENT))
            {
                // A generation method is not a modality declaration. Preserve bundled
                // media limits; unknown models use only the adapter's minimal text policy.
                (None, None)
            } else {
                (Some(Vec::new()), Some(Vec::new()))
            }
        }
        None => (None, None),
    };
    Ok(Record {
        id,
        display_name: presentation_name(model.display_name, None),
        description: model.description.map(Some),
        context_window: model.input_token_limit.map(Some),
        max_context_window: model.input_token_limit.map(Some),
        max_output_tokens: model.output_token_limit.map(Some),
        input_modalities,
        output_modalities,
        // A boolean capability does not identify any selectable thinking levels.
        supports_reasoning: model.thinking,
        ..Record::default()
    })
}
pub fn parse_page(bytes: &[u8]) -> Result<ParsedCatalogPage, ModelCatalogQueryError> {
    let envelope: Page<Map<String, Value>, serde::de::IgnoredAny> =
        serde_json::from_slice(bytes).map_err(|_| ModelCatalogQueryError::Protocol)?;
    if envelope.error.is_some() || envelope.data.is_some() {
        return Err(ModelCatalogQueryError::Protocol);
    }
    let (rows, format) = match (envelope.models, envelope.publisher_models) {
        (Some(rows), None) => (rows, CatalogFormat::Gemini),
        (None, Some(rows)) => (rows, CatalogFormat::Vertex),
        // Proto3 JSON omits empty repeated fields.
        (None, None) => (Vec::new(), CatalogFormat::Gemini),
        _ => return Err(ModelCatalogQueryError::Protocol),
    };
    let records = rows
        .into_iter()
        .map(|fields| {
            let model: Model = serde_json::from_value(serde_json::Value::Object(fields.clone()))
                .map_err(|_| ModelCatalogQueryError::Protocol)?;
            Ok(into_record(model)?.with_native(format, fields))
        })
        .collect::<Result<Vec<_>, ModelCatalogQueryError>>()?;
    Ok(ParsedCatalogPage {
        records,
        next_page_token: envelope
            .next_page_token
            .filter(|token| !token.trim().is_empty()),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_gemini_api_models_page_and_non_generative_entries() {
        let json = br#"{
            "models": [
                {
                    "name": "models/gemini-4-hydrogen",
                    "displayName": "Gemini 4 Hydrogen",
                    "description": "Fast reasoning model",
                    "inputTokenLimit": 1048576,
                    "outputTokenLimit": 65536,
                    "supportedGenerationMethods": ["generateContent", "countTokens"]
                },
                {
                    "name": "models/text-embedding-004",
                    "displayName": "Text Embedding 004",
                    "inputTokenLimit": 2048,
                    "outputTokenLimit": 1,
                    "supportedGenerationMethods": ["embedContent"]
                }
            ],
            "nextPageToken": "page-2"
        }"#;
        let page = parse_page(json).unwrap();
        assert_eq!(page.next_page_token.as_deref(), Some("page-2"));
        assert_eq!(page.records.len(), 2);
        assert_eq!(page.records[0].id, "gemini-4-hydrogen");
        assert_eq!(
            page.records[0].display_name.as_deref(),
            Some("Gemini 4 Hydrogen")
        );
        assert_eq!(page.records[0].context_window, Some(Some(1_048_576)));
        assert_eq!(page.records[0].max_output_tokens, Some(Some(65_536)));
        assert_eq!(page.records[0].output_modalities, None);
        assert_eq!(page.records[1].id, "text-embedding-004");
        assert_eq!(page.records[1].output_modalities, Some(Vec::new()));
    }

    #[test]
    fn parses_vertex_publisher_models_page() {
        let json = br#"{
            "publisherModels": [
                {
                    "name": "publishers/google/models/gemini-4-hydrogen",
                    "versionId": "2"
                }
            ]
        }"#;
        let page = parse_page(json).unwrap();
        assert!(page.next_page_token.is_none());
        assert_eq!(page.records.len(), 1);
        assert_eq!(page.records[0].id, "gemini-4-hydrogen");
        assert!(parse_page(br#"{"publisherModels":[{"versionId":"2"}]}"#).is_err());
        assert!(parse_page(br#"{}"#).unwrap().records.is_empty());
    }
}
