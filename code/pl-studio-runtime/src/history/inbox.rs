//! inbox 原始受理收据：复用 canonical History 编码、writer 和 entity/source 索引。

use pl_core::thread::inbox::{InboxRecord, MessageIdentity, ThreadMessage};

use super::{
    HistoryBodyRole, HistoryDemand, HistoryError, HistoryEvent, HistoryEventKind,
    HistoryEventRecord, HistoryEventsQuery, HistoryInboxReceipt, HistoryReader, HistorySource,
    HistoryTimelineRole, PendingBody, Result, body::BusinessFactEnvelope, pack_bodies,
    read_event_body_bytes,
};
use crate::studio::thread_projection::order::message_id as entity_id;

const FACT_TYPE: &str = "inbox_message_receipt";
const BODY_KEY: &str = "business_fact";

fn event_id(id: &str) -> String {
    format!("inbox-receipt:{}:{id}", id.len())
}

impl HistoryInboxReceipt {
    fn validate(&self) -> Result<()> {
        let digest = self.digest.strip_prefix("sha256:");
        if self.message_id.is_empty()
            || self.source_id.is_empty()
            || self.sequence == 0
            || !digest.is_some_and(|value| {
                value.len() == 64
                    && value
                        .bytes()
                        .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
            })
        {
            return Err(HistoryError::Integrity(
                "invalid original inbox receipt".into(),
            ));
        }
        Ok(())
    }

    /// 在唤醒或再次受理前核对完整消息的原始身份；digest 使用 core 的 canonical 算法。
    /// 缺失或损坏的历史不能用正文重建收据。
    pub fn verify_message(&self, message: &ThreadMessage) -> Result<()> {
        self.validate()?;
        if self.message_id != message.id
            || self.source_id != message.source_id
            || self.digest != message.digest()
        {
            return Err(HistoryError::Conflict(
                "inbox receipt belongs to another message".into(),
            ));
        }
        Ok(())
    }
}

pub(crate) fn inbox_receipt_event(
    record: &InboxRecord,
    run: Option<&str>,
    recorded_at: i64,
    database_id: &str,
) -> Result<HistoryEvent> {
    let identity = MessageIdentity::from_record(record);
    let receipt = HistoryInboxReceipt {
        message_id: identity.id,
        source_id: record.message.source_id.clone(),
        sequence: identity.sequence,
        digest: identity.digest,
    };
    receipt.validate()?;
    let mut event = HistoryEvent::new(
        event_id(&receipt.message_id),
        HistoryEventKind::InboxReceiptRecorded,
        HistoryTimelineRole::Hidden,
        recorded_at,
    );
    event.run_id = run.map(str::to_owned);
    event.entity_id = Some(entity_id(&receipt.message_id));
    event.message_id = Some(receipt.message_id.clone());
    event.source = Some(HistorySource::InboxMessage {
        source_id: receipt.source_id.clone(),
        message_id: receipt.message_id.clone(),
    });
    let bodies = pack_bodies(
        &mut event,
        vec![PendingBody::new(
            BODY_KEY,
            HistoryBodyRole::CanonicalPayload,
            Some("application/json".into()),
            serde_json::to_vec(&receipt)?,
        )],
        database_id,
    )?;
    event.payload_schema = "anywork.business/1".into();
    event.payload_json = serde_json::to_string(&BusinessFactEnvelope {
        fact_type: FACT_TYPE.into(),
        data: None,
        bodies,
    })?;
    Ok(event)
}

impl HistoryReader {
    /// 按原消息 ID 读取隐藏受理收据，使用现有 entity 索引和同一不可变 History cut。
    /// 返回的序号来自原 InboxRecord；调用方须先等待受理 owner 的 History 持久化边界。
    /// None 只表示没有已发布的该收据，不证明旧版本从未受理消息。
    pub async fn inbox_receipt(&self, message_id: &str) -> Result<Option<HistoryInboxReceipt>> {
        if message_id.is_empty() {
            return Err(HistoryError::InvalidDemand(
                "message ID must not be empty".into(),
            ));
        }
        let query = HistoryEventsQuery::Entity {
            entity_id: entity_id(message_id),
        };
        let mut cursor = None;
        let mut cut = None;
        let mut receipt = None;
        loop {
            let page = self
                .events_page(query.clone(), cut, cursor, HistoryDemand::default())
                .await?;
            cut = Some(page.cut);
            for event in page.entries {
                if event.kind != HistoryEventKind::InboxReceiptRecorded {
                    continue;
                }
                let decoded = self.decode_inbox_receipt(&event, message_id).await?;
                if receipt.replace(decoded).is_some() {
                    return Err(HistoryError::Integrity(
                        "duplicate original inbox receipt".into(),
                    ));
                }
            }
            match page.next {
                Some(next) => cursor = Some(next),
                None => return Ok(receipt),
            }
        }
    }

    async fn decode_inbox_receipt(
        &self,
        event: &HistoryEventRecord,
        id: &str,
    ) -> Result<HistoryInboxReceipt> {
        if event.event_id != event_id(id)
            || event.payload_schema != "anywork.business/1"
            || event.timeline_role != HistoryTimelineRole::Hidden
            || event.entity_id.as_deref() != Some(entity_id(id).as_str())
            || event.message_id.as_deref() != Some(id)
        {
            return Err(HistoryError::Integrity(
                "inbox receipt event identity differs".into(),
            ));
        }
        let envelope: BusinessFactEnvelope = serde_json::from_str(&event.payload_json)?;
        if envelope.fact_type != FACT_TYPE || envelope.data.is_some() {
            return Err(HistoryError::Integrity(
                "unsupported inbox receipt contract".into(),
            ));
        }
        let bytes = read_event_body_bytes(self, event, BODY_KEY, None)
            .await?
            .ok_or_else(|| HistoryError::Integrity("inbox receipt body is missing".into()))?;
        let receipt: HistoryInboxReceipt = serde_json::from_slice(&bytes)?;
        receipt.validate()?;
        if receipt.message_id != id
            || event.source.as_ref()
                != Some(&HistorySource::InboxMessage {
                    source_id: receipt.source_id.clone(),
                    message_id: receipt.message_id.clone(),
                })
        {
            return Err(HistoryError::Integrity(
                "inbox receipt source differs".into(),
            ));
        }
        Ok(receipt)
    }
}
