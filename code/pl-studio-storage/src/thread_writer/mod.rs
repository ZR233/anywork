//! Per-Thread reliable owner of immutable History exports.
//!
//! Core admission, prepared projection handoff, SQLite commit and durable acknowledgement
//! are separate fences on a single queue. Current has an independent writer.

use std::{
    collections::{BTreeMap, VecDeque},
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};

use any_agent::thread::{
    HistoryExport,
    cold::ColdStoreError,
    history_sink::{StorageFaultReport, StorageSignal, ThreadPersistenceLink},
};
use anyhow::{Context, Result, ensure};
use tokio::time::Instant;

use crate::coordinator::{PendingSequenceRange, ThreadPersistenceMetrics, ThreadPersistenceReport};
use crate::history::HistoryStore;
use crate::sqlite_file::is_retryable_write;
use pl_studio_protocol::HistoryFault;

mod batch;
mod channel;
pub mod delivery;
pub mod order;
mod prepared;
pub mod resources;
mod sink;
mod terminal;
pub mod tool_task;

pub use batch::events::store_json;
use channel::*;
pub use channel::{
    HistoryChannel, HistoryStatus, HistoryTargetWrongOwner, HistoryWriteTarget,
    ReviewDeliveryRetention, ToolEventObserver,
};
pub use prepared::{MeasuredJson, PreparedHistoryFacts, RetainedResourceFact, ReviewDeliveryFact};
use sink::*;
pub use sink::{
    AdmissionObserver, HistoryWriteReceipt, NativeHistoryProjection, ThreadStorageSink,
};
pub use terminal::{
    TerminalBudgetBlocked, TerminalIntegrityError, TerminalMaterialRetention, finish_material_bytes,
};
