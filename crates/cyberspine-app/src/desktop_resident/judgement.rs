//! Coordinates the two advisory seats on one admitted foreground wake.
use super::{
    Clock, Error, Host, Session, SourceId, WorkspaceReviews, clock,
    control::{Control, Flight, Gate},
    session,
    top_brain::{self, Admission, BlockReason, BriefClock, Poll},
};
use cyberspine_cognition::wake_gate::{
    Connectivity, Power,
    situation::{SituationReason, SituationTelemetry},
};
use cyberspine_core::Availability;
use cyberspine_disclosure::TaintSet;
use cyberspine_ipc::{
    JudgementBlock, JudgementObservations, JudgementOutcome as Outcome, JudgementRound,
    LocalVerdict,
};
use cyberspine_topbrain::{
    Adapter, Advice, Api, BriefPlan, Cancellation, ChangeKind, Error as ProviderError,
    EscalationBrief, GatedProvider, Judgment, TimeoutMs, TransportError,
    deepseek::{self, JudgementSeat as Seat, Transport},
};
use std::{
    io::{Write, stderr},
    sync::Mutex,
    time::Instant,
};

const SEAT_TIMEOUT_MS: u32 = 8_000;

pub(super) enum LocalDecision {
    Quiet,
    Escalate,
}

pub(super) struct Round {
    record: JudgementRound,
    observed: Availability,
    recovering: bool,
}

#[derive(Debug, PartialEq, Eq)]
pub(super) struct LaunchApproval {
    pub(super) availability: Availability,
    pub(super) app: Option<String>,
}

pub(super) fn approval_pending(approval: Option<&LaunchApproval>, tick: i64) -> bool {
    approval.is_some() && tick < EscalationBrief::MAX_LIFETIME_MS
}

impl Round {
    pub(super) fn prepare(
        approval: &mut Option<LaunchApproval>,
        poll: Poll,
        app: Option<&str>,
        observed: Availability,
        reviews: &mut WorkspaceReviews,
        gate: &mut Gate,
    ) -> Option<(Self, Flight)> {
        // Match the same admitted foreground sample that will explain the round.
        // Other wakes leave the one-shot approval available for its intended app.
        let round_requested = poll.wake_allowed
            && approval.as_ref().is_some_and(|approval| {
                approval.app.as_deref().is_none_or(|expected| {
                    app.is_some_and(|seen| expected.eq_ignore_ascii_case(seen))
                })
            });
        let pending = approval_pending(approval.as_ref(), poll.tick);
        let blocked = poll
            .blocked
            .filter(|&reason| reason != BlockReason::QuietHours || !pending);
        if blocked.is_some() || !pending {
            *approval = None;
        }
        if !round_requested {
            return None;
        }
        let Ok(id) = WorkspaceReviews::new_judgement_id() else {
            let _ = writeln!(
                stderr().lock(),
                "Desktop judgement: cannot allocate a round ID"
            );
            return None;
        };
        let mut observations = JudgementObservations {
            app: app.map(str::to_owned),
            ..Default::default()
        };
        if let SituationTelemetry::Sample { context, .. } = poll.telemetry {
            observations.wifi_connected = match context.connectivity {
                Connectivity::Online => Some(true),
                Connectivity::Offline => Some(false),
                Connectivity::Unknown => None,
            };
            observations.on_battery = match context.power {
                Power::Ac => Some(false),
                Power::Battery => Some(true),
                Power::Unknown => None,
            };
        }
        let mut record = JudgementRound {
            id,
            at_ms: poll.now.unix_ms,
            local: LocalVerdict::NotRun,
            top_called: Some(false),
            outcome: Outcome::ContextBlocked,
            observations: Some(observations),
            block: None,
            decision_outcome: None,
        };
        if matches!(poll.telemetry, SituationTelemetry::Sample { context, .. } if context.connectivity == Connectivity::Offline)
        {
            record.outcome = Outcome::Offline;
        } else if let Some(blocked) = blocked {
            record.block = Some(match blocked {
                BlockReason::QuietHours => JudgementBlock::QuietHours,
                BlockReason::SessionLocked | BlockReason::SessionUnknown => JudgementBlock::Session,
                _ => JudgementBlock::Context,
            });
        } else if !poll.assessment.is_some_and(|assessment| {
            matches!(
                assessment.reason,
                SituationReason::ContextClear | SituationReason::Recovering
            )
        }) {
            record.block = Some(JudgementBlock::Context);
        } else if reviews.dismissal_cooldown_active(poll.tick) {
            record.block = Some(JudgementBlock::Cooldown);
        } else if approval.take().map(|approval| approval.availability) != Some(observed) {
            record.block = Some(JudgementBlock::Approval);
        } else {
            record.outcome = Outcome::Interrupted;
        }
        if record.outcome != Outcome::Interrupted {
            write(reviews, record);
            return None;
        }

        record.local = LocalVerdict::Pending;
        record.top_called = None;
        if reviews.write_judgement(&record).is_err() {
            let _ = writeln!(
                stderr().lock(),
                "Desktop judgement round={id}: history unavailable"
            );
            return None;
        }
        let flight = gate.begin();
        reviews.track_dispatch(flight.cancel.clone());
        Some((
            Self {
                record,
                observed,
                recovering: poll
                    .assessment
                    .is_some_and(|assessment| assessment.reason == SituationReason::Recovering),
            },
            flight,
        ))
    }

