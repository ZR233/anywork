use std::{
    collections::BTreeSet,
    path::Path,
    sync::{Arc, Mutex},
};

use sea_orm::{
    ConnectionTrait, DatabaseConnection, SqliteTransactionMode, TransactionOptions,
    TransactionTrait,
};
use tokio::sync::watch;
use tokio_util::{sync::CancellationToken, task::TaskTracker};

use super::{
    db::{self, Record},
    writer_lease::WriterLease,
    *,
};

pub(super) struct State {
    pub closing: bool,
}

pub(super) struct Inner {
    pub thread_id: String,
    pub read_only: bool,
    pub database_id: String,
    pub limits: HistoryLimits,
    pub writer: DatabaseConnection,
    pub reader: DatabaseConnection,
    pub state: Mutex<State>,
    pub committed: watch::Sender<u64>,
    pub cancel: CancellationToken,
    pub operations: TaskTracker,
    write: tokio::sync::Mutex<()>,
    lease: Mutex<Option<WriterLease>>,
}

#[derive(Clone)]
pub struct HistoryStore {
    pub(super) inner: Arc<Inner>,
}

impl std::fmt::Debug for HistoryStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HistoryStore")
            .field("thread_id", &self.inner.thread_id)
            .field("database_id", &self.inner.database_id)
            .field("read_only", &self.inner.read_only)
            .finish()
    }
}

#[derive(Clone)]
pub struct HistoryStoreShare(std::sync::Weak<Inner>);

impl std::fmt::Debug for HistoryStoreShare {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HistoryStoreShare").finish_non_exhaustive()
    }
}

fn validate_limits(limits: HistoryLimits) -> Result<()> {
    if limits.batch_events == 0 || limits.batch_bytes == 0 {
        return Err(HistoryError::InvalidDemand(
            "history batch limits must be positive".into(),
        ));
    }
    Ok(())
}

impl HistoryStore {
    pub async fn open_reader(
        path: impl AsRef<Path>,
        thread_id: &str,
        limits: HistoryLimits,
    ) -> Result<HistoryReader> {
        if thread_id.is_empty() {
            return Err(HistoryError::InvalidEvent(
                "Thread identity must not be empty".into(),
            ));
        }
        validate_limits(limits)?;
        let path = path.as_ref();
        if !path.try_exists()? {
            return Err(HistoryError::NotFound(path.display().to_string()));
        }
        let reader = schema::connect(path, true, false).await?;
        let (database_id, head) = schema::identity(&reader, thread_id).await?;
        upgrade::event_envelope::require_current(&reader).await?;
        let store = Self {
            inner: Arc::new(Inner {
                thread_id: thread_id.to_owned(),
                read_only: true,
                database_id,
                limits,
                writer: reader.clone(),
                reader,
                state: Mutex::new(State { closing: false }),
                committed: watch::channel(head).0,
                cancel: CancellationToken::new(),
                operations: TaskTracker::new(),
                write: tokio::sync::Mutex::new(()),
                lease: Mutex::new(None),
            }),
        };
        Ok(store.reader())
    }

