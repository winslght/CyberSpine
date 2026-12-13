//! Wake audit formatting and synthetic event experiments.
//! Run the replay harness through `CognitionLoop::step`.
#[cfg(target_os = "linux")]
pub mod lifecycle;
#[cfg(feature = "llama-http")]
pub mod llama;
pub mod offline;
mod wake_audit;

use wake_audit::Reason;
pub use wake_audit::{WakeAudit, WakeModelState, WakeReason};

use cyberspine_cognition::{Error, Escalation, Intent, LocalMind, LocalMindInput, LocalMindOutput};
use cyberspine_core::{Availability, PrivacyLevel, TimestampMs};
use serde::{Deserialize, Serialize};
use std::{
    collections::VecDeque,
    sync::{Arc, mpsc},
    time::{Duration, Instant},
};

pub const MAX_TIMEOUT: Duration = Duration::from_secs(5);
pub const MAX_GENERATED_TOKENS: u32 = 64;
pub const MAX_OUTPUT: usize = 512;
pub const MAX_RESIDUE_TOKENS: u32 = 2;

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

#[derive(Clone, Copy, Serialize, Deserialize, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Decision {
    Quiet,
    Escalate,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WakeRule {
    DecidedQuiet,
    DecidedEscalate,
    AmbiguousResidue,
}

/// The replay rule covers every current projected category. Reserve residue
/// for a future input for which there is explicit evidence of ambiguity.
pub fn classify(request: Request) -> WakeRule {
    classify_with_reason(request).0
}

fn classify_with_reason(request: Request) -> (WakeRule, WakeReason) {
    use Situation::*;
    use WakeRule::*;
    match request.availability {
        Availability::TemporarilyUnavailable => {
            return (DecidedQuiet, WakeReason::TemporarilyUnavailable);
        }
        Availability::Unavailable => return (DecidedQuiet, WakeReason::Unavailable),
        Availability::Observed => {}
    }
    match (request.current, request.prior) {
        (Peak, _) => (DecidedEscalate, WakeReason::PeakLoad),
        (High, Some(High)) => (DecidedEscalate, WakeReason::SustainedLoad),
        (High | Low | Active | Idle | Locked | AppA | AppB | Temporary | Unavailable, _) => {
            (DecidedQuiet, WakeReason::BelowWakeThreshold)
        }
    }
}

/// The residue wire contract accepts exactly one ASCII byte.
pub fn decode_residue(bytes: &[u8]) -> Result<Decision, Error> {
    match bytes {
        b"Q" => Ok(Decision::Quiet),
        b"E" => Ok(Decision::Escalate),
        _ => Err(Error::InvalidOutput),
    }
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
    /// Legacy JSON contract used by the offline adapter and historical fake.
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

/// Keep reported tokens even when decoding the model content fails.
#[derive(Debug)]
pub struct Inference {
    pub response: Result<Response, Error>,
    pub prompt_tokens: u32,
    pub generated_tokens: u32,
}

#[derive(Default, Debug, Serialize)]
pub struct Usage {
    pub decided_by_rule: u64,
    pub residue: u64,
    pub invalid: u64,
    pub attempts: u64,
    pub admission_denied: u64,
    pub noise_suppressed: u64,
    pub latency_ms: u64,
    pub max_latency_ms: u64,
    pub prompt_tokens: u64,
    pub generated_tokens: u64,
    pub missing_usage: u64,
    pub latency_exceeded: u64,
    pub tokens_exceeded: u64,
    pub budget_exceeded: bool,
}

/// Transports bound reads and decode their wire contract before returning.
pub trait Provider: Send + Sync + 'static {
    fn infer(&self, request: Request, deadline: Instant) -> Result<Inference, Error>;

    /// Opt in only when a successful response comes from a model invocation.
    fn reports_model_verdict(&self) -> bool {
        false
    }

    /// Only synthetic fixtures substitute a deterministic cost for wall time.
    fn fixture_latency_ms(&self) -> Option<u64> {
        None
    }
}

/// Memoryless peak detector, independent of the sustained-load rule.
pub struct Fake;

