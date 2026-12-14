mod draft;
pub mod recovery;
pub use draft::DraftDispatchError;

use super::*;
use sha2::{Digest, Sha256};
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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TransportError {
    Refused,
    Transient,
    Offline,
    Unavailable,
    Timeout,
    Cancelled,
    InvalidEnvelope,
    TooLarge,
    HttpStatus,
    MissingCredential,
    InvalidCredential,
}

/// Host-assigned identity for one fixed destination and account, independent
/// of API dialect. Never reuse an identity for a different route.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct ProviderId(pub u64);

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Scheme {
    Http,
    Https,
}

/// Explicit effective port and an ASCII host, never a URL or authority.
#[derive(Clone, PartialEq, Eq)]
pub struct Origin {
    pub scheme: Scheme,
    host: String,
    pub port: std::num::NonZeroU16,
}

impl Origin {
    pub fn new(scheme: Scheme, host: &str, port: u16) -> Result<Self, Error> {
        if host.len() > 253
            || host.split('.').any(|label| {
                label.is_empty()
                    || label.len() > 63
                    || label.starts_with('-')
                    || label.ends_with('-')
                    || !label
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b == b'-')
            })
        {
            return Err(Error::InvalidInput);
        }
        Ok(Self {
            scheme,
            host: host.to_ascii_lowercase(),
            port: port.try_into().map_err(|_| Error::InvalidInput)?,
        })
    }

    pub fn host(&self) -> &str {
        &self.host
    }
}

/// Report the actual route, including any redirect even within one origin.
#[derive(Clone, Copy)]
pub enum Route<'a> {
    Direct(ProviderId, &'a Origin),
    Redirect,
}

/// The trusted host evaluates these exact bytes locally on every attempt.
pub struct Review<'a> {
    pub provider: ProviderId,
    pub origin: &'a Origin,
    pub api: Api,
    pub payload: &'a [u8],
    pub expires_at_ms: TimestampMs,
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

struct Approval {
    provider: ProviderId,
    origin: Origin,
    api: Api,
    expires_at_ms: TimestampMs,
    payload: Box<[u8]>,
    binding: [u8; 32],
}

impl Approval {
    fn verify(&self, route: Route<'_>) -> Result<(), Error> {
        let Route::Direct(provider, origin) = route else {
            return Err(Error::ProviderMismatch);
        };
        if provider != self.provider || origin != &self.origin {
            return Err(Error::ProviderMismatch);
        }
        if self.digest() != self.binding {
            return Err(Error::InvalidDispatch);
        }
        Ok(())
    }

