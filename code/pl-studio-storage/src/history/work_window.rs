//! Indexed History facts for a Runtime work-group projection. Each operation
//! uses one admitted reader task and one snapshot; no SQL handle leaves storage.

use std::{future::Future, ops::Range, pin::Pin};

use sea_orm::DatabaseTransaction;

use super::{
    db,
    reader::Snapshot,
    token::{Codec, Token},
    *,
};

type Projection<'a, T> = Pin<Box<dyn Future<Output = Result<T>> + Send + 'a>>;

pub use super::db::WorkRecord as WorkFact;

pub use super::db::WorkMemberAnchor;

pub struct WorkMemberWindow<'a> {
    tx: &'a DatabaseTransaction,
    codec: &'a Codec,
    anchors: Vec<WorkMemberAnchor>,
    cut: HistoryCut,
    through: u64,
    after_seq: Option<u64>,
    before_seq: Option<u64>,
    count: usize,
    prior_ids: Option<String>,
    ids: String,
    lower: u64,
    upper: u64,
}

impl WorkMemberWindow<'_> {
    pub fn anchors(&self) -> &[WorkMemberAnchor] {
        &self.anchors[..self.count]
    }

    pub fn examined(&self) -> usize {
        self.anchors.len()
    }

    pub fn tokens(&self, index: usize) -> Result<(String, Option<String>)> {
        let anchor = self
            .anchors()
            .get(index)
            .ok_or(HistoryError::InvalidCursor)?;
        let reference = self.codec.encode(Token::WorkMember {
            through: self.through,
            lower: self.lower,
            upper: self.upper,
            first_seq: anchor.seq,
        })?;
        let next = (Some(anchor.seq) != self.anchors.last().map(|last| last.seq))
            .then(|| {
                self.codec.encode(Token::WorkMemberPage {
                    cut: self.cut.clone(),
                    after_seq: self.after_seq,
                    before_seq: self.before_seq,
                    after_member: anchor.seq,
                })
            })
            .transpose()?;
        Ok((reference, next))
    }

    /// Visit indexed heads in the same order as the underlying revisions:
    /// cross-boundary starts first, then facts inside the window.
    pub async fn visit_heads(&self, mut visit: impl FnMut(bool, WorkFact)) -> Result<()> {
        if let Some(priors) = &self.prior_ids {
            let mut position = 0;
            loop {
                let rows = db::prior_work_calls(
                    self.tx,
                    priors,
                    self.lower,
                    position,
                    0,
                    db::WorkProjection::Head,
                )
                .await?;
                let more = rows.last().is_some_and(|row| row.has_more);
                for row in rows {
                    position = row.record.seq;
                    visit(true, row);
                }
                if !more {
                    break;
                }
            }
        }
        if self.count != 0 {
            let mut position = self.lower;
            loop {
                let rows = db::work_member_events(
                    self.tx,
                    &self.ids,
                    position,
                    self.upper,
                    0,
                    db::WorkProjection::Head,
                )
                .await?;
                let more = rows.last().is_some_and(|row| row.has_more);
                for row in rows {
                    position = row.record.seq;
                    visit(false, row);
                }
                if !more {
                    break;
                }
            }
        }
        Ok(())
    }
}

pub struct WorkRevisionWindow<'a> {
    tx: &'a DatabaseTransaction,
    codec: &'a Codec,
    reference: String,
    ids: String,
    anchor: db::WorkMemberAnchor,
    lower: u64,
    upper: u64,
    after: Option<u64>,
}

