//! Synthetic event experiments only. Use through CognitionLoop::step.
#[cfg(feature = "llama-http")]
pub mod llama;

use cyberspine_cognition::{Error, Escalation, Intent, LocalMind, LocalMindInput, LocalMindOutput};
use cyberspine_core::{Availability, PrivacyLevel, TimestampMs};
use serde::{Deserialize, Serialize};
use std::{
    collections::VecDeque,
    sync::{Arc, mpsc},
    time::{Duration, Instant},
};

pub const MAX_TIMEOUT: Duration = Duration::from_secs(5);
pub const MAX_OUTPUT: usize = 512;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Situation {
    Low,
    High,
    Peak,
    Active,
    Idle,
    Locked,
    AppA,
    AppB,
    Temporary,
    Unavailable,
}

impl Situation {
    fn parse(value: &str) -> Result<Self, Error> {
        Self::deserialize(serde::de::value::StrDeserializer::<serde::de::value::Error>::new(value))
            .map_err(|_| Error::InvalidSnapshot)
    }

    fn stream(self) -> (&'static str, Availability) {
        use Situation::*;
        match self {
            Active | Idle | Locked => ("session", Availability::Observed),
            AppA | AppB => ("foreground", Availability::Observed),
            Low | High | Peak => ("load", Availability::Observed),
            Temporary => ("load", Availability::TemporarilyUnavailable),
            Unavailable => ("load", Availability::Unavailable),
        }
    }
}

#[derive(Clone, Copy, Debug, Serialize)]
#[non_exhaustive]
pub struct Request {
    pub current: Situation,
    pub prior: Option<Situation>,
    pub availability: Availability,
    pub privacy: PrivacyLevel,
}

impl TryFrom<&LocalMindInput<'_>> for Request {
    type Error = Error;
    fn try_from(input: &LocalMindInput<'_>) -> Result<Self, Error> {
        let facts = &input.snapshot.facts;
        if facts
            .iter()
            .any(|f| !f.privacy.may_enter_context(PrivacyLevel::Internal))
        {
            return Err(Error::Privacy);
        }
        let [fact] = facts.as_slice() else {
            return Err(Error::InvalidSnapshot);
        };
        let current = Situation::parse(fact.payload.as_str().ok_or(Error::InvalidSnapshot)?)?;
        if fact.source != "synthetic" || current.stream() != (&fact.kind, fact.availability) {
            return Err(Error::InvalidSnapshot);
        }
        Ok(Self {
            current,
            prior: input.prior_summary.map(Situation::parse).transpose()?,
            availability: fact.availability,
            privacy: fact.privacy,
        })
    }
}

#[derive(Serialize, Deserialize, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Decision {
    Quiet,
    Escalate,
}

#[derive(Serialize, Deserialize, Debug, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Response {
    #[serde(deserialize_with = "string_enum")]
    pub assessment: Situation,
    #[serde(deserialize_with = "string_enum")]
    pub decision: Decision,
}

// Serde also accepts externally tagged objects for unit variants.
fn string_enum<'de, D: serde::Deserializer<'de>, T: serde::de::DeserializeOwned>(
    d: D,
) -> Result<T, D::Error> {
    use serde::de::IntoDeserializer;
    T::deserialize(String::deserialize(d)?.into_deserializer())
}

impl Response {
    pub fn decode(bytes: &[u8]) -> Result<Self, Error> {
        if bytes.len() > MAX_OUTPUT {
            return Err(Error::LimitExceeded);
        }
        // Struct deserialization alone also accepts positional arrays.
        if !bytes.trim_ascii_start().starts_with(b"{") {
            return Err(Error::InvalidOutput);
        }
        serde_json::from_slice(bytes).map_err(|_| Error::InvalidOutput)
    }
}

/// Transport implementations bound reads and decode with Response::decode.
pub trait Provider: Send + Sync + 'static {
    fn infer(&self, request: Request, deadline: Instant) -> Result<Response, Error>;
}

/// Memoryless peak detector, independent of the sustained-load rule.
pub struct Fake;

impl Provider for Fake {
    fn infer(&self, request: Request, _: Instant) -> Result<Response, Error> {
        Ok(Response {
            assessment: request.current,
            decision: if request.current == Situation::Peak {
                Decision::Escalate
            } else {
                Decision::Quiet
            },
        })
    }
}