    pub(super) fn run(
        self,
        control: &Control,
        start: Instant,
        flight: Flight,
        reviews: &Mutex<WorkspaceReviews>,
    ) -> Result<(), Error> {
        let at = self.record.at_ms;
        let recovering = self.recovering;
        self.complete(
            control,
            &flight,
            reviews,
            |observed| {
                let (_, reply) = call(
                    Seat::Local,
                    observed,
                    at,
                    recovering,
                    control,
                    start,
                    &flight,
                );
                match reply?.recommendations.as_slice() {
                    [] => Ok(LocalDecision::Quiet),
                    [Advice::AskUser] => Ok(LocalDecision::Escalate),
                    _ => Err(Outcome::InvalidAdvice),
                }
            },
            |observed| {
                call(
                    Seat::TopBrain,
                    observed,
                    at,
                    recovering,
                    control,
                    start,
                    &flight,
                )
            },
            || Some((clock()?, session(), super::elapsed_ms(start))),
        )
    }

    pub(super) fn complete(
        mut self,
        control: &Control,
        flight: &Flight,
        reviews: &Mutex<WorkspaceReviews>,
        local: impl FnOnce(Availability) -> Result<LocalDecision, Outcome>,
        top: impl FnOnce(Availability) -> (bool, Result<BriefPlan, Outcome>),
        now: impl FnOnce() -> Option<(Clock, Session, i64)>,
    ) -> Result<(), Error> {
        self.record.top_called = Some(false);
        let mut advice_expires_at = None;
        match local(self.observed) {
            Ok(LocalDecision::Quiet) => {
                self.record.local = LocalVerdict::Quiet;
                self.record.outcome = Outcome::Quiet;
            }
            Ok(LocalDecision::Escalate) => {
                self.record.local = LocalVerdict::Escalate;
                let (sent, top) = top(self.observed);
                self.record.top_called = Some(sent);
                self.record.outcome = match top {
                    Ok(plan) if plan.recommendations.first() == Some(&Advice::AskUser) => {
                        advice_expires_at = Some(plan.expires_at_ms);
                        Outcome::ReviewAdvised
                    }
                    Ok(_) => Outcome::NoActionAdvised,
                    Err(outcome) => outcome,
                };
            }
            Err(outcome) => {
                self.record.local = LocalVerdict::Failed;
                self.record.outcome = outcome;
            }
        }

        let (mut host, mut gate) = control.lock()?;
        let current = now().filter(|&(now, session, _)| admit(&mut host, now, session));
        gate.sync(&host);
        let mut reviews = reviews.lock().map_err(|_| Error::Unavailable)?;
        if !gate.finish(flight) {
            self.record.decision_outcome = Some(self.record.outcome);
            self.record.outcome = Outcome::Superseded;
        } else if self.record.outcome == Outcome::ReviewAdvised {
            // Commit the advice before making the correlated card visible to IPC.
            if reviews.write_judgement(&self.record).is_err() {
                self.record.outcome = Outcome::CardUnavailable;
            } else if let Some((now, _, tick)) = current
                && advice_expires_at.is_some_and(|expires| now.unix_ms < expires)
            {
                self.record.outcome =
                    match reviews.offer_judgement(now.unix_ms, tick, self.record.id) {
                        Ok(true) => Outcome::CardPending,
                        _ => Outcome::CardUnavailable,
                    };
            } else {
                self.record.decision_outcome = Some(Outcome::ReviewAdvised);
                self.record.outcome = Outcome::ContextBlocked;
            }
        }
        write(&mut reviews, self.record);
        Ok(())
    }
}

fn admit(host: &mut Host, now: Clock, session: Session) -> bool {
    top_brain::admit(host, now, session, Admission::ApprovedJudgement).is_ok()
        && host.policy().may_collect(SourceId::ForegroundApp)
}

