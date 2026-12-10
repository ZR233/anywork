//! Per-Thread reliable owner of independent immutable History exports.
//!
//! The original projection freezes each product event once. This queue retains the exact export
//! and candidate across admission, writing, cancellation and retry. The writer appends schema-27
//! events and bodies; it neither captures, saves nor acknowledges Current.

#[cfg(test)]
use crate::ExecutionItem;
use std::{
    collections::{BTreeMap, VecDeque},
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, AtomicUsize, Ordering},
    },
    time::Duration,
};

use any_agent::thread::{
    HistoryExport, UsageSummary,
    cold::{ColdStoreError, StorageIdleStatus, StoragePressure},
};
use anyhow::{Context, Result, ensure};

use tokio::time::Instant;

use crate::history::HistoryStore;
use crate::studio::StudioStore;
use crate::studio::storage::coordinator::{
    PendingSequenceRange, ThreadPersistenceMetrics, ThreadPersistenceReport,
};
use crate::studio::thread_projection::PreparedEffect;
use pl_studio_storage::sqlite_file::is_retryable_write;

pub(crate) mod batch;

#[cfg(feature = "benchmarks")]
pub(crate) mod benchmark;

#[cfg(feature = "benchmarks")]
use super::calls::observation::Metric as BenchMetric;

mod channel;
mod projection;
pub(crate) use projection::FileDisplayFact;
mod sink;

use channel::*;
pub(crate) use channel::{
    HistoryChannel, HistoryStatus, PendingProjectionRetention, ProjectionRetention,
    ProjectionTransfer, ReviewDeliveryRetention,
};
use pl_studio_storage::history_order::{
    ExecutionIndexBudgetFull, ExecutionOrderIndex, MAX_HISTORY_PROCESS_BYTES,
    MAX_HISTORY_THREAD_BYTES, OrderIndexState,
};
#[cfg(test)]
use pl_studio_storage::history_order::{
    ExecutionMaterialization, ExecutionOrderIndex as RuntimeOrderIndex,
};
use sink::*;
pub(crate) use sink::{ThreadStorageBinding, ThreadStorageSink};

#[cfg(test)]
#[path = "tests/batch_window.rs"]
mod batch_window_tests;
#[cfg(test)]
#[path = "tests/order_index.rs"]
mod execution_index_tests;
#[cfg(test)]
#[path = "tests/support.rs"]
pub(crate) mod storage_fault_tests;
#[cfg(test)]
#[path = "tests/tool_result.rs"]
mod tool_result_tests;
#[cfg(test)]
#[path = "tests/watchdog.rs"]
mod watchdog_tests;
#[cfg(test)]
#[path = "tests/writer.rs"]
mod writer_tests;
