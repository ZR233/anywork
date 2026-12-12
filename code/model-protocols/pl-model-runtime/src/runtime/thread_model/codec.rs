//! Frozen model-owned assistant frames, with source-role validation on every replay.
use super::{AdapterError, failure, usage};
use crate::completion::{
    CompletionRequest, CompletionResponse, Message, MessageContent, MessageRole, ModelContextItem,
    ToolCall, ToolCallPolicy, ToolSpec, tool_definition_to_spec,
};
use pl_model_types::{
    context::{ContextContent, ContextSource, OpaquePayload},
    model::{
        ModelError, ModelFailureKind, ModelRequest, ModelStepOutput, ModelToolCall,
        ModelToolCallRejection, ModelToolDeclaration, ToolPresentationContract,
    },
};
use std::collections::{BTreeMap, BTreeSet};

pub(super) const FRAME_FORMAT: &str = "pl.model.assistant";
/// Current frozen assistant-frame version.
pub const FRAME_VERSION: u32 = 8;

#[derive(Clone, Copy)]
enum ArgumentKind {
    Json,
    Text,
}

pub(super) struct ToolBinding {
    id: String,
    arguments: ArgumentKind,
    presentation_contract: Option<ToolPresentationContract>,
}

impl ToolBinding {
    pub(super) fn new(
        id: String,
        spec: &ToolSpec,
        presentation_contract: Option<ToolPresentationContract>,
    ) -> Self {
        Self {
            id,
            presentation_contract,
            arguments: match spec {
                ToolSpec::Custom { .. } => ArgumentKind::Text,
                ToolSpec::Function { .. }
                | ToolSpec::WebSearch { .. }
                | ToolSpec::ProgrammaticToolCalling => ArgumentKind::Json,
            },
        }
    }
}

fn arguments(call: &ToolCall, kind: ArgumentKind) -> Result<OpaquePayload, ModelError> {
    #[derive(serde::Deserialize)]
    #[serde(deny_unknown_fields)]
    struct CustomEnvelope {
        input: String,
    }
    let (format, content) = match (kind, call.kind()) {
        (ArgumentKind::Json, crate::completion::ToolCallKind::Function) => {
            ("application/json", call.payload_text())
        }
        (ArgumentKind::Text, crate::completion::ToolCallKind::Custom) => {
            ("text/plain", call.payload_text())
        }
        (ArgumentKind::Text, crate::completion::ToolCallKind::Function) => {
            let envelope: CustomEnvelope = serde_json::from_str(&call.payload_text())
                .map_err(|error| failure(ModelFailureKind::InvalidResponse, error))?;
            ("text/plain", envelope.input)
        }
        (ArgumentKind::Json, crate::completion::ToolCallKind::Custom) => {
            return Err(invalid("function tool returned custom wire arguments"));
        }
    };
    OpaquePayload::new(format, 1, content)
        .map_err(|error| failure(ModelFailureKind::InvalidResponse, error))
}

#[derive(serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct AssistantFrame {
    pub(super) receipt: super::receipt::ModelResponseReceipt,
    pub(super) bindings: Vec<ModelToolCall>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) compatibility_family: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[serde(skip)]
    pub(super) source: Option<FrameSource>,
}

#[derive(serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct FrameSource {
    pub(super) source_attempt_id: String,
    pub(super) call_bindings: Vec<crate::completion::ModelCallIdentity>,
}

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct CurrentAssistantFrame {
    #[serde(flatten)]
    frame: AssistantFrame,
    #[serde(flatten)]
    source: FrameSource,
}

pub(super) fn decode_frame(payload: &OpaquePayload) -> Result<AssistantFrame, ModelError> {
    let frame = parse_frame(payload)?;
    validate_call_bindings(&frame)?;
    Ok(frame)
}

fn parse_frame(payload: &OpaquePayload) -> Result<AssistantFrame, ModelError> {
    if payload.version() != FRAME_VERSION {
        return Err(invalid("unsupported model response receipt"));
    }
    // Deserialize both views directly from the original JSON: serde flatten buffers values and
    // cannot preserve the raw historical amount tokens carried by legacyAccounting.
    let mut frame: AssistantFrame = serde_json::from_str(payload.content())
        .map_err(|source| failure(ModelFailureKind::UnsupportedContent, source))?;
    frame.source = Some(
        serde_json::from_str(payload.content())
            .map_err(|source| failure(ModelFailureKind::UnsupportedContent, source))?,
    );
    Ok(frame)
}

