use crate::platforms::feishu::protocol::error::FeishuError;
use crate::send_ledger::{
    self, LegacySendReceipts, SendLedger, SendRecord, storage_error as storage,
};
use crate::state_file::{LegacyStateLoader, RuntimeStateFile};
use pl_studio_storage::sqlite_file::{SqliteFileMode, sqlite_file_options};
use sea_orm::sqlx::sqlite::{SqliteJournalMode, SqliteSynchronous};
use sea_orm::{Database, DatabaseConnection, DbErr};
use std::time::Duration;
use std::{
    collections::BTreeSet,
    future::Future,
    path::{Path, PathBuf},
    pin::Pin,
};

pub type LegacyLedgerLoader =
    fn(
        &Path,
    ) -> Pin<Box<dyn Future<Output = Result<Option<LegacyState>, FeishuError>> + Send + '_>>;

/// 一个机器人的本地状态 owner：`runtime-state.json`、按需只读的旧版账本，以及首次使用时
/// 按原顺序打开、预检并迁移的当前外发回执库。回执库的连接与事务由 [`SendLedger`] 持有。
#[derive(Clone)]
pub struct BotStateStore {
    path: PathBuf,
    ledger: tokio::sync::OnceCell<SendLedger>,
    legacy: tokio::sync::OnceCell<Option<LegacyState>>,
    pub runtime_state: RuntimeStateFile,
    load_legacy: LegacyLedgerLoader,
    migration_error: fn(DbErr) -> anyhow::Error,
}

#[derive(Clone)]
pub struct LegacyState {
    db: DatabaseConnection,
    thread_ids: BTreeSet<String>,
    sends: bool,
    send_has_segments: bool,
}

impl LegacyState {
    pub fn new(
        db: DatabaseConnection,
        thread_ids: BTreeSet<String>,
        sends: bool,
        send_has_segments: bool,
    ) -> Self {
        Self {
            db,
            thread_ids,
            sends,
            send_has_segments,
        }
    }

    fn send_receipts(&self) -> LegacySendReceipts<'_> {
        LegacySendReceipts::new(&self.db, self.send_has_segments)
    }
}

impl BotStateStore {
    pub fn new(
        path: PathBuf,
        load_state: LegacyStateLoader,
        load_legacy: LegacyLedgerLoader,
        migration_error: fn(DbErr) -> anyhow::Error,
    ) -> Self {
        Self {
            runtime_state: RuntimeStateFile::new(path.with_file_name("state.sqlite"), load_state),
            load_legacy,
            migration_error,
            path,
            ledger: tokio::sync::OnceCell::new(),
            legacy: tokio::sync::OnceCell::new(),
        }
    }

    async fn ledger(&self) -> Result<&SendLedger, FeishuError> {
        self.ledger
            .get_or_try_init(|| async { open_bot_state(&self.path, self.migration_error).await })
            .await
    }

    async fn legacy(&self) -> Result<Option<&LegacyState>, FeishuError> {
        let path = self.path.with_file_name("state.sqlite");
        self.legacy
            .get_or_try_init(|| async { (self.load_legacy)(&path).await })
            .await
            .map(Option::as_ref)
    }

    pub async fn owns_legacy_thread(&self, id: &str) -> Result<bool, FeishuError> {
        Ok(self
            .legacy()
            .await?
            .is_some_and(|state| state.thread_ids.contains(id)))
    }

    pub async fn last_activity_at(&self) -> Result<Option<i64>, FeishuError> {
        let sent = self.ledger().await?.last_updated_at().await?;
        Ok(sent.max(self.runtime_state.last_observed_at().await?))
    }

    pub async fn has_app_identity(&self) -> Result<bool, FeishuError> {
        if self.runtime_state.has_app_identity().await? {
            return Ok(true);
        }
        if self.ledger().await?.has_records().await? {
            return Ok(true);
        }
        let Some(legacy) = self.legacy().await? else {
            return Ok(false);
        };
        Ok(!legacy.thread_ids.is_empty()
            || legacy.sends && legacy.send_receipts().has_records().await?)
    }
}

