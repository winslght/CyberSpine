//! Fixed session slots assigned by the caller, never by fact content.
//! See docs/sensing-measurement.md for boundaries and session lifecycle.

use serde::Serialize;
use std::time::Duration;

pub const SOURCE_CAP: usize = 32;
/// Exclusive upper bounds. The last bucket has no upper bound.
pub const POLL_LIMITS_US: [u64; 5] = [100, 500, 1_000, 5_000, 10_000];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    Emitted,
    Replaced,
    Unchanged,
    PendingEvicted,
    QueueFull,
}

/// Only terminal outcomes are counted. Each event belongs to exactly one counter.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
pub struct EventCounts {
    pub emitted: u64,
    pub replaced: u64,
    pub unchanged: u64,
    pub pending_evicted: u64,
    pub queue_full: u64,
}

impl EventCounts {
    pub fn record(&mut self, outcome: Outcome) {
        let count = match outcome {
            Outcome::Emitted => &mut self.emitted,
            Outcome::Replaced => &mut self.replaced,
            Outcome::Unchanged => &mut self.unchanged,
            Outcome::PendingEvicted => &mut self.pending_evicted,
            Outcome::QueueFull => &mut self.queue_full,
        };
        *count = count.saturating_add(1);
    }

    pub fn coalesced(&self) -> u64 {
        self.replaced.saturating_add(self.unchanged)
    }

    pub fn dropped(&self) -> u64 {
        self.pending_evicted.saturating_add(self.queue_full)
    }

    pub fn seen(&self) -> u64 {
        self.emitted
            .saturating_add(self.coalesced())
            .saturating_add(self.dropped())
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
pub struct SourceSummary {
    pub events: EventCounts,
    pub poll_buckets: [u64; POLL_LIMITS_US.len() + 1],
    /// Sum in nanoseconds, including the open-ended bucket.
    pub poll_ns: u64,
}

impl SourceSummary {
    pub fn record_poll(&mut self, duration: Duration) {
        let bucket =
            POLL_LIMITS_US.partition_point(|&limit| duration >= Duration::from_micros(limit));
        self.poll_buckets[bucket] = self.poll_buckets[bucket].saturating_add(1);
        self.poll_ns = self
            .poll_ns
            .saturating_add(u64::try_from(duration.as_nanos()).unwrap_or(u64::MAX));
    }
}

#[derive(Default)]
pub struct MeasurementLedger {
    slots: [Option<SourceSummary>; SOURCE_CAP],
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SourceLimit;

impl MeasurementLedger {
    /// Starts empty. Enabling an active slot preserves its counts.
    /// Disabling erases the slot, even if it was previously measured.
    pub fn set_enabled(&mut self, slot: usize, enabled: bool) -> Result<(), SourceLimit> {
        let entry = self.slots.get_mut(slot).ok_or(SourceLimit)?;
        if enabled {
            entry.get_or_insert_default();
        } else {
            *entry = None;
        }
        Ok(())
    }

    /// Disabled and out-of-range slots cannot accept measurements.
    pub fn source_mut(&mut self, slot: usize) -> Option<&mut SourceSummary> {
        self.slots.get_mut(slot)?.as_mut()
    }

    /// Fixed order, with identical zero rows for disabled and unused slots.
    pub fn summary(&self) -> [SourceSummary; SOURCE_CAP] {
        self.slots.map(Option::unwrap_or_default)
    }
}

#[cfg(test)]
mod tests;
