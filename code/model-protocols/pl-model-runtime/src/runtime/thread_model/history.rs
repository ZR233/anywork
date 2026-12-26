//! Request-local projection of committed assistant frames. Neither a repaired batch nor
//! a provider-specific identity is written back to the Thread or its decoded frame cache.
use super::{ModelRuntime, codec::AssistantFrame, failure, receipt::ModelCallBinding};
use crate::completion::{
    AssistantReplay, CompletionRequest, Message, MessageContent, MessageRole, ModelContextItem,
    ToolCall, ToolCallKind, ToolCallRecord, ToolMediaContext, ToolResultRecord,
    tool_schema::ToolProjection,
};
use pl_model_types::model::{ModelError, ModelFailureKind, ModelToolCall};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Default)]
pub(super) struct ToolBatch {
    calls: Vec<(String, ToolCallRecord)>,
    results: BTreeMap<String, ToolOutput>,
    instructions: Vec<ModelContextItem>,
    skipped: bool,
}

pub(super) struct ToolOutput {
    pub content: MessageContent,
    pub media: Vec<ToolMediaContext>,
    pub data: Option<serde_json::Value>,
}

impl ToolBatch {
    pub(super) fn is_pending(&self) -> bool {
        !self.calls.is_empty()
    }

    pub(super) fn defer(&mut self, instruction: ModelContextItem) {
        self.instructions.push(instruction);
    }

    pub(super) fn skip(&mut self) {
        self.skipped = true;
    }

    pub(super) fn skipped(&self) -> bool {
        self.skipped
    }

    pub(super) fn append(
        &mut self,
        request: &mut CompletionRequest,
        runtime: &ModelRuntime,
        target: &ModelCallBinding,
        frame: &AssistantFrame,
        bindings: &BTreeMap<&str, &ModelToolCall>,
    ) -> Result<(), ModelError> {
        let source = &frame.receipt.binding;
        let response = &frame.receipt.response;
        // A completed call rejected by the tool executor still owns a real error
        // result. It is not an aborted assistant response, nor are its siblings.
        if response
            .replay
            .as_ref()
            .is_some_and(AssistantReplay::has_unfinished_output)
        {
            self.skipped = true;
            return Ok(());
        }
        // Keep provider order, even if the outer binding list has been reordered.
        let native = source.same_replay_origin(target);
        let mut ids = BTreeSet::new();
        for call in &response.tool_calls {
            let binding = bindings
                .get(call.call_id.as_str())
                .ok_or_else(|| super::codec::invalid("unbound assistant call"))?;
            let record = if native {
                call.history_record()
            } else {
                foreign_call(runtime, source, call, binding, &mut ids)
            };
            self.calls.push((binding.call_id.clone(), record));
        }
        if native {
            request
                .append_response_from(response, Some(&source.isolation))
                .map_err(|error| failure(ModelFailureKind::IncompatibleContext, error))?;
        } else {
            let text = response.replay.as_ref().map_or_else(
                || response.content.clone().unwrap_or_default(),
                AssistantReplay::public_text,
            );
            if !text.is_empty() || self.is_pending() {
                request.input.push(ModelContextItem::from(Message {
                    role: MessageRole::Assistant,
                    content: MessageContent::text(text),
                    tool_calls: self
                        .is_pending()
                        .then(|| self.calls.iter().map(|(_, call)| call.clone()).collect()),
                    reasoning_content: None,
                    presentation: Default::default(),
                    tool_result: None,
                    metadata: Default::default(),
                }));
            }
        }
        Ok(())
    }

    // ContextSnapshot already checked result ownership and uniqueness using the Core ID.
    pub(super) fn result(&mut self, id: &str, output: ToolOutput) {
        self.results.insert(id.to_owned(), output);
    }

    pub(super) fn close(&mut self, input: &mut Vec<ModelContextItem>) {
        self.skipped = false;
        let mut items = Vec::new();
        for (id, call) in self.calls.drain(..) {
            let message = if let Some(mut output) = self.results.remove(&id) {
                for item in &mut output.media {
                    item.call_id.clone_from(&call.call_id);
                }
                items.append(&mut output.media);
                Message {
                    role: MessageRole::Tool,
                    content: output.content,
                    presentation: Default::default(),
                    reasoning_content: None,
                    tool_calls: None,
                    metadata: Default::default(),
                    tool_result: Some(ToolResultRecord {
                        item_id: call.item_id,
                        call_id: call.call_id,
                        name: call.name,
                        kind: call.kind,
                        data: output.data,
                    }),
                }
            } else {
                Message::missing_tool_result(&call)
            };
            input.push(message.into());
        }
        if !items.is_empty() {
            input.push(ModelContextItem::ToolMedia { items });
        }
        input.append(&mut self.instructions);
    }
}

fn foreign_call(
    runtime: &ModelRuntime,
    source: &ModelCallBinding,
    call: &ToolCall,
    binding: &ModelToolCall,
    ids: &mut BTreeSet<String>,
) -> ToolCallRecord {
    let model = runtime.model();
    let mut id = runtime
        .codec
        .foreign_call_id(&model.spec, source.wire_api, call);
    // Sanitization and truncation are not injective. Resolve collisions within this
    // assistant batch only, never by treating a prior attempt's ID as a Core identity.
    if id.is_empty() || !ids.insert(id.clone()) {
        let mut index = ids.len();
        loop {
            id = format!("call_{index}");
            if ids.insert(id.clone()) {
                break;
            }
            index += 1;
        }
    }
    let mut record = call.history_record();
    record.item_id = id.clone();
    record.call_id = id;
    record.caller = None;
    if binding.arguments.format() == "text/plain" {
        let projection = ToolProjection::for_endpoint(runtime.endpoint(), &model.spec.capabilities);
        // Authorized ChatGPT routes keep the frozen tool plan without applying
        // the generic API's custom-to-JSON conversion (runtime::context).
        if runtime.endpoint().authorization.is_some() || projection.sends_custom(&record.name) {
            record.kind = ToolCallKind::Custom;
            record.arguments = binding.arguments.content().into();
        } else {
            record.kind = ToolCallKind::Function;
            record.arguments = serde_json::json!({ "input": binding.arguments.content() });
        }
    }
    record
}
