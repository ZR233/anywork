//! 执行事实在可靠完成或观察封存边界编码为规范 JSON 与显式内容所有权。

use crate::{
    ContentOwner, ContentRef, ContentTarget, ResolvedThreadToolUserInput, ThreadRawItem,
    ThreadRawPayload, ThreadTextItem, ThreadThinkingItem, ThreadToolInvocation, ThreadToolItem,
    ThreadToolState, ThreadToolUserInput, ThreadToolUserInputAnswer, ThreadToolUserInputState,
    UserQuestion,
};
use crate::{ExecutionItem, ExecutionShape};
mod history;
use crate::chat::{ChatContent, ChatContentKey, ChatKey, ContentData, ContentDescriptor};
use any_agent::model::{ContentBlock, presentation::PresentationPart};
use anyhow::{Result, ensure};
pub(crate) use history::{
    build_active_state_event, build_active_tool_event, build_connection_event,
    build_event_from_draft, prepare_product_history,
};
use std::{collections::BTreeMap, sync::Arc};

mod accepted;
mod atom;
pub(crate) use accepted::{accepted_inbox_draft, accepted_input_draft};
mod descriptor;
mod payload;
pub(crate) use atom::atom;
use descriptor::{
    PLAN_DOCUMENT_FIELD, PLAN_FEEDBACK_FIELD, count, plan_completion, validate_counts,
};

/// 仅用于执行投影的正文位置比较；不进入 Core、存储记录或产品 DTO。
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum BodyKey {
    Body,
    Part(PresentationPart),
    Host(String),
}
impl BodyKey {
    pub(crate) fn host(key: impl Into<String>) -> Self {
        Self::Host(key.into())
    }
    pub(crate) fn as_key(&self) -> String {
        match self {
            Self::Body => "body".into(),
            Self::Host(key) => key.clone(),
            Self::Part(PresentationPart::OutputText(index)) => format!("part.outputText.{index}"),
            Self::Part(PresentationPart::ReasoningText(index)) => {
                format!("part.reasoningText.{index}")
            }
            Self::Part(PresentationPart::SummaryText(index)) => format!("part.summaryText.{index}"),
        }
    }
}

pub(crate) const TOOL_ARGUMENTS_FIELD: &str = "tool.arguments";
pub(crate) const TOOL_RESULT_FIELD: &str = "tool.result";
pub(crate) const TOOL_OUTPUT_ARTIFACTS_FIELD: &str = "tool.output-artifacts";
pub(crate) const TOOL_USER_INPUT_FIELD: &str = "tool.user-input.";
pub(crate) const RAW_PAYLOAD_FIELD: &str = "raw.payload.";
#[cfg(test)]
const INLINE_BODY_BYTES: usize = 4096;

/// Only canonical member body roles belong to the small provenance header. Structured details
/// (questions, raw payload fields, attachments) keep their existing manifest/collection owners.
pub(crate) fn atom_content_role(key: &BodyKey) -> Option<crate::ChatContentRole> {
    use crate::ChatContentRole as Role;
    match key {
        BodyKey::Body
        | BodyKey::Part(PresentationPart::OutputText(_) | PresentationPart::ReasoningText(_)) => {
            Some(Role::Body)
        }
        BodyKey::Part(PresentationPart::SummaryText(_)) => Some(Role::ReasoningSummary),
        BodyKey::Host(key) if key == TOOL_ARGUMENTS_FIELD => Some(Role::ToolArguments),
        BodyKey::Host(key) if key == TOOL_RESULT_FIELD => Some(Role::ToolOutput),
        BodyKey::Host(key) if key == PLAN_DOCUMENT_FIELD || key == PLAN_FEEDBACK_FIELD => {
            Some(Role::Body)
        }
        BodyKey::Host(_) => None,
    }
}

pub(in crate::studio) fn atom_contents<'a>(
    database_id: &'a str,
    owner: &'a ContentOwner,
    fields: impl Iterator<Item = &'a BodyKey> + 'a,
) -> impl Iterator<Item = crate::ChatAtomContent> + 'a {
    fields.filter_map(move |key| {
        Some(crate::ChatAtomContent {
            role: atom_content_role(key)?,
            reference: ContentRef {
                database_id: database_id.into(),
                target: ContentTarget::Body {
                    owner: owner.clone(),
                    key: key.as_key(),
                },
            },
        })
    })
}

pub(crate) fn atom_content_role_by_key(key: &str) -> Option<crate::ChatContentRole> {
    let parsed = if key == "body" {
        BodyKey::Body
    } else if key.starts_with("part.outputText.") {
        BodyKey::Part(PresentationPart::OutputText(0))
    } else if key.starts_with("part.reasoningText.") {
        BodyKey::Part(PresentationPart::ReasoningText(0))
    } else if key.starts_with("part.summaryText.") {
        BodyKey::Part(PresentationPart::SummaryText(0))
    } else {
        BodyKey::Host(key.to_owned())
    };
    atom_content_role(&parsed)
}

/// Freezes one terminal canonical item together with an optional original producer body.
///
/// `original_body` supplies a real partial body only when the terminal typed state cannot carry it
/// (for example an interrupted tool). It is inserted into the same body map before the original
/// manifest/byte-length freeze, and never replaces an authoritative result already projected from
/// the terminal item.
pub(crate) fn completion_draft(
    item: &ExecutionItem,
    source_effect_seq: u64,
    database_id: &str,
    original_body: Option<(BodyKey, Arc<ContentBlock>)>,
) -> Result<CompletionDraft> {
    ensure!(
        item.is_terminal(),
        "cannot publish a nonterminal timeline item"
    );
    let descriptor = descriptor::item_descriptor(item)?;
    let mut bodies = if let Some(plan) = plan_completion(item)? {
        let mut bodies = BTreeMap::new();
        if let Some(document) = plan.document {
            bodies.insert(
                BodyKey::host(PLAN_DOCUMENT_FIELD),
                ContentBlock::from_text(&document),
            );
        }
        if let Some(feedback) = plan.feedback {
            bodies.insert(
                BodyKey::host(PLAN_FEEDBACK_FIELD),
                ContentBlock::from_text(&feedback),
            );
        }
        bodies
    } else {
        content_fields(item.state())?
    };
    if let Some((field, block)) = original_body
        && !bodies.contains_key(&field)
    {
        // A terminal tool state that cannot carry output still owns its original producer body.
        // An authoritative result already present above always wins over this partial cut.
        bodies.insert(field, block);
    }
    freeze(
        item,
        CompletionStamp {
            id: &item.id,
            source_effect_seq,
            sealed_at: item.updated_at,
        },
        database_id,
        serde_json::to_value(descriptor)?,
        &mut bodies,
        None,
    )
}