/// Private to one physical session. A request consumes the retained prefix in order and
/// rebuilds it only from frames that pass all current envelope, binding and route checks.
/// A mismatched frame invalidates the remaining suffix, even if a revision was reused.
#[derive(Default)]
pub(super) struct FrameCache {
    frames: std::collections::VecDeque<(String, OpaquePayload, AssistantFrame)>,
    source_bytes: usize,
}

impl FrameCache {
    fn take(&mut self, id: &str, payload: &OpaquePayload) -> Result<AssistantFrame, ModelError> {
        if let Some((prior_id, prior_payload, frame)) = self.frames.pop_front() {
            if prior_id == id && prior_payload == *payload {
                return Ok(frame);
            }
            self.frames.clear();
        }
        parse_frame(payload)
    }

    fn retain(&mut self, id: &str, payload: &OpaquePayload, frame: AssistantFrame) {
        // Bound both frame count and encoded material. Once the prefix fills up, never
        // admit a later small frame in the middle of a gap.
        const MAX_BYTES: usize = 2 * 1024 * 1024;
        const MAX_FRAMES: usize = 256;
        self.source_bytes = self
            .source_bytes
            .saturating_add(id.len())
            .saturating_add(payload.byte_len());
        if self.frames.len() < MAX_FRAMES && self.source_bytes <= MAX_BYTES {
            self.frames
                .push_back((id.to_owned(), payload.clone(), frame));
        }
    }
}

pub(super) fn validate_call_bindings(
    frame: &AssistantFrame,
) -> Result<BTreeMap<&str, &ToolCall>, ModelError> {
    let mut raw = BTreeMap::new();
    for call in &frame.receipt.response.tool_calls {
        if call.call_id.is_empty()
            || call.id.is_empty()
            || raw.insert(call.call_id.as_str(), call).is_some()
        {
            return Err(invalid("conflicting provider call identity"));
        }
    }
    let mut mapped = BTreeMap::new();
    if let Some(source) = &frame.source {
        if source.source_attempt_id.is_empty() || source.call_bindings.len() != raw.len() {
            return Err(invalid("missing assistant source attempt or call mapping"));
        }
        let mut providers = BTreeSet::new();
        for identity in &source.call_bindings {
            let call = raw
                .get(identity.provider_call_id.as_str())
                .ok_or_else(|| invalid("unknown provider call mapping"))?;
            if identity.attempt_id != source.source_attempt_id
                || identity.call_id
                    != crate::stream::current::scoped_call_id(
                        &source.source_attempt_id,
                        &call.call_id,
                    )
                || identity.provider_item_id != call.id
                || !providers.insert(identity.provider_call_id.as_str())
                || mapped.insert(identity.call_id.as_str(), *call).is_some()
            {
                return Err(invalid(
                    "assistant attempt/provider/Core call identity mismatch",
                ));
            }
        }
    } else {
        // Only the separately versioned legacy contract uses raw provider IDs as Core IDs.
        mapped.extend(raw);
    }
    if mapped.len() != frame.bindings.len() {
        return Err(invalid("assistant call mapping is incomplete"));
    }
    let mut core = BTreeSet::new();
    for binding in &frame.bindings {
        let call = mapped
            .get(binding.call_id.as_str())
            .ok_or_else(|| invalid("unknown Core call mapping"))?;
        let kind = match binding.arguments.format() {
            "application/json" => ArgumentKind::Json,
            "text/plain" => ArgumentKind::Text,
            _ => return Err(invalid("unknown tool argument format in assistant frame")),
        };
        if !core.insert(binding.call_id.as_str()) || arguments(call, kind)? != binding.arguments {
            return Err(invalid("assistant call arguments or identity mismatch"));
        }
    }
    if let Some(replay) = &frame.receipt.response.replay {
        replay
            .semantic_input(&frame.receipt.response)
            .map_err(|error| failure(ModelFailureKind::UnsupportedContent, error))?;
    }
    Ok(mapped)
}

pub(super) fn receipt(
    output: &ModelStepOutput,
) -> Result<Option<super::receipt::ModelResponseReceipt>, ModelError> {
    receipt_parts(&output.content, &output.tool_calls, |source| {
        if source.source_attempt_id != output.attempt_id {
            return Err(invalid("model output differs from its source attempt"));
        }
        Ok(())
    })
}

