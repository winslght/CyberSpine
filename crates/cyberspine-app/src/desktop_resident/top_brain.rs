use super::Host;
use crate::{loop_once::approve_brief_disclosure, mcp_stdio};
use cyberspine_agent::resident::{Clock as ResidentClock, Session, SourceId};
use cyberspine_cognition::wake_gate::{
    dispatcher::{DispatcherDisposition, DispatcherFailure, DispatcherFallback, DispatcherSeat},
    situation::{SituationAssessment, SituationReason, SituationTelemetry},
};
use cyberspine_core::Availability;
use cyberspine_disclosure::TaintSet;
use cyberspine_topbrain::{
    Adapter, Advice, Api, BriefPlan, Cancellation, Clock, Error, EscalationBrief, GatedProvider,
    Judgment, ProviderId, TimeoutMs,
    deepseek::{self, Transport},
};
use std::{sync::Mutex, time::Instant};

const PROVIDER: ProviderId = ProviderId(1);

// Use one elapsed clock for the sample, transport, and advice completion.
#[derive(Clone, Copy)]
struct BriefClock {
    wall_at_poll: i64,
    tick_at_poll: i64,
    start: Instant,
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
    BriefTextDisclosure,
    RequestTextDisclosure,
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
struct Audit {
    source: Source,
    reason: &'static str,
    block: Option<BlockReason>,
}

impl Audit {
    fn rules(reason: &'static str) -> Self {
        Self {
            source: Source::Rules,
            reason,
            block: None,
        }
    }

    fn blocked(block: BlockReason) -> Self {
        Self {
            block: Some(block),
            ..Self::rules("disclosure_blocked")
        }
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
        if let Some(block) = self.block {
            write!(f, " block={block:?}")?;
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

    pub(super) fn observe(
        &mut self,
        host: &Mutex<Host>,
        start: Instant,
        poll: Poll,
        observed: Availability,
    ) {
        let clock = BriefClock {
            wall_at_poll: poll.now.unix_ms,
            tick_at_poll: poll.tick,
            start,
        };
        let audit = self.decide(
            poll,
            observed,
            || std::env::var_os(deepseek::API_KEY_ENV).is_some_and(|key| !key.is_empty()),
            || clock.tick(),
            |brief, deadline, approved| {
                let remaining = deadline.saturating_sub(clock.tick());
                if remaining <= 0 {
                    return Err(ConsultError::Provider(Error::Timeout));
                }
                let mut adapter = deepseek::adapter(
                    PROVIDER,
                    clock,
                    Cancellation::default(),
                    TimeoutMs(remaining as u32),
                );
                let admit_now = || {
                    admit(
                        host,
                        mcp_stdio::clock().ok_or(BlockReason::ResidentStatusUnreadable)?,
                        mcp_stdio::session(),
                    )
                };
                let reply = consult(&mut adapter, brief, approved, observed, admit_now)?;
                if reply.is_some() {
                    admit_now().map_err(ConsultError::Blocked)?;
                }
                Ok(reply)
            },
        );
        if self.last_audit != Some(audit) {
            eprintln!("{audit}");
            self.last_audit = Some(audit);
        }
    }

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
                if let Err(block) = review_projection(&brief, approved, observed, at, expiry) {
                    self.approval = None;
                    return Err(Audit::blocked(block));
                }
                Ok(approved)
            });
        let cooldown = poll
            .assessment
            .is_some_and(|a| a.reason == SituationReason::DismissalCooldown);
        let step = self
            .seat
            .step(poll.tick, poll.telemetry, cooldown, eligibility.is_ok());
        let approved = match eligibility {
            Ok(approved) => approved,
            Err(audit) => return audit,
        };
        let request = match step.request {
            Ok(request) => request,
            Err(reason) => return Audit::rules(reason.code()),
        };
        // The resident is authoritative. A gap or a different episode history
        // at this seat cannot replace the resident's decision or draft.
        if Some(step.assessment) != poll.assessment {
            return Audit::rules("assessment_mismatch");
        }
        let deadline = request.budget().deadline_ms;
        let expires = poll
            .now
            .unix_ms
            .saturating_add(deadline.saturating_sub(poll.tick));
        let Ok(brief) = brief(observed, poll.now.unix_ms, expires) else {
            return Audit::rules("budget_exhausted");
        };
        self.approval = None;
        let reply = consult(&brief, deadline, approved);
        let value = match &reply {
            Ok(Some(plan)) => Ok(advice_code(plan)),
            Ok(None) => Err(DispatcherFailure::Unavailable),
            Err(error) => Err(error.failure()),
        };
        let disposition = self.seat.finish(now_tick(), request, value);
        match reply {
            Err(ConsultError::Blocked(block)) => Audit::blocked(block),
            Ok(None) => Audit::rules("not_configured"),
            _ => match disposition {
                DispatcherDisposition::Agreed => Audit {
                    source: Source::CloudAccepted,
                    ..Audit::rules(step.assessment.reason.code())
                },
                DispatcherDisposition::Vetoed => Audit {
                    source: Source::CloudVetoed,
                    ..Audit::rules(step.assessment.reason.code())
                },
                DispatcherDisposition::RulesOnly(reason @ DispatcherFallback::Failed(_)) => Audit {
                    source: Source::CloudUnavailable,
                    ..Audit::rules(reason.code())
                },
                DispatcherDisposition::RulesOnly(reason) => Audit::rules(reason.code()),
            },
        }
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
) -> Result<(), BlockReason> {
    let payload = deepseek::shape_brief(brief, at).map_err(|_| BlockReason::BriefTextDisclosure)?;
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
}

fn review(
    review: &cyberspine_topbrain::Review<'_>,
    approved: Availability,
    observed: Availability,
) -> Result<(), BlockReason> {
    if approved != observed {
        Err(BlockReason::AvailabilityMismatch)
    } else if review.provider != PROVIDER || *review.origin != deepseek::origin() {
        Err(BlockReason::RouteMismatch)
    } else if !approve_brief_disclosure(review) {
        Err(BlockReason::RequestTextDisclosure)
    } else {
        Ok(())
    }
}

pub(super) fn session_block(session: Session) -> Option<BlockReason> {
    match session {
        Session::Locked => Some(BlockReason::SessionLocked),
        Session::Unknown => Some(BlockReason::SessionUnknown),
        Session::Unlocked => None,
    }
}

fn admit(host: &Mutex<Host>, now: ResidentClock, session: Session) -> Result<(), BlockReason> {
    if let Some(block) = session_block(session) {
        return Err(block);
    }
    let mut host = host
        .lock()
        .map_err(|_| BlockReason::ResidentStatusUnreadable)?;
    host.audited_status(now, session)
        .map_err(|_| BlockReason::ResidentStatusUnreadable)?;
    if host.policy().quiet() {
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
    .plan_deepseek_brief(brief)
    .map(|outcome| match outcome {
        deepseek::Outcome::NotConfigured => None,
        deepseek::Outcome::Plan(plan) => Some(plan),
    })
    .map_err(|kind| match kind {
        Error::DisclosureBlocked => {
            ConsultError::Blocked(block.unwrap_or(BlockReason::BriefTextDisclosure))
        }
        Error::ProviderMismatch => ConsultError::Blocked(BlockReason::RouteMismatch),
        other => ConsultError::Provider(other),
    })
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