pub(crate) fn background_started_draft(
    item: &ExecutionItem,
    task_id: &str,
    receipt: &str,
    source_effect_seq: u64,
    started_at: i64,
    database_id: &str,
) -> Result<CompletionDraft> {
    let ExecutionShape::Tool(tool) = item.state() else {
        anyhow::bail!("background acknowledgement has no tool invocation");
    };
    let invocation = tool.invocation();
    let id = crate::studio::thread_projection::order::tool_background_started_id(
        invocation.tool_call_id(),
    );
    let value = serde_json::json!({"kind":"tool", "data":{
        "invocation": { "toolCallId": invocation.tool_call_id(), "callId": invocation.call_id(),
            "providerItemId": invocation.provider_item_id(), "name": invocation.name(),
            "workingDirectory": invocation.working_directory(), "taskId": task_id,
            "presentationContract":invocation.presentation_contract() },
        "state": { "kind":"backgroundStarted", "startedAt": started_at },
        "execution": tool.execution(),
        "userInput": null, "wait": null
    }});
    let mut bodies = BTreeMap::from([
        (
            BodyKey::host(TOOL_ARGUMENTS_FIELD),
            ContentBlock::from_text(invocation.arguments()),
        ),
        (
            BodyKey::host(TOOL_RESULT_FIELD),
            ContentBlock::from_text(receipt),
        ),
    ]);
    freeze(
        item,
        CompletionStamp {
            id: &id,
            source_effect_seq,
            sealed_at: started_at,
        },
        database_id,
        value,
        &mut bodies,
        None,
    )
}

struct CompletionStamp<'a> {
    id: &'a str,
    source_effect_seq: u64,
    sealed_at: i64,
}

/// In-memory completion before the History envelope is written.
#[derive(Debug)]
pub(crate) struct CompletionDraft {
    pub(crate) item_id: String,
    pub(crate) query_class: String,
    pub(crate) parent_id: Option<ChatKey>,
    pub(crate) atom: crate::ChatAtom,
    pub(crate) payload: serde_json::Value,
    pub(crate) contents: Vec<ChatContent>,
}

#[cfg(test)]
impl CompletionDraft {
    pub(crate) fn to_legacy_draft(&self, database: &str) -> Result<crate::chat::ChatDraft> {
        let owner = ContentOwner::Item {
            item_id: self.item_id.clone(),
        };
        let mut payload = self.payload.clone();
        payload["bodies"] = self
            .contents
            .iter()
            .map(|content| body_envelope(content, database, &owner))
            .collect::<Result<Vec<_>>>()?
            .into();
        Ok(crate::chat::ChatDraft {
            item_id: self.item_id.clone(),
            query_class: self.query_class.clone(),
            parent_id: self.parent_id.clone(),
            metadata: serde_json::to_vec(&self.atom)?.into(),
            payload: serde_json::to_vec(&payload)?.into(),
            contents: Arc::new(
                self.contents
                    .iter()
                    .map(|content| (content.descriptor.key.clone(), Arc::new(content.clone())))
                    .collect(),
            ),
        })
    }
}

#[cfg(test)]
fn body_envelope(
    content: &ChatContent,
    database_id: &str,
    owner: &ContentOwner,
) -> Result<serde_json::Value> {
    let mut body = serde_json::json!({
        "key":content.descriptor.key.key, "byteLength":content.descriptor.byte_length
    });
    if content.data.len() <= INLINE_BODY_BYTES {
        body["inline"] =
            serde_json::to_value(content.data.range(0, content.data.len())?.as_bytes())?;
    } else {
        body["reference"] = serde_json::to_value(ContentRef {
            database_id: database_id.into(),
            target: ContentTarget::Body {
                owner: owner.clone(),
                key: content.descriptor.key.key.clone(),
            },
        })?;
    }
    Ok(body)
}

fn payload_envelope(
    state: &ExecutionShape,
    descriptor: serde_json::Value,
    bodies: Vec<serde_json::Value>,
    source_effect_seq: u64,
) -> Result<serde_json::Value> {
    let kind = descriptor
        .get("kind")
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| anyhow::anyhow!("descriptor has no kind"))?;
    let mut data = descriptor
        .get("data")
        .cloned()
        .ok_or_else(|| anyhow::anyhow!("descriptor has no data"))?;
    if let ExecutionShape::Tool(tool) = state
        && let Some(invocation) = data
            .get_mut("invocation")
            .and_then(serde_json::Value::as_object_mut)
    {
        invocation.insert(
            "presentationContract".into(),
            serde_json::to_value(tool.invocation().presentation_contract())?,
        );
    }
    Ok(serde_json::json!({"contract":"anywork.chat/1", "type":kind,
        "data":data, "sourceEffectSeq":source_effect_seq, "bodies":bodies}))
}

fn freeze(
    item: &ExecutionItem,
    stamp: CompletionStamp<'_>,
    database_id: &str,
    descriptor: serde_json::Value,
    bodies: &mut BTreeMap<BodyKey, Arc<ContentBlock>>,
    metadata: Option<crate::ChatAtom>,
) -> Result<CompletionDraft> {
    let CompletionStamp {
        id,
        source_effect_seq,
        sealed_at,
    } = stamp;
    ensure!(
        !database_id.is_empty(),
        "completion requires its database identity"
    );
    let parent_id = (!item.turn_id.is_empty())
        .then(|| ChatKey::new("turn", &item.turn_id))
        .transpose()?;
    let owner = ContentOwner::Item {
        item_id: id.to_owned(),
    };
    let owner_key = crate::studio::content_owner_key(&owner)?;
    let contents = bodies
        .iter()
        .map(|(position, block)| ChatContent {
            descriptor: ContentDescriptor {
                key: ChatContentKey {
                    owner: owner_key.clone(),
                    key: position.as_key(),
                },
                byte_length: block.len() as u64,
                generation: 1,
                media_type: Some("text/plain; charset=utf-8".into()),
            },
            data: ContentData::text(block.clone()),
        })
        .collect();
    let mut envelope = payload_envelope(item.state(), descriptor, Vec::new(), source_effect_seq)?;
    envelope["sealedAt"] = sealed_at.into();
    if !item.turn_id.is_empty() {
        envelope["turnId"] = item.turn_id.clone().into();
    }
    let kind = envelope["type"]
        .as_str()
        .expect("payload kind was validated");
    let mut atom = metadata.unwrap_or_else(|| atom(item));
    if let ExecutionShape::Text(text) = item.state() {
        atom.model_recovery = text.model_recovery().cloned();
        atom.content_present = Some(
            bodies.iter().any(|(key, block)| {
                atom_content_role(key) == Some(crate::ChatContentRole::Body) && !block.is_empty()
            }) || !text.attachments().is_empty(),
        );
    }
    // Frozen completions (including background handoff receipts) carry the original
    // typed tool payload, never a duplicate of the active wait presentation.
    atom.wait = None;
    if kind == "plan" {
        atom.kind = crate::ChatAtomKind::Plan;
    }
    atom.completion_item_id = Some(id.into());
    if id != item.id {
        atom.delivery = crate::ChatDeliveryKind::BackgroundHandoff;
        atom.lifecycle = crate::ChatAtomLifecycle::Terminal {
            started: None,
            ended: None,
            outcome: crate::ChatTerminalOutcome::Transferred,
        };
    }
    atom.contents = atom_contents(database_id, &owner, bodies.keys()).collect();
    Ok(CompletionDraft {
        item_id: id.into(),
        query_class: if atom.kind == crate::ChatAtomKind::Inference {
            "execution"
        } else {
            "conversation"
        }
        .into(),
        parent_id,
        atom,
        payload: envelope,
        contents,
    })
}

