use crate::support::text;
use any_agent::{
    context::OpaquePayload,
    model::{
        ModelTextChannel, ObservedItemKind, ObservedPart, ObservedPartIdentity, ObservedPartKind,
        ProviderPartIdentity,
    },
    thread::{
        ModelStepLimit,
        input::{InputDriverOptions, InputPurpose, ThreadInput},
    },
};
use std::sync::Arc;

pub fn msg(id: &str, body: &str) -> ThreadInput {
    ThreadInput {
        id: id.into(),
        purpose: InputPurpose::Message,
        payload: OpaquePayload::text(body),
        context: vec![text(body)],
    }
}

pub fn driver() -> InputDriverOptions {
    InputDriverOptions {
        max_model_steps: ModelStepLimit::Limited(8.try_into().unwrap()),
    }
}

pub(crate) fn provider_output_text(item_id: &str, text_chunk: &str) -> ObservedPart {
    let identity = ObservedPartIdentity::Provider(ProviderPartIdentity {
        item_id: Arc::from(item_id),
        output_index: Some(0),
        item_kind: ObservedItemKind::Text(ModelTextChannel::Commentary),
        part: ObservedPartKind::OutputText,
        content_index: 0,
    });
    ObservedPart::new(identity).appended(text_chunk)
}
