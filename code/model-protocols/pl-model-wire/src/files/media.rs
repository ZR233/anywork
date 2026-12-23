//! Reusable model-profile methods. The protocol provides the part formatter.
use base64::{Engine, engine::general_purpose::STANDARD};
use serde_json::{Map, Value};

use super::{FileUploadService, NativeFileIo, WirePart};
use crate::{
    completion::AttachmentInput,
    model::{
        MediaMixPolicy, MediaRepresentation, MediaWireFormat, ModelDefinition, ModelInputLimits,
        ModelInputSource, ModelModality,
    },
    protocol::{FileUploadCapability, ProtocolEndpoint, WireApi},
};
use pl_model_types::attachment_delivery::{
    BoundMethods, Cause, FileFacts, FileMethod, Method, MethodFailure, Phase, Quote,
};
use pl_protocol::PureError;

const MIB: u64 = 1024 * 1024;
const DEFAULT_ITEM_BYTES: u64 = 32 * MIB;
const MAX_BATCH_BYTES: u64 = 128 * MIB;
const MAX_WIRE_BYTES: u64 = 192 * MIB;
const MAX_REFERENCE_WIRE: u64 = 4096;
const INLINE_OVERHEAD: u64 = 4096;
const BATCH_BYTES: &str = "native.bytes";
const WIRE_BYTES: &str = "native.wire";
const SLOTS: &str = "native.slots";
const LOCATION_BYTES: &str = "native.location";

