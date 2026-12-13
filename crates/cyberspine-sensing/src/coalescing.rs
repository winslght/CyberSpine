//! Bounded trailing-edge coalescing. Callers supply clock readings in milliseconds.
//! See docs/sensing-coalescing.md for ordering, loss and retention semantics.

use crate::measurement::{EventCounts, Outcome};
use cyberspine_core::{Fact, TimestampMs};
use serde_json::Value;
use std::collections::VecDeque;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CoalesceError {
    InvalidConfig,
    InvalidFact,
    FactTooLarge,
    ClockRegressed,
}

#[derive(Debug, PartialEq)]
pub struct Emission {
    pub fact: Fact,
    /// Earlier samples superseded in this key's window.
    pub suppressed: u64,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Counts {
    pub suppressed: u64,
    pub evictions: u64,
    pub pending_dropped: u64,
    pub queue_dropped: u64,
}

struct Entry {
    latest: Fact,
    // None means the last state was already queued.
    pending: Option<Pending>,
}

#[derive(Default)]
struct Pending {
    previous: Option<Fact>,
    suppressed: u64,
}

pub struct Coalescer {
    window_ms: i64,
    max_keys: usize,
    max_queue: usize,
    now: Option<TimestampMs>,
    // Oldest touch first. Even equal-time touches have a total order.
    entries: VecDeque<Entry>,
    ready: VecDeque<Emission>,
    events: EventCounts,
    evictions: u64,
}

impl Coalescer {
    pub fn new(window_ms: i64, max_keys: usize, max_queue: usize) -> Result<Self, CoalesceError> {
        if window_ms <= 0 || !(1..=4096).contains(&max_keys) || !(1..=4096).contains(&max_queue) {
            return Err(CoalesceError::InvalidConfig);
        }
        Ok(Self {
            window_ms,
            max_keys,
            max_queue,
            now: None,
            entries: VecDeque::new(),
            ready: VecDeque::new(),
            events: EventCounts::default(),
            evictions: 0,
        })
    }

    /// Accept a borrowed sample. Rejected inputs leave the clock and buffers intact.
    pub fn push(&mut self, now: TimestampMs, fact: &Fact) -> Result<(), CoalesceError> {
        check_size(fact)?;
        fact.validate().map_err(|_| CoalesceError::InvalidFact)?;
        self.advance(now)?;

        let index = self
            .entries
            .iter()
            .position(|entry| entry.latest.source == fact.source && entry.latest.kind == fact.kind);
        let mut pending = Pending::default();
        if let Some(old) = index.and_then(|i| self.entries.remove(i)) {
            if let Some(mut active) = old.pending {
                self.events.record(Outcome::Replaced);
                active.suppressed = active.suppressed.saturating_add(1);
                pending = active;
            } else {
                pending.previous = Some(old.latest);
            }
        } else if self.entries.len() == self.max_keys {
            self.evictions = self.evictions.saturating_add(1);
            if self
                .entries
                .pop_front()
                .is_some_and(|e| e.pending.is_some())
            {
                self.events.record(Outcome::PendingEvicted);
            }
        }
        self.entries.push_back(Entry {
            latest: fact.clone(),
            pending: Some(pending),
        });
        Ok(())
    }

    /// Close elapsed windows even when no new samples arrive.
    pub fn advance(&mut self, now: TimestampMs) -> Result<(), CoalesceError> {
        if let Some(previous) = self.now {
            if now < previous {
                return Err(CoalesceError::ClockRegressed);
            }
            if now.div_euclid(self.window_ms) != previous.div_euclid(self.window_ms) {
                self.close_window();
            }
        }
        self.now = Some(now);
        Ok(())
    }

    fn close_window(&mut self) {
        self.entries.retain_mut(|entry| {
            let Some(pending) = entry.pending.take() else {
                return true;
            };
            if pending
                .previous
                .as_ref()
                .is_some_and(|prev| same_state(prev, &entry.latest))
            {
                self.events.record(Outcome::Unchanged);
                return true;
            }
            if self.ready.len() == self.max_queue {
                self.events.record(Outcome::QueueFull);
                // Forget the undelivered state so a retry can reach the consumer.
                return false;
            }
            self.events.record(Outcome::Emitted);
            self.ready.push_back(Emission {
                fact: entry.latest.clone(),
                suppressed: pending.suppressed,
            });
            true
        });
    }

    pub fn pop(&mut self) -> Option<Emission> {
        self.ready.pop_front()
    }

    /// Forget retained samples and their comparison state at a collection gap.
    pub(crate) fn clear_samples(&mut self) {
        self.entries.clear();
        self.ready.clear();
    }

    pub fn counts(&self) -> Counts {
        Counts {
            suppressed: self.events.coalesced(),
            evictions: self.evictions,
            pending_dropped: self.events.pending_evicted,
            queue_dropped: self.events.queue_full,
        }
    }

    /// Cumulative terminal outcomes across all keys in this instance.
    /// Use a dedicated instance per collector for per-source snapshots.
    pub fn event_counts(&self) -> EventCounts {
        self.events
    }
}

fn same_state(a: &Fact, b: &Fact) -> bool {
    a.availability == b.availability
        && a.privacy == b.privacy
        && a.dedupe_key == b.dedupe_key
        && a.payload == b.payload
}

// Bound retained variable-size data and recursion before cloning or comparing JSON.
fn check_size(fact: &Fact) -> Result<(), CoalesceError> {
    let mut budget = 16_384usize;
    for field in [&fact.id, &fact.source, &fact.kind]
        .into_iter()
        .chain(&fact.dedupe_key)
    {
        charge(&mut budget, field.len())?;
    }
    check_value(&fact.payload, 0, &mut budget)
}

fn charge(budget: &mut usize, cost: usize) -> Result<(), CoalesceError> {
    *budget = budget
        .checked_sub(cost)
        .ok_or(CoalesceError::FactTooLarge)?;
    Ok(())
}

fn check_value(value: &Value, depth: usize, budget: &mut usize) -> Result<(), CoalesceError> {
    if depth > 32 {
        return Err(CoalesceError::FactTooLarge);
    }
    charge(budget, 32)?;
    match value {
        Value::String(s) => charge(budget, s.len())?,
        Value::Array(items) => {
            for item in items {
                check_value(item, depth + 1, budget)?;
            }
        }
        Value::Object(fields) => {
            for (key, item) in fields {
                charge(budget, key.len())?;
                check_value(item, depth + 1, budget)?;
            }
        }
        _ => {}
    }
    Ok(())
}

#[cfg(test)]
mod tests;
