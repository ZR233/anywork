//! Canonical completion 请求、builder 与模型能力校验。

use crate::completion::tool_schema::{ToolProjection, provider_compatible_tool};
use crate::completion::usage::ReasoningConfig;
use crate::completion::{AttachmentModality, ContentPart, Message, ModelContextItem, ToolSpec};
use crate::model::{ModelCapabilities, ModelModality};
use pl_protocol::PureError;

/// Provider-neutral trusted instruction content for one completion request.
///
/// Callers assemble the complete trusted body (base, Agent/Mode roles, platform, config,
/// skills and tool-scheduling rules) and hand it here without selecting a wire role. The
/// vendor protocol adapter decides whether the content is sent as `system` or `developer`
/// from the concrete protocol and wire API, never from a model name or endpoint URL.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SystemPrompt {
    content: String,
}

impl SystemPrompt {
    pub fn new(content: impl Into<String>) -> Self {
        Self {
            content: content.into(),
        }
    }

    /// The complete provider-neutral instruction text.
    pub fn content(&self) -> &str {
        &self.content
    }

    pub fn into_string(self) -> String {
        self.content
    }
}

/// Transient proof from a validated native history record. Never serialized on the wire.
#[derive(Debug, Clone)]
pub struct CheckpointOrigin {
    pub isolation: String,
    pub model_id: String,
}

#[derive(Debug, Clone)]
pub struct CompletionRequest {
    pub checkpoint_origin: Option<CheckpointOrigin>,
    pub system_prompt: Option<SystemPrompt>,
    pub input: Vec<ModelContextItem>,
    pub attachments: Vec<super::AttachmentInput>,
    /// Explicit current-user item indices. `None` uses the last user item for SDK callers.
    pub attachment_first_send_items: Option<Vec<usize>>,
    /// Ephemeral protocol output by `(input item, content part)`.
    pub wire_parts: std::collections::BTreeMap<(usize, usize), crate::files::WirePart>,
    pub replay_spans: Vec<super::replay::ReplaySpan>,
    pub tools: Vec<ToolSpec>,
    pub tool_choice: String,
    pub parallel_tool_calls: bool,
    pub temperature: Option<f32>,
    pub max_tokens: Option<u64>,
    pub reasoning: Option<ReasoningConfig>,
    pub service_tier: Option<String>,
}

fn default_tool_choice() -> String {
    "auto".into()
}

#[derive(Debug, Clone)]
pub struct CompletionRequestBuilder {
    request: CompletionRequest,
}

impl CompletionRequestBuilder {
    pub fn service_tier(mut self, service_tier: Option<String>) -> Self {
        self.request.service_tier = service_tier;
        self
    }

    pub fn system_prompt(mut self, system_prompt: SystemPrompt) -> Self {
        self.request.system_prompt = Some(system_prompt);
        self
    }

    pub fn maybe_system_prompt(mut self, system_prompt: Option<SystemPrompt>) -> Self {
        self.request.system_prompt = system_prompt;
        self
    }

    pub fn messages(mut self, messages: Vec<Message>) -> Self {
        self.request.input = messages.into_iter().map(ModelContextItem::from).collect();
        self
    }

    pub fn input(mut self, input: Vec<ModelContextItem>) -> Self {
        self.request.input = input;
        self
    }

    pub fn attachments(mut self, attachments: Vec<super::AttachmentInput>) -> Self {
        self.request.attachments = attachments;
        self
    }

    pub fn tools(mut self, tools: Vec<ToolSpec>) -> Self {
        self.request.tools = tools;
        self
    }

    pub fn tool_choice(mut self, tool_choice: impl Into<String>) -> Self {
        self.request.tool_choice = tool_choice.into();
        self
    }

    pub fn parallel_tool_calls(mut self, parallel_tool_calls: bool) -> Self {
        self.request.parallel_tool_calls = parallel_tool_calls;
        self
    }

    pub fn temperature(mut self, temperature: Option<f32>) -> Self {
        self.request.temperature = temperature;
        self
    }

    pub fn max_tokens(mut self, max_tokens: u64) -> Self {
        self.request.max_tokens = Some(max_tokens);
        self
    }

    pub fn maybe_max_tokens(mut self, max_tokens: Option<u64>) -> Self {
        self.request.max_tokens = max_tokens;
        self
    }

    pub fn reasoning(mut self, reasoning: Option<ReasoningConfig>) -> Self {
        self.request.reasoning = reasoning;
        self
    }

    pub fn build(self) -> CompletionRequest {
        self.request
    }
}

impl CompletionRequest {
    /// Appends a completed assistant response without reducing its history to final text.
    ///
    /// # Errors
    /// Rejects replay material that changes authority or disagrees with submitted calls.
    pub fn append_response(
        &mut self,
        response: &super::CompletionResponse,
    ) -> pl_protocol::Result<()> {
        self.append_response_from(response, None)
    }

