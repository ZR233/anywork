//! One deterministic timeline order, derived from immutable fact admission rather than current rendering.
pub(super) fn compaction_id(id: &str) -> String {
    format!("compaction:{}:{id}", id.len())
}

pub(crate) fn turn_id(id: &str) -> String {
    format!("turn:{}:{id}", id.len())
}
pub(crate) fn message_id(id: &str) -> String {
    format!("message:{}:{id}", id.len())
}

pub(crate) fn is_inbox_message_item<'a>(
    item_id: &str,
    records: impl IntoIterator<Item = &'a any_agent::thread::inbox::InboxRecord>,
) -> bool {
    business_id("message", item_id)
        .is_some_and(|id| records.into_iter().any(|record| record.message.id == id))
}
pub(super) fn skill_id(id: &str) -> String {
    format!("skill:{}:{id}", id.len())
}

pub(super) fn completion_id(id: &str) -> String {
    format!("completion:{}:{id}", id.len())
}

pub(crate) fn tool_id(id: &str) -> String {
    format!("tool:{}:{id}", id.len())
}

/// 校验真实业务身份的长度前缀，不用数据库扫描反解身份。
pub(in crate::studio) fn business_id<'a>(domain: &str, encoded: &'a str) -> Option<&'a str> {
    let rest = encoded.strip_prefix(domain)?.strip_prefix(':')?;
    let (length, id) = rest.split_once(':')?;
    (length.parse::<usize>().ok()? == id.len() && !id.is_empty()).then_some(id)
}

/// 已实际返回的后台启动收据与该调用最终结果使用不同的稳定身份。
pub(in crate::studio) fn tool_background_started_id(id: &str) -> String {
    format!("{}:background-started", tool_id(id))
}

pub(super) fn response_id(id: &str, kind: &str) -> String {
    format!("model:{}:{id}:{kind}", id.len())
}

/// Gets the attempt identity from a typed recovery row's canonical response ID.
pub(crate) fn recovery_attempt_id(encoded: &str, retry: u32) -> Option<&str> {
    let (length, rest) = encoded.strip_prefix("model:")?.split_once(':')?;
    let (attempt, suffix) = rest.split_at_checked(length.parse().ok()?)?;
    if attempt.is_empty() {
        return None;
    }
    if suffix == ":recovery:result"
        || suffix
            .strip_prefix(":recovery:retry:")
            .is_some_and(|value| value.parse::<u32>().ok() == Some(retry))
    {
        Some(attempt)
    } else {
        None
    }
}

pub(super) fn observation_id(id: &str, generation: u32, kind: &str) -> String {
    if generation == 0 {
        response_id(id, kind)
    } else {
        format!("model:{}:{id}:observation:{generation}:{kind}", id.len())
    }
}

pub(super) fn observation_prefix(id: &str) -> String {
    format!("model:{}:{id}:observation:", id.len())
}

pub(super) fn presentation_prefix(attempt_id: &str) -> String {
    any_agent::model::presentation::presentation_prefix(attempt_id)
}

pub(in crate::studio) use any_agent::model::presentation::PresentationPart;

/// Shared by receipt and preview projection. Output index and optional part ID can arrive after
/// streaming starts, so only the provider item's identity and the part's kind/index define a row.
pub(in crate::studio) fn presentation_id(
    attempt_id: &str,
    generation: u32,
    provider_item_id: &str,
    part: Option<PresentationPart>,
) -> String {
    any_agent::model::presentation::presentation_item_id(
        attempt_id,
        generation,
        provider_item_id,
        part,
    )
}

pub(super) fn presentation_part(
    part: &pl_model::completion::CompletionPresentationPart,
) -> PresentationPart {
    use pl_model::completion::CompletionPresentationPartKind;
    match part.kind {
        CompletionPresentationPartKind::OutputText => {
            PresentationPart::OutputText(part.content_index)
        }
        CompletionPresentationPartKind::ReasoningText => {
            PresentationPart::ReasoningText(part.content_index)
        }
        CompletionPresentationPartKind::SummaryText => {
            PresentationPart::SummaryText(part.content_index)
        }
    }
}

pub(super) fn presentation_ids<'a>(
    attempt_id: &'a str,
    generation: u32,
    items: &'a [pl_model::completion::CompletionPresentationItem],
) -> impl Iterator<Item = String> + 'a {
    items.iter().flat_map(move |item| {
        item.parts
            .iter()
            .map(move |part| {
                presentation_id(
                    attempt_id,
                    generation,
                    &item.provider_item_id,
                    Some(presentation_part(part)),
                )
            })
            .chain(
                item.parts
                    .is_empty()
                    .then(|| presentation_id(attempt_id, generation, &item.provider_item_id, None)),
            )
    })
}

/// Resolve one batch's acknowledgement evidence, including Replace for recovery. A missing or
/// ambiguous receipt remains unproven; callers must retain their existing history/error path.
pub(in crate::studio) fn background_receipts(
    effect: &any_agent::thread::ThreadEffectBatch,
) -> impl Iterator<
    Item = (
        &any_agent::thread::task::TaskRecord,
        Option<&any_agent::context::ContextRecord>,
    ),
> {
    effect.context.iter().flat_map(move |context| {
        let (revision, records) = match context {
            any_agent::thread::journal::ContextChange::Append { revision, records } => (*revision, records.as_ref()),
            any_agent::thread::journal::ContextChange::Replace(snapshot) => (snapshot.revision, snapshot.records.as_ref()),
        };
        effect.tasks.iter().filter_map(move |task| {
            let ack = task.acknowledgement.as_ref()?;
            if ack.context_revision != revision { return None; }
            let mut matches = records.iter().filter(|record| record.id == ack.record_id);
            let receipt = matches.next().filter(|record| {
                matches.next().is_none()
                    && record.turn_id.as_deref() == Some(task.turn_id.as_str())
                    && matches!(&record.source, any_agent::context::ContextSource::ToolResult { call_id, tool_id }
                        if call_id == &task.call_id && tool_id == &task.tool_id)
            });
            Some((task, receipt))
        })
    })
}