fn write(reviews: &mut WorkspaceReviews, record: JudgementRound) {
    let history = if reviews.write_judgement(&record).is_ok() {
        "recorded"
    } else {
        "unavailable"
    };
    let top = match record.top_called {
        Some(true) => "called",
        Some(false) => "not called",
        None => "unknown",
    };
    let local = match record.local {
        LocalVerdict::Pending => "pending",
        LocalVerdict::NotRun => "not called",
        LocalVerdict::Failed => "failed",
        LocalVerdict::Quiet => "quiet",
        LocalVerdict::Escalate => "escalate",
    };
    let _ = writeln!(
        stderr().lock(),
        "Desktop judgement round={} at_ms={} foreground change -> local seat: {local}, top brain: {top}, outcome: {:?}, history: {history}",
        record.id,
        record.at_ms,
        record.outcome,
    );
}

fn call(
    seat: Seat,
    observed: Availability,
    at: i64,
    recovering: bool,
    control: &Control,
    start: Instant,
    flight: &Flight,
) -> (bool, Result<BriefPlan, Outcome>) {
    let mut sent = false;
    let result = (|| {
        let now = clock().ok_or(Outcome::ContextBlocked)?;
        let clock = BriefClock {
            wall_at_poll: now.unix_ms,
            tick_at_poll: super::elapsed_ms(start),
            start,
        };
        let judgment = match seat {
            Seat::Local => Judgment::AssessUncertainty,
            Seat::TopBrain => Judgment::ChooseNextStep,
        };
        let brief = EscalationBrief::from_observations(
            observed,
            judgment,
            at,
            at.saturating_add(2 * i64::from(SEAT_TIMEOUT_MS)),
            [ChangeKind::WorkContext]
                .into_iter()
                .chain(recovering.then_some(ChangeKind::Availability)),
        )
        .map_err(|_| Outcome::ContextBlocked)?;
        let mut adapter = Adapter {
            recipient: top_brain::PROVIDER,
            origin: deepseek::origin(),
            api: Api::ChatCompletions,
            model: deepseek::MODEL.into(),
            transport: Attempt(&mut sent),
            clock,
            cancel: flight.cancel.clone(),
            timeout: TimeoutMs(SEAT_TIMEOUT_MS),
        };
        GatedProvider {
            provider: &mut adapter,
            sensitive: &TaintSet::default(),
            approve: &mut |disclosure| {
                let Ok((mut host, mut gate)) = control.lock() else {
                    return false;
                };
                let allowed = gate.admits(flight)
                    && top_brain::review(disclosure, observed, observed).is_ok()
                    && super::clock().is_some_and(|now| admit(&mut host, now, session()));
                gate.sync(&host);
                allowed && gate.admits(flight)
            },
            audit: &mut |_| {},
            on_block: &mut |_| {},
        }
        .judge_deepseek_brief_with_env(seat, &brief, |name| {
            let (_host, gate) = control.lock().ok()?;
            gate.admits(flight)
                .then(|| std::env::var_os(name))
                .flatten()
        })
        .map_err(provider_outcome)
        .and_then(|reply| match reply {
            deepseek::Outcome::Plan(plan) => Ok(plan),
            deepseek::Outcome::NotConfigured => Err(Outcome::NotConfigured),
        })
    })();
    (sent, result)
}

fn provider_outcome(error: ProviderError) -> Outcome {
    match error {
        ProviderError::Timeout | ProviderError::Expired => Outcome::TimedOut,
        ProviderError::Offline => Outcome::Offline,
        ProviderError::Cancelled => Outcome::Superseded,
        ProviderError::DisclosureBlocked | ProviderError::BriefDisclosureBlocked(_) => {
            Outcome::ContextBlocked
        }
        ProviderError::InvalidEnvelope
        | ProviderError::InvalidPlan
        | ProviderError::ForbiddenAction
        | ProviderError::TooLarge => Outcome::InvalidAdvice,
        _ => Outcome::ProviderUnavailable,
    }
}

struct Attempt<'a>(&'a mut bool);

impl Transport for Attempt<'_> {
    fn send(
        &mut self,
        request: &deepseek::Request<'_>,
        remaining_ms: u64,
        cancel: &Cancellation,
    ) -> Result<deepseek::Response, TransportError> {
        if cancel.is_cancelled() {
            return Err(TransportError::Cancelled);
        }
        *self.0 = true;
        deepseek::CurlTransport.send(request, remaining_ms, cancel)
    }
}