    pub async fn open(
        path: impl AsRef<Path>,
        thread_id: &str,
        limits: HistoryLimits,
    ) -> Result<Self> {
        if thread_id.is_empty() {
            return Err(HistoryError::InvalidEvent(
                "Thread identity must not be empty".into(),
            ));
        }
        validate_limits(limits)?;
        let path = path.as_ref();
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            tokio::fs::create_dir_all(parent).await?;
        }
        let lease = WriterLease::acquire(path)?;
        let existed = path.try_exists()?;
        let writer = schema::connect(path, false, !existed).await?;
        if !existed {
            if let Err(error) = schema::initialize(&writer, thread_id).await {
                let _ = writer.close().await;
                return Err(error);
            }
        } else {
            let empty_db = writer
                .query_one_raw(db::statement(
                    "SELECT 1 FROM sqlite_schema WHERE type='table' AND name NOT LIKE 'sqlite_%' LIMIT 1",
                    vec![],
                ))
                .await?
                .is_none();
            if empty_db && let Err(error) = schema::initialize(&writer, thread_id).await {
                let _ = writer.close().await;
                return Err(error);
            }
        }
        let (database_id, head) = match schema::identity(&writer, thread_id).await {
            Ok(identity) => identity,
            Err(error) => {
                let _ = writer.close().await;
                return Err(error);
            }
        };
        if let Err(error) = upgrade::event_envelope::require_current(&writer).await {
            let _ = writer.close().await;
            return Err(error);
        }
        let reader = match schema::connect(path, true, false).await {
            Ok(reader) => reader,
            Err(error) => {
                let _ = writer.close().await;
                return Err(error);
            }
        };
        let store = Self {
            inner: Arc::new(Inner {
                thread_id: thread_id.to_owned(),
                read_only: false,
                database_id,
                limits,
                writer,
                reader,
                state: Mutex::new(State { closing: false }),
                committed: watch::channel(head).0,
                cancel: CancellationToken::new(),
                operations: TaskTracker::new(),
                write: tokio::sync::Mutex::new(()),
                lease: Mutex::new(Some(lease)),
            }),
        };
        Ok(store)
    }

    pub fn durable_head(&self) -> u64 {
        *self.inner.committed.borrow()
    }

    pub(crate) fn subscribe_committed(&self) -> watch::Receiver<u64> {
        self.inner.committed.subscribe()
    }

    pub fn database_id(&self) -> &str {
        &self.inner.database_id
    }

    pub fn thread_id(&self) -> &str {
        &self.inner.thread_id
    }

    pub fn reader(&self) -> HistoryReader {
        HistoryReader::new(self.inner.clone())
    }

    pub fn shared(&self) -> HistoryStoreShare {
        HistoryStoreShare(Arc::downgrade(&self.inner))
    }

    pub fn from_share(share: &HistoryStoreShare) -> Option<Self> {
        share.0.upgrade().map(|inner| Self { inner })
    }

    pub(crate) async fn anchor_exists(&self, row: &str) -> Result<bool> {
        db::anchor_exists(&self.inner.reader, row).await
    }

    pub async fn accept_batch(&self, events: &[HistoryEvent]) -> Result<Vec<u64>> {
        self.accept_segments(&[events]).await
    }

    pub(crate) async fn accept_segments(
        &self,
        segments: &[impl AsRef<[HistoryEvent]> + Sync],
    ) -> Result<Vec<u64>> {
        let count = segments
            .iter()
            .map(|segment| segment.as_ref().len())
            .sum::<usize>();
        let _write = self.inner.write.lock().await;
        if self.inner.read_only || self.is_closing() {
            return Err(HistoryError::Closed);
        }
        if count == 0 {
            return Ok(Vec::new());
        }
        let tx = self
            .inner
            .writer
            .begin_with_options(TransactionOptions {
                sqlite_transaction_mode: Some(SqliteTransactionMode::Immediate),
                ..Default::default()
            })
            .await?;
        let mut head = self.durable_head();
        let mut identities = BTreeSet::new();
        let mut inserted = Vec::new();
        let mut records = Vec::with_capacity(count);
        let mut bytes = 0usize;

        for event in segments.iter().flat_map(|segment| segment.as_ref()) {
            if !identities.insert(event.event_id.as_str()) {
                return Err(HistoryError::Conflict(format!(
                    "duplicate event_id {} in batch",
                    event.event_id
                )));
            }
            // Non-display business records retain their own immutable codecs.
            // Product facts are packed before reaching the atomic event writer.
            let prepared = if event.payload_schema == "anywork.event/1" {
                super::decode_event_envelope(&event.to_record())
                    .ok()
                    .map(|envelope| {
                        let mut event = event.clone();
                        crate::studio::runtime::chat_item::prepare_product_history(
                            &mut event,
                            &self.inner.database_id,
                            envelope,
                        )?;
                        Ok::<_, HistoryError>(event)
                    })
                    .transpose()?
            } else {
                None
            };
            let event = match prepared {
                Some(event) => std::borrow::Cow::Owned(event),
                None => std::borrow::Cow::Borrowed(event),
            };
            let size = validate::event(&event)?;
            let seq = if let Some(seq) = db::insert_event(&tx, &event).await? {
                bytes = bytes.saturating_add(size);
                if inserted.len() >= self.inner.limits.batch_events as usize
                    || bytes > self.inner.limits.batch_bytes as usize
                {
                    return Err(HistoryError::Capacity);
                }
                db::insert_bodies(&tx, &event).await?;
                inserted.push(event);
                seq
            } else {
                let existing = db::event(&tx, &event.event_id).await?.ok_or_else(|| {
                    HistoryError::Integrity(format!("event {} was not inserted", event.event_id))
                })?;
                ensure_same_event(&tx, &existing, &event).await?;
                existing.record.seq
            };
            head = head.max(seq);
            records.push(seq);
        }
        // A fact can point to a later event or body in the same batch.
        for event in &inserted {
            check_references(&tx, event, &self.inner.database_id).await?;
        }
        tx.commit().await?;
        if head > self.durable_head() {
            self.inner.committed.send_replace(head);
        }
        Ok(records)
    }

    fn is_closing(&self) -> bool {
        self.inner
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .closing
    }

    async fn checkpoint(&self) -> Result<()> {
        if !self.inner.read_only {
            self.inner
                .writer
                .execute_unprepared("PRAGMA wal_checkpoint(PASSIVE)")
                .await?;
        }
        Ok(())
    }

    pub async fn flush(&self) -> Result<()> {
        let _write = self.inner.write.lock().await;
        if self.is_closing() {
            return Err(HistoryError::Closed);
        }
        self.checkpoint().await
    }

    pub async fn close(&self) -> Result<()> {
        let _write = self.inner.write.lock().await;
        if self.is_closing() {
            return Ok(());
        }
        self.inner
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .closing = true;
        self.inner.cancel.cancel();
        self.inner.operations.close();
        self.inner.operations.wait().await;
        let checkpoint = self.checkpoint().await;
        let _ = self.inner.reader.clone().close().await;
        if !self.inner.read_only {
            let _ = self.inner.writer.clone().close().await;
        }
        let mut lease = self
            .inner
            .lease
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(lease) = lease.as_mut() {
            lease.release()?;
        }
        lease.take();
        checkpoint
    }
}