/// 动态正文域：只由条目自己的动态事实派生，正文块与生产者共享。
///
/// 超出 u32 的位置/数量返回 Overloaded；问答关联缺失明确失败，不静默丢弃答案。
pub(crate) fn content_fields(
    state: &ExecutionShape,
) -> Result<BTreeMap<BodyKey, Arc<ContentBlock>>> {
    validate_counts(state)?;
    let mut fields = BTreeMap::new();
    match state {
        ExecutionShape::Text(text) => {
            fields.insert(BodyKey::Body, ContentBlock::from_text(text.text()));
        }
        ExecutionShape::Thinking(thinking) => {
            for (index, chunk) in thinking.summary().iter().enumerate() {
                fields.insert(
                    BodyKey::Part(PresentationPart::SummaryText(count(index)?)),
                    ContentBlock::from_text(chunk),
                );
            }
            for (index, chunk) in thinking.content().iter().enumerate() {
                fields.insert(
                    BodyKey::Part(PresentationPart::ReasoningText(count(index)?)),
                    ContentBlock::from_text(chunk),
                );
            }
        }
        ExecutionShape::Tool(tool) => {
            fields.insert(
                BodyKey::host(TOOL_ARGUMENTS_FIELD),
                ContentBlock::from_text(tool.invocation().arguments()),
            );
            if let Some(output) = streamed_output(tool.state()) {
                fields.insert(
                    BodyKey::host(TOOL_RESULT_FIELD),
                    ContentBlock::from_text(output),
                );
            }
            // A terminal tool result and its open artifacts are dynamic bodies too: they are user
            // visible, can be large, and must share the same bounded preview instead of staying in
            // the static metadata where no budget could ever reach them.
            if let Some(output) = tool.terminal_output() {
                fields.insert(
                    BodyKey::host(TOOL_RESULT_FIELD),
                    ContentBlock::from_text(output.result()),
                );
                if !output.output_artifacts().is_empty() {
                    // Encoding through the value's own `Display` cannot fail; the open payload is
                    // only serialized again at the canonical/detail boundary.
                    let encoded =
                        serde_json::Value::Array(output.output_artifacts().to_vec()).to_string();
                    fields.insert(
                        BodyKey::host(TOOL_OUTPUT_ARTIFACTS_FIELD),
                        ContentBlock::from_text(&encoded),
                    );
                }
            }
            // 问答正文同样进内容域：它和其它正文共享同一份有界预览、按身份回源与省略量，不能因为
            // 塞进静态 meta 而绕过预算。问题按原顺序索引，答案按所属问题的位置索引。
            if let Some(user_input) = tool.user_input() {
                for (position, question) in user_input.questions().iter().enumerate() {
                    for (field, text) in user_input_question_fields(position, question) {
                        fields.insert(field, ContentBlock::from_text(text));
                    }
                }
                for answer in user_input.answers() {
                    // validate_counts 已验证答案与原问题的关联。
                    let position =
                        question_position(user_input, answer.question_id()).ok_or_else(|| {
                            anyhow::anyhow!("validated timeline answer lost its question")
                        })?;
                    for (index, value) in answer.answers().iter().enumerate() {
                        fields.insert(
                            user_input_answer_field(position, index),
                            ContentBlock::from_text(value),
                        );
                    }
                }
            }
        }
        ExecutionShape::Raw(raw) => {
            // Original producer payloads are shown as正文, so they are one field each instead of a
            // static blob that bypasses every preview budget.
            for (index, payload) in raw.payloads.iter().enumerate() {
                fields.insert(
                    raw_payload_field(index),
                    ContentBlock::from_text(&payload.content),
                );
            }
        }
        _ => {}
    }
    Ok(fields)
}

/// 同一条目的**结构 / 终态形状**：动态正文被清空，kind、附件、生命周期与工具状态如实保留。
///
/// 仅用于宿主投影的内容版本比较：工具状态转移（Running→Succeeded 等）与执行终态
/// （streaming→completed/failed/cancelled）都是载荷变化，必须递增内容版本，否则旧的保存回执
/// 会张冠李戴地确认新载荷。读取 DTO 和内存 meta 不消费这里的空正文结构。
///
/// 它**不含** `ExecutionItem` 上会随每次投影变化的易变时间戳（`created_at`/`updated_at`），因此同一条目
/// 重复投影不会无意义地抬高内容版本；但生命周期自带的 `completed_at`/`failed_at` 属于真实转移，保留。
pub(crate) fn static_state(state: &ExecutionShape) -> ExecutionShape {
    match state {
        ExecutionShape::Text(text) => ExecutionShape::Text(
            ThreadTextItem::new(
                text.channel(),
                String::new(),
                text.attachments().to_vec(),
                text.lifecycle().clone(),
            )
            .with_model_recovery(text.model_recovery().cloned()),
        ),
        ExecutionShape::Thinking(thinking) => ExecutionShape::Thinking(ThreadThinkingItem::new(
            Vec::new(),
            Vec::new(),
            thinking.lifecycle().clone(),
        )),
        ExecutionShape::Tool(tool) => ExecutionShape::Tool(
            ThreadToolItem::new(
                clear_arguments(tool.invocation()),
                clear_terminal_output(&clear_streamed_output(tool.state())),
            )
            .with_user_input(tool.user_input().map(clear_user_input))
            .with_wait(tool.wait().cloned())
            .with_execution(tool.execution().cloned()),
        ),
        ExecutionShape::Raw(raw) => ExecutionShape::Raw(ThreadRawItem {
            origin: raw.origin,
            payloads: raw
                .payloads
                .iter()
                .map(|payload| ThreadRawPayload {
                    format: payload.format.clone(),
                    version: payload.version,
                    content: String::new(),
                })
                .collect(),
            notice: raw.notice.clone(),
            recorded_at: raw.recorded_at,
        }),
        other => other.clone(),
    }
}