#[cfg(test)]
pub(crate) fn test_store(path: PathBuf) -> BotStateStore {
    use crate::state_file::LegacyStateRows;

    fn load_state(
        _: &Path,
    ) -> Pin<Box<dyn Future<Output = anyhow::Result<LegacyStateRows>> + Send + '_>> {
        Box::pin(async { Ok((Default::default(), Default::default())) })
    }
    fn load_legacy(
        _: &Path,
    ) -> Pin<Box<dyn Future<Output = Result<Option<LegacyState>, FeishuError>> + Send + '_>> {
        Box::pin(async { Ok(None) })
    }
    fn migration_error(error: DbErr) -> anyhow::Error {
        anyhow::Error::new(error)
    }
    BotStateStore::new(path, load_state, load_legacy, migration_error)
}

impl BotStateStore {
    /// 只读发送记录：首次认领的权威判定在准入内用它区分“首次”与“已持久同操作”。当前
    /// 库没有该操作时回看旧版账本保留的原结果。
    pub async fn load_send(&self, operation_id: &str) -> Result<Option<SendRecord>, FeishuError> {
        if let Some(record) = self.ledger().await?.load_send(operation_id).await? {
            return Ok(Some(record));
        }
        let Some(legacy) = self.legacy().await?.filter(|state| state.sends) else {
            return Ok(None);
        };
        legacy.send_receipts().load_send(operation_id).await
    }

    /// 该操作是否已有持久记录：只读存在性，不解码整条事实、不跨后续等待保留材料。
    pub async fn send_exists(&self, operation_id: &str) -> Result<bool, FeishuError> {
        self.ledger().await?.send_exists(operation_id).await
    }

    /// 首次认领由账本 owner 在单事务内判定“首次”还是“已持久同操作”。
    pub async fn claim_send(&self, record: &SendRecord) -> Result<Option<SendRecord>, FeishuError> {
        self.ledger().await?.claim_send(record).await
    }

    /// 身份核对与 upsert 由账本 owner 放在同一事务快照内完成。
    pub async fn save_send(&self, record: &SendRecord) -> Result<(), FeishuError> {
        self.ledger().await?.save_send(record).await
    }
}

/// 按原顺序打开当前回执库：建目录、同一连接参数、连接、完整性预检、schema 迁移；任一步
/// 失败都关闭连接并保留现场。
async fn open_bot_state(
    path: &Path,
    migration_error: fn(DbErr) -> anyhow::Error,
) -> Result<SendLedger, FeishuError> {
    if let Some(parent) = path.parent() {
        tokio::fs::create_dir_all(parent).await.map_err(storage)?;
    }
    let mut options = sqlite_file_options(path, SqliteFileMode::Create, |options| {
        options
            .journal_mode(SqliteJournalMode::Wal)
            .synchronous(SqliteSynchronous::Full)
            .busy_timeout(Duration::from_secs(5))
            .foreign_keys(true)
    })
    .await
    .map_err(storage)?;
    options
        .max_connections(1)
        .min_connections(1)
        .connect_timeout(Duration::from_secs(8))
        .acquire_timeout(Duration::from_secs(8))
        .sqlx_logging(false);
    let db = Database::connect(options).await.map_err(storage)?;
    let initialized = async {
        pl_studio_storage::sqlite_file::preflight_sqlite(
            &db,
            "connector send receipt integrity check failed",
        )
        .await?;
        send_ledger::schema::migrate(&db)
            .await
            .map_err(migration_error)
    }
    .await;
    if let Err(error) = initialized {
        if let Err(cleanup) = db.close().await {
            return Err(storage(
                error.context(format!("bot ledger cleanup failed: {cleanup}")),
            ));
        }
        return Err(storage(error));
    }
    Ok(SendLedger::new(db))
}
