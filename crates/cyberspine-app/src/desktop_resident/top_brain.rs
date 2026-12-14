use super::{
    Host,
    control::{Control, Flight},
};
use crate::{
    loop_once::{BriefReviewError, review_brief_disclosure},
    mcp_stdio,
};
use cyberspine_agent::resident::{Clock as ResidentClock, Session, SourceId};
use cyberspine_cognition::wake_gate::{
    dispatcher::{
        DispatcherDisposition, DispatcherFailure, DispatcherFallback, DispatcherRequest,
        DispatcherSeat,
    },
    situation::{SituationAssessment, SituationDecision, SituationReason, SituationTelemetry},
};
use cyberspine_core::Availability;
use cyberspine_disclosure::TaintSet;
use cyberspine_topbrain::{
    Adapter, Advice, Api, BriefDisclosureBlock, BriefPlan, Cancellation, Clock, Error,
    EscalationBrief, GatedProvider, Judgment, ProviderId, TimeoutMs, TransportError,
    deepseek::{self, Transport},
};
use std::{ffi::OsString, time::Instant};

pub(super) const PROVIDER: ProviderId = ProviderId(1);

// Use one elapsed clock for the sample, transport, and advice completion.
#[derive(Clone, Copy)]
pub(super) struct BriefClock {
    pub(super) wall_at_poll: i64,
    pub(super) tick_at_poll: i64,
    pub(super) start: Instant,
}

impl BriefClock {
    fn tick(&self) -> i64 {
        super::elapsed_ms(self.start)
    }
}

impl Clock for BriefClock {
    fn now_ms(&self) -> i64 {
        self.wall_at_poll.saturating_add(self.elapsed_ms() as i64)
    }