pub(super) fn record_receipt(
    record: &pl_model_types::context::ContextRecord,
) -> Result<Option<super::receipt::ModelResponseReceipt>, ModelError> {
    receipt_parts(&record.content, &record.tool_calls, |source| {
        if record.id.strip_suffix(":output") != Some(source.source_attempt_id.as_str()) {
            return Err(invalid("assistant record differs from its source attempt"));
        }
        Ok(())
    })
}

fn receipt_parts(
    content: &[ContextContent],
    tool_calls: &[ModelToolCall],
    validate_source: impl FnOnce(&FrameSource) -> Result<(), ModelError>,
) -> Result<Option<super::receipt::ModelResponseReceipt>, ModelError> {
    let mut frames = content.iter().filter_map(|content| match content {
        ContextContent::Opaque { payload } if payload.format() == FRAME_FORMAT => Some(payload),
        ContextContent::Text { .. }
        | ContextContent::Resource { .. }
        | ContextContent::Media { .. }
        | ContextContent::Opaque { .. } => None,
    });
    let Some(payload) = frames.next() else {
        return Ok(None);
    };
    if frames.next().is_some() {
        return Err(invalid("unsupported or repeated model response receipt"));
    }
    let frame = decode_frame(payload)?;
    if let Some(source) = &frame.source {
        validate_source(source)?;
    }
    let text = content
        .iter()
        .filter_map(|content| match content {
            ContextContent::Text { text } => Some(text.as_ref()),
            ContextContent::Opaque { .. }
            | ContextContent::Media { .. }
            | ContextContent::Resource { .. } => None,
        })
        .collect::<Vec<_>>();
    if frame.source.is_some() && content.len() != text.len() + 1 {
        return Err(invalid(
            "current assistant differs from its full content envelope",
        ));
    }
    if text
        != frame
            .receipt
            .response
            .content
            .as_deref()
            .into_iter()
            .collect::<Vec<_>>()
    {
        return Err(invalid("response receipt differs from its visible text"));
    }
    if frame.bindings != tool_calls {
        return Err(invalid("response receipt differs from its tool bindings"));
    }
    Ok(Some(frame.receipt))
}

fn invalid(message: &'static str) -> ModelError {
    failure(
        ModelFailureKind::UnsupportedContent,
        AdapterError::Content(message),
    )
}

pub(super) fn declarations(
    tools: &[ModelToolDeclaration],
) -> Result<Vec<(&ModelToolDeclaration, ToolSpec)>, ModelError> {
    let mut names = BTreeSet::new();
    let mut ids = BTreeSet::new();
    tools
        .iter()
        .map(|tool| {
            if tool.tool_id.is_empty()
                || !ids.insert(tool.tool_id.as_str())
                || !names.insert(tool.definition.name())
            {
                return Err(invalid("duplicate or empty tool identity"));
            }
            let policy = if tool.allow_programmatic {
                ToolCallPolicy::DirectAndProgrammatic
            } else {
                ToolCallPolicy::DirectOnly
            };
            Ok((tool, tool_definition_to_spec(&tool.definition, policy)))
        })
        .collect()
}

/// The deterministic tool-scheduling rules generated for one frozen tool plan.
///
/// These are model-adapter-authored trusted rules, not host instruction text: they are always
/// part of the effective trusted prefix and of every appended full snapshot, so a full
/// replacement can never silently drop the current sequential/solo constraints.
fn tool_scheduling_rules(request: &ModelRequest) -> Result<Vec<String>, ModelError> {
    let mut rules = Vec::new();
    if request.tool_call_mode == pl_model_types::model::ToolCallMode::Sequential {
        rules.push("Call at most one tool in each model response. Wait for its result before making another tool call.".to_owned());
    }
    if !request.solo_tool_ids.is_empty()
        && request.tool_call_mode == pl_model_types::model::ToolCallMode::Parallel
    {
        let names = request
            .solo_tool_ids
            .iter()
            .map(|id| {
                request
                    .tools
                    .iter()
                    .find(|tool| &tool.tool_id == id)
                    .map(|tool| tool.definition.name())
                    .ok_or_else(|| invalid("solo tool identity is absent from the frozen catalog"))
            })
            .collect::<Result<Vec<_>, _>>()?;
        rules.push(format!("These tools must each be called alone in a model response: {}. Never combine one of these with any other tool call. Other independent tools may be called together in parallel.", names.join(", ")));
    }
    Ok(rules)
}

