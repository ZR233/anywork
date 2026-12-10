use super::plan::SendPlan;
use crate::manager::owner::ManagedBot;
use crate::manager::storage::BotStateStore;
use crate::platforms::feishu::protocol::error::{FeishuError, FeishuErrorKind};
use crate::platforms::feishu::protocol::http::FeishuHttp;
use crate::platforms::feishu::protocol::im::FeishuIm;
use crate::send_ledger::{SendRecord, SendRecordStatus, SendSegmentFact};
use std::future::{Future, poll_fn};
use std::sync::atomic::Ordering;

pub struct ClaimedSend<'a> {
    pub http: &'a FeishuHttp,
    pub token: &'a str,
    pub bot_id: &'a str,
    pub chat_id: &'a str,
    pub operation_id: &'a str,
    pub managed: &'a ManagedBot,
    pub plan: SendPlan,
    pub facts: Vec<SendSegmentFact>,
}

pub async fn send_text(
    claimed: ClaimedSend<'_>,
) -> Result<pl_studio_protocol::BotSendResult, FeishuError> {
    let ClaimedSend {
        http,
        token,
        bot_id,
        chat_id,
        operation_id,
        managed,
        plan,
        mut facts,
    } = claimed;
    let im = FeishuIm::new(http.clone());
    let mut segments = Vec::new();
    let mut ids = Vec::new();
    let mut unknown = false;
    let mut rejected = false;
    let progress =
        |ids: &[String], facts: &[SendSegmentFact], unknown: bool, rejected: bool| SendRecord {
            operation_id: operation_id.to_string(),
            bot_id: bot_id.to_string(),
            chat_id: chat_id.to_string(),
            content_hash: plan.content_hash.clone(),
            status: overall_send_status(unknown, rejected, ids.len(), plan.segments.len()),
            platform_message_ids: ids.to_vec(),
            segments: facts.to_vec(),
            facts_complete: true,
        };
    let mut status = None;
    for (index, segment) in plan.segments.iter().enumerate() {
        let rate = managed.send_rate.acquire().await;
        let admission = managed.admission.lock().await;
        let outcome = if managed.deleting.load(Ordering::Acquire) {
            drop(admission);
            drop(rate);
            Err(FeishuError::new(
                FeishuErrorKind::Rejected,
                "bot deletion stopped this segment before submission",
                false,
                None,
            ))
        } else {
            rate.start();
            let request = im.send_markdown(token, chat_id, segment, &plan.uuids[index]);
            let mut request = std::pin::pin!(request);
            let mut admission = Some(admission);
            // Submit to the HTTP client before releasing the deletion admission gate.
            // Response I/O and ledger settlement stay with the original send.
            poll_fn(|cx| {
                let outcome = request.as_mut().poll(cx);
                drop(admission.take());
                outcome
            })
            .await
        };
        match outcome {
            Ok(outcome) => {
                ids.push(outcome.message_id.clone());
                segments.push(pl_studio_protocol::BotSendSegment {
                    index: index as u32,
                    status: pl_studio_protocol::BotSendStatus::Succeeded,
                    platform_message_id: Some(outcome.message_id.clone()),
                    diagnostic: None,
                });
                facts[index].status = SendRecordStatus::Succeeded;
                facts[index].platform_message_id = Some(outcome.message_id.clone());
            }
            Err(error) if error.acceptance_unknown() => {
                unknown = true;
                segments.push(pl_studio_protocol::BotSendSegment {
                    index: index as u32,
                    status: pl_studio_protocol::BotSendStatus::Unknown,
                    platform_message_id: None,
                    diagnostic: Some(error.diagnostic()),
                });
                facts[index].status = SendRecordStatus::Unknown;
                facts[index].diagnostic = Some(error.diagnostic().message);
            }
            Err(error) => {
                rejected = true;
                segments.push(pl_studio_protocol::BotSendSegment {
                    index: index as u32,
                    status: pl_studio_protocol::BotSendStatus::Rejected,
                    platform_message_id: None,
                    diagnostic: Some(error.diagnostic()),
                });
                facts[index].status = SendRecordStatus::Rejected;
                facts[index].diagnostic = Some(error.diagnostic().message);
            }
        }
        // Persist after every segment so a crash never loses which platform messages exist.
        status = Some(
            persist_send_progress(&managed.store, &progress(&ids, &facts, unknown, rejected))
                .await?,
        );
        if unknown || rejected {
            break;
        }
    }
    // The last iteration already wrote the terminal record; only an empty plan still needs one.
    let status = match status {
        Some(status) => status,
        None => {
            persist_send_progress(&managed.store, &progress(&ids, &facts, unknown, rejected))
                .await?
        }
    };
    Ok(pl_studio_protocol::BotSendResult {
        operation_id: operation_id.to_string(),
        bot_id: bot_id.to_string(),
        chat_id: chat_id.to_string(),
        status: product_send_status(status),
        segments,
        receipt: pl_studio_protocol::StudioCommandReceipt {
            operation_id: operation_id.to_string(),
            disposition: pl_studio_protocol::CommandDisposition::Applied,
            targets: Vec::new(),
            effect: pl_studio_protocol::CommandEffectPoint::Immediate,
            effective: true,
            durable: true,
            requires_identity_observation: false,
        },
    })
}

