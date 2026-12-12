use super::*;
use std::hash::{BuildHasher, RandomState};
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

pub enum TransportError {
    Transient,
    Offline,
    Timeout,
    Cancelled,
}

/// Host-assigned identity for one fixed destination and account, independent
/// of API dialect. Never reuse an identity for a different route.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct ProviderId(pub u64);

/// The trusted host evaluates these exact bytes locally on every attempt.
pub struct Review<'a> {
    pub provider: ProviderId,
    pub api: Api,
    pub payload: &'a [u8],
    pub expires_at_ms: TimestampMs,
}

impl Review<'_> {
    fn binding(&self, hasher: &RandomState, payload: &[u8]) -> u64 {
        hasher.hash_one((self.provider.0, self.api, self.expires_at_ms, payload))
    }
}

struct Budget<'a> {
    clock: &'a dyn Clock,
    start: u64,
    timeout_ms: u64,
}

impl Budget<'_> {
    fn remaining(&self) -> Result<u64, Error> {
        self.clock
            .elapsed_ms()
            .checked_sub(self.start)
            .and_then(|elapsed| self.timeout_ms.checked_sub(elapsed))
            .filter(|n| *n > 0)
            .ok_or(Error::Timeout)
    }
}

struct Approval<'a> {
    review: Review<'a>,
    hasher: RandomState,
    payload_hash: u64,
}

/// A synchronous, move-only capability. Only the gate below can mint one.
/// No public constructor, Default, Clone, Copy, Debug or deserialization.
///
/// ```compile_fail
/// use cyberspine_topbrain::ApprovedDispatch;
/// fn forge(d: ApprovedDispatch<'_>) {
///     let _ = ApprovedDispatch { ..d };
/// }
/// ```
/// ```compile_fail
/// use cyberspine_topbrain::ApprovedDispatch;
/// fn duplicate(d: ApprovedDispatch<'_>) { let _ = d.clone(); }
/// ```
/// ```compile_fail
/// use cyberspine_topbrain::{ApprovedDispatch, Transport};
/// fn replay(t: &mut impl Transport, d: ApprovedDispatch<'_>) {
///     let _ = t.send(d);
///     let _ = t.send(d);
/// }
/// ```
pub struct ApprovedDispatch<'a> {
    approval: &'a Approval<'a>,
    payload: &'a [u8],
    budget: &'a Budget<'a>,
    cancel: &'a Cancellation,
    scope: &'a PlanScope,
    created_ms: TimestampMs,
}

impl<'a> ApprovedDispatch<'a> {
    fn validate(&self, provider: ProviderId) -> Result<u64, Error> {
        let approved = &self.approval.review;
        if provider != approved.provider {
            return Err(Error::ProviderMismatch);
        }
        // Exact equality is authoritative even in the event of a hash collision.
        if approved.binding(&self.approval.hasher, self.payload) != self.approval.payload_hash
            || self.payload != approved.payload
        {
            return Err(Error::InvalidDispatch);
        }
        if !self.scope.is_current() {
            return Err(Error::DisclosureBlocked);
        }
        let remaining = self.budget.remaining()?;
        let now = self.budget.clock.now_ms();
        if now < self.created_ms || now >= approved.expires_at_ms {
            return Err(Error::Expired);
        }
        if self.cancel.is_cancelled() {
            return Err(Error::Cancelled);
        }
        Ok(remaining.min(approved.expires_at_ms.abs_diff(now)))
    }

    /// Recheck the actual route and deadline at the point of use.
    pub fn open(self, provider: ProviderId) -> Result<SendRequest<'a>, Error> {
        let remaining_ms = self.validate(provider)?;
        Ok(SendRequest {
            api: self.approval.review.api,
            payload: self.payload,
            remaining_ms,
            cancel: self.cancel,
        })
    }
}

pub struct SendRequest<'a> {
    pub api: Api,
    pub payload: &'a [u8],
    pub remaining_ms: u64,
    pub cancel: &'a Cancellation,
}

/// Trusted sinks must open once with their own identity, enforce cancellation,
/// deadline and 32 KiB response limit, and never redirect, retry or log bytes.
///
/// ```compile_fail
/// use cyberspine_topbrain::{Projection, Transport};
/// fn bypass(t: &mut impl Transport, p: &Projection<'_>) { let _ = t.send(p); }
/// ```
pub trait Transport {
    fn provider_id(&self) -> ProviderId;
    fn send(&mut self, dispatch: ApprovedDispatch<'_>) -> Result<Vec<u8>, TransportError>;
}

pub struct Adapter<T, C> {
    /// Selected by the host independently of the injected sink.
    pub recipient: ProviderId,
    pub api: Api,
    pub model: String,
    pub transport: T,
    pub clock: C,
    pub cancel: Cancellation,
    pub timeout: TimeoutMs,
}

/// Take before any validation. Even a failed attempt burns the grant.
fn dispatch_once(
    pending: &mut Option<ApprovedDispatch<'_>>,
    transport: &mut impl Transport,
) -> Result<Vec<u8>, Error> {
    let dispatch = pending.take().ok_or(Error::Replayed)?;
    dispatch.validate(transport.provider_id())?;
    transport.send(dispatch).map_err(|error| match error {
        TransportError::Transient => Error::Transient,
        TransportError::Offline => Error::Offline,
        TransportError::Timeout => Error::Timeout,
        TransportError::Cancelled => Error::Cancelled,
    })
}

/// Sole dispatch entry point. The trusted host supplies session taints and
/// a fresh local policy decision for each fully shaped request. There is no
/// default allow policy. A disclosure refusal reports only the tick time.
pub struct GatedProvider<'a, T, C> {
    pub provider: &'a mut Adapter<T, C>,
    pub sensitive: &'a TaintSet,
    pub approve: &'a mut dyn FnMut(&Review<'_>) -> bool,
    pub on_block: &'a mut dyn FnMut(TimestampMs),
}

