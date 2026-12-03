//! Explicit role-free media projection and verified preparation before request admission.
use super::{AdapterError, failure};
use crate::{
    completion::{AttachmentInput, AttachmentModality, AttachmentSource, CompletionRequest},
    model::{ModelDefinition, ModelInputSource, ModelModality},
};
use pl_model_types::{
    context::{ContextContent, OpaquePayload, ResourceReference},
    model::{ModelError, ModelFailureKind, ModelRequest},
};
use std::collections::BTreeMap;

pub(super) fn tool_projection(model: &ModelDefinition) -> Result<OpaquePayload, ModelError> {
    use crate::completion::tool_projection::{ImageProjection, ToolProjection};
    let image = model
        .extra
        .capabilities
        .input_capability(ModelModality::Image)
        .filter(|capability| {
            capability.supports_source(ModelInputSource::Local)
                && capability.limits.max_count != Some(0)
        })
        .map(|capability| {
            let limits = &capability.limits;
            ImageProjection {
                max_count: limits.max_count,
                max_bytes: limits.max_bytes,
                max_total_bytes: limits.max_total_bytes,
                max_width: limits.max_width,
                max_height: limits.max_height,
                media_types: limits.media_types.clone(),
            }
        });
    let content = serde_json::to_string(&ToolProjection { image })
        .map_err(|source| failure(ModelFailureKind::UnsupportedContent, source))?;
    OpaquePayload::new(
        crate::completion::tool_projection::FORMAT,
        crate::completion::tool_projection::VERSION,
        content,
    )
    .map_err(|source| failure(ModelFailureKind::UnsupportedContent, source))
}

pub(super) const FORMAT: &str = "pl.model.attachment";

#[derive(serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct Attachment {
    pub reference: ResourceReference,
    pub modality: AttachmentModality,
}

/// Requests media embedding explicitly, without allowing the producer to choose a message role.
///
/// # Errors
/// Rejects malformed resource metadata or projection encoding failure.
pub fn attachment_content(
    reference: ResourceReference,
    modality: AttachmentModality,
) -> Result<ContextContent, ModelError> {
    reference
        .validate()
        .map_err(|error| failure(ModelFailureKind::UnsupportedContent, error))?;
    let content = serde_json::to_string(&Attachment {
        reference,
        modality,
    })
    .map_err(|error| failure(ModelFailureKind::UnsupportedContent, error))?;
    let payload = OpaquePayload::new(FORMAT, 1, content)
        .map_err(|error| failure(ModelFailureKind::UnsupportedContent, error))?;
    Ok(ContextContent::Media { payload })
}

/// Host-owned media identity and modality that a model request consumes as one attachment.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolAttachment {
    pub reference: ResourceReference,
    pub modality: AttachmentModality,
}

/// Decodes a versioned attachment projection produced by [`attachment_content`].
///
/// Returns `Ok(None)` for another producer's payload so callers can inspect mixed context
/// without treating unrelated opaque content as a media projection.
///
/// # Errors
/// Rejects malformed projection content, an unsupported version, or invalid reference metadata.
pub fn decode_attachment(payload: &OpaquePayload) -> Result<Option<ToolAttachment>, ModelError> {
    if payload.format() != FORMAT {
        return Ok(None);
    }
    let attachment = decode(payload)?;
    Ok(Some(ToolAttachment {
        reference: attachment.reference,
        modality: attachment.modality,
    }))
}

pub(super) fn decode(payload: &OpaquePayload) -> Result<Attachment, ModelError> {
    if payload.format() != FORMAT || payload.version() != 1 {
        return Err(invalid("unknown attachment projection"));
    }
    let attachment: Attachment = serde_json::from_str(payload.content())
        .map_err(|error| failure(ModelFailureKind::UnsupportedContent, error))?;
    attachment
        .reference
        .validate()
        .map_err(|error| failure(ModelFailureKind::UnsupportedContent, error))?;
    Ok(attachment)
}

const LOCATION_FORMAT: &str = "pl.model.attachment.location";

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct LocationAttachment {
    pub id: String,
    pub media_type: String,
    pub modality: AttachmentModality,
}

/// Projects a retained location identity. The resolver supplies the authorized location at send time.
pub fn location_attachment_content(
    id: String,
    media_type: String,
    modality: AttachmentModality,
) -> Result<ContextContent, ModelError> {
    if id.is_empty() || media_type.is_empty() {
        return Err(invalid(
            "location attachment identity and media type are required",
        ));
    }
    let content = serde_json::to_string(&LocationAttachment {
        id,
        media_type,
        modality,
    })
    .map_err(|error| failure(ModelFailureKind::UnsupportedContent, error))?;
    let payload = OpaquePayload::new(LOCATION_FORMAT, 1, content)
        .map_err(|error| failure(ModelFailureKind::UnsupportedContent, error))?;
    Ok(ContextContent::Media { payload })
}

pub(super) fn decode_location(
    payload: &OpaquePayload,
) -> Result<Option<LocationAttachment>, ModelError> {
    if payload.format() != LOCATION_FORMAT {
        return Ok(None);
    }
    if payload.version() != 1 {
        return Err(invalid("unknown location attachment version"));
    }
    let location: LocationAttachment = serde_json::from_str(payload.content())
        .map_err(|error| failure(ModelFailureKind::UnsupportedContent, error))?;
    if location.id.is_empty() || location.media_type.is_empty() {
        return Err(invalid(
            "location attachment identity and media type are required",
        ));
    }
    Ok(Some(location))
}

pub(super) fn prepare(
    request: &ModelRequest,
    encoded: &mut CompletionRequest,
) -> Result<(), ModelError> {
    let mut attachments = BTreeMap::new();
    for content in request
        .context
        .records
        .iter()
        .flat_map(|record| &record.content)
    {
        let ContextContent::Media { payload } = content else {
            continue;
        };
        let (id, modality, media_type, reference) =
            if let Some(location) = decode_location(payload)? {
                (location.id, location.modality, location.media_type, None)
            } else {
                let retained = decode(payload)?;
                (
                    retained.reference.id().to_owned(),
                    retained.modality,
                    retained.reference.media_type().to_owned(),
                    Some(retained.reference),
                )
            };
        let fact = (modality, media_type, reference);
        if attachments
            .insert(id, fact.clone())
            .is_some_and(|previous| previous != fact)
        {
            return Err(invalid("conflicting attachment identity"));
        }
    }
    for (attachment_id, (modality, media_type, reference)) in attachments {
        let source = match reference {
            Some(reference) => AttachmentSource::Resource {
                reference,
                access: request
                    .resources
                    .clone()
                    .ok_or_else(|| invalid("attachment resource reader is missing"))?,
            },
            None => AttachmentSource::Location,
        };
        encoded.attachments.push(AttachmentInput {
            attachment_id,
            modality,
            media_type,
            filename: None,
            source,
        });
    }
    Ok(())
}

fn invalid(message: &'static str) -> ModelError {
    failure(
        ModelFailureKind::UnsupportedContent,
        AdapterError::Content(message),
    )
}