    fn elapsed_ms(&self) -> u64 {
        self.tick().saturating_sub(self.tick_at_poll) as u64
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum BlockReason {
    AvailabilityMismatch,
    RouteMismatch,
    DisclosureUnclassified,
    BriefField(BriefDisclosureBlock),
    RequestTextDisclosure(BriefReviewError),
    SessionLocked,
    SessionUnknown,
    ResidentStatusUnreadable,
    QuietHours,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Source {
    Rules,
    CloudAccepted,
    CloudVetoed,
    CloudUnavailable,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Audit {
    source: Source,
    reason: &'static str,
    block: Option<BlockReason>,
    provider_error: Option<Error>,
    validated_response: Option<bool>,
}

impl Audit {
    fn rules(reason: &'static str) -> Self {
        Self {
            source: Source::Rules,
            reason,
            block: None,
            provider_error: None,
            validated_response: None,
        }
    }

    fn blocked(block: BlockReason) -> Self {
        Self {
            block: Some(block),
            ..Self::rules("disclosure_blocked")
        }
    }

    fn completed(mut self, validated_response: bool) -> Self {
        self.validated_response = Some(validated_response);
        self
    }
}

impl std::fmt::Display for Audit {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let source = match self.source {
            Source::Rules => "rule-only",
            Source::CloudAccepted => "cloud-advice-accepted",
            Source::CloudVetoed => "cloud-advice-vetoed",
            Source::CloudUnavailable => "cloud-unavailable",
        };
        write!(
            f,
            "Desktop dispatcher source={source} reason={}",
            self.reason
        )?;
        match self.block {
            Some(BlockReason::BriefField(block)) => {
                write!(
                    f,
                    " block=BriefTextDisclosure {}",
                    BriefReviewError::Field(block)
                )?;
            }
            Some(BlockReason::RequestTextDisclosure(refusal)) => {
                write!(f, " block=RequestTextDisclosure {refusal}")?;
            }
            Some(block) => write!(f, " block={block:?}")?,
            None => {}
        }
        if let Some(error) = self.provider_error {
            write!(f, " error={error:?}")?;
        }
        if let Some(validated) = self.validated_response {
            let response = if validated {
                "validated"
            } else {
                "not_validated"
            };
            write!(f, " approval=consumed response={response}")?;
        }
        Ok(())
    }
}

pub(super) struct Poll {
    pub(super) now: ResidentClock,
    pub(super) tick: i64,
    pub(super) telemetry: SituationTelemetry,
    pub(super) assessment: Option<SituationAssessment>,
    pub(super) wake_allowed: bool,
    pub(super) dismissal_cooldown: bool,
    pub(super) blocked: Option<BlockReason>,
}

pub(super) struct Dispatcher {
    seat: DispatcherSeat,
    approval: Option<Availability>,
    last_audit: Option<Audit>,
}

impl Dispatcher {
    pub(super) fn new(approval: Option<Availability>) -> Self {
        Self {
            seat: DispatcherSeat::default(),
            approval,
            last_audit: None,
        }
    }

    pub(super) fn interrupt(&mut self, tick: i64) {
        self.approval = None;
        self.seat.interrupt(tick);
    }

    fn log(&mut self, audit: Audit, wake_or_escalation: bool) {
        if wake_or_escalation
            || audit.validated_response.is_some()
            || self.last_audit != Some(audit)
        {
            eprintln!("{audit}");
            self.last_audit = Some(audit);
        }
    }

    pub(super) fn prepare_logged(
        &mut self,
        poll: Poll,
        observed: Availability,
        configured: impl FnOnce() -> bool,
    ) -> Option<Dispatch> {
        let wake_or_escalation = poll.wake_allowed
            || poll
                .assessment
                .is_some_and(|a| a.decision == SituationDecision::Escalate);
        self.prepare(poll, observed, configured)
            .inspect_err(|&audit| self.log(audit, wake_or_escalation))
            .ok()
    }

    #[cfg(test)]
    fn decide(
        &mut self,
        poll: Poll,
        observed: Availability,
        configured: impl FnOnce() -> bool,
        now_tick: impl FnOnce() -> i64,
        consult: impl FnOnce(
            &EscalationBrief,
            i64,
            Availability,
        ) -> Result<Option<BriefPlan>, ConsultError>,
    ) -> Audit {
        let work = match self.prepare(poll, observed, configured) {
            Ok(work) => work,
            Err(audit) => return audit,
        };
        let reply = consult(
            &work.brief,
            work.request.budget().deadline_ms,
            work.approved,
        );
        self.finish(now_tick(), work, reply)
    }

    fn prepare(
        &mut self,
        poll: Poll,
        observed: Availability,
        configured: impl FnOnce() -> bool,
    ) -> Result<Dispatch, Audit> {
        let eligibility = self
            .eligibility(&poll, observed, configured)
            .and_then(|approved| {
                let SituationTelemetry::Sample { valid_until_ms, .. } = poll.telemetry else {
                    return Err(Audit::rules("unavailable_telemetry"));
                };
                let at = poll.now.unix_ms;
                let expiry = at.saturating_add(valid_until_ms.saturating_sub(poll.tick));
                let brief =
                    brief(observed, at, expiry).map_err(|_| Audit::rules("budget_exhausted"))?;
                // Review the exact projection before opening the seat. The provider
                // checks the same bytes again when it seals the shorter-lived send.
                if let Err(error) = review_projection(&brief, approved, observed, at, expiry) {
                    self.approval = None;
                    return Err(match error {
                        ConsultError::Blocked(block) => Audit::blocked(block),
                        ConsultError::Provider(error) => Audit {
                            provider_error: Some(error),
                            ..Audit::rules("brief_projection_failed")
                        },
                    });
                }
                Ok(approved)
            });
        let cooldown = poll
            .assessment
            .is_some_and(|a| a.reason == SituationReason::DismissalCooldown);
        let step = self
            .seat
            .step(poll.tick, poll.telemetry, cooldown, eligibility.is_ok());
        let approved = eligibility?;
        let request = step.request.map_err(|reason| Audit::rules(reason.code()))?;
        // The resident is authoritative across gaps and different episode histories.
        if Some(step.assessment) != poll.assessment {
            return Err(Audit::rules("assessment_mismatch"));
        }
        let deadline = request.budget().deadline_ms;
        let expires = poll
            .now
            .unix_ms
            .saturating_add(deadline.saturating_sub(poll.tick));
        let brief = brief(observed, poll.now.unix_ms, expires)
            .map_err(|_| Audit::rules("budget_exhausted"))?;
        // Reserve the only approved attempt before handing it to transport.
        // A failed or superseded completion cannot authorize a replay.
        self.approval = None;
        Ok(Dispatch {
            brief,
            request,
            assessment: step.assessment,
            approved,
            observed,
            poll,
        })
    }

    fn finish(
        &mut self,
        tick: i64,
        work: Dispatch,
        reply: Result<Option<BriefPlan>, ConsultError>,
    ) -> Audit {
        let value = match &reply {
            Ok(Some(plan)) => Ok(advice_code(plan)),
            Ok(None) => Err(DispatcherFailure::Unavailable),
            Err(error) => Err(error.failure()),
        };
        let disposition = self.seat.finish(tick, work.request, value);
        let mut audit = match reply {
            Err(ConsultError::Blocked(block)) => Audit::blocked(block),
            Ok(None) => Audit::rules("not_configured"),
            _ => match disposition {
                DispatcherDisposition::Agreed => Audit {
                    source: Source::CloudAccepted,
                    ..Audit::rules(work.assessment.reason.code())
                },
                DispatcherDisposition::Vetoed => Audit {
                    source: Source::CloudVetoed,
                    ..Audit::rules(work.assessment.reason.code())
                },
                DispatcherDisposition::RulesOnly(reason @ DispatcherFallback::Failed(_)) => Audit {
                    source: Source::CloudUnavailable,
                    ..Audit::rules(reason.code())
                },
                DispatcherDisposition::RulesOnly(reason) => Audit::rules(reason.code()),
            },
        };
        if let Err(ConsultError::Provider(error)) = reply {
            audit.provider_error = Some(error);
        }
        audit.completed(matches!(reply, Ok(Some(_))))
    }

    fn eligibility(
        &mut self,
        poll: &Poll,
        observed: Availability,
        configured: impl FnOnce() -> bool,
    ) -> Result<Availability, Audit> {
        if let Some(block) = poll.blocked {
            self.approval = None;
            return Err(Audit::blocked(block));
        }
        if poll.tick >= EscalationBrief::MAX_LIFETIME_MS {
            self.approval = None;
        }
        if poll.dismissal_cooldown {
            return Err(Audit::rules(SituationReason::DismissalCooldown.code()));
        }
        let Some(assessment) = poll.assessment else {
            return Err(Audit::rules("unavailable_telemetry"));
        };
        if !matches!(
            assessment.reason,
            SituationReason::ContextClear | SituationReason::Recovering
        ) {
            return Err(Audit::rules(assessment.reason.code()));
        }
        if !poll.wake_allowed {
            return Err(Audit::rules("no_wake"));
        }
        let Some(approved) = self.approval else {
            return Err(Audit::rules("no_approval"));
        };
        if approved != observed {
            self.approval = None;
            return Err(Audit::blocked(BlockReason::AvailabilityMismatch));
        }
        if !configured() {
            self.approval = None;
            return Err(Audit::rules("not_configured"));
        }
        Ok(approved)
    }
}

pub(super) struct Dispatch {
    brief: EscalationBrief,
    request: DispatcherRequest,
    assessment: SituationAssessment,
    approved: Availability,
    observed: Availability,
    poll: Poll,
}

impl Dispatch {
    pub(super) fn run(
        self,
        control: &Control,
        start: Instant,
        flight: Flight,
        dispatcher: &mut Dispatcher,
    ) -> Result<(), cyberspine_agent::Error> {
        self.run_with(control, start, flight, dispatcher, Dispatch::consult)
    }

    fn run_with(
        self,
        control: &Control,
        start: Instant,
        flight: Flight,
        dispatcher: &mut Dispatcher,
        consult: impl FnOnce(
            &Dispatch,
            &Control,
            &Flight,
            BriefClock,
        ) -> Result<Option<BriefPlan>, ConsultError>,
    ) -> Result<(), cyberspine_agent::Error> {
        let clock = BriefClock {
            wall_at_poll: self.poll.now.unix_ms,
            tick_at_poll: self.poll.tick,
            start,
        };
        let reply = consult(&self, control, &flight, clock);
        let validated = matches!(reply, Ok(Some(_)));
        let (mut host, mut gate) = control.lock().inspect_err(|_| {
            dispatcher.log(
                Audit::blocked(BlockReason::ResidentStatusUnreadable).completed(validated),
                false,
            );
        })?;
        let reply = if gate.admits(&flight) && validated {
            let admitted = mcp_stdio::clock()
                .ok_or(BlockReason::ResidentStatusUnreadable)
                .and_then(|now| admit(&mut host, now, mcp_stdio::session(), Admission::Brief));
            gate.sync(&host);
            admitted.map_err(ConsultError::Blocked).and(reply)
        } else {
            reply
        };
        let audit = if gate.finish(&flight) {
            dispatcher.finish(clock.tick(), self, reply)
        } else {
            Audit::rules(DispatcherFallback::Superseded.code())
        };
        dispatcher.log(audit.completed(validated), false);
        Ok(())
    }

    fn consult(
        &self,
        control: &Control,
        flight: &Flight,
        clock: BriefClock,
    ) -> Result<Option<BriefPlan>, ConsultError> {
        let remaining = self
            .request
            .budget()
            .deadline_ms
            .saturating_sub(clock.tick());
        if remaining <= 0 {
            return Err(ConsultError::Provider(Error::Timeout));
        }
        let mut adapter = Adapter {
            recipient: PROVIDER,
            origin: deepseek::origin(),
            api: Api::ChatCompletions,
            model: deepseek::MODEL.into(),
            transport: LoggedTransport(deepseek::CurlTransport),
            clock,
            cancel: flight.cancel.clone(),
            timeout: TimeoutMs(remaining as u32),
        };
        consult(
            &mut adapter,
            &self.brief,
            self.approved,
            self.observed,
            |name| {
                let (_host, gate) = control.lock().ok()?;
                if gate.admits(flight) {
                    std::env::var_os(name)
                } else {
                    None
                }
            },
            || {
                let (mut host, mut gate) = control
                    .lock()
                    .map_err(|_| BlockReason::ResidentStatusUnreadable)?;
                if !gate.admits(flight) {
                    return Err(BlockReason::ResidentStatusUnreadable);
                }
                let result = admit(
                    &mut host,
                    mcp_stdio::clock().ok_or(BlockReason::ResidentStatusUnreadable)?,
                    mcp_stdio::session(),
                    Admission::Brief,
                );
                gate.sync(&host);
                result
            },
        )
    }
}

struct LoggedTransport<T>(T);

impl<T: Transport> Transport for LoggedTransport<T> {
    fn send(
        &mut self,
        request: &deepseek::Request<'_>,
        remaining_ms: u64,
        cancel: &Cancellation,
    ) -> Result<deepseek::Response, TransportError> {
        if cancel.is_cancelled() {
            return Err(TransportError::Cancelled);
        }
        eprintln!("Desktop dispatcher consult=send_attempt provider=deepseek");
        self.0.send(request, remaining_ms, cancel)
    }
}

fn brief(
    observed: Availability,
    at: i64,
    expires: i64,
) -> Result<EscalationBrief, cyberspine_topbrain::BriefError> {
    EscalationBrief::for_current_context(observed, Judgment::AssessUncertainty, at, expires)
}

fn review_projection(
    brief: &EscalationBrief,
    approved: Availability,
    observed: Availability,
    at: i64,
    expiry: i64,
) -> Result<(), ConsultError> {
    let payload = deepseek::shape_brief(brief, at)
        .map_err(|error| ConsultError::from_provider(error, None))?;
    review(
        &cyberspine_topbrain::Review {
            provider: PROVIDER,
            origin: &deepseek::origin(),
            api: Api::ChatCompletions,
            payload: &payload,
            expires_at_ms: expiry,
        },
        approved,
        observed,
    )
    .map_err(ConsultError::Blocked)
}

pub(super) fn review(
    review: &cyberspine_topbrain::Review<'_>,
    approved: Availability,
    observed: Availability,
) -> Result<(), BlockReason> {
    if approved != observed {
        Err(BlockReason::AvailabilityMismatch)
    } else if review.provider != PROVIDER || *review.origin != deepseek::origin() {
        Err(BlockReason::RouteMismatch)
    } else {
        review_brief_disclosure(review).map_err(BlockReason::RequestTextDisclosure)
    }
}

pub(super) fn session_block(session: Session) -> Option<BlockReason> {
    match session {
        Session::Locked => Some(BlockReason::SessionLocked),
        Session::Unknown => Some(BlockReason::SessionUnknown),
        Session::Unlocked => None,
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Admission {
    Brief,
    ApprovedJudgement,
}

pub(super) fn admit(
    host: &mut Host,
    now: ResidentClock,
    session: Session,
    admission: Admission,
) -> Result<(), BlockReason> {
    if let Some(block) = session_block(session) {
        return Err(block);
    }
    host.audited_status(now, session)
        .map_err(|_| BlockReason::ResidentStatusUnreadable)?;
    if host.policy().quiet() && admission == Admission::Brief {
        return Err(BlockReason::QuietHours);
    }
    if !host.policy().may_collect(SourceId::IdleTime) {
        return Err(BlockReason::ResidentStatusUnreadable);
    }
    Ok(())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ConsultError {
    Blocked(BlockReason),
    Provider(Error),
}

impl ConsultError {
    fn from_provider(error: Error, refusal: Option<BlockReason>) -> Self {
        match error {
            Error::DisclosureBlocked => {
                Self::Blocked(refusal.unwrap_or(BlockReason::DisclosureUnclassified))
            }
            Error::BriefDisclosureBlocked(block) => Self::Blocked(BlockReason::BriefField(block)),
            Error::ProviderMismatch => Self::Blocked(BlockReason::RouteMismatch),
            other => Self::Provider(other),
        }
    }

    fn failure(self) -> DispatcherFailure {
        match self {
            Self::Provider(Error::Timeout | Error::Expired | Error::Cancelled) => {
                DispatcherFailure::Timeout
            }
            Self::Provider(
                Error::InvalidEnvelope
                | Error::InvalidPlan
                | Error::TooLarge
                | Error::ForbiddenAction,
            ) => DispatcherFailure::Malformed,
            _ => DispatcherFailure::Unavailable,
        }
    }
}

fn consult<T: Transport, C: Clock>(
    adapter: &mut Adapter<T, C>,
    brief: &EscalationBrief,
    approved: Availability,
    observed: Availability,
    lookup: impl FnOnce(&str) -> Option<OsString>,
    mut admit: impl FnMut() -> Result<(), BlockReason>,
) -> Result<Option<BriefPlan>, ConsultError> {
    let mut block = None;
    GatedProvider {
        provider: adapter,
        sensitive: &TaintSet::default(),
        approve: &mut |disclosure| {
            block = review(disclosure, approved, observed)
                .and_then(|()| admit())
                .err();
            block.is_none()
        },
        audit: &mut |_| {},
        on_block: &mut |_| {},
    }
    .plan_deepseek_brief_with_env(brief, lookup)
    .map(|outcome| match outcome {
        deepseek::Outcome::NotConfigured => None,
        deepseek::Outcome::Plan(plan) => Some(plan),
    })
    .map_err(|kind| ConsultError::from_provider(kind, block))
}

fn advice_code(plan: &BriefPlan) -> &'static [u8] {
    // The existing brief protocol orders bounded, advisory recommendations.
    // The first recommendation determines the suggested level of attention.
    match plan.recommendations.first() {
        None => b"quiet:context_clear",
        Some(Advice::ReviewEvidence) => b"watch:recovering",
        Some(Advice::AskUser) => b"escalate:offline_sustained",
    }
}

#[cfg(test)]
mod tests;
