//! In-memory accounting for a trusted host's fixed grant cohort.
//! A permit reserves capacity only. The host must still check current manifest
//! admission and complete every permit, including crashes. See docs/containment.md.
use super::{Grants, Manifest, Sensitivity};
use std::{collections::BTreeMap, sync::Arc};

pub const WINDOW_MS: u64 = 1_000;
pub const BURST: u32 = 8;
pub const MAX_IN_FLIGHT: usize = 2;
pub const RATE_STRIKES: u32 = 3;
pub const FAILURE_LIMIT: u32 = 3;
pub const COOLDOWN_MS: u64 = 2_000;
pub const MAX_COOLDOWN_MS: u64 = 32_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refusal {
    UnknownIdentity,
    ClockRollback,
    RateLimited,
    Busy,
    CircuitOpen,
    InvalidCompletion,
}

impl Refusal {
    pub const fn floor(self) -> Sensitivity {
        Sensitivity::Restricted
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    Success,
    Error,
    Crash,
}

/// Host-only handle. Pointer equality binds it to one live reservation, even
/// across runtime replacements. Never expose handles to extensions.
#[must_use]
pub struct Permit {
    slot: usize,
    token: Arc<()>,
}

impl Permit {
    pub const fn floor(&self) -> Sensitivity {
        Sensitivity::Restricted
    }
}

#[derive(Default, Debug, Clone, Copy, PartialEq, Eq)]
pub struct Counters {
    pub admitted: u64,
    pub refused: u64,
    pub failures: u64,
    pub in_flight: usize,
}

#[derive(Default)]
enum Circuit {
    #[default]
    Closed,
    Open {
        since: u64,
    },
    Probing,
}

#[derive(Default)]
struct State {
    active: Vec<Arc<()>>,
    window_start: u64,
    attempts: u32,
    consecutive: u32,
    circuit: Circuit,
    cooldown: u64,
    totals: Counters,
}

impl State {
    fn trip(&mut self, now: u64) {
        self.cooldown = match self.circuit {
            Circuit::Probing => self.cooldown.saturating_mul(2).min(MAX_COOLDOWN_MS),
            _ => COOLDOWN_MS,
        };
        self.circuit = Circuit::Open { since: now };
    }

    fn check(&mut self, now: u64) -> Result<(), Refusal> {
        match self.circuit {
            Circuit::Probing => return Err(Refusal::CircuitOpen),
            Circuit::Open { since } => {
                // Drain earlier work so only the probe can decide recovery.
                if now - since < self.cooldown || !self.active.is_empty() {
                    return Err(Refusal::CircuitOpen);
                }
                self.circuit = Circuit::Probing;
            }
            Circuit::Closed => {}
        }

        if now - self.window_start >= WINDOW_MS {
            self.window_start = now;
            self.attempts = 0;
        }
        // Charge busy attempts too, so a full pool cannot mask spam.
        self.attempts = self.attempts.saturating_add(1);
        if self.attempts > BURST {
            if self.attempts - BURST >= RATE_STRIKES {
                self.trip(now);
            }
            return Err(Refusal::RateLimited);
        }
        if self.active.len() >= MAX_IN_FLIGHT {
            return Err(Refusal::Busy);
        }
        Ok(())
    }

    fn finish(&mut self, now: u64, outcome: Outcome) {
        if outcome != Outcome::Success {
            self.totals.failures = self.totals.failures.saturating_add(1);
        }
        if matches!(self.circuit, Circuit::Open { .. }) {
            return;
        }
        if outcome == Outcome::Success {
            self.consecutive = 0;
            self.circuit = Circuit::Closed;
        } else {
            self.consecutive = self.consecutive.saturating_add(1);
            if matches!(self.circuit, Circuit::Probing) || self.consecutive >= FAILURE_LIMIT {
                self.trip(now);
            }
        }
    }
}

/// Inject a trusted monotonic millisecond clock. Serialize calls at the host.
pub struct Containment<C> {
    clock: C,
    last: u64,
    slots: BTreeMap<[u8; 32], usize>,
    states: Vec<State>,
}

impl<C: FnMut() -> u64> Containment<C> {
    pub fn new(grants: &Grants<'_>, clock: C) -> Self {
        let mut principals = BTreeMap::new();
        let mut slots = BTreeMap::new();
        for grant in grants.0 {
            let next = principals.len();
            let slot = *principals.entry(grant.principal).or_insert(next);
            slots.insert(grant.digest, slot);
        }
        Self {
            clock,
            last: 0,
            slots,
            states: (0..principals.len()).map(|_| State::default()).collect(),
        }
    }

    fn tick(&mut self) -> Result<u64, Refusal> {
        let now = (self.clock)();
        if now < self.last {
            return Err(Refusal::ClockRollback);
        }
        self.last = now;
        Ok(now)
    }

    fn slot(&self, grant: &Manifest<'_>) -> Result<usize, Refusal> {
        self.slots
            .get(&grant.digest)
            .copied()
            .ok_or(Refusal::UnknownIdentity)
    }

    pub fn begin(&mut self, grant: &Manifest<'_>) -> Result<Permit, Refusal> {
        let slot = self.slot(grant)?;
        let time = self.tick();
        let state = &mut self.states[slot];
        if let Err(reason) = time.and_then(|now| state.check(now)) {
            state.totals.refused = state.totals.refused.saturating_add(1);
            return Err(reason);
        }
        let token = Arc::new(());
        state.active.push(token.clone());
        state.totals.admitted = state.totals.admitted.saturating_add(1);
        Ok(Permit { slot, token })
    }

    /// Rollback consumes the reservation and trips the breaker at the last
    /// trusted time. A retry with the same permit is an invalid completion.
    pub fn complete(&mut self, permit: &Permit, outcome: Outcome) -> Result<(), Refusal> {
        let index = self
            .states
            .get(permit.slot)
            .and_then(|s| s.active.iter().position(|t| Arc::ptr_eq(t, &permit.token)))
            .ok_or(Refusal::InvalidCompletion)?;
        let time = self.tick();
        let state = &mut self.states[permit.slot];
        state.active.swap_remove(index);
        match time {
            Ok(now) => state.finish(now, outcome),
            Err(reason) => {
                if !matches!(state.circuit, Circuit::Open { .. }) {
                    state.trip(self.last);
                }
                return Err(reason);
            }
        }
        Ok(())
    }

    pub fn counters(&self, grant: &Manifest<'_>) -> Result<Counters, Refusal> {
        let state = &self.states[self.slot(grant)?];
        Ok(Counters {
            in_flight: state.active.len(),
            ..state.totals
        })
    }
}

#[cfg(test)]
mod tests;