pub(super) fn request(
    request: &ModelRequest,
    runtime: &super::ModelRuntime,
    mut cache: Option<&mut FrameCache>,
) -> Result<CompletionRequest, ModelError> {
    let mut previous = cache.as_deref_mut().map(std::mem::take).unwrap_or_default();
    request
        .context
        .validate_complete()
        .map_err(|error| failure(ModelFailureKind::IncompatibleContext, error))?;
    let tool_rules = tool_scheduling_rules(request)?;
    let mut instructions = tool_rules.clone();
    let mut input = Vec::new();
    let mut replay_spans = Vec::new();
    let mut first_send_items = Vec::new();
    let mut calls = BTreeMap::new();
    let mut pending_calls = BTreeSet::new();
    let mut call_order = Vec::new();
    let mut result_messages = BTreeMap::new();
    let mut tool_media = Vec::new();
    let mut previous_snapshot: Option<(u64, &str)> = None;
    for record in request.context.records.iter() {
        if let ContextSource::InstructionSnapshot {
            revision,
            content_hash,
            replaces,
        } = &record.source
        {
            if let Some((previous_revision, previous_hash)) = previous_snapshot
                && (*revision <= previous_revision || replaces.as_deref() != Some(previous_hash))
            {
                return Err(invalid(
                    "instruction snapshot revision or predecessor is inconsistent",
                ));
            }
            previous_snapshot = Some((*revision, content_hash));
        }
    }
    let append = runtime
        .endpoint()
        .instruction_update_strategy(runtime.model())
        == crate::protocol::InstructionUpdateStrategy::AppendFullSnapshot;
    let latest_snapshot = request
        .context
        .records
        .iter()
        .rev()
        .find(|record| matches!(record.source, ContextSource::InstructionSnapshot { .. }));
    let records = if !append && latest_snapshot.is_some() {
        latest_snapshot
            .into_iter()
            .chain(request.context.records.iter().filter(|record| {
                !matches!(
                    record.source,
                    ContextSource::Instruction | ContextSource::InstructionSnapshot { .. }
                )
            }))
            .collect::<Vec<_>>()
    } else {
        request.context.records.iter().collect::<Vec<_>>()
    };
    for record in records {
        let snapshot = matches!(record.source, ContextSource::InstructionSnapshot { .. });
        if record.source == ContextSource::Instruction || snapshot {
            let text = record
                .content
                .iter()
                .map(|content| match content {
                    ContextContent::Text { text } => Ok(text.as_ref()),
                    _ => Err(invalid("instructions require text")),
                })
                .collect::<Result<Vec<_>, _>>()?
                .join("\n");
            if let ContextSource::InstructionSnapshot {
                revision,
                content_hash,
                ..
            } = &record.source
                && (*revision == 0
                    || pl_model_types::context::content_hash(text.as_bytes()) != *content_hash)
            {
                return Err(invalid(
                    "invalid instruction snapshot revision or content hash",
                ));
            }
            if snapshot && append && !input.is_empty() {
                let mut complete = tool_rules.clone();
                complete.push(text);
                let complete = complete.join("\n\n");
                input.push(ModelContextItem::from(Message {
                    presentation: crate::completion::MessagePresentation::Hidden,
                    role: MessageRole::System,
                    content: MessageContent::text(format!("Current complete host instruction snapshot. This supersedes every earlier host instruction snapshot.\n{complete}")),
                    reasoning_content: None, tool_calls: None, tool_result: None, metadata: Default::default(),
                }));
                continue;
            }
            if !input.is_empty() {
                return Err(invalid(
                    "tail instructions require an explicitly supported update strategy",
                ));
            }
            for content in &record.content {
                let ContextContent::Text { text } = content else {
                    return Err(invalid("instructions require text"));
                };
                instructions.push(text.to_string());
            }
            continue;
        }
        if let Some(checkpoint) = super::compaction::decode(record, runtime)? {
            if !pending_calls.is_empty() {
                return Err(invalid("compaction splits pending tool calls"));
            }
            input.push(checkpoint);
            continue;
        }
        if record.source == ContextSource::Assistant {
            let frames = record
                .content
                .iter()
                .filter_map(|content| match content {
                    ContextContent::Opaque { payload } if payload.format() == FRAME_FORMAT => {
                        Some(payload)
                    }
                    ContextContent::Text { .. }
                    | ContextContent::Resource { .. }
                    | ContextContent::Media { .. }
                    | ContextContent::Opaque { .. } => None,
                })
                .collect::<Vec<_>>();
            if let [payload] = frames.as_slice() {
                if payload.version() != FRAME_VERSION {
                    return Err(invalid(
                        "assistant contract requires explicit migration with actual source-attempt context",
                    ));
                }
                let frame = previous
                    .take(&record.id, payload)
                    .map_err(|_| invalid("unknown assistant frame version"))?;
                let mapped = validate_call_bindings(&frame)
                    .map_err(|_| invalid("unknown assistant frame version"))?;
                let text = record
                    .content
                    .iter()
                    .filter_map(|content| match content {
                        ContextContent::Text { text } => Some(text.as_ref()),
                        ContextContent::Resource { .. }
                        | ContextContent::Media { .. }
                        | ContextContent::Opaque { .. } => None,
                    })
                    .collect::<Vec<_>>();
                if frame.bindings != record.tool_calls
                    || frame.receipt.response.tool_calls.len() != frame.bindings.len()
                    || text
                        != frame
                            .receipt
                            .response
                            .content
                            .as_deref()
                            .into_iter()
                            .collect::<Vec<_>>()
                    || record.content.len() != frames.len() + text.len()
                {
                    return Err(invalid("assistant frame differs from its context envelope"));
                }
                if let Some(source) = &frame.source
                    && record.id != format!("{}:output", source.source_attempt_id)
                {
                    return Err(invalid("assistant record differs from its source attempt"));
                }
                for binding in &frame.bindings {
                    let call = mapped
                        .get(binding.call_id.as_str())
                        .ok_or_else(|| invalid("missing Core call mapping"))?;
                    if calls
                        .insert(binding.call_id.clone(), call.history_record())
                        .is_some()
                    {
                        return Err(invalid("assistant call identity mismatch"));
                    }
                    pending_calls.insert(binding.call_id.clone());
                    call_order.push(binding.call_id.clone());
                }
                let mut encoded = CompletionRequest::builder().input(input).build();
                encoded.replay_spans = replay_spans;
                let target = super::receipt::ModelCallBinding::capture(runtime, "replay");
                let native_reasoning =
                    frame
                        .receipt
                        .response
                        .responses_context_items
                        .iter()
                        .any(|item| item.value["type"] == "reasoning")
                        || frame.receipt.response.replay.as_ref().is_some_and(
                            crate::completion::AssistantReplay::has_opaque_provider_state,
                        );
                if native_reasoning
                    && !frame.receipt.binding.native_context_compatible(
                        &target,
                        frame.compatibility_family.as_deref(),
                        runtime
                            .model()
                            .extra
                            .capabilities
                            .native_context_family
                            .as_deref(),
                    )
                {
                    return Err(super::failure(
                        pl_model_types::model::ModelFailureKind::IncompatibleContext,
                        super::AdapterError::Content(
                            "native reasoning belongs to an incompatible provider, account, or model family",
                        ),
                    ));
                }
                encoded
                    .append_response_from(
                        &frame.receipt.response,
                        Some(frame.receipt.binding.isolation.as_str()),
                    )
                    .map_err(|error| failure(ModelFailureKind::IncompatibleContext, error))?;
                input = encoded.input;
                replay_spans = encoded.replay_spans;
                if let Some(cache) = cache.as_deref_mut() {
                    cache.retain(&record.id, payload, frame);
                }
                continue;
            }
            if !frames.is_empty() || !record.tool_calls.is_empty() {
                return Err(invalid(
                    "assistant calls require their original model frame",
                ));
            }
        }
        let mut parts = Vec::new();
        if let ContextSource::RuntimeFact { source_id } = &record.source {
            parts.push(crate::completion::ContentPart::Text {
                text: format!("[当前宿主事实：{source_id}]\n最新快照优先于历史摘要中的旧状态。\n"),
            });
        }
        for content in &record.content {
            match content {
                ContextContent::Text { text } => parts.push(crate::completion::ContentPart::Text {
                    text: text.to_string(),
                }),
                ContextContent::Media { payload } => {
                    if let Some(location) = super::media::decode_location(payload)? {
                        if !matches!(
                            record.source,
                            ContextSource::User | ContextSource::AgentMessage { .. }
                        ) {
                            return Err(invalid(
                                "location attachment has an unsupported source role",
                            ));
                        }
                        parts.push(crate::completion::ContentPart::Attachment {
                            attachment_id: location.id,
                            modality: location.modality,
                            media_type: location.media_type,
                            filename: None,
                        });
                        continue;
                    }
                    let attachment = super::media::decode(payload)?;
                    let reference = attachment.reference;
                    match &record.source {
                        ContextSource::ToolResult { call_id, .. } => {
                            tool_media.push(crate::completion::ToolMediaContext {
                                call_id: call_id.clone(),
                                label: reference.id().to_owned(),
                                attachment: crate::completion::ThreadAttachment {
                                    id: reference.id().to_owned(),
                                    modality: attachment.modality,
                                    media_type: reference.media_type().to_owned(),
                                    filename: None,
                                    width: None,
                                    height: None,
                                    byte_size: reference.byte_len(),
                                },
                            })
                        }
                        ContextSource::User
                        | ContextSource::Runtime { .. }
                        | ContextSource::RuntimeFact { .. }
                        | ContextSource::AgentMessage { .. } => {
                            parts.push(crate::completion::ContentPart::Attachment {
                                attachment_id: reference.id().to_owned(),
                                modality: attachment.modality,
                                media_type: reference.media_type().to_owned(),
                                filename: None,
                            })
                        }
                        ContextSource::Instruction
                        | ContextSource::InstructionSnapshot { .. }
                        | ContextSource::Assistant => {
                            return Err(invalid(
                                "attachment projection has an unsupported source role",
                            ));
                        }
                    }
                }
                ContextContent::Resource { reference } => {
                    reference
                        .validate()
                        .map_err(|error| failure(ModelFailureKind::UnsupportedContent, error))?;
                    let descriptor = serde_json::to_string(reference)
                        .map_err(|error| failure(ModelFailureKind::UnsupportedContent, error))?;
                    parts.push(crate::completion::ContentPart::Text {
                        text: format!("Resource reference: {descriptor}"),
                    });
                }
                ContextContent::Opaque { .. } => {
                    return Err(invalid("unsupported opaque context content"));
                }
            }
        }
        let role = match &record.source {
            ContextSource::User
            | ContextSource::Runtime { .. }
            | ContextSource::RuntimeFact { .. }
            | ContextSource::AgentMessage { .. } => MessageRole::User,
            ContextSource::Assistant => MessageRole::Assistant,
            ContextSource::ToolResult { .. } => MessageRole::Tool,
            ContextSource::Instruction | ContextSource::InstructionSnapshot { .. } => {
                return Err(invalid("instruction order changed"));
            }
        };
        let mut message = message(role, MessageContent::new(parts));
        if let ContextSource::ToolResult { call_id, .. } = &record.source {
            let call = calls
                .get(call_id)
                .ok_or_else(|| invalid("missing original tool call frame"))?;
            message.tool_result = Some(crate::completion::ToolResultRecord {
                item_id: call.item_id.clone(),
                call_id: call.call_id.clone(),
                name: call.name.clone(),
                kind: call.kind,
                data: record.tool_data.as_value().cloned(),
            });
        }
        if let ContextSource::ToolResult { call_id, .. } = &record.source {
            if !pending_calls.remove(call_id)
                || result_messages.insert(call_id.clone(), message).is_some()
            {
                return Err(invalid("tool result has no pending call"));
            }
            if pending_calls.is_empty() {
                for call_id in &call_order {
                    let message = result_messages
                        .remove(call_id)
                        .ok_or_else(|| invalid("tool result batch is incomplete"))?;
                    input.push(ModelContextItem::from(message));
                }
                let positions = call_order
                    .iter()
                    .enumerate()
                    .map(|(index, id)| (id.as_str(), index))
                    .collect::<BTreeMap<_, _>>();
                tool_media.sort_by_key(|media| positions.get(media.call_id.as_str()).copied());
                for media in &mut tool_media {
                    media.call_id = calls
                        .get(&media.call_id)
                        .ok_or_else(|| invalid("missing original media tool call frame"))?
                        .call_id
                        .clone();
                }
                if !tool_media.is_empty() {
                    input.push(ModelContextItem::ToolMedia {
                        items: std::mem::take(&mut tool_media),
                    });
                }
                call_order.clear();
            }
        } else {
            if matches!(record.source, ContextSource::User)
                && record.turn_id.as_deref() == Some(request.turn_id.as_str())
            {
                first_send_items.push(input.len());
            }
            input.push(ModelContextItem::from(message));
        }
    }
    if !pending_calls.is_empty() {
        return Err(invalid("incomplete tool result batch"));
    }
    let joined = instructions.join("\n\n");
    let mut encoded = CompletionRequest::builder()
        .maybe_system_prompt(
            (!joined.is_empty()).then(|| crate::completion::SystemPrompt::new(joined)),
        )
        .input(input)
        .build();
    encoded.replay_spans = replay_spans;
    encoded.attachment_first_send_items = Some(first_send_items);
    Ok(encoded)
}