impl WorkRevisionWindow<'_> {
    pub fn first_seq(&self) -> u64 {
        self.anchor.seq
    }

    pub fn lower(&self) -> u64 {
        self.lower
    }

    pub fn upper(&self) -> u64 {
        self.upper
    }

    pub fn continuation(&self) -> Option<u64> {
        self.after
    }

    pub fn next(&self, after: u64) -> Result<String> {
        if after < self.lower || after >= self.upper {
            return Err(HistoryError::InvalidCursor);
        }
        self.codec.encode(Token::WorkMemberDetail {
            reference: self.reference.clone(),
            after,
        })
    }

    pub async fn stages_after(&self, after: u64) -> Result<Vec<WorkRevision>> {
        if after < self.lower || after >= self.upper {
            return Err(HistoryError::InvalidCursor);
        }
        Ok(db::work_member_events(
            self.tx,
            &self.ids,
            after,
            self.upper,
            128 * 1024,
            db::WorkProjection::Detail,
        )
        .await?
        .into_iter()
        .map(WorkRevision)
        .collect())
    }

    pub async fn latest_at_or_before(&self, tail: u64) -> Result<Option<WorkRevision>> {
        Ok(db::latest_work_revisions(
            self.tx,
            &self.anchor.id,
            self.lower,
            tail.min(self.upper),
            1,
        )
        .await?
        .into_iter()
        .next()
        .map(WorkRevision))
    }

    pub async fn content_provider(
        &self,
        between: Range<u64>,
        key: WorkContentField,
    ) -> Result<Option<serde_json::Value>> {
        let key = match key {
            WorkContentField::Arguments => "arguments",
            WorkContentField::Result => "result",
        };
        let between =
            between.start.max(self.anchor.seq)..between.end.min(self.upper.saturating_add(1));
        Ok(
            db::work_content_provider(self.tx, &self.anchor.id, between, key)
                .await?
                .and_then(|row| decode_event_envelope(&row.record).ok())
                .and_then(|mut envelope| envelope.fields.remove(key)),
        )
    }

    pub async fn start(&self, latest_seq: u64) -> Result<Option<WorkRevision>> {
        let rows = if self.anchor.needs_prior {
            db::prior_work_calls(
                self.tx,
                &self.ids,
                self.lower,
                0,
                128 * 1024,
                db::WorkProjection::Detail,
            )
            .await?
        } else if latest_seq != self.anchor.seq {
            db::work_member_events(
                self.tx,
                &self.ids,
                self.anchor.seq - 1,
                self.anchor.seq,
                128 * 1024,
                db::WorkProjection::Detail,
            )
            .await?
        } else {
            return Ok(None);
        };
        Ok(rows.into_iter().next().map(WorkRevision))
    }
}

pub enum WorkContentField {
    Arguments,
    Result,
}

/// An indexed revision; its stored payload, including any receipt, stays private.
pub struct WorkRevision(WorkFact);

impl WorkRevision {
    pub fn seq(&self) -> u64 {
        self.0.record.seq
    }
    pub fn payload_bytes(&self) -> usize {
        self.0.record.payload_json.len()
    }
    pub fn member_id(&self) -> &str {
        &self.0.member_id
    }
    pub fn has_more(&self) -> bool {
        self.0.has_more
    }
    pub fn public_record(&self) -> Result<HistoryEventRecord> {
        public_event(self.0.record.clone())
    }
    pub fn into_public_record(self) -> Result<HistoryEventRecord> {
        public_event(self.0.record)
    }
    pub fn record_header(&self) -> HistoryEventRecord {
        let mut record = self.0.record.clone();
        record.payload_json.clear();
        record
    }
    pub fn decode_envelope(&self) -> Result<EventPayloadEnvelope> {
        let mut envelope = decode_event_envelope(&self.0.record)?;
        envelope.receipt_ref = None;
        envelope
            .fields
            .remove(super::event::PRIVATE_INPUT_CUT_FIELD);
        Ok(envelope)
    }
}

/// A work event position and timestamp, independent of its member and payload.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WorkEndpoint {
    pub seq: u64,
    pub event_time_ms: i64,
}

/// The first and last work event in commit order at an immutable cut.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WorkInterval {
    pub first: WorkEndpoint,
    pub last: WorkEndpoint,
}

impl HistoryReader {
    /// Reads only the two endpoint rows in one reader snapshot. The cut authenticates the
    /// History owner and upper bound; boundaries are exclusive.
    pub async fn work_interval(
        &self,
        cut: HistoryCut,
        after_seq: Option<u64>,
        before_seq: Option<u64>,
    ) -> Result<Option<WorkInterval>> {
        self.run(move |reader| async move {
            let snapshot = reader.snapshot().await?;
            let through = reader.codec().through(&cut)?;
            if through > snapshot.head {
                return Err(HistoryError::InvalidCursor);
            }
            let after = after_seq.unwrap_or(0);
            let upper = before_seq.map_or(through, |before| before.saturating_sub(1).min(through));
            let interval = if after < upper
                && let Some(first) = db::work_endpoint(&snapshot.tx, after, upper, true).await?
            {
                let last = db::work_endpoint(&snapshot.tx, after, upper, false)
                    .await?
                    .ok_or_else(|| {
                        HistoryError::Integrity("work interval lost its last row".into())
                    })?;
                Some(WorkInterval { first, last })
            } else {
                None
            };
            snapshot.tx.commit().await?;
            Ok(interval)
        })
        .await
    }

