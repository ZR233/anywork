//! Owner-side commit wakes for the statistics projections.
//!
//! The statistics owner wakes observers through the injected shared `pl-bus` after a commit or
//! an admission instead of polling. A wake is a coalescible signal of one domain: it carries no
//! facts, so a subscriber registers first and then reads the authoritative material of its own
//! domain. A wake that arrives while a read is in flight stays unread and produces one more read.
//!
//! `StatisticsWakeBus` never closes the shared `pl_bus::Bus`; the owning runtime closes it once
//! all projections and execution owners have shut down.

use pl_bus::{Bus, BusClosed, Signal, Subscription};

/// Domain a wake belongs to.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum StatisticsWakeScope {
    /// Committed ledger material or status changed; the owning projection adopts it.
    Committed,
    /// The published global model-performance/statistics material changed; readers re-read.
    GlobalFeed,
}

pl_bus::channel_family!(STATISTICS_WAKE: StatisticsWakeScope => (), Signal);

/// The statistics owner's wake handle over the shared [`pl_bus::Bus`].
#[derive(Clone)]
pub(crate) struct StatisticsWakeBus {
    bus: Bus,
}

impl StatisticsWakeBus {
    pub(crate) fn new(bus: Bus) -> Self {
        Self { bus }
    }

    /// Registers a receiver before the caller reads its baseline.
    pub(crate) fn subscribe(
        &self,
        scope: StatisticsWakeScope,
    ) -> Result<Subscription<(), Signal>, BusClosed> {
        self.bus.subscribe(STATISTICS_WAKE.at(scope))
    }

    /// Wakes every receiver of the domain; coalescible and fact-free.
    pub(crate) fn notify(&self, scope: StatisticsWakeScope) {
        // A closed bus has already woken its receivers; a wake is never a fact.
        let _ = self.bus.notify(STATISTICS_WAKE.at(scope));
    }
}