impl Provider for Fake {
    fn infer(&self, request: Request, _: Instant) -> Result<Inference, Error> {
        let response = Response {
            assessment: request.current,
            decision: if request.current == Situation::Peak {
                Decision::Escalate
            } else {
                Decision::Quiet
            },
        };
        let bytes = serde_json::to_vec(&response).map_err(|_| Error::InvalidOutput)?;
        Ok(Inference {
            response: Response::decode(&bytes),
            prompt_tokens: 96,
            generated_tokens: 12,
        })
    }

    fn fixture_latency_ms(&self) -> Option<u64> {
        Some(10)
    }
}

#[derive(Clone, Copy)]
pub struct Config {
    pub timeout: Duration,
    pub max_prompt_tokens: u32,
    pub max_generated_tokens: u32,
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
            max_prompt_tokens: 256,
            max_generated_tokens: MAX_GENERATED_TOKENS,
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
    last_event: Option<TimestampMs>,
    noise: VecDeque<TimestampMs>,
    usage: Usage,
    schema_valid: u64,
    fixture_latency_ms: Option<u64>,
    deadline: Option<Instant>,
    stalled: Option<mpsc::Receiver<Result<Inference, Error>>>,
    legacy: bool,
    last_wake_audit: Option<WakeAudit>,
}

impl Harness {
    pub fn new(provider: impl Provider, mut config: Config) -> Self {
        config.max_generated_tokens = config.max_generated_tokens.min(MAX_RESIDUE_TOKENS);
        Self {
            fixture_latency_ms: provider.fixture_latency_ms(),
            provider: Arc::new(provider),
            config,
            calls: VecDeque::new(),
            last_event: None,
            noise: VecDeque::new(),
            usage: Usage::default(),
            schema_valid: 0,
            deadline: None,
            stalled: None,
            legacy: false,
            last_wake_audit: None,
        }
    }

    /// Reproduce the historical JSON experiment, with inference on each tick.
    pub fn new_legacy(provider: impl Provider, config: Config) -> Self {
        let mut harness = Self::new(provider, config);
        harness.config.max_generated_tokens = config.max_generated_tokens.min(MAX_GENERATED_TOKENS);
        harness.legacy = true;
        harness
    }

    /// Further cap dispatch by an absolute deadline until the caller updates it.
    pub fn set_deadline(&mut self, deadline: Instant) {
        self.deadline = Some(deadline);
    }

    fn admit(&mut self, now: TimestampMs, needs_provider: bool) -> Result<(), Reason> {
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
        if quiet {
            return Err(Reason::Local(WakeReason::QuietHours));
        }
        if cfg.timeout.is_zero() || cfg.window_ms == 0 {
            return Err(Reason::Local(WakeReason::InvalidConfig));
        }
        if self.last_event.is_some_and(|last| now <= last) {
            return Err(Reason::Local(WakeReason::NonIncreasingTime));
        }
        for queue in [&mut self.calls, &mut self.noise] {
            while queue
                .front()
                .is_some_and(|&at| now.abs_diff(at) >= u64::from(cfg.window_ms))
            {
                queue.pop_front();
            }
        }
        if needs_provider {
            if self.calls.len() >= usize::from(cfg.max_inferences) {
                self.usage.budget_exceeded = true;
                return Err(Reason::InferenceBudget);
            }
            self.calls.push_back(now);
        }
        self.last_event = Some(now);
        Ok(())
    }

    pub fn usage(&self) -> &Usage {
        &self.usage
    }

    /// The latest `LocalMind::perceive` audit, including rejected inputs.
    pub fn last_wake_audit(&self) -> Option<WakeAudit> {
        self.last_wake_audit
    }

    /// Count timely completions whose content passed the provider's strict decoder.
    pub fn schema_valid(&self) -> u64 {
        self.schema_valid
    }

