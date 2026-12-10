//! Runtime projection, attachment and local diagnostics for the Storage-owned History writer.

#[cfg(feature = "benchmarks")]
use anyhow::ensure;
use anyhow::{Context, Result};
use std::sync::{
    Arc,
    atomic::{AtomicU64, AtomicUsize, Ordering},
};

use crate::history::HistoryStore;
use crate::studio::StudioStore;

pub(crate) use pl_studio_storage::thread_writer::{
    HistoryChannel, HistoryStatus, PendingProjectionRetention, ProjectionRetention,
    ProjectionTransfer,
};

#[cfg(feature = "benchmarks")]
pub(crate) mod benchmark;
#[cfg(feature = "benchmarks")]
use super::calls::observation::Metric as BenchMetric;

mod projection;
pub(crate) use projection::FileDisplayFact;
mod sink;
pub(crate) use sink::{ThreadStorageBinding, ThreadStorageSink};

#[cfg(test)]
#[path = "tests/support.rs"]
pub(crate) mod storage_fault_tests;
#[cfg(test)]
#[path = "tests/tool_result.rs"]
mod tool_result_tests;
#[cfg(test)]
#[path = "tests/writer.rs"]
mod writer_tests;
