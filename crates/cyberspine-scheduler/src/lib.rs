//! In-memory scheduling for a single resident owner. The caller injects each
//! clock sample, records the events, and completes admitted runs. Admission
//! conveys no permission to perform a local action.
//!
//! All times are whole seconds on one caller-defined timeline with a fixed
//! midnight origin. Time-zone conversion and daylight saving belong outside.

#![forbid(unsafe_code)]

use std::collections::BTreeMap;
use std::num::{NonZeroU64, NonZeroUsize};

const DAY: u64 = 86_400;

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub struct JobId(pub u64);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct JobKind(pub u16);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Schedule {
    Once,
    Interval(NonZeroU64),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum MissedRun {
    /// Drop past ticks. An exact current tick still runs.
    Skip,
    /// Admit at most one run for all outstanding ticks.
    RunOnceCoalesced,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Job {
    pub id: JobId,
    pub kind: JobKind,
    pub first_due: u64,
    pub schedule: Schedule,
    pub missed: MissedRun,
    pub enabled: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct QuietHours {
    start: u64,
    end: u64,
}

impl QuietHours {
    /// Daily [start, end) in seconds since midnight. Allows midnight wrap.
    pub fn new(start: u64, end: u64) -> Option<Self> {
        (start < DAY && end < DAY && start != end).then_some(Self { start, end })
    }

    fn remaining(self, now: u64) -> Option<u64> {
        let elapsed = (now % DAY + DAY - self.start) % DAY;
        let length = (self.end + DAY - self.start) % DAY;
        (elapsed < length).then(|| length - elapsed)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Decision {
    Fired,
    Coalesced,
    SuppressedQuiet,
    SuppressedResident,
    RefusedOverlap,
    SkippedMissed,
}

/// Identifies a specific admission within this scheduler's lifetime.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Run {
    id: JobId,
    at: u64,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct AuditEvent {
    pub id: JobId,
    pub kind: JobKind,
    pub at: u64,
    pub decision: Decision,
}

impl AuditEvent {
    pub fn run(self) -> Option<Run> {
        matches!(self.decision, Decision::Fired | Decision::Coalesced).then_some(Run {
            id: self.id,
            at: self.at,
        })
    }
}

enum Deferral {
    Until(u64),
    Resident,
}

struct Entry {
    job: Job,
    // Keep the original tick while held so deferral cannot shift the cadence.
    tick: Option<u64>,
    deferred: Option<Deferral>,
    running: Option<Run>,
}

impl Entry {
    fn next_due(&self) -> Option<u64> {
        match self.deferred {
            Some(Deferral::Until(end)) => Some(end),
            Some(Deferral::Resident) => None,
            None => self.tick,
        }
    }

    fn decide(
        &mut self,
        now: u64,
        quiet: Option<QuietHours>,
        full: bool,
        hold: bool,
    ) -> Option<Decision> {
        let tick = self.tick?;
        if now < tick || matches!(self.deferred, Some(Deferral::Until(end)) if now < end) {
            return None;
        }
        if hold && matches!(self.deferred, Some(Deferral::Resident)) {
            return None;
        }
        // Advance across arbitrary gaps in constant time. Exhaust the job if
        // the next tick lies outside the representable timeline.
        let (latest, next) = match self.job.schedule {
            Schedule::Once => (tick, None),
            Schedule::Interval(period) => {
                let latest = now - (now - tick) % period;
                (latest, latest.checked_add(period.get()))
            }
        };
        let deferred = self.deferred.take().is_some();
        if !deferred && self.job.missed == MissedRun::Skip && latest < now {
            self.tick = next;
            return Some(Decision::SkippedMissed);
        }
        if hold {
            self.deferred = Some(Deferral::Resident);
            return Some(Decision::SuppressedResident);
        }
        if let Some(delay) = quiet.and_then(|window| window.remaining(now)) {
            self.deferred = now.checked_add(delay).map(Deferral::Until);
            if self.deferred.is_none() {
                self.tick = None;
            }
            return Some(Decision::SuppressedQuiet);
        }
        self.tick = next;
        if full || self.running.is_some() {
            return Some(Decision::RefusedOverlap);
        }
        if (deferred && latest > tick)
            || (!deferred && self.job.missed == MissedRun::RunOnceCoalesced && tick < now)
        {
            Some(Decision::Coalesced)
        } else {
            Some(Decision::Fired)
        }
    }
}

pub struct Scheduler {
    jobs: BTreeMap<JobId, Entry>,
    limit: NonZeroUsize,
    active: usize,
    quiet: Option<QuietHours>,
    last_poll: Option<u64>,
}

impl Scheduler {
    pub fn new(limit: NonZeroUsize, quiet: Option<QuietHours>) -> Self {
        Self {
            jobs: BTreeMap::new(),
            limit,
            active: 0,
            quiet,
            last_poll: None,
        }
    }

    /// Duplicate IDs are refused without replacing existing state.
    pub fn register(&mut self, job: Job) -> Result<(), JobId> {
        let std::collections::btree_map::Entry::Vacant(slot) = self.jobs.entry(job.id) else {
            return Err(job.id);
        };
        slot.insert(Entry {
            job,
            tick: job.enabled.then_some(job.first_due),
            deferred: None,
            running: None,
        });
        Ok(())
    }

    /// Earliest tick to evaluate, including timed deferrals. Resident holds
    /// need an explicit poll on reopening and have no wake time.
    pub fn next_due(&self) -> Option<u64> {
        let due = self.jobs.values().filter_map(Entry::next_due).min()?;
        // A newly registered overdue job cannot run before the high-water mark.
        Some(due.max(self.last_poll.unwrap_or_default()))
    }

    /// Inject one clock sample. Ignore regressions and break ties by ascending
    /// ID. Refusal consumes the due occurrence (including a one-shot). Quiet
    /// suppression instead reserves one catch-up at the first nonquiet poll,
    /// even for Skip jobs. Neither outcome occupies a concurrency slot.
    pub fn poll(&mut self, now: u64) -> Vec<AuditEvent> {
        self.poll_inner(now, false)
    }

    /// Hold eligible jobs without reserving slots. Already missed Skip
    /// occurrences still expire before admission is considered. Only the
    /// first hold per job emits an event. Call poll when admission reopens.
    pub fn hold_due(&mut self, now: u64) -> Vec<AuditEvent> {
        self.poll_inner(now, true)
    }

    fn poll_inner(&mut self, now: u64, hold: bool) -> Vec<AuditEvent> {
        if self.last_poll.is_some_and(|last| now < last) {
            return Vec::new();
        }
        self.last_poll = Some(now);
        let mut events = Vec::new();
        for entry in self.jobs.values_mut() {
            let Some(decision) =
                entry.decide(now, self.quiet, self.active >= self.limit.get(), hold)
            else {
                continue;
            };
            let event = AuditEvent {
                id: entry.job.id,
                kind: entry.job.kind,
                at: now,
                decision,
            };
            if let Some(run) = event.run() {
                entry.running = Some(run);
                self.active += 1;
            }
            events.push(event);
        }
        events
    }

    /// Duplicate or stale completions cannot release a newer run.
    pub fn finish(&mut self, run: Run) -> bool {
        let Some(entry) = self.jobs.get_mut(&run.id) else {
            return false;
        };
        if entry.running != Some(run) {
            return false;
        }
        entry.running = None;
        self.active -= 1;
        true
    }
}

#[cfg(test)]
mod tests;
