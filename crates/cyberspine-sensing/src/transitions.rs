//! Debounced power and network changes from caller-supplied observations.

use cyberspine_core::TimestampMs;

/// A changed state needs matching observations at least one second apart.
/// This filters brief flaps while keeping sustained changes timely.
pub const TRANSITION_DEBOUNCE_MS: i64 = 1_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PowerState {
    Ac,
    Battery,
    Unknown,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NetworkState {
    Connected,
    Disconnected,
    Unknown,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TransitionEpisode<State> {
    pub from: State,
    pub to: State,
    /// Timestamp of the observation that confirmed the change.
    pub confirmed_at_ms: TimestampMs,
}

/// Tracks power and network independently with fixed memory.
///
/// The first known observation sets a silent baseline for each signal. An
/// unknown observation cancels a pending change and preserves the baseline.
/// Returning to the baseline also cancels a pending change. Otherwise the
/// change is emitted once, on a matching observation at or after the debounce
/// interval. These episodes describe confirmed changes between observed states.
///
/// Supply timestamps from a monotonic millisecond clock. Observations older
/// than the last observation of the same signal are ignored.
#[derive(Default)]
pub struct TransitionDetector {
    power: Debouncer<PowerState>,
    network: Debouncer<NetworkState>,
}

impl TransitionDetector {
    pub fn observe_power(
        &mut self,
        at_ms: TimestampMs,
        state: PowerState,
    ) -> Option<TransitionEpisode<PowerState>> {
        self.power
            .observe(at_ms, (state != PowerState::Unknown).then_some(state))
    }

    pub fn observe_network(
        &mut self,
        at_ms: TimestampMs,
        state: NetworkState,
    ) -> Option<TransitionEpisode<NetworkState>> {
        self.network
            .observe(at_ms, (state != NetworkState::Unknown).then_some(state))
    }
}

struct Debouncer<State> {
    last_observed_at_ms: Option<TimestampMs>,
    baseline: Option<State>,
    pending: Option<(State, TimestampMs)>,
}

impl<State> Default for Debouncer<State> {
    fn default() -> Self {
        Self {
            last_observed_at_ms: None,
            baseline: None,
            pending: None,
        }
    }
}

impl<State: Copy + Eq> Debouncer<State> {
    fn observe(
        &mut self,
        at_ms: TimestampMs,
        state: Option<State>,
    ) -> Option<TransitionEpisode<State>> {
        if self.last_observed_at_ms.is_some_and(|last| at_ms < last) {
            return None;
        }
        self.last_observed_at_ms = Some(at_ms);

        let Some(state) = state else {
            self.pending = None;
            return None;
        };
        let baseline = *self.baseline.get_or_insert(state);
        if state == baseline {
            self.pending = None;
            return None;
        }

        match self.pending {
            Some((candidate, since_ms)) if state == candidate => {
                if at_ms.saturating_sub(since_ms) < TRANSITION_DEBOUNCE_MS {
                    return None;
                }
            }
            _ => {
                self.pending = Some((state, at_ms));
                return None;
            }
        }
        self.baseline = Some(state);
        self.pending = None;
        Some(TransitionEpisode {
            from: baseline,
            to: state,
            confirmed_at_ms: at_ms,
        })
    }
}

#[cfg(test)]
mod tests;
