//! Runtime projection, attachment and local diagnostics for the Storage-owned History writer.

#[cfg(feature = "benchmarks")]
use anyhow::ensure;
use anyhow::{Context, Result};
use std::sync::{Arc, atomic::AtomicU64};

#[cfg(test)]
use std::sync::atomic::Ordering;

use crate::history::HistoryStore;
use crate::studio::StudioStore;

pub(crate) use pl_studio_storage::thread_writer::HistoryChannel;
#[cfg(test)]
use pl_studio_storage::thread_writer::ProjectionTransfer;
#[cfg(any(test, feature = "benchmarks"))]
use pl_studio_storage::thread_writer::{PendingProjectionRetention, ProjectionRetention};

#[cfg(feature = "benchmarks")]
pub(crate) mod benchmark;

pub(crate) use pl_studio_session::native_delivery::FileDisplayFact;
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