    /// 追加已提交响应，并记录产生该原生回放的 provider 隔离身份。
    ///
    /// 出站投影据此判断原生 reasoning 的 `encrypted_content` 能否被目标 provider 解释；
    /// 隔离身份缺失时维持既有逐字回放语义。
    pub fn append_response_from(
        &mut self,
        response: &super::CompletionResponse,
        source_isolation: Option<&str>,
    ) -> pl_protocol::Result<()> {
        let Some(replay) = response.replay.as_ref() else {
            self.input.extend(super::replay::recorded_input(response)?);
            return Ok(());
        };
        let semantic = replay.semantic_input(response)?;
        match replay {
            super::AssistantReplay::Responses { output } => {
                self.replay_spans.push(super::replay::ReplaySpan {
                    start: self.input.len(),
                    semantic: semantic.clone(),
                    output: output.clone(),
                    source_isolation: source_isolation.map(str::to_owned),
                });
            }
            super::AssistantReplay::Gemini { parts } => {
                self.replay_spans.push(super::replay::ReplaySpan {
                    start: self.input.len(),
                    semantic: semantic.clone(),
                    output: parts.clone(),
                    source_isolation: source_isolation.map(str::to_owned),
                });
            }
            super::AssistantReplay::Chat { .. } => {}
        }
        self.input.extend(semantic);
        Ok(())
    }

    pub fn validate_replay_spans(&self) -> pl_protocol::Result<()> {
        let mut end = 0;
        for span in &self.replay_spans {
            let next = span
                .start
                .checked_add(span.semantic.len())
                .ok_or_else(|| crate::provider_error::invalid_request("replay span overflow"))?;
            if span.start < end
                || self.input.get(span.start..next) != Some(span.semantic.as_slice())
            {
                return Err(crate::provider_error::invalid_request(
                    "assistant replay differs from semantic input",
                )
                .into());
            }
            end = next;
        }
        Ok(())
    }

    pub fn builder() -> CompletionRequestBuilder {
        CompletionRequestBuilder {
            request: CompletionRequest {
                system_prompt: None,
                input: Vec::new(),
                attachment_first_send_items: None,
                wire_parts: Default::default(),
                checkpoint_origin: None,
                replay_spans: Vec::new(),
                attachments: Vec::new(),
                tools: Vec::new(),
                tool_choice: default_tool_choice(),
                parallel_tool_calls: false,
                temperature: None,
                max_tokens: None,
                reasoning: None,
                service_tier: None,
            },
        }
    }

    pub fn provider_compatible(mut self, projection: ToolProjection) -> Self {
        self.tools = crate::completion::stable_tool_schemas(
            self.tools
                .into_iter()
                .map(|tool| provider_compatible_tool(tool, projection))
                .collect(),
        );
        self
    }

    pub fn validate_against(
        &self,
        base: &crate::model::ModelMetadata,
        capabilities: &ModelCapabilities,
    ) -> pl_protocol::Result<()> {
        self.validate_with_attachment_policy(base, capabilities, false)
    }

    /// File method negotiation owns media capability checks when raw inputs are provided.
    #[doc(hidden)]
    pub fn validate_with_attachment_policy(
        &self,
        base: &crate::model::ModelMetadata,
        capabilities: &ModelCapabilities,
        negotiated_attachments: bool,
    ) -> pl_protocol::Result<()> {
        let model = &base.model_id;
        let requirements = RequestRequirements::from_input(&self.input, &self.attachments)?;
        if requirements.text && !capabilities.supports_input_modality(ModelModality::Text) {
            return Err(PureError::ConfigError(format!(
                "model {} does not support text input",
                model
            )));
        }
        if !negotiated_attachments
            && requirements.image
            && !capabilities.supports_input_modality(ModelModality::Image)
        {
            return Err(PureError::ConfigError(format!(
                "model {} does not support image input",
                model
            )));
        }
        if !negotiated_attachments
            && requirements.audio
            && !capabilities.supports_input_modality(ModelModality::Audio)
        {
            return Err(PureError::ConfigError(format!(
                "model {model} does not support audio input"
            )));
        }
        if !negotiated_attachments
            && requirements.video
            && !capabilities.supports_input_modality(ModelModality::Video)
        {
            return Err(PureError::ConfigError(format!(
                "model {} does not support video input",
                model
            )));
        }
        if !negotiated_attachments
            && requirements.file
            && !capabilities.supports_input_modality(ModelModality::File)
        {
            return Err(PureError::ConfigError(format!(
                "model {} does not support file input",
                model
            )));
        }
        if self.temperature.is_some() && !capabilities.supports_temperature() {
            return Err(PureError::ConfigError(format!(
                "model {} does not support temperature",
                model
            )));
        }
        if self
            .reasoning
            .as_ref()
            .is_some_and(ReasoningConfig::is_enabled)
            && !capabilities.supports_reasoning()
        {
            return Err(PureError::ConfigError(format!(
                "model {} does not support reasoning",
                model
            )));
        }
        let has_function_tools = self.tools.iter().any(|tool| !tool.is_hosted());
        if has_function_tools && !capabilities.supports_function_calling() {
            return Err(PureError::ConfigError(format!(
                "model {} does not support function calling",
                model
            )));
        }
        if has_function_tools
            && self.parallel_tool_calls
            && base.supports_parallel_tool_calls != Some(true)
        {
            return Err(PureError::ConfigError(format!(
                "model {} does not support parallel tool calls",
                model
            )));
        }
        if self.tools.iter().any(ToolSpec::is_web_search) && !capabilities.supports_web_search() {
            return Err(PureError::ConfigError(format!(
                "model {} does not support hosted web search",
                model
            )));
        }
        if self
            .tools
            .iter()
            .any(ToolSpec::is_programmatic_tool_calling)
            && !capabilities.supports_programmatic_tool_calling()
        {
            return Err(PureError::ConfigError(format!(
                "model {} does not support programmatic tool calling",
                model
            )));
        }
        if self.tools.iter().any(ToolSpec::is_custom)
            && (!capabilities.supports_custom_tools() || !capabilities.supports_freeform_tools())
        {
            return Err(PureError::ConfigError(format!(
                "model {} does not support custom/freeform tools",
                model
            )));
        }
        Ok(())
    }
}

