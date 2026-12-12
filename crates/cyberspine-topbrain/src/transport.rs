use super::*;
use serde_json::Value;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

pub trait Clock {
    fn now_ms(&self) -> TimestampMs;
    fn elapsed_ms(&self) -> u64;
}

#[derive(Clone, Default)]
pub struct Cancellation(Arc<AtomicBool>);
impl Cancellation {
    pub fn cancel(&self) {
        self.0.store(true, Ordering::Relaxed)
    }
    pub fn is_cancelled(&self) -> bool {
        self.0.load(Ordering::Relaxed)
    }
}

pub struct TimeoutMs(pub u32);
pub struct RetryBudget(pub u8);

pub enum TransportError {
    Transient,
    Offline,
    Timeout,
    Cancelled,
}

/// Implementations must enforce the remaining time, cancellation and 32 KiB
/// response limit while reading. A synchronous call cannot be preempted here.
pub trait Transport {
    fn send(
        &mut self,
        api: Api,
        body: &Value,
        remaining_ms: u64,
        cancel: &Cancellation,
    ) -> Result<Vec<u8>, TransportError>;
}

pub struct Adapter<T, C> {
    pub api: Api,
    pub model: String,
    pub transport: T,
    pub clock: C,
    pub cancel: Cancellation,
    pub timeout: TimeoutMs,
    pub retries: RetryBudget,
}

impl<T: Transport, C: Clock> Provider for Adapter<T, C> {
    fn plan(&mut self, input: &Projection<'_>) -> Result<Plan, Error> {
        if !(1..=60_000).contains(&self.timeout.0) || self.retries.0 > 2 {
            return Err(Error::InvalidBudget);
        }
        let start = self.clock.elapsed_ms();
        let check = || {
            if self.cancel.is_cancelled() {
                return Err(Error::Cancelled);
            }
            let elapsed = self
                .clock
                .elapsed_ms()
                .checked_sub(start)
                .ok_or(Error::Timeout)?;
            let remaining = u64::from(self.timeout.0)
                .checked_sub(elapsed)
                .filter(|n| *n > 0)
                .ok_or(Error::Timeout)?;
            let now = self.clock.now_ms();
            if now < input.created_ms || now >= input.valid_until_ms {
                return Err(Error::Expired);
            }
            Ok((now, remaining.min(input.valid_until_ms.abs_diff(now))))
        };
        let body = shape_request(self.api, &self.model, input, check()?.0)?;
        for _ in 0..=self.retries.0 {
            let (now, remaining) = check()?;
            input.check_send(now)?;
            let result = self
                .transport
                .send(self.api, &body, remaining, &self.cancel);
            let (now, _) = check()?;
            match result {
                Ok(bytes) => {
                    let plan = parse_response(self.api, &bytes, input, now)?;
                    if check()?.0 >= plan.expires_at_ms {
                        return Err(Error::Expired);
                    }
                    return Ok(plan);
                }
                Err(TransportError::Transient) => continue,
                Err(TransportError::Offline) => return Err(Error::Offline),
                Err(TransportError::Timeout) => return Err(Error::Timeout),
                Err(TransportError::Cancelled) => return Err(Error::Cancelled),
            }
        }
        Err(Error::RetryExhausted)
    }
}

impl<T: Transport, C: Clock> cyberspine_cognition::TopBrain for Adapter<T, C> {
    fn plan(&mut self, request: TopBrainRequest<'_>) -> Result<Plan, cyberspine_cognition::Error> {
        plan_once(self.clock.now_ms(), request, self)
    }
}

/// Synchronous bridge for an injected advisory provider. The resident owns
/// the disclosure scope and receives only the tick time on a privacy refusal.
/// Retry scheduling stays with CognitionLoop.
pub struct GatedProvider<'a> {
    pub provider: &'a mut dyn Provider,
    pub clock: &'a dyn Clock,
    pub sensitive: &'a TaintSet,
    pub on_block: &'a mut dyn FnMut(TimestampMs),
}

impl cyberspine_cognition::TopBrain for GatedProvider<'_> {
    fn plan(&mut self, request: TopBrainRequest<'_>) -> Result<Plan, cyberspine_cognition::Error> {
        let at = request.requested_at_ms;
        self.sensitive
            .during_plan(|| plan_once(self.clock.now_ms(), request, self.provider))
            .inspect_err(|error| {
                if *error == cyberspine_cognition::Error::Privacy {
                    (self.on_block)(at);
                }
            })
    }
}

fn plan_once(
    now: TimestampMs,
    request: TopBrainRequest<'_>,
    provider: &mut dyn Provider,
) -> Result<Plan, cyberspine_cognition::Error> {
    use cyberspine_cognition::Error as CognitionError;
    Projection::new(request, now)
        .and_then(|input| provider.plan(&input))
        .map_err(|error| match error {
            Error::Expired => CognitionError::ExpiredPlan,
            Error::InvalidEvidence | Error::StaleEvidence => CognitionError::InvalidEvidence,
            Error::Privacy | Error::DisclosureBlocked => CognitionError::Privacy,
            Error::ForbiddenAction => CognitionError::DirectExecution,
            Error::InvalidEnvelope | Error::InvalidPlan | Error::TooLarge | Error::InvalidInput => {
                CognitionError::InvalidOutput
            }
            _ => CognitionError::ProviderUnavailable,
        })
}
