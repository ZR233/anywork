//! Native Gemini message parts for the reusable file methods.
use pl_model_gemini_schema::content::{InlineData, Part};
use pl_model_wire::completion::request_support::to_object_map;
use pl_model_wire::{
    completion::AttachmentInput,
    files::{
        MediaDelivery, NativeFileIo, ProtocolFiles, WirePart, attachment_delivery::BoundMethods,
        bind_media,
    },
    model::{CatalogModel, MediaRepresentation, MediaWireFormat},
    protocol::{ProtocolEndpoint, WireApi},
};
use serde_json::{Map, Value};

#[derive(Debug)]
pub struct GeminiFiles;

pub static GEMINI_FILES: GeminiFiles = GeminiFiles;

impl ProtocolFiles for GeminiFiles {
    fn bind(
        &self,
        endpoint: &ProtocolEndpoint,
        model: &CatalogModel,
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
    let part = match (format, delivery) {
        (None, MediaDelivery::Location(text)) => Part::text(text),
        (
            Some(MediaWireFormat::GeminiInlineImage | MediaWireFormat::GeminiInlineFile),
            MediaDelivery::Inline(data),
        ) => Part::InlineData {
            inline_data: InlineData {
                mime_type: input.media_type.clone(),
                data: data.to_owned(),
            },
        },
        _ => {
            return Err(pl_protocol::PureError::ConfigError(
                "unsupported Gemini file representation".into(),
            ));
        }
    };
    to_object_map(&part)
}