    fn seal(
        provider: ProviderId,
        origin: &Origin,
        api: Api,
        expires_at_ms: TimestampMs,
        body: &serde_json::Value,
        approve: &mut dyn FnMut(&Review<'_>) -> bool,
    ) -> Result<Self, Error> {
        let payload = serde_json::to_vec(body)
            .map_err(|_| Error::InvalidInput)?
            .into_boxed_slice();
        Self::seal_bytes(provider, origin, api, expires_at_ms, payload, approve)
    }

    fn seal_bytes(
        provider: ProviderId,
        origin: &Origin,
        api: Api,
        expires_at_ms: TimestampMs,
        payload: Box<[u8]>,
        approve: &mut dyn FnMut(&Review<'_>) -> bool,
    ) -> Result<Self, Error> {
        if !approve(&Review {
            provider,
            origin,
            api,
            expires_at_ms,
            payload: &payload,
        }) {
            return Err(Error::DisclosureBlocked);
        }
        let mut approved = Self {
            provider,
            origin: origin.clone(),
            api,
            expires_at_ms,
            payload,
            binding: [0; 32],
        };
        approved.binding = approved.digest();
        Ok(approved)
    }

    fn digest(&self) -> [u8; 32] {
        // Fixed-width metadata and length-prefixed host leave only the body variable.
        Sha256::new()
            .chain_update(self.provider.0.to_be_bytes())
            .chain_update([self.api as u8, self.origin.scheme as u8])
            .chain_update(self.expires_at_ms.to_be_bytes())
            .chain_update(self.origin.port.get().to_be_bytes())
            .chain_update([self.origin.host.len() as u8])
            .chain_update(self.origin.host.as_bytes())
            .chain_update(&self.payload)
            .finalize()
            .into()
    }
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
    approval: Approval,
    budget: &'a Budget<'a>,
    cancel: &'a Cancellation,
    scope: &'a PlanScope,
    created_ms: TimestampMs,
}

impl ApprovedDispatch<'_> {
    fn validate(&self, route: Route<'_>) -> Result<u64, Error> {
        let approved = &self.approval;
        approved.verify(route)?;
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

    /// Consume even on refusal. The body borrow cannot escape the one write.
    pub fn deliver(
        self,
        route: Route<'_>,
        write: impl FnOnce(Api, &[u8], u64, &Cancellation) -> Result<Vec<u8>, TransportError>,
    ) -> Result<Vec<u8>, TransportError> {
        let remaining_ms = self.validate(route).map_err(|_| TransportError::Refused)?;
        write(
            self.approval.api,
            &self.approval.payload,
            remaining_ms,
            self.cancel,
        )
    }
}

/// Trusted sinks must call deliver with their final route, enforce cancellation,
/// deadline and 32 KiB response limit, and never redirect, retry or log bytes.
///
/// ```compile_fail
/// use cyberspine_topbrain::{Projection, Transport};
/// fn bypass(t: &mut impl Transport, p: &Projection<'_>) { let _ = t.send(p); }
/// ```
pub trait Transport {
    fn route(&self) -> Route<'_>;
    fn send(&mut self, dispatch: ApprovedDispatch<'_>) -> Result<Vec<u8>, TransportError>;
}

pub struct Adapter<T, C> {
    /// Selected by the host independently of the injected sink.
    pub recipient: ProviderId,
    pub origin: Origin,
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
    dispatch.validate(transport.route())?;
    transport.send(dispatch).map_err(Error::from)
}

impl From<TransportError> for Error {
    fn from(error: TransportError) -> Self {
        match error {
            TransportError::Refused => Self::InvalidDispatch,
            TransportError::Transient => Self::Transient,
            TransportError::Offline => Self::Offline,
            TransportError::Unavailable => Self::Unavailable,
            TransportError::Timeout => Self::Timeout,
            TransportError::Cancelled => Self::Cancelled,
            TransportError::InvalidEnvelope => Self::InvalidEnvelope,
            TransportError::TooLarge => Self::TooLarge,
            TransportError::HttpStatus => Self::HttpStatus,
            TransportError::MissingCredential => Self::MissingCredential,
            TransportError::InvalidCredential => Self::InvalidCredential,
        }
    }
}

/// Payload-free outcome for the resident's audit journal.
/// A failure does not imply that no write occurred.
#[derive(Debug, PartialEq, Eq)]
pub enum DispatchAudit {
    ResponseReceived(TimestampMs),
    Failed(TimestampMs),
    BriefFailed { at: TimestampMs, kind: Error },
}

fn dispatch_audited(
    dispatch: ApprovedDispatch<'_>,
    transport: &mut impl Transport,
    at: TimestampMs,
    audit: &mut dyn FnMut(DispatchAudit),
) -> Result<Vec<u8>, Error> {
    let result = dispatch_once(&mut Some(dispatch), transport);
    audit(if result.is_ok() {
        DispatchAudit::ResponseReceived(at)
    } else {
        DispatchAudit::Failed(at)
    });
    result
}

/// Sole dispatch entry point. The trusted host supplies session taints and
/// a fresh local policy decision for each fully shaped request. There is no
/// default allow policy. A disclosure refusal reports only the tick time.
pub struct GatedProvider<'a, T, C> {
    pub provider: &'a mut Adapter<T, C>,
    pub sensitive: &'a TaintSet,
    pub approve: &'a mut dyn FnMut(&Review<'_>) -> bool,
    pub audit: &'a mut dyn FnMut(DispatchAudit),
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
        let at = request.requested_at_ms;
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
        let approval = Approval::seal(
            a.recipient,
            &a.origin,
            a.api,
            input.send_until_ms,
            &body,
            self.approve,
        )?;
        let dispatch = ApprovedDispatch {
            approval,
            budget: &budget,
            cancel: &a.cancel,
            scope: &input.scope,
            created_ms: input.created_ms,
        };
        let result = dispatch_audited(dispatch, &mut a.transport, at, self.audit);
        let now = check()?;
        let plan = parse_response(a.api, &result?, &input, now)?;
        if check()? >= plan.expires_at_ms {
            return Err(Error::Expired);
        }
        Ok(plan)
    }
}

