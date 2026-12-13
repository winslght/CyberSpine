use super::LIVE_MS;
use crate::resident::Clock;
use cyberspine_sensing::activity::{
    ActivityState, DailyFocusSummary, DurationBucket, InterruptionBucket,
};

const MINUTE_MS: u64 = 60_000;
const SESSION_BREAK_MS: u64 = 5 * MINUTE_MS;

#[derive(Default)]
pub(super) struct DailyFocus {
    day_boundary_offset_minutes: i16,
    day: Option<i64>,
    observed: bool,
    previous: Option<(i64, i64, ActivityState)>,
    total_ms: u64,
    longest_ms: u64,
    stretch_ms: u64,
    break_ms: Option<u64>,
    interruptions: u8,
    has_gap: bool,
}

impl DailyFocus {
    pub(super) fn with_day_boundary_offset(offset_minutes_east: i16) -> Self {
        Self {
            day_boundary_offset_minutes: offset_minutes_east,
            ..Self::default()
        }
    }

    fn local_day(&self, clock: Clock) -> Option<i64> {
        // Keep invalid clock samples unavailable. The configured offset selects the day.
        clock.valid_offset().then(|| {
            (clock.unix_ms.div_euclid(60_000) + i64::from(self.day_boundary_offset_minutes))
                .div_euclid(1440)
        })
    }

    pub(super) fn observe(&mut self, clock: Clock, tick: i64, state: ActivityState) {
        let day = self.local_day(clock);
        if day.is_none() {
            self.interrupt();
            return;
        }
        if self.day != day {
            *self = Self {
                day,
                ..Self::with_day_boundary_offset(self.day_boundary_offset_minutes)
            };
        }
        if state == ActivityState::Unknown {
            self.interrupt();
            return;
        }
        if let Some((previous_wall, previous_tick, previous_state)) = self.previous {
            let wall_elapsed = clock.unix_ms.saturating_sub(previous_wall);
            let tick_elapsed = tick.saturating_sub(previous_tick);
            if (0..LIVE_MS).contains(&wall_elapsed) && (0..LIVE_MS).contains(&tick_elapsed) {
                self.credit(previous_state, wall_elapsed.min(tick_elapsed) as u64);
            } else {
                self.interrupt();
            }
        }
        self.observed = true;
        self.previous = Some((clock.unix_ms, tick, state));
    }

    pub(super) fn interrupt(&mut self) {
        self.has_gap |= self.observed;
        self.previous = None;
        self.stretch_ms = 0;
        self.break_ms = None;
    }

    pub(super) fn summary(&self, clock: Clock) -> DailyFocusSummary {
        if !self.observed || self.day != self.local_day(clock) {
            return DailyFocusSummary::NoData;
        }
        DailyFocusSummary::Summarized {
            total_focus: duration_bucket(self.total_ms),
            longest_stretch: duration_bucket(self.longest_ms),
            interruptions: match self.interruptions {
                0 => InterruptionBucket::None,
                1..=3 => InterruptionBucket::Few,
                _ => InterruptionBucket::Many,
            },
            has_unknown_gaps: self.has_gap
                || self.previous.is_some_and(|(wall, _, _)| {
                    !(0..LIVE_MS).contains(&clock.unix_ms.saturating_sub(wall))
                }),
        }
    }

    fn credit(&mut self, state: ActivityState, elapsed: u64) {
        if elapsed == 0 {
            return;
        }
        match state {
            ActivityState::Active => {
                if self
                    .break_ms
                    .take()
                    .is_some_and(|gap| gap < SESSION_BREAK_MS)
                {
                    self.interruptions = (self.interruptions + 1).min(4);
                }
                self.total_ms = self.total_ms.saturating_add(elapsed);
                self.stretch_ms = self.stretch_ms.saturating_add(elapsed);
                self.longest_ms = self.longest_ms.max(self.stretch_ms);
            }
            ActivityState::Idle | ActivityState::Locked => {
                if std::mem::take(&mut self.stretch_ms) > 0 {
                    self.break_ms = Some(0);
                }
                if let Some(gap) = &mut self.break_ms {
                    *gap = gap.saturating_add(elapsed);
                }
            }
            ActivityState::Unknown => {}
        }
    }
}

fn duration_bucket(duration_ms: u64) -> Option<DurationBucket> {
    const THIRTY_MINUTES_MS: u64 = 30 * MINUTE_MS;
    // Use the sensing duration boundaries. Its millisecond constructor is private.
    match duration_ms {
        0 => None,
        1..MINUTE_MS => Some(DurationBucket::UnderMinute),
        MINUTE_MS..SESSION_BREAK_MS => Some(DurationBucket::OneToFiveMinutes),
        SESSION_BREAK_MS..THIRTY_MINUTES_MS => Some(DurationBucket::FiveToThirtyMinutes),
        _ => Some(DurationBucket::ThirtyMinutesOrMore),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn negative_day_boundary_offset_uses_the_previous_calendar_day() {
        let focus = DailyFocus::with_day_boundary_offset(-330);
        let at = |unix_ms| Clock {
            unix_ms,
            offset_minutes_east: 0,
        };
        let midnight = 330 * 60_000;
        assert_eq!(focus.local_day(at(midnight - 1)), Some(-1));
        assert_eq!(focus.local_day(at(midnight)), Some(0));
        assert_eq!(focus.local_day(at(midnight - 86_400_000)), Some(-1));
    }
}