pub(super) struct ResponseContext<'a> {
    pub request: &'a ModelRequest,
    pub names: &'a BTreeMap<String, ToolBinding>,
    pub marker: OpaquePayload,
    pub binding: super::receipt::ModelCallBinding,
    pub compatibility_family: Option<String>,
}

pub(super) fn response(
    context: ResponseContext<'_>,
    response: CompletionResponse,
) -> Result<ModelStepOutput, ModelError> {
    let failure_binding = context.binding.clone();
    let failure_accounting = response.accounting.clone();
    let failure_model_observation = response.model_observation.clone();
    let failure_timing = response.timing;
    let failure_settlements = response.settlements.clone();
    let failure_progress = context
        .request
        .progress
        .as_ref()
        .map(|progress| progress.latest());
    response_inner(context, response).map_err(|error| {
        super::receipt::postprocess_failure_error(
            failure_binding,
            failure_accounting,
            failure_model_observation,
            failure_timing,
            failure_progress,
            failure_settlements,
            error,
        )
    })
}

fn response_inner(
    context: ResponseContext<'_>,
    response: CompletionResponse,
) -> Result<ModelStepOutput, ModelError> {
    let ResponseContext {
        request,
        names,
        marker,
        binding,
        compatibility_family,
    } = context;
    let replay = response
        .replay
        .as_ref()
        .ok_or_else(|| invalid("model response has no replay material"))?;
    replay
        .semantic_input(&response)
        .map_err(|error| failure(ModelFailureKind::InvalidResponse, error))?;
    let observed_usage = usage(&response.accounting.usage);
    let turn_action = if replay
        .is_commentary_only()
        .map_err(|error| failure(ModelFailureKind::InvalidResponse, error))?
    {
        pl_model_types::model::ModelTurnAction::Continue
    } else {
        pl_model_types::model::ModelTurnAction::Finish
    };
    let bindings = response
        .tool_calls
        .iter()
        .map(|call| {
            let raw_arguments = || {
                OpaquePayload::new(
                    match call.kind() {
                        crate::completion::ToolCallKind::Function => "application/json",
                        crate::completion::ToolCallKind::Custom => "text/plain",
                    },
                    1,
                    call.payload_text(),
                )
                .map_err(|error| failure(ModelFailureKind::InvalidResponse, error))
            };
            let (tool_id, arguments, rejection) = match names.get(&call.name) {
                Some(binding)
                    if call.invalid_arguments.is_some()
                        && matches!(binding.arguments, ArgumentKind::Json) =>
                {
                    (
                        binding.id.clone(),
                        raw_arguments()?,
                        Some(ModelToolCallRejection::InvalidArguments {
                            name: call.name.clone(),
                            reason: call
                                .invalid_arguments_message()
                                .expect("checked invalid arguments"),
                        }),
                    )
                }
                Some(binding) => match arguments(call, binding.arguments) {
                    Ok(arguments) => (binding.id.clone(), arguments, None),
                    Err(error) => (
                        binding.id.clone(),
                        raw_arguments()?,
                        Some(ModelToolCallRejection::InvalidArguments {
                            name: call.name.clone(),
                            reason: error.to_string(),
                        }),
                    ),
                },
                None => (
                    call.name.clone(),
                    raw_arguments()?,
                    Some(ModelToolCallRejection::UnknownTool {
                        name: call.name.clone(),
                    }),
                ),
            };
            Ok(ModelToolCall {
                call_id: crate::stream::current::scoped_call_id(&request.attempt_id, &call.call_id),
                tool_id,
                arguments,
                rejection,
                presentation_contract: names
                    .get(&call.name)
                    .and_then(|binding| binding.presentation_contract.clone()),
            })
        })
        .collect::<Result<Vec<_>, ModelError>>()?;
    let mut content = response
        .content
        .as_ref()
        .map(|text| ContextContent::Text {
            text: std::sync::Arc::from(text.as_str()),
        })
        .into_iter()
        .collect::<Vec<_>>();
    let frame = AssistantFrame {
        receipt: super::receipt::ModelResponseReceipt { binding, response },
        bindings: bindings.clone(),
        compatibility_family,
        source: None,
    };
    let source = FrameSource {
        source_attempt_id: request.attempt_id.clone(),
        call_bindings: frame
            .receipt
            .response
            .tool_calls
            .iter()
            .map(|call| {
                crate::completion::ModelCallIdentity::new(
                    &request.attempt_id,
                    &call.call_id,
                    &call.id,
                )
            })
            .collect(),
    };
    let encoded =
        serde_json::to_string(&CurrentAssistantFrame { frame, source }).map_err(|error| {
            ModelError {
                context_recovery: None,
                details: None,
                kind: ModelFailureKind::InvalidResponse,
                usage: Box::new(observed_usage.clone()),
                source: Some(Box::new(error)),
            }
        })?;
    let payload = OpaquePayload::new(FRAME_FORMAT, FRAME_VERSION, encoded)
        .map_err(|error| failure(ModelFailureKind::InvalidResponse, error))?;
    decode_frame(&payload)?;
    content.push(ContextContent::Opaque { payload });
    Ok(ModelStepOutput {
        turn_action,
        attempt_id: request.attempt_id.clone(),
        base_context_revision: request.context.revision,
        content,
        tool_calls: bindings,
        private_context: Some(marker),
        usage: observed_usage,
    })
}

