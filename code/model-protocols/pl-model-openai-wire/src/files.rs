//! OpenAI-family parts and the reusable profile binder for provider adapters.
use pl_model_wire::{
    completion::AttachmentInput,
    files::{
        FileUploadService, MediaDelivery, NativeFileIo, ProtocolFiles, WirePart,
        attachment_delivery::BoundMethods, bind_media,
    },
    model::{MediaRepresentation, MediaWireFormat, ModelDefinition},
    protocol::{ProtocolEndpoint, WireApi},
};
use serde_json::{Map, Value, json};

type Upload = (
    &'static FileUploadService,
    fn(&AttachmentInput) -> &'static str,
);

#[derive(Debug, Default)]
pub struct OpenAiFiles {
    upload: Option<Upload>,
}

impl OpenAiFiles {
    pub const fn new() -> Self {
        Self { upload: None }
    }

    pub const fn with_upload(
        service: &'static FileUploadService,
        semantics: fn(&AttachmentInput) -> &'static str,
    ) -> Self {
        Self {
            upload: Some((service, semantics)),
        }
    }
}

pub static OPENAI_FILES: OpenAiFiles = OpenAiFiles::new();

impl ProtocolFiles for OpenAiFiles {
    fn bind(
        &self,
        endpoint: &ProtocolEndpoint,
        model: &ModelDefinition,
    ) -> pl_protocol::Result<BoundMethods<NativeFileIo, WirePart>> {
        bind_media(endpoint, model, format_part, supports, self.upload)
    }
}

fn supports(wire: MediaWireFormat, representation: MediaRepresentation) -> bool {
    match wire {
        MediaWireFormat::ChatImageUrl
        | MediaWireFormat::ChatVideoUrl
        | MediaWireFormat::ChatFileUrl => representation != MediaRepresentation::ProviderFile,
        MediaWireFormat::ResponsesInputImage | MediaWireFormat::ResponsesInputFile => true,
        MediaWireFormat::ResponsesInputAudio => representation == MediaRepresentation::DataUrl,
        _ => false,
    }
}

/// Standard Chat and Responses part encoder. Vendor reference schemes must be
/// translated by their adapter before calling this formatter.
pub fn format_part(
    wire: WireApi,
    format: Option<MediaWireFormat>,
    input: &AttachmentInput,
    tool: bool,
    delivery: MediaDelivery<'_>,
) -> pl_protocol::Result<Map<String, Value>> {
    use MediaDelivery::*;
    use MediaWireFormat::*;
    let data_url = |data| format!("data:{};base64,{data}", input.media_type);
    let value = match (format, delivery) {
        (None, Location(text)) => {
            json!({"type": if wire == WireApi::Responses { "input_text" } else { "text" }, "text": text})
        }
        (Some(ResponsesInputImage), delivery) => {
            let mut part = json!({"type": "input_image"});
            match delivery {
                Inline(data) => part["image_url"] = data_url(data).into(),
                RemoteUrl(url) => part["image_url"] = url.into(),
                ProviderFile(id) => part["file_id"] = id.into(),
                Location(_) => return Err(invalid()),
            }
            if tool {
                part["detail"] = "auto".into();
            }
            part
        }
        (Some(ResponsesInputAudio), Inline(data)) if !tool => {
            json!({"type":"input_audio", "audio_url":data_url(data)})
        }
        (Some(ResponsesInputFile), Inline(data)) => {
            let fallback = match input.media_type.as_str() {
                "application/pdf" => "attachment.pdf",
                "text/plain" => "attachment.txt",
                _ => "attachment",
            };
            json!({"type":"input_file", "filename":input.filename.as_deref().unwrap_or(fallback), "file_data":data_url(data)})
        }
        (Some(ResponsesInputFile), RemoteUrl(url)) => json!({"type":"input_file", "file_url":url}),
        (Some(ResponsesInputFile), ProviderFile(id)) => json!({"type":"input_file", "file_id":id}),
        (Some(kind @ (ChatImageUrl | ChatVideoUrl | ChatFileUrl)), delivery) => {
            let key = match kind {
                ChatImageUrl => "image_url",
                ChatVideoUrl => "video_url",
                _ => "file_url",
            };
            let url = match delivery {
                Inline(data) => Value::from(data_url(data)),
                RemoteUrl(url) => Value::from(url),
                _ => return Err(invalid()),
            };
            json!({"type": key, (key): {"url": url}})
        }
        _ => return Err(invalid()),
    };
    let Value::Object(part) = value else {
        unreachable!("formatter produces a JSON object")
    };
    Ok(part)
}

fn invalid() -> pl_protocol::PureError {
    pl_protocol::PureError::ConfigError("unsupported OpenAI file representation".into())
}
