//! Count the exact replay units selected by the adapter. A service measurement
//! covers an immutable prefix, not the tools and user input appended afterwards.
use super::{EncodedRequest, ThreadModel};
use crate::completion::estimate_text_tokens as tokens;
use crate::{
    completion::{CompletionRequest, ContentPart, ModelContextItem, ResponsesContextItem},
    runtime::{
        ModelSession, PromptCacheScope,
        responses_websocket::{self, ReplayIdentity},
    },
};
use pl_model_types::context::encoded_json_bytes;
use pl_model_types::model::{
    EstimateAccuracy, ModelError, ModelRequest, PreviousContextUsage, TokenEstimate,
};
use serde_json::Value;
use std::{collections::BTreeMap, sync::Arc};

#[derive(Default)]
pub(super) struct Bounds {
    pub last_user: usize,
    pub outputs: BTreeMap<String, (usize, bool)>,
}

impl ThreadModel {
    /// Estimate the committed prefix and unsent suffix without opening a transport.
    pub async fn estimate_input(
        &self,
        request: &ModelRequest,
        previous: Option<&PreviousContextUsage>,
    ) -> Result<Option<TokenEstimate>, ModelError> {
        let EncodedRequest {
            completion, bounds, ..
        } = self.encode_request(request, None)?;
        let mut identities = responses_websocket::replay_identities(&completion);
        if !identities.is_empty()
            && let Some(session) = self.active_session(request)
        {
            responses_websocket::preview_replay(
                &self.runtime,
                &session,
                &completion,
                PromptCacheScope::conversation(request.cache_scope_id.clone()),
                &mut identities,
            )
            .await;
        }
        let observed = previous.and_then(|prior| {
            let id = prior.origin.output_record_id.as_ref()?;
            let (end, included) = *bounds.outputs.get(id)?;
            if &request
                .context
                .records
                .get(prior.origin.input_record_count)?
                .id
                != id
                || prior.origin.binding.route_identity.as_deref()
                    != Some(self.route_identity().as_str())
                || !prior.matches_input(request)
            {
                return None;
            }
            let total = prior.usage.total_tokens.or_else(|| {
                Some(
                    prior
                        .usage
                        .input_tokens?
                        .saturating_add(prior.usage.output_tokens.unwrap_or_default()),
                )
            })?;
            Some((total, end, included))
        });
        Ok(measure(
            &completion,
            bounds.last_user,
            observed,
            &identities,
        ))
    }

    /// Measures an upload for a forced-recovery commit using the target protocol.
    pub fn recovery_input_bytes(&self, request: &ModelRequest) -> Result<usize, ModelError> {
        let encoded = self.encode_request(request, None)?;
        self.runtime
            .recovery_input_bytes(&encoded.completion)
            .map_err(|error| {
                super::failure(
                    pl_model_types::model::ModelFailureKind::IncompatibleContext,
                    error,
                )
            })
    }

    pub(super) fn active_session(&self, request: &ModelRequest) -> Option<Arc<ModelSession>> {
        let marker = request.committed_private_context.as_ref()?;
        if marker.format() != "pl.model.continuation" || marker.version() != 1 {
            return None;
        }
        self.sessions
            .lock()
            .ok()?
            .get(&(request.thread_id.clone(), marker.content().to_owned()))?
            .upgrade()
    }
}

pub(super) fn upload_tokens(request: &CompletionRequest) -> Option<u64> {
    measure(request, 0, None, &[]).map(|estimate| estimate.tokens)
}