    fn run(&mut self, request: Request) -> Result<(Response, Duration), Error> {
        let start = Instant::now();
        let timeout = self.config.timeout.min(MAX_TIMEOUT);
        let deadline = self
            .deadline
            .unwrap_or(start + timeout)
            .min(start + timeout);
        let result = self.dispatch(request, deadline);
        let elapsed = start.elapsed();
        let latency = self
            .fixture_latency_ms
            .unwrap_or_else(|| elapsed.as_nanos().div_ceil(1_000_000) as u64);
        let usage = &mut self.usage;
        usage.attempts += 1;
        usage.latency_ms += latency;
        usage.max_latency_ms = usage.max_latency_ms.max(latency);
        let late = elapsed >= deadline.saturating_duration_since(start)
            || self
                .fixture_latency_ms
                .is_some_and(|ms| Duration::from_millis(ms) > timeout);
        if late {
            usage.latency_exceeded += 1;
            usage.budget_exceeded = true;
        }
        let inference = result.inspect_err(|_| usage.missing_usage += 1)?;
        usage.prompt_tokens += u64::from(inference.prompt_tokens);
        usage.generated_tokens += u64::from(inference.generated_tokens);
        if inference.prompt_tokens > self.config.max_prompt_tokens
            || inference.generated_tokens > self.config.max_generated_tokens
        {
            usage.tokens_exceeded += 1;
            usage.budget_exceeded = true;
            return Err(Error::InvalidOutput);
        }
        if late {
            return Err(Error::ProviderUnavailable);
        }
        self.schema_valid += u64::from(inference.response.is_ok());
        inference.response.map(|response| (response, elapsed))
    }

    fn infer(&mut self, request: Request) -> Result<Response, Error> {
        match self.run(request) {
            Err(Error::InvalidOutput | Error::LimitExceeded) => {
                self.usage.invalid += 1;
                if self.legacy {
                    self.last_wake_audit = Some(WakeAudit::unknown(Reason::InvalidOutput));
                    Err(Error::InvalidOutput)
                } else {
                    self.last_wake_audit = Some(WakeAudit::invalid_output_fallback());
                    Ok(Response {
                        assessment: request.current,
                        decision: Decision::Quiet,
                    })
                }
            }
            Ok((mut response, elapsed)) => {
                self.last_wake_audit = Some(
                    if self.fixture_latency_ms.is_none() && self.provider.reports_model_verdict() {
                        WakeAudit::model(response.decision, elapsed)
                    } else {
                        WakeAudit::unknown(Reason::ModelUnverified)
                    },
                );
                if !self.legacy {
                    response.assessment = request.current;
                }
                Ok(response)
            }
            Err(error) => {
                self.last_wake_audit = Some(WakeAudit::unknown(Reason::ProviderFailed));
                Err(error)
            }
        }
    }

    fn dispatch(&mut self, request: Request, deadline: Instant) -> Result<Inference, Error> {
        // Never queue another worker behind a timed-out, uncooperative provider.
        if self
            .stalled
            .as_ref()
            .is_some_and(|rx| matches!(rx.try_recv(), Err(mpsc::TryRecvError::Empty)))
        {
            return Err(Error::ProviderUnavailable);
        }
        self.stalled = None;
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
        let request = Request::try_from(&input).inspect_err(|error| {
            let reason = if *error == Error::Privacy {
                WakeReason::PrivacyBlocked
            } else {
                WakeReason::InputRejected
            };
            self.last_wake_audit = Some(WakeAudit::from_decision(
                None,
                reason,
                WakeModelState::Unknown,
            ));
        })?;
        let now = input.snapshot.generated_at_ms;
        let (rule, reason) = classify_with_reason(request);
        let needs_provider = self.legacy || rule == WakeRule::AmbiguousResidue;
        if needs_provider && request.privacy != PrivacyLevel::Internal {
            self.last_wake_audit = Some(WakeAudit::from_decision(
                None,
                WakeReason::PrivacyBlocked,
                WakeModelState::Unknown,
            ));
            return Err(Error::Privacy);
        }
        self.admit(now, needs_provider).map_err(|reason| {
            self.usage.admission_denied += 1;
            self.last_wake_audit = Some(WakeAudit::unknown(reason));
            Error::LimitExceeded
        })?;
        let response = if needs_provider {
            self.usage.residue += u64::from(!self.legacy);
            self.infer(request)?
        } else {
            self.usage.decided_by_rule += 1;
            let decision = match rule {
                WakeRule::DecidedEscalate => Decision::Escalate,
                _ => Decision::Quiet,
            };
            self.last_wake_audit = Some(WakeAudit::from_decision(
                Some(decision),
                reason,
                WakeModelState::RulesOnly,
            ));
            Response {
                assessment: request.current,
                decision,
            }
        };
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
            if response.decision == Decision::Escalate {
                if let Some(audit) = &mut self.last_wake_audit {
                    audit.suppress_wake();
                }
                self.usage.noise_suppressed += 1;
                self.usage.budget_exceeded = true;
            }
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