pub struct Config {
    pub timeout: Duration,
    pub window_ms: u32,
    pub max_inferences: u16,
    /// Count requests before loop deduplication and cooldown.
    pub noise_budget: u16,
    /// Half-open UTC hour range, wrapping midnight. Equal endpoints mute all day.
    pub quiet_hours: Option<(u8, u8)>,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            timeout: Duration::from_secs(2),
            window_ms: 60_000,
            max_inferences: 6,
            noise_budget: 1,
            quiet_hours: Some((22, 7)),
        }
    }
}

pub struct Harness {
    provider: Arc<dyn Provider>,
    config: Config,
    calls: VecDeque<TimestampMs>,
    noise: VecDeque<TimestampMs>,
    stalled: Option<mpsc::Receiver<Result<Response, Error>>>,
}

impl Harness {
    pub fn new(provider: impl Provider, config: Config) -> Self {
        Self {
            provider: Arc::new(provider),
            config,
            calls: VecDeque::new(),
            noise: VecDeque::new(),
            stalled: None,
        }
    }

    fn admit(&mut self, now: TimestampMs) -> Result<(), Error> {
        let cfg = &self.config;
        let hour = now.div_euclid(3_600_000).rem_euclid(24) as u8;
        let quiet = cfg.quiet_hours.is_some_and(|(start, end)| {
            start >= 24
                || end >= 24
                || if start < end {
                    (start..end).contains(&hour)
                } else {
                    hour >= start || hour < end
                }
        });
        if quiet
            || cfg.timeout.is_zero()
            || cfg.window_ms == 0
            || self.calls.back().is_some_and(|&last| now <= last)
        {
            return Err(Error::LimitExceeded);
        }
        for queue in [&mut self.calls, &mut self.noise] {
            while queue
                .front()
                .is_some_and(|&at| now.abs_diff(at) >= u64::from(cfg.window_ms))
            {
                queue.pop_front();
            }
        }
        if self.calls.len() >= usize::from(cfg.max_inferences) {
            return Err(Error::LimitExceeded);
        }
        self.calls.push_back(now);
        Ok(())
    }

    fn run(&mut self, request: Request) -> Result<Response, Error> {
        // Never queue another worker behind a timed-out, uncooperative provider.
        if self
            .stalled
            .as_ref()
            .is_some_and(|rx| matches!(rx.try_recv(), Err(mpsc::TryRecvError::Empty)))
        {
            return Err(Error::ProviderUnavailable);
        }
        self.stalled = None;
        let deadline = Instant::now() + self.config.timeout.min(MAX_TIMEOUT);
        let provider = Arc::clone(&self.provider);
        let (tx, rx) = mpsc::sync_channel(1);
        std::thread::Builder::new()
            .spawn(move || {
                if Instant::now() < deadline {
                    let _ = tx.send(provider.infer(request, deadline));
                }
            })
            .map_err(|_| Error::ProviderUnavailable)?;
        match rx.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
            Ok(result) if Instant::now() < deadline => result,
            _ => {
                self.stalled = Some(rx);
                Err(Error::ProviderUnavailable)
            }
        }
    }
}

impl LocalMind for Harness {
    fn perceive(&mut self, input: LocalMindInput<'_>) -> Result<LocalMindOutput, Error> {
        let request = Request::try_from(&input)?;
        let now = input.snapshot.generated_at_ms;
        self.admit(now)?;
        let response = self.run(request).map_err(|error| match error {
            Error::LimitExceeded => Error::InvalidOutput,
            other => other,
        })?;
        let summary = serde_json::to_value(response.assessment)
            .map_err(|_| Error::InvalidOutput)?
            .as_str()
            .ok_or(Error::InvalidOutput)?
            .to_owned();
        let escalation = if response.decision == Decision::Escalate
            && self.noise.len() < usize::from(self.config.noise_budget)
        {
            self.noise.push_back(now);
            Some(Escalation {
                question: "Review situation?".into(),
                evidence_fact_ids: vec![input.snapshot.facts[0].id.clone()],
                confidence_milli: 800,
            })
        } else {
            None
        };
        Ok(LocalMindOutput {
            summary,
            hypotheses: vec![],
            escalation,
            intent: Intent::NoActionAuthority,
        })
    }
}

#[cfg(test)]
mod tests;