pub(super) fn measure(
    request: &CompletionRequest,
    last_user: usize,
    observed: Option<(u64, usize, bool)>,
    identities: &[ReplayIdentity],
) -> Option<TokenEstimate> {
    let (mut total, end, included) = observed.unwrap_or_default();
    if observed.is_none() {
        if let Some(system) = &request.system_prompt {
            total = tokens(system.content().len() as u64);
        }
        for tool in &request.tools {
            total = total.saturating_add(tokens(encoded_json_bytes(tool).ok()?));
        }
    }
    let mut lower_bound = false;
    let mut spans = request.replay_spans.iter().peekable();
    let mut oversized = identities.iter();
    let mut skip = 0;
    for (index, item) in request.input.iter().enumerate() {
        if index < skip {
            continue;
        }
        let covered = index < end;
        let add_old_reasoning = covered && !included && index < last_user;
        if let Some(span) = spans.next_if(|s| s.start == index) {
            skip = index + span.semantic.len();
            let omit = pl_model_openai_wire::openai::oversized_reasoning(&span.output)
                && !oversized.next().is_some_and(|i| i.referenced);
            for value in &span.output {
                total =
                    total.saturating_add(native_tokens(value, covered, add_old_reasoning, omit)?);
            }
            continue;
        }
        if let ModelContextItem::Native { payload } = item {
            let native = ResponsesContextItem::from_payload(payload).ok()?;
            total = total.saturating_add(native_tokens(
                &native.value,
                covered,
                add_old_reasoning,
                false,
            )?);
            continue;
        }
        if covered {
            continue;
        }
        match item {
            ModelContextItem::Message { message }
            | ModelContextItem::ToolResult { message, .. } => {
                for part in &message.content.parts {
                    match part {
                        ContentPart::Text { text } => {
                            total = total.saturating_add(tokens(text.len() as u64))
                        }
                        ContentPart::Attachment { .. } => lower_bound = true,
                    }
                }
                if let Some(text) = &message.reasoning_content {
                    total = total.saturating_add(tokens(text.len() as u64));
                }
                if let Some(calls) = &message.tool_calls {
                    total = total.saturating_add(tokens(encoded_json_bytes(calls).ok()?));
                }
            }
            ModelContextItem::Compaction { encrypted_content } => {
                total = total.saturating_add(encrypted_content.len().div_ceil(12) as u64)
            }
            ModelContextItem::ToolMedia { .. } => lower_bound = true,
            ModelContextItem::Native { .. } => unreachable!(),
        }
    }
    Some(TokenEstimate {
        tokens: total,
        accuracy: if lower_bound {
            EstimateAccuracy::LowerBound
        } else {
            EstimateAccuracy::Approximate
        },
    })
}

fn native_tokens(item: &Value, covered: bool, add_old_reasoning: bool, omit: bool) -> Option<u64> {
    if let Some(cipher) = item.get("encrypted_content").and_then(Value::as_str) {
        match item.get("type").and_then(Value::as_str) {
            Some("reasoning") => {
                return Some(if omit || (covered && !add_old_reasoning) {
                    0
                } else {
                    tokens((cipher.len().saturating_mul(3) / 4).saturating_sub(650) as u64)
                });
            }
            Some("compaction") => {
                return Some(if covered {
                    0
                } else {
                    cipher.len().div_ceil(12) as u64
                });
            }
            _ => {}
        }
    }
    Some(if covered {
        0
    } else {
        tokens(encoded_json_bytes(item).ok()?)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::completion::{Message, MessageContent, MessageRole};
    use serde_json::json;
    #[test]
    fn encrypted_history_uses_both_boundaries_without_counting_current_output_twice() {
        let cipher = json!({"type":"reasoning","encrypted_content":"x".repeat(1000)});
        assert_eq!(native_tokens(&cipher, false, false, false), Some(25));
        assert_eq!(native_tokens(&cipher, true, true, false), Some(25));
        assert_eq!(native_tokens(&cipher, true, false, false), Some(0));
        assert_eq!(native_tokens(&cipher, false, false, true), Some(0));
        assert_eq!(
            native_tokens(
                &json!({"type":"reasoning","encrypted_content":"abc"}),
                false,
                false,
                false
            ),
            Some(0)
        );
        let mut request = CompletionRequest::builder().build();
        let make =
            || ModelContextItem::from(ResponsesContextItem::from_wire(cipher.clone()).unwrap());
        request.input = vec![
            make(),
            make(),
            make(),
            Message {
                role: MessageRole::User,
                content: MessageContent::text("12345678"),
                presentation: Default::default(),
                reasoning_content: None,
                tool_calls: None,
                tool_result: None,
                metadata: Default::default(),
            }
            .into(),
        ];
        for (user, end, included, expected) in [
            (1, 2, false, 152),
            (2, 1, false, 177),
            (1, 2, true, 127),
            (0, 3, false, 102),
        ] {
            assert_eq!(
                measure(&request, user, Some((100, end, included)), &[])
                    .unwrap()
                    .tokens,
                expected
            );
        }
        assert_eq!(upload_tokens(&request), Some(77));
    }
}