impl<S: SecretProvider, C: Clock> GatedProvider<'_, LoopbackHttp<S>, C> {
    /// Review and send one fresh, coarse brief over the fixed loopback route.
    pub fn plan_brief(&mut self, brief: &EscalationBrief) -> Result<BriefPlan, Error> {
        let at = self.provider.clock.now_ms();
        self.plan_brief_with(
            brief,
            at,
            |adapter| wire::shape_brief(&adapter.model, brief, at),
            |transport, dispatch, audit| {
                dispatch_audited(dispatch, &mut http::BriefSink(transport), at, audit)
            },
            wire::parse_brief,
        )
    }
}

impl<C: Clock> GatedProvider<'_, EnvHttp, C> {
    /// Review and send one fresh, coarse brief to the configured endpoint.
    /// The audit hook receives one outcome after validation of the reply.
    pub fn plan_brief(&mut self, brief: &EscalationBrief) -> Result<BriefPlan, Error> {
        let at = self.provider.clock.now_ms();
        self.plan_validated_brief(
            brief,
            at,
            |adapter| wire::shape_brief(adapter.transport.model(), brief, at),
            |transport, dispatch| {
                dispatch_once(&mut Some(dispatch), &mut endpoint::BriefSink(transport))
            },
            wire::parse_brief,
        )
    }
}

impl<T: Transport, C: Clock> GatedProvider<'_, T, C> {
    /// Use an injected trusted sink for one reviewed brief and validate the reply.
    pub fn plan_brief_via_transport(
        &mut self,
        brief: &EscalationBrief,
    ) -> Result<BriefPlan, Error> {
        let at = self.provider.clock.now_ms();
        self.plan_validated_brief(
            brief,
            at,
            |adapter| wire::shape_brief(&adapter.model, brief, at),
            |transport, dispatch| dispatch_once(&mut Some(dispatch), transport),
            wire::parse_brief,
        )
    }
}