fn message(role: MessageRole, content: MessageContent) -> Message {
    Message {
        role,
        content,
        presentation: Default::default(),
        reasoning_content: None,
        tool_calls: None,
        tool_result: None,
        metadata: Default::default(),
    }
}

#[cfg(test)]
mod replay_cache_tests {
    use super::*;

    #[test]
    fn exact_frame_reuse_discarding_changed_suffix_and_oversized_material() {
        let (_temp, runtime) = crate::runtime::invocation::chatgpt_tests::fixture_for(false);
        let json = serde_json::json!({
            "receipt": {
                "binding": super::super::receipt::ModelCallBinding::capture(&runtime, "turn"),
                "response": {
                    "model": "fixture",
                    "accounting": crate::model::InferenceAccounting::default()
                }
            },
            "bindings": [],
            "sourceAttemptId": "one",
            "callBindings": []
        });
        let payload = OpaquePayload::new(FRAME_FORMAT, FRAME_VERSION, json.to_string()).unwrap();
        let mut cache = FrameCache::default();
        let frame = decode_frame(&payload).unwrap();
        let original = frame.receipt.response.model.as_ptr();
        cache.retain("one:output", &payload, frame);
        let reused = cache.take("one:output", &payload).unwrap();
        assert_eq!(reused.receipt.response.model.as_ptr(), original);

        cache.retain("one:output", &payload, reused);
        cache.retain("two:output", &payload, decode_frame(&payload).unwrap());
        let malformed = OpaquePayload::new(FRAME_FORMAT, FRAME_VERSION, "{}").unwrap();
        assert!(cache.take("one:output", &malformed).is_err());
        assert!(cache.frames.is_empty());

        let mut cache = FrameCache::default();
        let large = OpaquePayload::new(
            FRAME_FORMAT,
            FRAME_VERSION,
            format!("{}{}", json, " ".repeat(2 * 1024 * 1024)),
        )
        .unwrap();
        cache.retain("one:output", &large, decode_frame(&large).unwrap());
        cache.retain("two:output", &payload, decode_frame(&payload).unwrap());
        assert!(cache.frames.is_empty());
    }
}