#[derive(Debug, Default)]
struct RequestRequirements {
    text: bool,
    image: bool,
    video: bool,
    audio: bool,
    file: bool,
}

impl RequestRequirements {
    fn from_input(
        input: &[ModelContextItem],
        attachments: &[super::AttachmentInput],
    ) -> pl_protocol::Result<Self> {
        let mut requirements = Self::default();
        for item in input {
            if let ModelContextItem::ToolMedia { items } = item {
                for item in items {
                    requirements.record_attachment(
                        &item.attachment.id,
                        item.attachment.modality,
                        &item.attachment.media_type,
                        attachments,
                    )?;
                }
                continue;
            }
            let Some(message) = item.as_message() else {
                continue;
            };
            for part in &message.content.parts {
                match part {
                    ContentPart::Text { text } => {
                        if !text.is_empty() {
                            requirements.text = true;
                        }
                    }
                    ContentPart::Attachment {
                        attachment_id,
                        modality,
                        media_type,
                        ..
                    } => {
                        requirements.record_attachment(
                            attachment_id,
                            *modality,
                            media_type,
                            attachments,
                        )?;
                    }
                }
            }
        }
        Ok(requirements)
    }

    fn record_attachment(
        &mut self,
        attachment_id: &str,
        modality: AttachmentModality,
        media_type: &str,
        attachments: &[super::AttachmentInput],
    ) -> pl_protocol::Result<()> {
        match modality.model_modality(media_type) {
            ModelModality::Image => self.image = true,
            ModelModality::Video => self.video = true,
            ModelModality::Audio => self.audio = true,
            ModelModality::File => self.file = true,
            ModelModality::Text => self.text = true,
        }
        let mut matching = attachments
            .iter()
            .filter(|media| media.attachment_id == attachment_id);
        let metadata = matching.next().ok_or_else(|| {
            PureError::ConfigError(format!(
                "attachment {attachment_id} must have metadata before model request"
            ))
        })?;
        if matching.next().is_some() {
            return Err(PureError::ConfigError(format!(
                "attachment {attachment_id} must have exactly one metadata entry"
            )));
        }
        if metadata.modality != modality {
            return Err(PureError::ConfigError(format!(
                "attachment {attachment_id} modality does not match attachment metadata"
            )));
        }
        if metadata.media_type != media_type {
            return Err(PureError::ConfigError(format!(
                "attachment {attachment_id} media type does not match attachment metadata"
            )));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::completion::{AttachmentInput, AttachmentSource, MessageContent, MessageRole};
    use crate::model::CatalogModel;

    #[test]
    fn negotiated_media_still_requires_unique_matching_metadata() {
        let model = CatalogModel::compatible("metadata-contract");
        let attachment = AttachmentInput {
            attachment_id: "image".into(),
            modality: AttachmentModality::Image,
            media_type: "image/png".into(),
            filename: None,
            source: AttachmentSource::Location,
        };
        let mut request = CompletionRequest::builder()
            .messages(vec![Message {
                role: MessageRole::User,
                content: MessageContent::new(vec![ContentPart::Attachment {
                    attachment_id: "image".into(),
                    modality: AttachmentModality::Image,
                    media_type: "image/png".into(),
                    filename: None,
                }]),
                presentation: Default::default(),
                reasoning_content: None,
                tool_calls: None,
                tool_result: None,
                metadata: Default::default(),
            }])
            .build();
        let validate = |request: &CompletionRequest| {
            request.validate_with_attachment_policy(
                &model.spec.metadata,
                &model.spec.capabilities,
                true,
            )
        };
        assert!(validate(&request).is_err(), "missing metadata");
        request.attachments = vec![attachment.clone()];
        validate(&request).unwrap();
        assert!(
            request
                .validate_against(&model.spec.metadata, &model.spec.capabilities)
                .is_err()
        );
        request.attachments[0].modality = AttachmentModality::File;
        assert!(validate(&request).is_err(), "conflicting modality");
        request.attachments[0] = attachment.clone();
        request.attachments[0].media_type = "application/pdf".into();
        assert!(validate(&request).is_err(), "conflicting media type");
        request.attachments[0] = attachment.clone();
        request.attachments.push(attachment);
        assert!(validate(&request).is_err(), "duplicate identity");
    }
}