/// 一个问题标题的内容域身份。
pub(crate) fn user_input_header_field(question_index: usize) -> BodyKey {
    BodyKey::host(format!(
        "{TOOL_USER_INPUT_FIELD}question.{question_index}.header"
    ))
}

/// 一个原问题正文的内容域身份：索引是它在原问题顺序里的位置。
pub(crate) fn user_input_question_field(question_index: usize) -> BodyKey {
    BodyKey::host(format!(
        "{TOOL_USER_INPUT_FIELD}question.{question_index}.body"
    ))
}

/// 一个问题选项标签的内容域身份。
pub(crate) fn user_input_option_label_field(question_index: usize, option_index: usize) -> BodyKey {
    BodyKey::host(format!(
        "{TOOL_USER_INPUT_FIELD}question.{question_index}.option.{option_index}.label"
    ))
}

/// 一个问题选项说明的内容域身份。
pub(crate) fn user_input_option_description_field(
    question_index: usize,
    option_index: usize,
) -> BodyKey {
    BodyKey::host(format!(
        "{TOOL_USER_INPUT_FIELD}question.{question_index}.option.{option_index}.description"
    ))
}

/// 一个已接受答案值的内容域身份：问题位置 + 该问题答案列表内的序号。
pub(crate) fn user_input_answer_field(question_index: usize, answer_index: usize) -> BodyKey {
    BodyKey::host(format!(
        "{TOOL_USER_INPUT_FIELD}answer.{question_index}.{answer_index}"
    ))
}

/// 一个问题里所有可展示正文与其内容域身份，按固定顺序列出。
fn user_input_question_fields(
    question_index: usize,
    question: &UserQuestion,
) -> Vec<(BodyKey, &str)> {
    let mut fields = vec![
        (
            user_input_header_field(question_index),
            question.header.as_str(),
        ),
        (
            user_input_question_field(question_index),
            question.question.as_str(),
        ),
    ];
    for (option_index, option) in question.options.iter().flatten().enumerate() {
        fields.push((
            user_input_option_label_field(question_index, option_index),
            option.label.as_str(),
        ));
        fields.push((
            user_input_option_description_field(question_index, option_index),
            option.description.as_str(),
        ));
    }
    fields
}

/// 一个已作答问题在原问题顺序里的位置。
///
/// 回答以 question ID 关联问题，投影边界保证每个回答都指向一个真实问题；结构本身仍按位置寻址，
/// 因此一段正文在 `content_fields` 与完成读取两侧落到同一个域上。
fn question_position(user_input: &ThreadToolUserInput, question_id: &str) -> Option<usize> {
    user_input
        .questions()
        .iter()
        .position(|question| question.id == question_id)
}

/// 静态结构里的问答：所有正文清空，结构、顺序、ID 与脱敏状态如实保留。
fn clear_user_input(user_input: &ThreadToolUserInput) -> ThreadToolUserInput {
    let cleared = ThreadToolUserInput::new(
        user_input.interaction_id().to_owned(),
        user_input
            .questions()
            .iter()
            .map(|question| UserQuestion {
                header: String::new(),
                question: String::new(),
                options: question.options.as_ref().map(|options| {
                    options
                        .iter()
                        .map(|_| crate::UserQuestionOption {
                            label: String::new(),
                            description: String::new(),
                        })
                        .collect()
                }),
                ..question.clone()
            })
            .collect(),
        match user_input.state() {
            ThreadToolUserInputState::Pending => ThreadToolUserInputState::Pending,
            ThreadToolUserInputState::Cancelled => ThreadToolUserInputState::Cancelled,
            ThreadToolUserInputState::Resolved(resolved) => {
                ThreadToolUserInputState::Resolved(ResolvedThreadToolUserInput::new(
                    resolved
                        .answers()
                        .iter()
                        .map(|answer| {
                            ThreadToolUserInputAnswer::new(
                                answer.question_id().to_owned(),
                                vec![String::new(); answer.answers().len()],
                            )
                        })
                        .collect(),
                ))
            }
        },
    );
    match user_input.plan_document() {
        Some(identity) => cleared.with_plan_document(identity.clone()),
        None => cleared,
    }
}

fn streamed_output(state: &ThreadToolState) -> Option<&str> {
    match state {
        ThreadToolState::Running(running) => Some(running.streamed_output()),
        ThreadToolState::Cancelling(cancelling) => Some(cancelling.streamed_output()),
        _ => None,
    }
}

/// 原始记录一段正文的内容域身份。
fn raw_payload_field(payload_index: usize) -> BodyKey {
    BodyKey::host(format!("{RAW_PAYLOAD_FIELD}{payload_index}"))
}

/// 只有正文被清空的终态工具输出，其余结构（附件、退出码、失败原因）保持不变。
fn clear_terminal_output(state: &ThreadToolState) -> ThreadToolState {
    match state {
        ThreadToolState::Succeeded(succeeded) => {
            ThreadToolState::Succeeded(crate::SucceededThreadTool::new(
                succeeded.completed_at(),
                cleared_output(succeeded.output()),
            ))
        }
        ThreadToolState::Failed(failed) => ThreadToolState::Failed(crate::FailedThreadTool::new(
            failed.failed_at(),
            failed.failure().clone(),
            failed.output().map(cleared_output),
        )),
        ThreadToolState::Cancelled(cancelled) => {
            ThreadToolState::Cancelled(crate::CancelledThreadTool::new(
                cancelled.cancelled_at(),
                cancelled.reason().into(),
                cancelled.output().map(cleared_output),
            ))
        }
        ThreadToolState::Interrupted(interrupted) => {
            ThreadToolState::Interrupted(crate::InterruptedThreadTool::new(
                interrupted.interrupted_at(),
                interrupted.reason().into(),
                interrupted.output().map(cleared_output),
            ))
        }
        other => other.clone(),
    }
}

fn cleared_output(output: &crate::ThreadToolOutput) -> crate::ThreadToolOutput {
    crate::ThreadToolOutput::new(
        String::new(),
        output.attachments().to_vec(),
        Vec::new(),
        output.exit_code(),
    )
    .with_forwarded_call_ids(output.forwarded_call_ids().to_vec())
}

