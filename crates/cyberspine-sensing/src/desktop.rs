//! Change-only foreground and idle facts for a caller-owned desktop poll loop.

use crate::coalescing::{CoalesceError, Coalescer};
use cyberspine_core::{Availability, Fact, PrivacyLevel, TimestampMs};
use serde_json::{Value, json};

#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub use windows::{ForegroundWindow, WindowsPollSource, session_locked};

/// The coarse lock state of the calling Windows session.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SessionLock {
    Locked,
    Unlocked,
    Unknown,
}

/// Poll the existing lock collector once after the resident checks opt-in.
/// Unusable Windows readings and platforms without a collector return `Unknown`.
pub fn poll_session_lock() -> SessionLock {
    #[cfg(windows)]
    let locked = session_locked();
    #[cfg(not(windows))]
    let locked = None;

    match locked {
        Some(true) => SessionLock::Locked,
        Some(false) => SessionLock::Unlocked,
        None => SessionLock::Unknown,
    }
}

/// Time since the calling session last received input, rounded to a fixed band.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum IdleBucket {
    Active,
    OneToFiveMinutes,
    FiveToThirtyMinutes,
    ThirtyMinutesOrMore,
    Unknown,
}

impl IdleBucket {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Active => "active",
            Self::OneToFiveMinutes => "1-5m",
            Self::FiveToThirtyMinutes => "5-30m",
            Self::ThirtyMinutesOrMore => "30m+",
            Self::Unknown => "unknown",
        }
    }

    #[cfg(any(windows, test))]
    fn from_seconds(seconds: u32) -> Self {
        match seconds {
            0..=59 => Self::Active,
            60..=299 => Self::OneToFiveMinutes,
            300..=1_799 => Self::FiveToThirtyMinutes,
            _ => Self::ThirtyMinutesOrMore,
        }
    }
}

/// Poll once after the resident checks opt-in. Failed and unsupported polls
/// return `Unknown`. No input content or exact elapsed time is returned.
pub fn poll_idle() -> IdleBucket {
    #[cfg(windows)]
    {
        windows::idle_seconds().map_or(IdleBucket::Unknown, IdleBucket::from_seconds)
    }
    #[cfg(not(windows))]
    {
        IdleBucket::Unknown
    }
}

#[cfg(any(windows, test))]
fn elapsed_idle_seconds(now: u32, last_input: u32) -> Result<u32, PollUnavailable> {
    let elapsed_ms = now.wrapping_sub(last_input);
    // Reject future ticks and ambiguous intervals beyond half the 32-bit cycle.
    if elapsed_ms > i32::MAX as u32 {
        return Err(PollUnavailable::TemporarilyUnavailable);
    }
    Ok(elapsed_ms / 1_000)
}

const MAX_APP_BYTES: usize = 128;
pub const FOREGROUND_APP: &str = "foreground_app";
pub const IDLE_STATE: &str = "idle_state";
pub const FOREGROUND_SOURCE: &str = "win.foreground_app";
pub const IDLE_SOURCE: &str = "win.idle_state";

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PollUnavailable {
    TemporarilyUnavailable,
    Unavailable,
}

impl From<PollUnavailable> for Availability {
    fn from(error: PollUnavailable) -> Self {
        match error {
            PollUnavailable::TemporarilyUnavailable => Self::TemporarilyUnavailable,
            PollUnavailable::Unavailable => Self::Unavailable,
        }
    }
}

/// Supplies local samples on request. Calls must be independent and synchronous.
pub trait PollSource {
    /// Return the foreground process image basename.
    fn foreground_app(&mut self) -> Result<String, PollUnavailable>;
    /// Return elapsed whole seconds since input in the caller's session.
    fn idle_seconds(&mut self) -> Result<u32, PollUnavailable>;
}

impl<S: PollSource + ?Sized> PollSource for Box<S> {
    fn foreground_app(&mut self) -> Result<String, PollUnavailable> {
        (**self).foreground_app()
    }

    fn idle_seconds(&mut self) -> Result<u32, PollUnavailable> {
        (**self).idle_seconds()
    }
}

/// Per-poll permission to call each sampler. Both capabilities start off.
#[derive(Clone, Copy, Debug, Default)]
pub struct PollSelection {
    pub foreground: bool,
    pub idle: bool,
}

pub struct DesktopAdapter<S> {
    source: S,
    foreground: Coalescer,
    last_foreground_availability: Option<Availability>,
    foreground_sample: Option<String>,
    last_idle: Option<Result<IdleState, PollUnavailable>>,
    idle_after_seconds: u32,
    away_after_seconds: u32,
    last_poll_ms: Option<TimestampMs>,
    poll_sequence: u64,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum IdleState {
    Active,
    Idle,
    Away,
}

impl IdleState {
    fn as_str(self) -> &'static str {
        match self {
            Self::Active => "active",
            Self::Idle => "idle",
            Self::Away => "away",
        }
    }
}

