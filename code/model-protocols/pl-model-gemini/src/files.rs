//! Native Gemini message parts for the reusable file methods.
use pl_model_wire::{
    completion::AttachmentInput,
    files::{
        MediaDelivery, NativeFileIo, ProtocolFiles, WirePart, attachment_delivery::BoundMethods,
        bind_media,
    },
    model::{MediaRepresentation, MediaWireFormat, ModelDefinition},
    protocol::{ProtocolEndpoint, WireApi},
};
use serde_json::{Map, Value, json};

#[derive(Debug)]
pub struct GeminiFiles;

pub static GEMINI_FILES: GeminiFiles = GeminiFiles;

impl ProtocolFiles for GeminiFiles {
    fn bind(
        &self,
        endpoint: &ProtocolEndpoint,
        model: &ModelDefinition,
    ) -> pl_protocol::Result<BoundMethods<NativeFileIo, WirePart>> {
        bind_media(
            endpoint,
            model,
            format_part,
            |wire, representation| {
                matches!(
                    wire,
                    MediaWireFormat::GeminiInlineImage | MediaWireFormat::GeminiInlineFile
                ) && representation == MediaRepresentation::DataUrl
            },
            None,
        )
    }
}

fn format_part(
    _: WireApi,
    format: Option<MediaWireFormat>,
    input: &AttachmentInput,
    _: bool,
    delivery: MediaDelivery<'_>,
) -> pl_protocol::Result<Map<String, Value>> {
    let value = match (format, delivery) {
        (None, MediaDelivery::Location(text)) => json!({"text": text}),
        (
            Some(MediaWireFormat::GeminiInlineImage | MediaWireFormat::GeminiInlineFile),
            MediaDelivery::Inline(data),
        ) => {
            json!({"inlineData":{"mimeType":input.media_type, "data":data}})
        }
        _ => {
            return Err(pl_protocol::PureError::ConfigError(
                "unsupported Gemini file representation".into(),
            ));
        }
    };
    let Value::Object(part) = value else {
        unreachable!("formatter produces a JSON object")
    };
    Ok(part)
}