impl<T: Transport, C: Clock> GatedProvider<'_, T, C> {
    fn plan_once(&mut self, request: TopBrainRequest<'_>) -> Result<Plan, Error> {
        let a = &mut *self.provider;
        if !(1..=60_000).contains(&a.timeout.0) {
            return Err(Error::InvalidBudget);
        }
        let budget = Budget {
            clock: &a.clock,
            start: a.clock.elapsed_ms(),
            timeout_ms: u64::from(a.timeout.0),
        };
        let input = Projection::new(request, a.clock.now_ms())?;
        let check = || {
            if a.cancel.is_cancelled() {
                return Err(Error::Cancelled);
            }
            budget.remaining()?;
            let now = a.clock.now_ms();
            if now < input.created_ms || now >= input.valid_until_ms {
                return Err(Error::Expired);
            }
            Ok(now)
        };
        let body = shape_request(a.api, &a.model, &input, check()?)?;
        let payload = serde_json::to_vec(&body).map_err(|_| Error::InvalidInput)?;
        let review = Review {
            provider: a.recipient,
            api: a.api,
            payload: &payload,
            expires_at_ms: input.send_until_ms,
        };
        if !(self.approve)(&review) {
            return Err(Error::DisclosureBlocked);
        }
        let hasher = RandomState::new();
        let approval = Approval {
            payload_hash: review.binding(&hasher, review.payload),
            hasher,
            review,
        };
        let mut pending = Some(ApprovedDispatch {
            approval: &approval,
            payload: &payload,
            budget: &budget,
            cancel: &a.cancel,
            scope: &input.scope,
            created_ms: input.created_ms,
        });
        let result = dispatch_once(&mut pending, &mut a.transport);
        let now = check()?;
        let plan = parse_response(a.api, &result?, &input, now)?;
        if check()? >= plan.expires_at_ms {
            return Err(Error::Expired);
        }
        Ok(plan)
    }
}

impl<T: Transport, C: Clock> cyberspine_cognition::TopBrain for GatedProvider<'_, T, C> {
    fn plan(&mut self, request: TopBrainRequest<'_>) -> Result<Plan, cyberspine_cognition::Error> {
        use cyberspine_cognition::Error as CognitionError;
        let at = request.requested_at_ms;
        self.sensitive
            .during_plan(|| self.plan_once(request))
            .map_err(|error| match error {
                Error::Expired => CognitionError::ExpiredPlan,
                Error::InvalidEvidence | Error::StaleEvidence => CognitionError::InvalidEvidence,
                Error::Privacy | Error::DisclosureBlocked => CognitionError::Privacy,
                Error::ForbiddenAction => CognitionError::DirectExecution,
                Error::InvalidEnvelope
                | Error::InvalidPlan
                | Error::TooLarge
                | Error::InvalidInput => CognitionError::InvalidOutput,
                _ => CognitionError::ProviderUnavailable,
            })
            .inspect_err(|error| {
                if *error == CognitionError::Privacy {
                    (self.on_block)(at);
                }
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Fixed;
    impl Clock for Fixed {
        fn now_ms(&self) -> i64 {
            100
        }
        fn elapsed_ms(&self) -> u64 {
            0
        }
    }

    struct Sink(ProviderId, usize);
    impl Transport for Sink {
        fn provider_id(&self) -> ProviderId {
            self.0
        }
        fn send(&mut self, dispatch: ApprovedDispatch<'_>) -> Result<Vec<u8>, TransportError> {
            self.1 += 1;
            assert_eq!(dispatch.open(self.0).unwrap().payload, b"approved");
            Ok(vec![])
        }
    }

    #[test]
    fn only_exact_grant_reaches_sink_and_every_attempt_consumes_it() {
        let budget = Budget {
            clock: &Fixed,
            start: 0,
            timeout_ms: 50,
        };
        let cancel = Cancellation::default();
        let scope = PlanScope::current();
        for (provider, payload, expiry, expected) in [
            (1, b"approved".as_slice(), 101, Ok(vec![])),
            (2, b"approved", 101, Err(Error::ProviderMismatch)),
            (1, b"modified", 101, Err(Error::InvalidDispatch)),
            (1, b"approved", 102, Err(Error::InvalidDispatch)),
        ] {
            let mut review = Review {
                provider: ProviderId(1),
                api: Api::Responses,
                expires_at_ms: 101,
                payload: b"approved",
            };
            let hasher = RandomState::new();
            let payload_hash = review.binding(&hasher, review.payload);
            review.expires_at_ms = expiry;
            let approval = Approval {
                review,
                hasher,
                payload_hash,
            };
            let mut pending = Some(ApprovedDispatch {
                approval: &approval,
                payload,
                budget: &budget,
                cancel: &cancel,
                scope: &scope,
                created_ms: 100,
            });
            let mut sink = Sink(ProviderId(provider), 0);
            assert_eq!(dispatch_once(&mut pending, &mut sink), expected);
            assert_eq!(sink.1, usize::from(expected.is_ok()));
            let mut replay = Sink(ProviderId(1), 0);
            assert_eq!(
                dispatch_once(&mut pending, &mut replay),
                Err(Error::Replayed)
            );
            assert_eq!(replay.1, 0);
        }
    }
}