impl<T, C: Clock> GatedProvider<'_, T, C> {
    pub(crate) fn plan_validated_brief<R>(
        &mut self,
        brief: &EscalationBrief,
        at: TimestampMs,
        shape: impl FnOnce(&Adapter<T, C>) -> Result<serde_json::Value, Error>,
        send: impl FnOnce(&mut T, ApprovedDispatch<'_>) -> Result<Vec<u8>, Error>,
        parse: impl FnOnce(&[u8], TimestampMs) -> Result<R, Error>,
    ) -> Result<R, Error> {
        let result = self.plan_brief_with(
            brief,
            at,
            shape,
            |transport, dispatch, _| send(transport, dispatch),
            parse,
        );
        (self.audit)(match &result {
            Ok(_) => DispatchAudit::ResponseReceived(at),
            Err(kind) => DispatchAudit::BriefFailed { at, kind: *kind },
        });
        result
    }
    fn plan_brief_with<R>(
        &mut self,
        brief: &EscalationBrief,
        at: TimestampMs,
        shape: impl FnOnce(&Adapter<T, C>) -> Result<serde_json::Value, Error>,
        send: impl FnOnce(
            &mut T,
            ApprovedDispatch<'_>,
            &mut dyn FnMut(DispatchAudit),
        ) -> Result<Vec<u8>, Error>,
        parse: impl FnOnce(&[u8], TimestampMs) -> Result<R, Error>,
    ) -> Result<R, Error> {
        self.sensitive
            .during_plan(|| self.plan_brief_once(brief, at, shape, send, parse))
            .inspect_err(|error| {
                if matches!(
                    error,
                    Error::DisclosureBlocked | Error::BriefDisclosureBlocked(_)
                ) {
                    (self.on_block)(at);
                }
            })
    }

    fn plan_brief_once<R>(
        &mut self,
        brief: &EscalationBrief,
        at: TimestampMs,
        shape: impl FnOnce(&Adapter<T, C>) -> Result<serde_json::Value, Error>,
        send: impl FnOnce(
            &mut T,
            ApprovedDispatch<'_>,
            &mut dyn FnMut(DispatchAudit),
        ) -> Result<Vec<u8>, Error>,
        parse: impl FnOnce(&[u8], TimestampMs) -> Result<R, Error>,
    ) -> Result<R, Error> {
        let a = &mut *self.provider;
        if a.api != Api::ChatCompletions {
            return Err(Error::InvalidInput);
        }
        if !(1..=60_000).contains(&a.timeout.0) {
            return Err(Error::InvalidBudget);
        }
        let budget = Budget {
            clock: &a.clock,
            start: a.clock.elapsed_ms(),
            timeout_ms: u64::from(a.timeout.0),
        };
        let expiry = brief.expires_at_ms();
        let check = || {
            if a.cancel.is_cancelled() {
                return Err(Error::Cancelled);
            }
            budget.remaining()?;
            let now = a.clock.now_ms();
            if now < at || now >= expiry {
                return Err(Error::Expired);
            }
            Ok(())
        };
        check()?;
        let scope = PlanScope::current();
        let body = shape(a)?;
        let payload = wire::serialize_brief_request(&body)
            .ok_or(Error::TooLarge)?
            .into_boxed_slice();
        let approval =
            Approval::seal_bytes(a.recipient, &a.origin, a.api, expiry, payload, self.approve)?;
        let dispatch = ApprovedDispatch {
            approval,
            budget: &budget,
            cancel: &a.cancel,
            scope: &scope,
            created_ms: at,
        };
        let result = send(&mut a.transport, dispatch, self.audit);
        check()?;
        let reply = parse(&result?, expiry)?;
        check()?;
        Ok(reply)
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
                Error::Privacy | Error::DisclosureBlocked | Error::BriefDisclosureBlocked(_) => {
                    CognitionError::Privacy
                }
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

    struct Sink(Origin, Vec<Vec<u8>>);
    impl Transport for Sink {
        fn route(&self) -> Route<'_> {
            Route::Direct(ProviderId(1), &self.0)
        }
        fn send(&mut self, dispatch: ApprovedDispatch<'_>) -> Result<Vec<u8>, TransportError> {
            dispatch.deliver(Route::Direct(ProviderId(1), &self.0), |_, bytes, _, _| {
                self.1.push(bytes.to_vec());
                Ok(vec![])
            })
        }
    }

    #[test]
    fn sealed_bytes_survive_source_mutation_and_every_attempt_burns_the_grant() {
        let budget = Budget {
            clock: &Fixed,
            start: 0,
            timeout_ms: 50,
        };
        let cancel = Cancellation::default();
        let scope = PlanScope::current();
        let origin = Origin::new(Scheme::Https, "provider.test", 443).unwrap();
        for case in ["valid", "hash", "payload", "expiry", "origin"] {
            let mut source = serde_json::json!({"input":"approved"});
            let mut reviewed = vec![];
            let mut approval = Approval::seal(
                ProviderId(1),
                &origin,
                Api::Responses,
                101,
                &source,
                &mut |review| {
                    reviewed.extend_from_slice(review.payload);
                    true
                },
            )
            .unwrap();
            source["input"] = "after-approval-canary".into();
            assert_ne!(source.to_string().as_bytes(), reviewed);
            match case {
                "hash" => approval.binding[0] ^= 1,
                "payload" => approval.payload[0] ^= 1,
                "expiry" => approval.expires_at_ms += 1,
                "origin" => approval.origin.scheme = Scheme::Http,
                _ => {}
            }
            let mut sink = Sink(approval.origin.clone(), vec![]);
            let mut pending = Some(ApprovedDispatch {
                approval,
                budget: &budget,
                cancel: &cancel,
                scope: &scope,
                created_ms: 100,
            });
            let result = dispatch_once(&mut pending, &mut sink);
            assert_eq!(dispatch_once(&mut pending, &mut sink), Err(Error::Replayed));
            if case == "valid" {
                assert_eq!(result, Ok(vec![]));
                assert_eq!(sink.1, [reviewed]);
            } else {
                assert_eq!(result, Err(Error::InvalidDispatch));
                assert!(sink.1.is_empty());
            }
        }
    }
}