impl Drop for Inner {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

async fn ensure_same_event(
    db: &impl sea_orm::ConnectionTrait,
    existing: &Record,
    candidate: &HistoryEvent,
) -> Result<()> {
    let mut expected = candidate.to_record();
    expected.seq = existing.record.seq;
    expected.recorded_at = existing.record.recorded_at;
    if existing.record != expected || existing.is_anchor != candidate.is_anchor {
        return Err(HistoryError::Conflict(format!(
            "event_id {} conflicts with existing event",
            candidate.event_id
        )));
    }
    let existing_bodies: Vec<_> =
        db::bodies(db, &existing.record.event_id, None, i64::MAX as usize)
            .await?
            .into_iter()
            .map(|b| (b.id, b.key, b.role, b.length, b.media_type, b.digest))
            .collect();
    let candidate_bodies: Vec<_> = candidate
        .bodies
        .iter()
        .map(|b| {
            (
                b.body_id.clone(),
                b.body_key.clone(),
                b.role.clone(),
                b.bytes.len() as u64,
                b.media_type.clone(),
                b.digest(),
            )
        })
        .collect();
    if existing_bodies != candidate_bodies {
        return Err(HistoryError::Conflict(format!(
            "event_id {} body set conflicts with existing event",
            candidate.event_id
        )));
    }
    Ok(())
}

async fn check_references(
    tx: &impl ConnectionTrait,
    event: &HistoryEvent,
    database_id: &str,
) -> Result<()> {
    let (event_refs, body_refs) = validate::references(event);
    for event_id in event_refs {
        if !db::event_exists(tx, &event_id).await? {
            return Err(HistoryError::InvalidEvent(format!(
                "event {} references unknown event {event_id}",
                event.event_id
            )));
        }
    }
    for reference in body_refs {
        let body = db::body(tx, &reference.body_id).await?;
        if reference.database_id != database_id
            || reference.byte_start != 0
            || !body.is_some_and(|body| {
                body.owner == reference.owner_event_id
                    && body.key == reference.body_key
                    && reference.byte_length <= body.length
            })
        {
            return Err(HistoryError::InvalidEvent(format!(
                "event {} has invalid body reference {}",
                event.event_id, reference.body_id
            )));
        }
    }
    Ok(())
}