pub enum MediaDelivery<'a> {
    Inline(&'a str),
    RemoteUrl(&'a str),
    ProviderFile(&'a str),
    Location(&'a str),
}

/// Produces a complete message part for a profile, or a text part when `format` is absent.
pub type FormatMedia = fn(
    WireApi,
    Option<MediaWireFormat>,
    &AttachmentInput,
    bool,
    MediaDelivery<'_>,
) -> pl_protocol::Result<Map<String, Value>>;

type UploadSemantics = fn(&AttachmentInput) -> &'static str;

/// Binds the intersection of the model profile, implemented representations, endpoint service
/// and host safety limits. A location quote is gated by the caller's explicit location facts.
pub fn bind_media(
    endpoint: &ProtocolEndpoint,
    model: &ModelDefinition,
    format: FormatMedia,
    supported: fn(MediaWireFormat, MediaRepresentation) -> bool,
    upload: Option<(&'static FileUploadService, UploadSemantics)>,
) -> pl_protocol::Result<BoundMethods<NativeFileIo, WirePart>> {
    bind_media_with_policy(
        endpoint,
        model,
        format,
        supported,
        upload,
        MediaDeliveryPolicy::default(),
    )
}

/// Additional provider limits for the shared media negotiator. Host limits are always retained.
pub struct MediaDeliveryPolicy {
    pub max_wire_bytes: Option<u64>,
    pub item_limit: fn(MediaWireFormat, MediaRepresentation) -> Option<u64>,
    pub mix_representations: bool,
}

impl Default for MediaDeliveryPolicy {
    fn default() -> Self {
        Self {
            max_wire_bytes: None,
            item_limit: |_, _| None,
            mix_representations: false,
        }
    }
}

pub fn bind_media_with_policy(
    endpoint: &ProtocolEndpoint,
    model: &ModelDefinition,
    format: FormatMedia,
    supported: fn(MediaWireFormat, MediaRepresentation) -> bool,
    upload: Option<(&'static FileUploadService, UploadSemantics)>,
    delivery_policy: MediaDeliveryPolicy,
) -> pl_protocol::Result<BoundMethods<NativeFileIo, WirePart>> {
    let upload = upload.filter(|(service, _)| service.id == endpoint.service_capabilities.files);
    if endpoint.service_capabilities.files != FileUploadCapability::NONE && upload.is_none() {
        return Err(PureError::ConfigError(
            "endpoint declares file upload without a protocol implementation".into(),
        ));
    }
    let wire = model.extra.binding.transport.protocol;
    let request = &model.extra.binding.request;
    let mut methods = Vec::new();
    let mut limits = vec![
        (BATCH_BYTES, MAX_BATCH_BYTES),
        (
            WIRE_BYTES,
            delivery_policy
                .max_wire_bytes
                .unwrap_or(MAX_WIRE_BYTES)
                .min(MAX_WIRE_BYTES),
        ),
        (SLOTS, 256),
        (LOCATION_BYTES, 1024 * 1024),
    ];
    for profile in &request.media {
        let modality = profile.modality;
        if modality == ModelModality::Text
            || (endpoint.chatgpt_subscription().is_some()
                && !crate::protocol::chatgpt::supports_input(modality))
        {
            continue;
        };
        let Some(capability) = model.extra.capabilities.input_capability(profile.modality) else {
            continue;
        };
        let spec = modality_keys(modality);
        let policy = capability.limits.clone();
        let item_bytes = policy
            .max_bytes
            .unwrap_or(DEFAULT_ITEM_BYTES)
            .min(MAX_BATCH_BYTES);
        limits.push((
            spec.count,
            u64::from(policy.max_count.unwrap_or(256)).min(256),
        ));
        limits.push((
            spec.bytes,
            policy
                .max_total_bytes
                .unwrap_or(MAX_BATCH_BYTES)
                .min(MAX_BATCH_BYTES),
        ));
        for representation in [
            MediaRepresentation::RemoteUrl,
            MediaRepresentation::ProviderFile,
            MediaRepresentation::DataUrl,
        ] {
            if !supported(profile.wire, representation)
                || (representation == MediaRepresentation::ProviderFile && upload.is_none())
            {
                continue;
            }
            let first = rank(&profile.first_send, representation);
            let replay = rank(&profile.replay, representation);
            if first.is_none() && replay.is_none() {
                continue;
            }
            methods.push(Method::new(MediaMethod {
                modality,
                wire,
                media_wire: profile.wire,
                representation,
                first,
                replay,
                item_bytes: (delivery_policy.item_limit)(profile.wire, representation)
                    .unwrap_or(item_bytes)
                    .min(item_bytes),
                mix_representations: delivery_policy.mix_representations,
                policy: policy.clone(),
                allow_local: capability.supports_source(ModelInputSource::Local),
                allow_url: capability.supports_source(ModelInputSource::RemoteUrl),
                single_modality: request.media_mix_policy == MediaMixPolicy::SingleModality,
                format,
                upload,
            }));
        }
    }
    if model
        .extra
        .capabilities
        .supports_input_modality(ModelModality::Text)
    {
        methods.push(Method::new(LocationMethod { wire, format }));
    }
    BoundMethods::new(methods, limits).map_err(|error| PureError::ConfigError(error.to_string()))
}

fn rank(choices: &[MediaRepresentation], representation: MediaRepresentation) -> Option<u16> {
    choices
        .iter()
        .position(|item| *item == representation)
        .map(|rank| rank as u16)
}

struct ModalityKeys {
    count: &'static str,
    bytes: &'static str,
    group: &'static str,
    methods: [&'static str; 3],
    costs: &'static [&'static str],
}

fn modality_keys(modality: ModelModality) -> ModalityKeys {
    match modality {
        ModelModality::Image => ModalityKeys {
            count: "image.count",
            bytes: "image.bytes",
            group: "image",
            methods: ["image.remote", "image.upload", "image.inline"],
            costs: &["image.count", "image.bytes", BATCH_BYTES, WIRE_BYTES, SLOTS],
        },
        ModelModality::Text => unreachable!("text has no media profile"),
        ModelModality::Audio => ModalityKeys {
            count: "audio.count",
            bytes: "audio.bytes",
            group: "audio",
            methods: ["audio.remote", "audio.upload", "audio.inline"],
            costs: &["audio.count", "audio.bytes", BATCH_BYTES, WIRE_BYTES, SLOTS],
        },
        ModelModality::Video => ModalityKeys {
            count: "video.count",
            bytes: "video.bytes",
            group: "video",
            methods: ["video.remote", "video.upload", "video.inline"],
            costs: &["video.count", "video.bytes", BATCH_BYTES, WIRE_BYTES, SLOTS],
        },
        ModelModality::File => ModalityKeys {
            count: "file.count",
            bytes: "file.bytes",
            group: "file",
            methods: ["file.remote", "file.upload", "file.inline"],
            costs: &["file.count", "file.bytes", BATCH_BYTES, WIRE_BYTES, SLOTS],
        },
    }
}

struct MediaMethod {
    modality: ModelModality,
    wire: WireApi,
    media_wire: MediaWireFormat,
    representation: MediaRepresentation,
    first: Option<u16>,
    replay: Option<u16>,
    item_bytes: u64,
    mix_representations: bool,
    policy: ModelInputLimits,
    allow_local: bool,
    allow_url: bool,
    single_modality: bool,
    format: FormatMedia,
    upload: Option<(&'static FileUploadService, UploadSemantics)>,
}

impl MediaMethod {
    fn wire_bound(&self, bytes: u64) -> Option<u64> {
        match self.representation {
            MediaRepresentation::RemoteUrl | MediaRepresentation::ProviderFile => {
                Some(MAX_REFERENCE_WIRE)
            }
            MediaRepresentation::DataUrl => bytes
                .checked_add(2)?
                .checked_div(3)?
                .checked_mul(4)?
                .checked_add(INLINE_OVERHEAD),
        }
    }
}

impl FileMethod<NativeFileIo, WirePart> for MediaMethod {
    fn id(&self) -> &'static str {
        let keys = modality_keys(self.modality);
        keys.methods[match self.representation {
            MediaRepresentation::RemoteUrl => 0,
            MediaRepresentation::ProviderFile => 1,
            MediaRepresentation::DataUrl => 2,
        }]
    }

    fn cost_keys(&self) -> &[&'static str] {
        modality_keys(self.modality).costs
    }

    fn quote(&self, file: &FileFacts) -> Result<Option<Quote>, Cause> {
        let preference = match file.phase {
            Phase::FirstSend => self.first,
            Phase::Replay => self.replay,
        };
        let Some(preference) = preference else {
            return Ok(None);
        };
        let Some(mime) = file.media_type.as_deref() else {
            return Ok(None);
        };
        if self.modality != file.modality.model_modality(mime)
            || (!self.policy.media_types.is_empty()
                && !self
                    .policy
                    .media_types
                    .iter()
                    .any(|allowed| allowed == mime))
            || file.dimensions.is_some_and(|(w, h)| {
                self.policy.max_width.is_some_and(|max| w > max)
                    || self.policy.max_height.is_some_and(|max| h > max)
            })
        {
            return Ok(None);
        }
        let bytes = match self.representation {
            MediaRepresentation::RemoteUrl if self.allow_url && file.has_safe_url => {
                file.bytes.unwrap_or(self.item_bytes)
            }
            MediaRepresentation::ProviderFile if self.allow_local && !file.has_safe_url => {
                match file.bytes {
                    Some(len) => len,
                    None => return Ok(None),
                }
            }
            MediaRepresentation::DataUrl if self.allow_local => match file.bytes {
                Some(len) => len,
                None if file.has_safe_url && self.allow_url => self.item_bytes,
                None => return Ok(None),
            },
            _ => return Ok(None),
        };
        if bytes > self.item_bytes {
            return Ok(None);
        }
        let wire = self
            .wire_bound(bytes)
            .ok_or("attachment wire cost overflow")?;
        let keys = modality_keys(self.modality);
        // A representation-specific group permits mixing without losing batch-wide
        // exclusion when this method reports that the endpoint can't perform it.
        let group = if self.mix_representations {
            Self::id(self)
        } else {
            keys.group
        };
        let mut compatible = vec![(group, Self::id(self))];
        if self.single_modality {
            compatible.push(("native.modality", keys.group));
        }
        Ok(Some(Quote {
            preference,
            costs: vec![
                (keys.count, 1),
                (keys.bytes, bytes),
                (BATCH_BYTES, bytes),
                (WIRE_BYTES, wire),
                (SLOTS, 1),
            ],
            compatible,
        }))
    }

    async fn prepare(
        &self,
        io: &NativeFileIo,
        file: &FileFacts,
    ) -> Result<WirePart, MethodFailure> {
        use crate::completion::AttachmentSource;
        let input = io.input(file);
        let provider_id;
        let inline;
        let delivery = match self.representation {
            MediaRepresentation::RemoteUrl => {
                let AttachmentSource::Url { url } = &input.source else {
                    return Err(MethodFailure::Failed(
                        "prepared remote URL has no URL source".into(),
                    ));
                };
                MediaDelivery::RemoteUrl(url)
            }
            MediaRepresentation::ProviderFile => {
                let (service, semantics) = self.upload.expect("upload installed by binding");
                provider_id = io.upload(file, service, semantics(input)).await?;
                MediaDelivery::ProviderFile(&provider_id)
            }
            MediaRepresentation::DataUrl => {
                inline = STANDARD.encode(io.read_inline(file).await?);
                MediaDelivery::Inline(&inline)
            }
        };
        let handle = if let MediaDelivery::ProviderFile(id) = delivery {
            Some(id)
        } else {
            None
        };
        let part = (self.format)(
            self.wire,
            Some(self.media_wire),
            input,
            io.sources.is_tool_output(file.slot),
            delivery,
        )
        .map_err(|error| MethodFailure::Failed(Box::new(error)))?;
        let bound = self
            .wire_bound(file.bytes.unwrap_or(self.item_bytes))
            .expect("bounded model media size");
        if !json_fits(&part, bound) {
            let error = "prepared attachment exceeds its reserved wire budget".into();
            return Err(if handle.is_some() {
                MethodFailure::UnknownEffect(error)
            } else {
                MethodFailure::Failed(error)
            });
        }
        let part = WirePart::new(file.slot, self.wire, part);
        Ok(match handle {
            Some(id) => part.with_provider_file_id(id),
            None => part,
        })
    }
}

struct LocationMethod {
    wire: WireApi,
    format: FormatMedia,
}

impl FileMethod<NativeFileIo, WirePart> for LocationMethod {
    fn id(&self) -> &'static str {
        "native.location"
    }
    fn is_location(&self) -> bool {
        true
    }
    fn cost_keys(&self) -> &[&'static str] {
        &[WIRE_BYTES, LOCATION_BYTES, SLOTS]
    }

    fn quote(&self, file: &FileFacts) -> Result<Option<Quote>, Cause> {
        Ok(
            (file.may_disclose_location && file.has_readable_location).then_some(Quote {
                preference: u16::MAX,
                costs: vec![
                    (WIRE_BYTES, MAX_REFERENCE_WIRE),
                    (LOCATION_BYTES, MAX_REFERENCE_WIRE),
                    (SLOTS, 1),
                ],
                compatible: Vec::new(),
            }),
        )
    }

    async fn prepare(
        &self,
        io: &NativeFileIo,
        file: &FileFacts,
    ) -> Result<WirePart, MethodFailure> {
        let text = io.location(file).await?;
        let part = (self.format)(
            self.wire,
            None,
            io.input(file),
            io.sources.is_tool_output(file.slot),
            MediaDelivery::Location(&text),
        )
        .map_err(|error| MethodFailure::Failed(Box::new(error)))?;
        if !json_fits(&part, MAX_REFERENCE_WIRE) {
            return Err(MethodFailure::Failed(
                "prepared location exceeds its reserved wire budget".into(),
            ));
        }
        Ok(WirePart::new(file.slot, self.wire, part).as_location())
    }
}

/// Count the compact JSON encoding against a byte budget, without allocating it.
pub fn json_fits(value: &impl serde::Serialize, limit: u64) -> bool {
    // Count JSON without allocating a second copy of an inline data URL.
    struct Counter(u64);
    impl std::io::Write for Counter {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.0 = self
                .0
                .checked_sub(bytes.len() as u64)
                .ok_or_else(|| std::io::Error::other("wire budget exceeded"))?;
            Ok(bytes.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    serde_json::to_writer(Counter(limit), value).is_ok()
}