pub(crate) fn replay_send(
    existing: SendRecord,
    operation_id: &str,
    bot_id: &str,
    chat_id: &str,
) -> pl_studio_protocol::BotSendResult {
    let facts_complete = existing.facts_complete;
    let status = product_send_status(existing.status);
    pl_studio_protocol::BotSendResult {
        operation_id: operation_id.to_string(),
        bot_id: bot_id.to_string(),
        chat_id: chat_id.to_string(),
        status,
        segments: existing
            .segments
            .into_iter()
            .map(|fact| pl_studio_protocol::BotSendSegment {
                index: fact.index,
                status: product_send_status(fact.status),
                platform_message_id: fact.platform_message_id,
                diagnostic: fact
                    .diagnostic
                    .map(|message| pl_studio_protocol::BotDiagnostic {
                        code: "sendSegment".to_string(),
                        message,
                        retryable: false,
                        platform_code: None,
                        guidance: if facts_complete {
                            None
                        } else {
                            Some("legacySegmentFactsUnproven".to_string())
                        },
                    }),
            })
            .collect(),
        receipt: pl_studio_protocol::StudioCommandReceipt {
            operation_id: operation_id.to_string(),
            disposition: pl_studio_protocol::CommandDisposition::NoChange,
            targets: Vec::new(),
            effect: pl_studio_protocol::CommandEffectPoint::Immediate,
            effective: true,
            durable: true,
            requires_identity_observation: false,
        },
    }
}

async fn persist_send_progress(
    store: &BotStateStore,
    record: &SendRecord,
) -> Result<SendRecordStatus, FeishuError> {
    store.save_send(record).await?;
    Ok(record.status)
}

fn overall_send_status(
    unknown: bool,
    rejected: bool,
    succeeded: usize,
    planned_len: usize,
) -> SendRecordStatus {
    if unknown {
        SendRecordStatus::Unknown
    } else if rejected && succeeded == 0 {
        SendRecordStatus::Rejected
    } else if rejected || succeeded != planned_len {
        SendRecordStatus::Partial
    } else {
        SendRecordStatus::Succeeded
    }
}

fn product_send_status(status: SendRecordStatus) -> pl_studio_protocol::BotSendStatus {
    match status {
        SendRecordStatus::Succeeded => pl_studio_protocol::BotSendStatus::Succeeded,
        SendRecordStatus::Partial => pl_studio_protocol::BotSendStatus::Partial,
        SendRecordStatus::Rejected => pl_studio_protocol::BotSendStatus::Rejected,
        SendRecordStatus::Unknown => pl_studio_protocol::BotSendStatus::Unknown,
    }
}