fn clear_streamed_output(state: &ThreadToolState) -> ThreadToolState {
    match state {
        ThreadToolState::Running(_) => {
            ThreadToolState::Running(crate::RunningThreadTool::new(String::new()))
        }
        ThreadToolState::Cancelling(_) => {
            ThreadToolState::Cancelling(crate::CancellingThreadTool::new(String::new()))
        }
        other => other.clone(),
    }
}

/// 只用于 static_state 的结构判等，保留 task/call 关联；不用于读取或内存 meta 编码。
fn clear_arguments(invocation: &ThreadToolInvocation) -> ThreadToolInvocation {
    let rebuilt = ThreadToolInvocation::new(
        invocation.tool_call_id().to_owned(),
        invocation.name().to_owned(),
        String::new(),
    )
    .with_provider_identity(
        invocation.call_id().map(str::to_owned),
        invocation.provider_item_id().map(str::to_owned),
    )
    .with_working_directory(invocation.working_directory().map(str::to_owned))
    .with_presentation_contract(invocation.presentation_contract().map(str::to_owned));
    match invocation.task_id() {
        Some(task_id) => rebuilt.with_task_id(task_id.to_owned()),
        None => rebuilt,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{ThreadContentLifecycle, ThreadTextChannel};

    #[test]
    fn completion_rejects_active_text_thinking_and_tool_with_shared_observation_codec() {
        use crate::protocol::*;
        for state in [
            ExecutionShape::Text(ThreadTextItem::new(
                ThreadTextChannel::Final,
                "active".into(),
                vec![],
                ThreadContentLifecycle::streaming(),
            )),
            ExecutionShape::Thinking(ThreadThinkingItem::new(
                vec![],
                vec![],
                ThreadContentLifecycle::streaming(),
            )),
            ExecutionShape::Tool(ThreadToolItem::new(
                ThreadToolInvocation::new("call".into(), "exec".into(), "{}".into()),
                ThreadToolState::Running(RunningThreadTool::new(String::new())),
            )),
        ] {
            let item = ExecutionItem::new(
                "active".into(),
                crate::ItemStamp {
                    thread_id: std::borrow::Cow::Borrowed("thread"),
                    turn_id: std::borrow::Cow::Borrowed("turn"),
                    ordinal: 1,
                    revision: 1,
                    created_at: 10,
                    updated_at: 11,
                },
                state,
            );
            assert!(completion_draft(&item, 1, "database", None).is_err());
        }
    }

    #[test]
    fn observation_tool_descriptors_keep_all_nonterminal_phases_without_completion() -> Result<()> {
        use crate::protocol::*;
        for (kind, state) in [
            ("queued", ThreadToolState::Queued(QueuedThreadTool)),
            ("started", ThreadToolState::Started(StartedThreadTool)),
            ("streaming", ThreadToolState::Streaming(StreamingThreadTool)),
            (
                "awaitingApproval",
                ThreadToolState::AwaitingApproval(AwaitingApprovalThreadTool),
            ),
            ("approved", ThreadToolState::Approved(ApprovedThreadTool)),
            (
                "running",
                ThreadToolState::Running(RunningThreadTool::new(String::new())),
            ),
        ] {
            let state = ExecutionShape::Tool(ThreadToolItem::new(
                ThreadToolInvocation::new("call".into(), "exec".into(), String::new()),
                state,
            ));
            let encoded =
                serde_json::to_value(descriptor::observation_descriptor(&state, "thread")?)?;
            assert_eq!(encoded["data"]["state"]["kind"], kind);
            let item = ExecutionItem::new(
                "active".into(),
                crate::ItemStamp {
                    thread_id: std::borrow::Cow::Borrowed("thread"),
                    turn_id: std::borrow::Cow::Borrowed("turn"),
                    ordinal: 1,
                    revision: 1,
                    created_at: 10,
                    updated_at: 11,
                },
                state,
            );
            assert!(completion_draft(&item, 1, "database", None).is_err());
        }
        Ok(())
    }

    #[test]
    fn active_wait_is_typed_without_payload_and_completion_keeps_only_original_wait() -> Result<()>
    {
        use crate::protocol::*;
        let waiting = ThreadWaitPresentation::new(
            ThreadWaitIntent::Events {
                targets: vec![ThreadWaitTarget::new(
                    "task:timer".into(),
                    None,
                    None,
                    Some(ThreadWaitTargetStatus::Running),
                )],
                timeout_ms: 30_000,
            },
            ThreadWaitState::Waiting,
            None,
        );
        let tool_item = |state, wait| {
            ExecutionItem::new(
                "tool:4:call".into(),
                crate::ItemStamp {
                    thread_id: std::borrow::Cow::Borrowed("thread"),
                    turn_id: std::borrow::Cow::Borrowed("turn"),
                    ordinal: 7,
                    revision: 1,
                    created_at: 10,
                    updated_at: 11,
                },
                ExecutionShape::Tool(
                    ThreadToolItem::new(
                        ThreadToolInvocation::new("call".into(), "wait".into(), "{}".into()),
                        state,
                    )
                    .with_wait(wait),
                ),
            )
        };
        let active = tool_item(
            ThreadToolState::Running(RunningThreadTool::new(String::new())),
            Some(waiting.clone()),
        );
        let live = atom(&active);
        assert_eq!(live.id, active.id);
        assert_eq!(live.tool.as_ref().unwrap().call_id, "call");
        assert_eq!(live.wait, Some(waiting.clone()));
        assert!(matches!(live.lifecycle, ChatAtomLifecycle::Active { .. }));
        assert!(live.payload.is_none());
        assert!(live.contents.is_empty());
        assert_eq!(
            serde_json::from_slice::<ChatAtom>(&serde_json::to_vec(&live)?)?,
            live
        );
        // Tool names and generic running state do not manufacture typed Waiting.
        assert!(
            atom(&tool_item(
                ThreadToolState::Running(RunningThreadTool::new(String::new())),
                None,
            ))
            .wait
            .is_none()
        );
        assert!(atom(&text("not-a-tool", String::new())).wait.is_none());

        let handoff = background_started_draft(&active, "task", "accepted", 3, 12, "database")?
            .to_legacy_draft("database")?;
        let handoff_atom: ChatAtom = serde_json::from_slice(&handoff.metadata)?;
        assert!(handoff_atom.wait.is_none());
        assert!(
            serde_json::from_slice::<serde_json::Value>(&handoff.metadata)?
                .get("wait")
                .is_none()
        );

        let ready = ThreadWaitPresentation::new(
            waiting.intent().clone(),
            ThreadWaitState::Ready,
            Some(true),
        );
        let terminal = tool_item(
            ThreadToolState::Succeeded(SucceededThreadTool::new(
                12,
                ThreadToolOutput::new("ready".into(), Vec::new(), Vec::new(), None),
            )),
            Some(ready.clone()),
        );
        assert!(atom(&terminal).wait.is_none());
        let draft =
            completion_draft(&terminal, 4, "database", None)?.to_legacy_draft("database")?;
        let metadata: serde_json::Value = serde_json::from_slice(&draft.metadata)?;
        assert!(metadata.get("wait").is_none());
        let decoded: ChatAtom = serde_json::from_value(metadata)?;
        assert!(
            decoded.wait.is_none(),
            "old metadata without wait must decode"
        );
        let payload: serde_json::Value = serde_json::from_slice(&draft.payload)?;
        assert_eq!(payload["data"]["wait"], serde_json::to_value(ready)?);
        Ok(())
    }

    #[tokio::test]
    async fn show_files_producer_keeps_real_receipts_with_out_of_line_data() -> Result<()> {
        use crate::history::{
            EventData, HistoryDemand, HistoryEvent, HistoryEventKind, HistoryLimits, HistoryStore,
            HistoryTimelineRole, decode_event_envelope, read_event_body_bytes, resolve_event_data,
        };
        use crate::protocol::{
            FailedThreadTool, SucceededThreadTool, ThreadToolFailure, ThreadToolFailureKind,
            ThreadToolOutput,
        };
        use crate::timeline::{EventContent, MemberHeadKind, TimelineDataLayer, WorkGroupMember};
        use anyhow::Context as _;

        let temp = tempfile::tempdir()?;
        let store = HistoryStore::open(
            &temp.path().join("history.sqlite"),
            "thread",
            HistoryLimits::default(),
        )
        .await?;
        let artifact = serde_json::json!({
            "fileDisplay": {"caption": "Published files", "files": [{
                "status":"failed", "filename":"missing.pdf", "message":"file missing"
            }]},
            "displayHead": {"originalAuthorData": "x".repeat(24 * 1024)},
        });
        for (call, failed) in [("succeeded", false), ("failed", true)] {
            let output =
                ThreadToolOutput::new("published".into(), Vec::new(), vec![artifact.clone()], None);
            let state = if failed {
                ThreadToolState::Failed(FailedThreadTool::new(
                    12,
                    ThreadToolFailure::new(ThreadToolFailureKind::Execution, "failed".into()),
                    Some(output),
                ))
            } else {
                ThreadToolState::Succeeded(SucceededThreadTool::new(12, output))
            };
            let tool = ThreadToolItem::new(
                ThreadToolInvocation::new(call.into(), "show_files".into(), "{}".into())
                    .with_presentation_contract(Some("builtin.show_files@1".into())),
                state,
            );
            let item = ExecutionItem::new(
                format!("tool:{call}"),
                crate::ItemStamp {
                    thread_id: std::borrow::Cow::Borrowed("thread"),
                    turn_id: std::borrow::Cow::Borrowed("turn"),
                    ordinal: 7,
                    revision: 1,
                    created_at: 10,
                    updated_at: 11,
                },
                ExecutionShape::Tool(tool),
            );
            let draft = completion_draft(&item, 8, store.database_id(), None)?;
            let mut event = HistoryEvent::new(
                call,
                HistoryEventKind::ToolCompleted,
                HistoryTimelineRole::Work,
                11,
            );
            build_event_from_draft(
                &mut event,
                &draft.atom,
                &draft,
                store.database_id(),
                Vec::new(),
            )?;
            store.accept_batch(&[event]).await?;
        }

        let reader = store.reader();
        let list =
            TimelineDataLayer::load_work_group_members(&reader, None, None, None, 32).await?;
        assert_eq!(list.members.len(), 2);
        for head in list.members {
            let MemberHeadKind::ToolCall {
                call_id,
                status,
                presentation_contract,
                ..
            } = head.kind
            else {
                anyhow::bail!("show_files lacks a tool summary")
            };
            assert_eq!(status, call_id);
            assert_eq!(
                presentation_contract.as_deref(),
                Some("builtin.show_files@1")
            );
            let detail =
                TimelineDataLayer::read_work_member_detail(&reader, head.reference, None).await?;
            let Some(EventContent::Ref { .. }) = detail.latest.map(|stage| stage.data) else {
                anyhow::bail!("show_files Data should remain externally backed");
            };
            let Some(WorkGroupMember::ToolCall { bodies, status, .. }) = detail.member.as_deref()
            else {
                anyhow::bail!("show_files lacks a detail");
            };
            assert_eq!(status, &call_id);
            let event = reader.read_event(call_id, HistoryDemand::default()).await?;
            let envelope = decode_event_envelope(&event)?;
            assert!(matches!(envelope.data_content()?, EventData::Ref(_)));
            let data = resolve_event_data(&reader, &envelope, 64 * 1024).await?;
            assert_eq!(
                data["state"]["output"]["displayHead"],
                artifact["displayHead"]
            );
            let stored = bodies
                .iter()
                .find(|body| body.body_key == "tool.output-artifacts")
                .context("published result remains on the media adapter")?;
            let bytes = read_event_body_bytes(&reader, &event, "tool.output-artifacts", None)
                .await?
                .expect("original file receipt");
            assert_eq!(
                serde_json::from_slice::<serde_json::Value>(&bytes)?,
                serde_json::json!([artifact])
            );
            assert_eq!(stored.owner_event_id, event.event_id);
        }
        reader.close().await;
        store.close().await?;
        Ok(())
    }

    #[test]
    fn interaction_calls_enter_status_before_user_input_and_keep_identity_through_resolution()
    -> Result<()> {
        use crate::AGENT_SESSION_PLAN_CONFIRMATION_QUESTION_ID;
        use crate::protocol::*;

        for (name, kind, question_id) in [
            ("request_user_input", ChatAtomKind::Interaction, "question"),
            (
                crate::plan_tool::TOOL_PLAN_SUBMIT,
                ChatAtomKind::Plan,
                AGENT_SESSION_PLAN_CONFIRMATION_QUESTION_ID,
            ),
        ] {
            let input = |state| {
                ThreadToolUserInput::new(
                    "interaction".into(),
                    vec![UserQuestion {
                        id: question_id.into(),
                        header: "Confirmation".into(),
                        question: "Continue with this proposal?".into(),
                        options: None,
                    }],
                    state,
                )
            };
            let tool_item = |state, user_input| {
                ExecutionItem::new(
                    "tool:4:call".into(),
                    crate::ItemStamp {
                        thread_id: std::borrow::Cow::Borrowed("thread"),
                        turn_id: std::borrow::Cow::Borrowed("turn"),
                        ordinal: 7,
                        revision: 1,
                        created_at: 10,
                        updated_at: 11,
                    },
                    ExecutionShape::Tool(
                        ThreadToolItem::new(
                            ThreadToolInvocation::new("call".into(), name.into(), "{}".into()),
                            state,
                        )
                        .with_user_input(user_input),
                    ),
                )
            };
            for (resolution, terminal_state, outcome) in [
                (
                    ThreadToolUserInputState::Resolved(ResolvedThreadToolUserInput::new(vec![
                        ThreadToolUserInputAnswer::new(question_id.into(), vec!["Approve".into()]),
                    ])),
                    ThreadToolState::Succeeded(SucceededThreadTool::new(
                        12,
                        ThreadToolOutput::new("answered".into(), Vec::new(), Vec::new(), None),
                    )),
                    ChatTerminalOutcome::Completed,
                ),
                (
                    ThreadToolUserInputState::Cancelled,
                    ThreadToolState::Interrupted(InterruptedThreadTool::new(
                        12,
                        "cancelled".into(),
                        None,
                    )),
                    ChatTerminalOutcome::Cancelled,
                ),
            ] {
                let initial = tool_item(
                    ThreadToolState::Running(RunningThreadTool::new(String::new())),
                    None,
                );
                assert!(initial.tool().unwrap().user_input().is_none());
                assert!(initial.tool().unwrap().wait().is_none());
                let first_atom = atom(&initial);
                assert!(first_atom.payload.is_none());
                assert!(first_atom.contents.is_empty());
                assert!(first_atom.completion_item_id.is_none());
                assert!(first_atom.completion_seq.is_none());

                let pending = tool_item(
                    ThreadToolState::Running(RunningThreadTool::new(String::new())),
                    Some(input(ThreadToolUserInputState::Pending)),
                );
                let decided = tool_item(
                    ThreadToolState::Running(RunningThreadTool::new(String::new())),
                    Some(input(resolution.clone())),
                );
                let terminal = tool_item(terminal_state, Some(input(resolution)));
                for (item, expected_outcome) in [
                    (initial, None),
                    (pending, None),
                    (decided, None),
                    (terminal, Some(outcome)),
                ] {
                    let projected_atom = if expected_outcome.is_some() {
                        serde_json::from_slice::<ChatAtom>(
                            &completion_draft(&item, 4, "database", None)?
                                .to_legacy_draft("database")?
                                .metadata,
                        )?
                    } else {
                        atom(&item)
                    };
                    assert_eq!(projected_atom.id, first_atom.id);
                    assert_eq!(projected_atom.source, first_atom.source);
                    assert_eq!(projected_atom.tool, first_atom.tool);
                    assert_eq!(projected_atom.kind, kind);
                    assert!(projected_atom.wait.is_none());
                    match expected_outcome {
                        None => assert!(matches!(
                            projected_atom.lifecycle,
                            ChatAtomLifecycle::Active {
                                status: ChatActiveStatus::Running,
                                ..
                            }
                        )),
                        Some(expected) => assert!(matches!(
                            projected_atom.lifecycle,
                            ChatAtomLifecycle::Terminal { outcome, .. } if outcome == expected
                        )),
                    }
                }
            }
        }
        Ok(())
    }

    fn text(id: &str, body: String) -> ExecutionItem {
        ExecutionItem::new(
            id.into(),
            crate::ItemStamp {
                thread_id: std::borrow::Cow::Borrowed("thread"),
                turn_id: std::borrow::Cow::Borrowed("turn:a:b"),
                ordinal: 1,
                revision: 1,
                created_at: 10,
                updated_at: 11,
            },
            ExecutionShape::Text(ThreadTextItem::new(
                ThreadTextChannel::Final,
                body,
                Vec::new(),
                ThreadContentLifecycle::completed(11),
            )),
        )
    }

    #[test]
    fn completion_freezes_opaque_payload_and_explicit_large_body_without_embedding_full_text()
    -> Result<()> {
        let body = "汉📖".repeat(4000);
        let item = text("text", body.clone());
        let draft = completion_draft(&item, 7, "database", None)?.to_legacy_draft("database")?;
        let envelope: serde_json::Value = serde_json::from_slice(&draft.payload)?;
        assert_eq!(envelope["contract"], "anywork.chat/1");
        assert_eq!(envelope["type"], "text");
        assert_eq!(envelope["sourceEffectSeq"], 7);
        assert_eq!(envelope["sealedAt"], 11);
        assert_eq!(envelope["turnId"], "turn:a:b");
        assert_eq!(envelope["bodies"][0]["byteLength"], body.len() as u64);
        assert!(envelope["bodies"][0].get("inline").is_none());
        assert_eq!(draft.query_class, "conversation");
        let atom: crate::ChatAtom = serde_json::from_slice(&draft.metadata)?;
        assert_eq!(atom.id, item.id);
        assert_eq!(atom.completion_item_id.as_deref(), Some(item.id.as_str()));
        assert_eq!(atom.completion_seq, None);
        assert_eq!(atom.source_state, None);
        assert!(
            serde_json::from_slice::<serde_json::Value>(&draft.metadata)?
                .get("sourceState")
                .is_none()
        );
        assert_eq!(atom.payload, None);
        assert_eq!(
            atom.source,
            crate::ChatSourceId::ForegroundTurn {
                turn_id: "turn:a:b".into()
            }
        );
        assert_eq!(atom.contents.len(), 1);
        assert_eq!(draft.parent_id, Some(ChatKey::new("turn", "turn:a:b")?));
        assert!(draft.payload.len() < 2048);
        let reference: ContentRef =
            serde_json::from_value(envelope["bodies"][0]["reference"].clone())?;
        assert_eq!(
            reference,
            ContentRef {
                database_id: "database".into(),
                target: ContentTarget::Body {
                    owner: ContentOwner::Item {
                        item_id: "text".into()
                    },
                    key: "body".into()
                },
            }
        );
        let key = ChatContentKey {
            owner: crate::studio::content_owner_key(&ContentOwner::Item {
                item_id: "text".into(),
            })?,
            key: "body".into(),
        };
        let content = &draft.contents[&key];
        assert_eq!(content.descriptor.byte_length, body.len() as u64);
        assert_eq!(
            content.data.range((body.len() - 7) as u64, 7)?.as_bytes(),
            "汉📖".as_bytes()
        );
        assert_eq!(
            completion_draft(&item, 7, "database", None)?.to_legacy_draft("database")?,
            draft
        );
        Ok(())
    }

    #[test]
    fn background_handoff_keeps_member_identity_and_the_distinct_receipt_content_owner()
    -> Result<()> {
        let item = ExecutionItem::new(
            "tool:4:call".into(),
            crate::ItemStamp {
                thread_id: std::borrow::Cow::Borrowed("thread"),
                turn_id: std::borrow::Cow::Borrowed("turn"),
                ordinal: 7,
                revision: 1,
                created_at: 10,
                updated_at: 11,
            },
            ExecutionShape::Tool(ThreadToolItem::new(
                ThreadToolInvocation::new("call".into(), "arbitrary".into(), "{}".into()),
                ThreadToolState::Running(crate::RunningThreadTool::new(String::new())),
            )),
        );
        let draft = background_started_draft(&item, "task", "accepted", 3, 12, "database")?
            .to_legacy_draft("database")?;
        let atom: crate::ChatAtom = serde_json::from_slice(&draft.metadata)?;
        assert_eq!(atom.id, item.id);
        assert_ne!(draft.item_id, atom.id);
        assert_eq!(
            atom.completion_item_id.as_deref(),
            Some(draft.item_id.as_str())
        );
        assert_eq!(atom.delivery, crate::ChatDeliveryKind::BackgroundHandoff);
        assert_eq!(atom.source_state, None);
        assert!(
            serde_json::from_slice::<serde_json::Value>(&draft.metadata)?
                .get("sourceState")
                .is_none()
        );
        assert!(matches!(
            atom.lifecycle,
            crate::ChatAtomLifecycle::Terminal {
                outcome: crate::ChatTerminalOutcome::Transferred,
                ..
            }
        ));
        for content in &atom.contents {
            assert!(matches!(&content.reference.target, ContentTarget::Body {
            owner: ContentOwner::Item { item_id }, ..
        } if item_id == &draft.item_id));
        }
        assert_eq!(atom.contents.len(), 2);
        Ok(())
    }

    #[test]
    fn short_body_boundary_is_exact_and_retains_the_manifest() -> Result<()> {
        for len in [0, 4096, 4097] {
            let draft = completion_draft(&text("short", "x".repeat(len)), 3, "database", None)?
                .to_legacy_draft("database")?;
            let envelope: serde_json::Value = serde_json::from_slice(&draft.payload)?;
            let body = &envelope["bodies"][0];
            assert_eq!(body.get("inline").is_some(), len <= 4096);
            assert_eq!(body.get("reference").is_some(), len > 4096);
            assert_eq!(draft.contents.len(), 1);
            if len <= 4096 {
                assert_eq!(
                    serde_json::from_value::<Vec<u8>>(body["inline"].clone())?,
                    vec![b'x'; len]
                );
            }
        }
        assert!(completion_draft(&text("missing-db", "body".into()), 1, "", None).is_err());
        Ok(())
    }

    #[test]
    fn tool_contract_is_frozen_from_the_real_invocation_not_its_name() -> Result<()> {
        for contract in [None, Some("opaque-tool@7")] {
            let invocation =
                ThreadToolInvocation::new("call".into(), "same-name".into(), "{}".into())
                    .with_presentation_contract(contract.map(str::to_owned));
            let item = ExecutionItem::new(
                "tool".into(),
                crate::ItemStamp {
                    thread_id: std::borrow::Cow::Borrowed("thread"),
                    turn_id: std::borrow::Cow::Borrowed("turn"),
                    ordinal: 1,
                    revision: 1,
                    created_at: 10,
                    updated_at: 11,
                },
                ExecutionShape::Tool(ThreadToolItem::new(
                    invocation,
                    ThreadToolState::Succeeded(crate::SucceededThreadTool::new(
                        11,
                        crate::ThreadToolOutput::new("result".into(), Vec::new(), Vec::new(), None),
                    )),
                )),
            );
            let draft =
                completion_draft(&item, 3, "database", None)?.to_legacy_draft("database")?;
            assert_eq!(draft.query_class, "conversation");
            let envelope: serde_json::Value = serde_json::from_slice(&draft.payload)?;
            assert_eq!(
                envelope["data"]["invocation"]["presentationContract"],
                serde_json::to_value(contract)?
            );
            assert_eq!(draft.contents.len(), 2);
            let ExecutionShape::Tool(shape) = static_state(item.state()) else {
                panic!("tool shape");
            };
            assert_eq!(shape.invocation().presentation_contract(), contract);
        }
        Ok(())
    }

    #[test]
    fn frozen_text_presence_uses_owned_blocks_not_the_static_shell_or_payload_json() -> Result<()> {
        use crate::{AttachmentModality, ChatAtom, ThreadAttachment};
        use anyhow::Context;
        for (body, expected) in [("accepted", true), ("", false), (" \n\t", true)] {
            let original = text("presence", body.into());
            let shell = original.clone().with_state(static_state(original.state()));
            assert!(shell.text().context("text")?.text().is_empty());
            assert_eq!(
                atom(&shell).content_present,
                None,
                "a stripped shell claimed emptiness"
            );
            let mut blocks = BTreeMap::from([(BodyKey::Body, ContentBlock::from_text(body))]);
            let draft = freeze(
                &shell,
                CompletionStamp {
                    id: &shell.id,
                    source_effect_seq: 1,
                    sealed_at: 11,
                },
                "database",
                serde_json::to_value(descriptor::item_descriptor(&shell)?)?,
                &mut blocks,
                None,
            )?
            .to_legacy_draft("database")?;
            let metadata: ChatAtom = serde_json::from_slice(&draft.metadata)?;
            assert_eq!(metadata.content_present, Some(expected));
        }
        let image = ThreadAttachment {
            id: "image".into(),
            modality: AttachmentModality::Image,
            media_type: "image/png".into(),
            filename: None,
            width: None,
            height: None,
            byte_size: Some(1),
            storage: crate::AttachmentPresentationStorage::Snapshot,
        };
        let item = text("image-only", String::new()).with_state(ExecutionShape::Text(
            ThreadTextItem::new(
                ThreadTextChannel::Final,
                String::new(),
                vec![image],
                ThreadContentLifecycle::completed(11),
            ),
        ));
        let metadata = completion_draft(&item, 1, "database", None)?.atom;
        assert_eq!(metadata.content_present, Some(true));
        Ok(())
    }
}
