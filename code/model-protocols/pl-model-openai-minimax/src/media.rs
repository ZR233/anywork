use pl_model_wire::{
    completion::AttachmentInput,
    files::{
        MediaDelivery, MediaDeliveryPolicy, NativeFileIo, ProtocolFiles, WirePart,
        attachment_delivery::BoundMethods, bind_media_with_policy,
    },
    model::{MediaRepresentation, MediaWireFormat, ModelDefinition},
    protocol::{FileUploadCapability, ProtocolEndpoint, WireApi},
};
use pl_protocol::{PureError, Result};
use serde_json::{Map, Value};

use crate::{models, upload};

#[derive(Debug)]
pub(crate) struct MiniMaxFiles;

impl ProtocolFiles for MiniMaxFiles {
    fn bind(
        &self,
        endpoint: &ProtocolEndpoint,
        model: &ModelDefinition,
    ) -> Result<BoundMethods<NativeFileIo, WirePart>> {
        if endpoint.service_capabilities.files != FileUploadCapability::NONE
            && !upload::is_official(endpoint)
        {
            return Err(PureError::ConfigError(
                "MiniMax video upload requires an official MiniMax endpoint".into(),
            ));
        }
        bind_media_with_policy(
            endpoint,
            model,
            format_part,
            |wire, representation| match wire {
                MediaWireFormat::ChatImageUrl => {
                    representation != MediaRepresentation::ProviderFile
                }
                MediaWireFormat::ChatVideoUrl => true,
                _ => false,
            },
            Some((&upload::FILE_UPLOAD, |_| upload::PURPOSE)),
            MediaDeliveryPolicy {
                max_wire_bytes: Some(models::REQUEST_BYTES),
                item_limit: |wire, representation| match (wire, representation) {
                    (MediaWireFormat::ChatImageUrl, _) => Some(models::IMAGE_BYTES),
                    (MediaWireFormat::ChatVideoUrl, MediaRepresentation::ProviderFile) => {
                        Some(models::UPLOAD_VIDEO_BYTES)
                    }
                    (MediaWireFormat::ChatVideoUrl, _) => Some(models::DIRECT_VIDEO_BYTES),
                    _ => None,
                },
                mix_representations: true,
            },
        )
    }
}

pub(crate) fn format_part(
    wire: WireApi,
    format: Option<MediaWireFormat>,
    input: &AttachmentInput,
    tool: bool,
    delivery: MediaDelivery<'_>,
) -> Result<Map<String, Value>> {
    if let (Some(MediaWireFormat::ChatVideoUrl), MediaDelivery::ProviderFile(id)) =
        (format, &delivery)
    {
        let url = format!("mm_file://{id}");
        return pl_model_openai_wire::files::format_part(
            wire,
            format,
            input,
            tool,
            MediaDelivery::RemoteUrl(&url),
        );
    }
    pl_model_openai_wire::files::format_part(wire, format, input, tool, delivery)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::endpoint::Region;
    use pl_model_wire::{
        completion::AttachmentModality,
        files::attachment_delivery::{FileFacts, Phase, negotiate},
    };

    #[test]
    fn video_negotiates_distinct_direct_upload_and_encoded_batch_limits() {
        let model = models::models(Region::Global).remove(0);
        let official = Region::Global.endpoint();
        let official = MiniMaxFiles.bind(&official, &model).unwrap();
        let mut gateway = Region::China.endpoint();
        gateway.base_url = "http://localhost:1/v1".into();
        gateway.service_capabilities.files = FileUploadCapability::NONE;
        let gateway = MiniMaxFiles.bind(&gateway, &model).unwrap();
        let video = |slot: usize, bytes: u64, has_safe_url: bool| FileFacts {
            slot,
            source_id: format!("video-{slot}").into(),
            phase: Phase::FirstSend,
            modality: AttachmentModality::Video,
            media_type: Some("video/mp4".into()),
            bytes: Some(bytes),
            dimensions: None,
            has_safe_url,
            may_disclose_location: false,
            has_readable_location: false,
        };
        let local = video(0, 50_000_001, false);
        let remote = video(1, 10_000_000, true);
        let quote = negotiate(&[local.clone(), remote], &official, &[]).unwrap();
        let methods: Vec<_> = quote
            .iter()
            .map(|row| official.ordered()[row.method_index].id())
            .collect();
        assert_eq!(methods, ["video.upload", "video.remote"]);
        assert!(negotiate(&[local], &gateway, &[]).is_err());
        assert!(negotiate(&[video(0, 50_000_001, true)], &gateway, &[]).is_err());
        assert!(negotiate(&[video(0, 128 * 1024 * 1024 + 1, false)], &official, &[]).is_err());

        assert!(negotiate(&[video(0, 50_000_000, false)], &gateway, &[]).is_ok());
        // 100 MB of raw video fits the host batch, but two enlarged data URLs
        // cannot fit the provider's 128 MB wire request.
        assert!(
            negotiate(
                &[video(0, 50_000_000, false), video(1, 50_000_000, false)],
                &gateway,
                &[],
            )
            .is_err()
        );
    }
}