impl<S: PollSource> DesktopAdapter<S> {
    /// Thresholds are inclusive and must satisfy `0 < idle < away`.
    pub fn new(
        source: S,
        foreground_window_ms: i64,
        idle_after_seconds: u32,
        away_after_seconds: u32,
    ) -> Result<Self, CoalesceError> {
        if idle_after_seconds == 0 || idle_after_seconds >= away_after_seconds {
            return Err(CoalesceError::InvalidConfig);
        }
        Ok(Self {
            source,
            foreground: Coalescer::new(foreground_window_ms, 1, 1)?,
            last_foreground_availability: None,
            foreground_sample: None,
            last_idle: None,
            idle_after_seconds,
            away_after_seconds,
            last_poll_ms: None,
            poll_sequence: 0,
        })
    }

    /// Supply a nondecreasing monotonic clock for coalescing and a Unix
    /// timestamp for facts. Facts record transitions, so silence has no
    /// freshness meaning. Clear comparison state at collection gaps.
    pub fn poll(
        &mut self,
        monotonic_ms: TimestampMs,
        observed_at_ms: TimestampMs,
        enabled: PollSelection,
    ) -> Result<Vec<Fact>, CoalesceError> {
        if self.last_poll_ms.is_some_and(|last| monotonic_ms < last) {
            return Err(CoalesceError::ClockRegressed);
        }
        self.last_poll_ms = Some(monotonic_ms);
        self.poll_sequence = self.poll_sequence.saturating_add(1);
        let mut facts = Vec::new();
        self.clear_unselected(enabled);

        if enabled.foreground
            && let Some(fact) = self.poll_foreground(monotonic_ms, observed_at_ms)?
        {
            facts.push(fact);
        }

        if enabled.idle
            && let Some(fact) = self.poll_idle(observed_at_ms)
        {
            facts.push(fact);
        }
        Ok(facts)
    }

    /// Forget samples for capabilities outside `retained` without polling.
    pub fn clear_unselected(&mut self, retained: PollSelection) {
        if !retained.foreground {
            self.foreground.clear_samples();
            self.last_foreground_availability = None;
            self.foreground_sample = None;
        }
        if !retained.idle {
            self.last_idle = None;
        }
    }

    /// The sanitized basename from the latest selected sample, including
    /// unchanged samples that did not emit a transition.
    pub fn foreground_sample(&self) -> Option<&str> {
        self.foreground_sample.as_deref()
    }

    fn poll_foreground(
        &mut self,
        monotonic_ms: TimestampMs,
        observed_at_ms: TimestampMs,
    ) -> Result<Option<Fact>, CoalesceError> {
        let app = self
            .source
            .foreground_app()
            .and_then(|app| sanitize_app(&app).ok_or(PollUnavailable::TemporarilyUnavailable));
        self.foreground_sample = app.as_ref().ok().cloned();
        let app = match app {
            Ok(app) => app,
            Err(error) => {
                // A failed sample invalidates even a pending observation from
                // an earlier window. Publish each availability change once.
                self.foreground.clear_samples();
                let availability = error.into();
                let previous = self.last_foreground_availability.replace(availability);
                return Ok((previous != Some(availability))
                    .then(|| self.fact(FOREGROUND_APP, observed_at_ms, availability, json!({}))));
            }
        };

        let fact = self.fact(
            FOREGROUND_APP,
            observed_at_ms,
            Availability::Observed,
            json!({"app": app}),
        );
        self.foreground.push(monotonic_ms, &fact)?;
        Ok(self.foreground.pop().map(|emission| {
            self.last_foreground_availability = Some(Availability::Observed);
            emission.fact
        }))
    }

    fn poll_idle(&mut self, observed_at_ms: TimestampMs) -> Option<Fact> {
        let state = self.source.idle_seconds().map(|seconds| {
            if seconds >= self.away_after_seconds {
                IdleState::Away
            } else if seconds >= self.idle_after_seconds {
                IdleState::Idle
            } else {
                IdleState::Active
            }
        });
        if self.last_idle.replace(state) == Some(state) {
            return None;
        }
        let (availability, payload) = match state {
            Ok(bucket) => (Availability::Observed, json!({"bucket": bucket.as_str()})),
            Err(error) => (error.into(), json!({})),
        };
        Some(self.fact(IDLE_STATE, observed_at_ms, availability, payload))
    }

    fn fact(
        &self,
        kind: &str,
        observed_at_ms: TimestampMs,
        availability: Availability,
        payload: Value,
    ) -> Fact {
        let source = if kind == FOREGROUND_APP {
            FOREGROUND_SOURCE
        } else {
            IDLE_SOURCE
        };
        Fact {
            id: format!("{source}:{observed_at_ms}:{}", self.poll_sequence),
            source: source.into(),
            kind: kind.into(),
            observed_at_ms,
            valid_until_ms: None,
            privacy: if kind == FOREGROUND_APP {
                PrivacyLevel::Sensitive
            } else {
                PrivacyLevel::Internal
            },
            availability,
            dedupe_key: None,
            payload,
        }
    }
}

fn sanitize_app(image: &str) -> Option<String> {
    let basename = image.rsplit(['\\', '/']).next()?;
    let mut app = String::new();
    for ch in basename.chars().filter(|ch| !ch.is_control()) {
        if app.len() + ch.len_utf8() > MAX_APP_BYTES {
            break;
        }
        app.push(ch);
    }
    let app = app.trim();
    if app.is_empty()
        || matches!(app, "." | "..")
        || app.contains([':', '<', '>', '"', '|', '?', '*'])
    {
        return None;
    }
    Some(app.to_owned())
}

#[cfg(test)]
mod tests;