#[cfg(test)]
mod raw_program_tests {
    use super::*;

    #[test]
    fn native_and_projected_program_inputs_preserve_the_same_source() {
        let source = "--! wake_ms=-1\r\nreturn [=[雪\\n\"quoted\" \\bfn\\s+\\w+]=]\r\n";
        let native = ToolCall::custom("item", "run_code", source, "call");
        let fallback = ToolCall::function(
            "item",
            "run_code",
            serde_json::json!({"input": source}),
            "call",
        );
        let direct = arguments(&native, ArgumentKind::Text).unwrap();
        let projected = arguments(&fallback, ArgumentKind::Text).unwrap();
        assert_eq!(direct, projected);
        assert_eq!(direct.format(), "text/plain");
        assert_eq!(direct.version(), 1);
        assert_eq!(direct.content(), source);
    }

    #[test]
    fn program_fallback_rejects_noncanonical_envelopes() {
        for raw in [
            r#"{"code":"return 1"}"#,
            r#"{"input":1}"#,
            r#"{"input":"return 1","extra":true}"#,
            r#"{"input":"return 1","input":"return 2"}"#,
        ] {
            let call = ToolCall::function_raw("item", "run_code", raw.into(), "call");
            assert!(arguments(&call, ArgumentKind::Text).is_err(), "{raw}");
        }
    }
}