    pub async fn with_work_members<T: Send + 'static>(
        &self,
        after_seq: Option<u64>,
        before_seq: Option<u64>,
        cursor: Option<String>,
        demand: HistoryDemand,
        project: impl for<'a> FnOnce(WorkMemberWindow<'a>) -> Projection<'a, T> + Send + 'static,
    ) -> Result<T> {
        let lower = after_seq.unwrap_or(0);
        if before_seq.is_some_and(|before| before <= lower) {
            return Err(HistoryError::InvalidDemand(
                "invalid work group bounds".into(),
            ));
        }
        self.run(move |reader| async move {
            demand.validate()?;
            let snapshot = reader.snapshot().await?;
            let codec = reader.codec();
            let (cut, after_member) = match cursor {
                None => {
                    let through =
                        before_seq.map_or(snapshot.head, |before| before.min(snapshot.head));
                    (codec.cut(through)?, lower)
                }
                Some(cursor) => match codec.decode(&cursor)? {
                    Token::WorkMemberPage {
                        cut,
                        after_seq: saved_after,
                        before_seq: saved_before,
                        after_member,
                    } if (saved_after, saved_before) == (after_seq, before_seq) => {
                        (cut, after_member)
                    }
                    _ => return Err(HistoryError::InvalidCursor),
                },
            };
            let through = codec.through(&cut)?;
            if through > snapshot.head {
                return Err(HistoryError::InvalidCursor);
            }
            let upper = before_seq.map_or(through, |before| (before - 1).min(through));
            let rows = db::work_member_anchors(
                &snapshot.tx,
                lower,
                upper,
                after_member,
                demand.max_rows + 1,
            )
            .await?;
            let count = rows.len().min(demand.max_rows as usize);
            let selected = &rows[..count];
            let prior_ids = selected
                .iter()
                .filter(|a| a.needs_prior)
                .map(|a| &a.id)
                .collect::<Vec<_>>();
            let prior_ids = (!prior_ids.is_empty())
                .then(|| serde_json::to_string(&prior_ids))
                .transpose()?;
            let ids = if selected.is_empty() {
                String::new()
            } else {
                serde_json::to_string(&selected.iter().map(|a| &a.id).collect::<Vec<_>>())?
            };
            let projected = project(WorkMemberWindow {
                tx: &snapshot.tx,
                codec,
                anchors: rows,
                cut,
                through,
                after_seq,
                before_seq,
                count,
                prior_ids,
                ids,
                lower,
                upper,
            })
            .await?;
            snapshot.tx.commit().await?;
            Ok(projected)
        })
        .await
    }

    pub async fn with_work_revisions<T: Send + 'static>(
        &self,
        reference: String,
        cursor: Option<String>,
        project: impl for<'a> FnOnce(WorkRevisionWindow<'a>) -> Projection<'a, T> + Send + 'static,
    ) -> Result<T> {
        self.run(move |reader| async move {
            let codec = reader.codec();
            let Token::WorkMember {
                through,
                lower,
                upper,
                first_seq,
            } = codec.decode(&reference)?
            else {
                return Err(HistoryError::InvalidCursor);
            };
            let Snapshot { head, tx } = reader.snapshot().await?;
            if through > head || upper > through || first_seq <= lower || first_seq > upper {
                return Err(HistoryError::InvalidCursor);
            }
            let anchor = db::work_member_anchor(&tx, first_seq)
                .await?
                .ok_or_else(|| HistoryError::NotFound("work group member".into()))?;
            let ids = serde_json::to_string(&[&anchor.id])?;
            let after = if let Some(cursor) = cursor {
                let Token::WorkMemberDetail {
                    reference: owner,
                    after,
                } = codec.decode(&cursor)?
                else {
                    return Err(HistoryError::InvalidCursor);
                };
                if owner != reference || after < lower || after >= upper {
                    return Err(HistoryError::InvalidCursor);
                }
                Some(after)
            } else {
                None
            };
            let projected = project(WorkRevisionWindow {
                tx: &tx,
                codec,
                reference,
                ids,
                anchor,
                lower,
                upper,
                after,
            })
            .await?;
            tx.commit().await?;
            Ok(projected)
        })
        .await
    }
}
