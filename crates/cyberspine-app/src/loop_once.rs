use crate::coarse_sensing::{CoarseSignals, POWER, PowerState, WIFI};
use cyberspine_cognition::wake_gate::residue::{
    CoarseReadings, IdlePeriod, TimedReading, WakeRule,
};
use cyberspine_cognition::wake_gate::{
    Activity, CoarseContext, CoarseDecision, Connectivity, Power, WakeReason,
};
use cyberspine_core::TimestampMs;
use cyberspine_disclosure::{Reason, TaintSet, Verdict};
use cyberspine_journal::episode::{Code, EpisodeJournal, LimbOutcome, MinuteBucket, WriteError};
use cyberspine_localmodel::{Decision, WakeAudit, WakeModelState, WakeReason as AuditReason};
use cyberspine_policy::sensor_permissions::{
    IDLE_SENSOR_ID, SensorOptIn, SensorPermissionRegistry,
};
use cyberspine_sensing_win::{IdleBucket, WifiConnectivity, WifiUnknownReason, poll_idle};
use cyberspine_topbrain::{
    Adapter, Advice, Api, BriefDisclosureBlock, BriefField, BriefPlan, Cancellation, Clock,
    EnvHttp, Error, EscalationBrief, GatedProvider, Judgment, ProviderId, Review, TimeoutMs,
};
use std::fmt;
use std::process::ExitCode;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

const TOP_BRAIN_TIMEOUT_MS: u32 = 10_000;
// This probe has no candidate confidence or trusted urgency signal.
const URGENT: bool = false;
const CONFIDENCE_MILLI: u16 = 0;

#[derive(Clone, Copy)]
enum IdleStatus {
    Off,
    Denied,
    Polled(IdleBucket),
}

#[derive(Clone, Copy)]
struct LoopClock {
    unix_ms: i64,
    started: Instant,
}

impl Clock for LoopClock {
    fn now_ms(&self) -> i64 {
        self.unix_ms.saturating_add(self.elapsed_ms() as i64)
    }

    fn elapsed_ms(&self) -> u64 {
        self.started.elapsed().as_millis() as u64
    }
}

pub(super) fn run(args: &[String]) -> ExitCode {
    let mut sense_power = false;
    let mut sense_wifi = false;
    let mut sense_idle = false;
    for arg in args {
        match arg.as_str() {
            "--sense-power" if !sense_power => sense_power = true,
            "--sense-wifi" if !sense_wifi => sense_wifi = true,
            "--sense-idle" if !sense_idle => sense_idle = true,
            _ => {
                eprintln!(
                    "Usage: CyberSpineResident --loop-once [--sense-power] [--sense-wifi] [--sense-idle]"
                );
                return ExitCode::from(2);
            }
        }
    }
    let Some(now_ms) = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|elapsed| i64::try_from(elapsed.as_millis()).ok())
    else {
        eprintln!("Loop could not read the system clock");
        return ExitCode::FAILURE;
    };

    let mut permissions = SensorPermissionRegistry::default();
    if sense_power {
        let Ok(opt_in) = SensorOptIn::record_explicit(POWER, now_ms) else {
            eprintln!("Power permission could not be registered");
            return ExitCode::FAILURE;
        };
        permissions.enable(opt_in);
    }
    if sense_wifi && let Ok(opt_in) = SensorOptIn::record_explicit(WIFI, now_ms) {
        permissions.enable(opt_in);
    }
    if sense_idle && let Ok(opt_in) = SensorOptIn::record_explicit(IDLE_SENSOR_ID, now_ms) {
        permissions.enable(opt_in);
    }

    let clock = LoopClock {
        unix_ms: now_ms,
        started: Instant::now(),
    };
    let CoarseSignals { wifi, power } = CoarseSignals::poll(&permissions);
    let idle = gated_idle(sense_idle, &permissions, poll_idle);
    match report(
        wifi,
        power,
        idle,
        clock,
        |brief| {
            // This identity belongs to the single route loaded for this invocation.
            let mut adapter = EnvHttp::from_env(ProviderId(1))?.into_adapter(
                clock,
                Cancellation::default(),
                TimeoutMs(TOP_BRAIN_TIMEOUT_MS),
            );
            with_disclosure_gate(&mut adapter, |provider| provider.plan_brief(brief))
        },
        |line| println!("{line}"),
    ) {
        Ok(status) => status,
        Err(_) => {
            eprintln!("Loop could not record its journal episode");
            ExitCode::FAILURE
        }
    }
}

fn with_disclosure_gate<T>(
    adapter: &mut Adapter<T, LoopClock>,
    plan: impl FnOnce(&mut GatedProvider<'_, T, LoopClock>) -> Result<BriefPlan, Error>,
) -> Result<BriefPlan, BriefCallError> {
    let mut refusal = None;
    let result = plan(&mut GatedProvider {
        provider: adapter,
        sensitive: &TaintSet::default(),
        approve: &mut |review| {
            refusal = review_brief_disclosure(review).err();
            refusal.is_none()
        },
        // The validated result below drives the episode and payload-free report.
        audit: &mut |_| {},
        on_block: &mut |_| {},
    });
    result.map_err(|error| match (error, refusal) {
        (Error::DisclosureBlocked, Some(refusal)) => BriefCallError::Review(refusal),
        _ => error.into(),
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum BriefReviewError {
    WrongApi,
    InvalidJson,
    MissingOrNonText(BriefField),
    Field(BriefDisclosureBlock),
}

impl fmt::Display for BriefReviewError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fn field_name(field: BriefField) -> &'static str {
            match field {
                BriefField::Model => "model",
                BriefField::SystemInstructions => "system",
                BriefField::CoarseBrief => "coarse_brief",
                BriefField::UnbudgetedCoarseBrief => "unbudgeted_coarse_brief",
            }
        }

        match *self {
            Self::WrongApi => f.write_str("review=WrongApi"),
            Self::InvalidJson => f.write_str("review=InvalidJson"),
            Self::MissingOrNonText(field) => {
                write!(f, "field={} review=MissingOrNonText", field_name(field))
            }
            Self::Field(BriefDisclosureBlock { field, rule }) => {
                write!(f, "field={} rule={rule:?}", field_name(field))
            }
        }
    }
}

pub(super) fn review_brief_disclosure(review: &Review<'_>) -> Result<(), BriefReviewError> {
    if review.api != Api::ChatCompletions {
        return Err(BriefReviewError::WrongApi);
    }
    let body: serde_json::Value =
        serde_json::from_slice(review.payload).map_err(|_| BriefReviewError::InvalidJson)?;
    let fields = [
        (BriefField::Model, &body["model"]),
        (
            BriefField::SystemInstructions,
            &body["messages"][0]["content"],
        ),
        (BriefField::CoarseBrief, &body["messages"][1]["content"]),
    ];
    TaintSet::try_plan(|gate| {
        for (field, value) in fields {
            let text = value
                .as_str()
                .ok_or(BriefReviewError::MissingOrNonText(field))?;
            if text.is_empty() {
                return Err(BriefReviewError::Field(BriefDisclosureBlock {
                    field,
                    rule: Reason::Empty,
                }));
            }
            for line in text.lines() {
                if let Verdict::Block(rule) = gate.check_text(line) {
                    return Err(BriefReviewError::Field(BriefDisclosureBlock {
                        field,
                        rule,
                    }));
                }
            }
        }
        Ok(())
    })
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum BriefCallError {
    Provider(Error),
    Review(BriefReviewError),
}

impl From<Error> for BriefCallError {
    fn from(error: Error) -> Self {
        match error {
            Error::BriefDisclosureBlocked(block) => Self::Review(BriefReviewError::Field(block)),
            error => Self::Provider(error),
        }
    }
}

impl fmt::Display for BriefCallError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Provider(error) => write!(f, "{error:?}"),
            Self::Review(refusal) => write!(f, "DisclosureBlocked {refusal}"),
        }
    }
}

fn report(
    wifi: Option<WifiConnectivity>,
    power: Option<PowerState>,
    idle: IdleStatus,
    clock: LoopClock,
    consult: impl FnOnce(&EscalationBrief) -> Result<BriefPlan, BriefCallError>,
    mut emit: impl FnMut(String),
) -> Result<ExitCode, WriteError> {
    let now_ms = clock.now_ms();
    let bucket = MinuteBucket::from_unix_ms(now_ms as u64);
    let signals = CoarseSignals { wifi, power };
    let situation = signals.situation_signals();
    let (connectivity, coarse_power) = (situation.connectivity, situation.power);
    let wifi_label = match wifi {
        Some(WifiConnectivity::Connected) => "connected",
        Some(WifiConnectivity::NotConnected) => "not-connected",
        Some(WifiConnectivity::Unknown(WifiUnknownReason::Unsupported)) => {
            "unavailable(unsupported)"
        }
        Some(WifiConnectivity::Unknown(_)) => "unknown",
        None => "unavailable(denied)",
    };
    let power_label = match power {
        Some(PowerState::Ac) => "Ac",
        Some(PowerState::Battery) => "Battery",
        Some(PowerState::Unknown) => "Unknown",
        None => "Unavailable(denied)",
    };
    let (idle_label, activity) = match idle {
        IdleStatus::Off => ("off", Activity::Unknown),
        IdleStatus::Denied => ("unavailable(denied)", Activity::Unknown),
        IdleStatus::Polled(IdleBucket::Unknown) if cfg!(windows) => {
            ("temporarily-unavailable", Activity::Unknown)
        }
        IdleStatus::Polled(IdleBucket::Unknown) => ("unavailable(unsupported)", Activity::Unknown),
        IdleStatus::Polled(bucket @ IdleBucket::Active) => (bucket.as_str(), Activity::Active),
        IdleStatus::Polled(bucket @ IdleBucket::OneToFiveMinutes) => {
            (bucket.as_str(), Activity::Idle { long: false })
        }
        IdleStatus::Polled(
            bucket @ (IdleBucket::FiveToThirtyMinutes | IdleBucket::ThirtyMinutesOrMore),
        ) => (bucket.as_str(), Activity::Idle { long: true }),
    };
    let context = CoarseContext {
        activity,
        connectivity,
        power: coarse_power,
        ..CoarseContext::default()
    };
    let idle_period = match activity {
        Activity::Active | Activity::Idle { long: false } => IdlePeriod::BelowLongIdle,
        Activity::Idle { long: true } => IdlePeriod::LongIdle,
        _ => IdlePeriod::Unknown,
    };
    let wifi_reading = wifi.map(|_| pass_reading(connectivity, now_ms));
    let power_reading = power.map(|_| pass_reading(coarse_power, now_ms));
    let idle_reading =
        matches!(idle, IdleStatus::Polled(_)).then(|| pass_reading(idle_period, now_ms));
    let readings = CoarseReadings {
        wifi: wifi_reading.as_slice(),
        power: power_reading.as_slice(),
        idle: idle_reading.as_slice(),
        ..CoarseReadings::default()
    };
    let shadow_line = match readings.classify(now_ms, URGENT, CONFIDENCE_MILLI) {
        WakeRule::Decided(..) => "residue=none",
        WakeRule::Residue(_) => "residue=ambiguous-shadow",
    };
    let (decision, reason) = context.decide_escalation(URGENT, CONFIDENCE_MILLI);
    let (label, code, wake) = match decision {
        CoarseDecision::AllowEscalation => {
            ("allow-escalation", Code::WakeEscalate, Decision::Escalate)
        }
        CoarseDecision::Suppress => ("suppress", Code::WakeQuiet, Decision::Quiet),
        CoarseDecision::Defer => ("defer", Code::WakeDeferred, Decision::Quiet),
    };
    let audit_reason = match reason {
        WakeReason::BatteryThreshold => AuditReason::BelowWakeThreshold,
        _ => AuditReason::Unknown,
    };
    let audit = WakeAudit::from_decision(Some(wake), audit_reason, WakeModelState::RulesOnly);

    // The idle observation is local to this pass. The brief keeps its existing inputs.
    let observed = connectivity != Connectivity::Unknown || coarse_power != Power::Unknown;
    let availability = signals.availability();
    let mut journal = EpisodeJournal::default();
    let id = journal.start()?;
    if observed || activity != Activity::Unknown {
        journal.record(id, bucket, Code::Sensed)?;
    }
    journal.record(id, bucket, code)?;
    let outcome = (decision == CoarseDecision::AllowEscalation).then(|| {
        EscalationBrief::for_current_context(
            availability,
            Judgment::AssessUncertainty,
            now_ms,
            now_ms.saturating_add(EscalationBrief::MAX_LIFETIME_MS),
        )
        .map_err(|_| BriefCallError::from(Error::InvalidInput))
        .and_then(|brief| consult(&brief))
    });
    let finished = MinuteBucket::from_unix_ms(clock.now_ms() as u64);
    let (top_brain, status) = match &outcome {
        None => ("skipped(local-gate)", ExitCode::SUCCESS),
        Some(Ok(_)) => {
            // A validated reply confirms the brief was sent. Failed calls leave both
            // stages unknown because the transport may have failed before sending.
            journal.record(id, bucket, Code::BriefSent)?;
            journal.record(id, finished, Code::PlanReceived)?;
            ("advisory-received", ExitCode::SUCCESS)
        }
        Some(Err(BriefCallError::Provider(Error::NotConfigured))) => {
            ("not-connected", ExitCode::SUCCESS)
        }
        Some(Err(_)) => ("failed", ExitCode::FAILURE),
    };
    journal.record_limb_receipt(id, finished, LimbOutcome::NotRun)?;

    for row in journal.rows() {
        emit(format!(
            "wifi={wifi_label} power={power_label} idle={idle_label} decision={label} coarse-reason={} \
             wake-audit=present [{audit}] top-brain:{top_brain} limb:not-wired \
             journal=in-memory [{row}]",
            reason.code()
        ));
    }
    emit(format!("decision={label} stage=local-gate"));
    match outcome {
        Some(Ok(plan)) => {
            let reviews = plan
                .recommendations
                .iter()
                .filter(|&&kind| kind == Advice::ReviewEvidence)
                .count();
            let total = plan.recommendations.len();
            let asks = total - reviews;
            emit(format!(
                "decision=advisory stage=top-brain recommendations={total} review_evidence={reviews} ask_user={asks}"
            ));
        }
        Some(Err(error)) if error != Error::NotConfigured.into() => {
            emit(format!("top-brain:failed reason={error}"));
        }
        _ => {}
    }
    emit(shadow_line.into());
    Ok(status)
}

fn pass_reading<T>(value: T, now_ms: TimestampMs) -> TimedReading<T> {
    // These observations are used only at this pass's assessment timestamp.
    TimedReading {
        value,
        observed_at_ms: now_ms,
        valid_until_ms: now_ms.saturating_add(1),
    }
}

fn gated_idle(
    requested: bool,
    permissions: &SensorPermissionRegistry,
    poll: impl FnOnce() -> IdleBucket,
) -> IdleStatus {
    if !requested {
        return IdleStatus::Off;
    }
    permissions
        .poll_idle(poll)
        .map_or(IdleStatus::Denied, IdleStatus::Polled)
}

#[cfg(test)]
mod tests {
    use super::*;
    use cyberspine_topbrain::{ApprovedDispatch, Origin, Route, Scheme, Transport, TransportError};
    use serde_json::{Value, json};

    struct FakeTransport {
        origin: Origin,
        requests: Vec<Value>,
        reply: Option<Result<Vec<u8>, TransportError>>,
    }

    impl Transport for FakeTransport {
        fn route(&self) -> Route<'_> {
            Route::Direct(ProviderId(1), &self.origin)
        }

        fn send(&mut self, dispatch: ApprovedDispatch<'_>) -> Result<Vec<u8>, TransportError> {
            dispatch.deliver(
                Route::Direct(ProviderId(1), &self.origin),
                |_, bytes, _, _| {
                    self.requests.push(serde_json::from_slice(bytes).unwrap());
                    self.reply.take().expect("only one request")
                },
            )
        }
    }

    fn test_clock() -> LoopClock {
        LoopClock {
            unix_ms: 60_000,
            started: Instant::now(),
        }
    }

    fn fake_call(reply: Result<Vec<u8>, TransportError>) -> (ExitCode, Vec<String>, Vec<Value>) {
        let origin = Origin::new(Scheme::Https, "provider.test", 443).unwrap();
        let clock = test_clock();
        let mut adapter = Adapter {
            recipient: ProviderId(1),
            origin: origin.clone(),
            api: Api::ChatCompletions,
            model: "fixture-model".into(),
            transport: FakeTransport {
                origin,
                requests: Vec::new(),
                reply: Some(reply),
            },
            clock,
            cancel: Cancellation::default(),
            timeout: TimeoutMs(TOP_BRAIN_TIMEOUT_MS),
        };
        let mut lines = Vec::new();
        let status = report(
            Some(WifiConnectivity::Connected),
            Some(PowerState::Ac),
            IdleStatus::Off,
            clock,
            |brief| {
                with_disclosure_gate(&mut adapter, |provider| {
                    provider.plan_brief_via_transport(brief)
                })
            },
            |line| lines.push(line),
        )
        .unwrap();
        (status, lines, adapter.transport.requests)
    }

    fn response(recommendations: &[&str]) -> Vec<u8> {
        json!({
            "id": "private-response-canary",
            "choices": [{
                "finish_reason": "stop",
                "message": {
                    "role": "assistant",
                    "content": json!({
                        "authority": "no_execution_authority",
                        "recommendations": recommendations
                    }).to_string()
                }
            }]
        })
        .to_string()
        .into_bytes()
    }

    #[test]
    fn escalate_sends_one_minimized_brief_and_reports_only_advice_counts() {
        let (status, lines, requests) = fake_call(Ok(response(&["ask_user", "review_evidence"])));
        assert_eq!(status, ExitCode::SUCCESS);
        let [request] = requests.as_slice() else {
            panic!("expected one reviewed request");
        };
        assert_eq!(
            request["messages"][1]["content"],
            "changes=unknown context=observed judgment=assess_uncertainty"
        );
        assert_eq!(request["stream"], false);
        assert_eq!(request["store"], false);
        assert!(!request.to_string().contains("win."));
        assert!(lines[0].contains("brief_sent=BriefSent@"));
        assert!(lines[0].contains("plan_received=PlanReceived@"));
        assert!(lines[0].contains("executed=NotRun@"));
        assert_eq!(
            lines[2],
            "decision=advisory stage=top-brain recommendations=2 review_evidence=1 ask_user=1"
        );
        let output = lines.join("\n");
        for private in [
            "private-response-canary",
            "assess_uncertainty",
            "fixture-model",
        ] {
            assert!(!output.contains(private));
        }
    }

    #[test]
    fn quiet_and_deferred_never_consult_the_endpoint() {
        for (wifi, power, decision) in [
            (None, Some(PowerState::Battery), "suppress"),
            (Some(WifiConnectivity::NotConnected), None, "defer"),
        ] {
            let mut lines = Vec::new();
            let status = report(
                wifi,
                power,
                IdleStatus::Off,
                test_clock(),
                |_| panic!("endpoint consulted"),
                |line| lines.push(line),
            )
            .unwrap();
            assert_eq!(status, ExitCode::SUCCESS);
            assert!(lines[0].contains("top-brain:skipped(local-gate)"));
            assert!(lines[0].contains("brief_sent=Unknown | plan_received=Unknown"));
            assert_eq!(lines[1], format!("decision={decision} stage=local-gate"));
            assert_eq!(&lines[2..], ["residue=none"]);
        }
    }

    #[test]
    fn call_failures_keep_the_episode_without_a_top_brain_decision() {
        for (reply, error) in [
            (Err(TransportError::HttpStatus), "HttpStatus"),
            (Err(TransportError::Timeout), "Timeout"),
            (Err(TransportError::TooLarge), "TooLarge"),
            (Ok(b"private-response-canary".to_vec()), "InvalidEnvelope"),
            (Ok(response(&["open_workspace"])), "ForbiddenAction"),
        ] {
            let (status, lines, requests) = fake_call(reply);
            assert_eq!(status, ExitCode::FAILURE);
            assert_eq!(requests.len(), 1);
            assert!(lines[0].contains("journal=in-memory"));
            assert!(lines[0].contains("brief_sent=Unknown | plan_received=Unknown"));
            assert!(lines[0].contains("executed=NotRun@"));
            assert_eq!(lines[2], format!("top-brain:failed reason={error}"));
            let output = lines.join("\n");
            for private in [
                "private-response-canary",
                "open_workspace",
                "stage=top-brain",
            ] {
                assert!(!output.contains(private));
            }
        }
    }

    #[test]
    fn disclosure_block_stops_transport_and_keeps_the_episode() {
        // Match a field in the shaped request outside the model and brief strings.
        let (status, lines, requests) =
            TaintSet::new(vec!["priority".into()]).during_plan(|| fake_call(Ok(response(&[]))));
        assert_eq!(status, ExitCode::FAILURE);
        assert!(requests.is_empty());
        assert!(lines[0].contains("journal=in-memory"));
        assert_eq!(
            lines[2],
            "top-brain:failed reason=DisclosureBlocked field=system rule=Sensitive"
        );
        assert!(!lines.join("\n").contains("priority"));
    }

    #[test]
    fn idle_request_without_idle_permission_never_polls_or_reports_a_bucket() {
        let mut permissions = SensorPermissionRegistry::default();
        permissions.enable(SensorOptIn::record_explicit(POWER, 0).unwrap());
        let idle = gated_idle(true, &permissions, || {
            panic!("denied idle sensor was polled")
        });
        let mut lines = Vec::new();
        let status = report(
            None,
            None,
            idle,
            test_clock(),
            |_| Err(Error::NotConfigured.into()),
            |line| lines.push(line),
        )
        .unwrap();
        assert_eq!(status, ExitCode::SUCCESS);
        assert!(lines[0].contains(" idle=unavailable(denied) decision="));
        assert!(lines[0].contains("sensed=Unknown"));
    }

    #[test]
    fn permitted_idle_reports_only_the_fixed_bucket_and_a_payload_free_episode() {
        let mut permissions = SensorPermissionRegistry::default();
        permissions.enable(SensorOptIn::record_explicit(IDLE_SENSOR_ID, 0).unwrap());
        for (bucket, label, decision, reason, wake, top_brain, wake_code, residue) in [
            (
                IdleBucket::Active,
                "active",
                "allow-escalation",
                "session_lock_unknown",
                "escalate",
                "not-connected",
                "WakeEscalate",
                "ambiguous-shadow",
            ),
            (
                IdleBucket::OneToFiveMinutes,
                "1-5m",
                "allow-escalation",
                "session_lock_unknown",
                "escalate",
                "not-connected",
                "WakeEscalate",
                "ambiguous-shadow",
            ),
            (
                IdleBucket::FiveToThirtyMinutes,
                "5-30m",
                "suppress",
                "long_idle_suppressed",
                "quiet",
                "skipped(local-gate)",
                "WakeQuiet",
                "none",
            ),
            (
                IdleBucket::ThirtyMinutesOrMore,
                "30m+",
                "suppress",
                "long_idle_suppressed",
                "quiet",
                "skipped(local-gate)",
                "WakeQuiet",
                "none",
            ),
        ] {
            let idle = gated_idle(true, &permissions, || bucket);
            let mut lines = Vec::new();
            let status = report(
                None,
                None,
                idle,
                test_clock(),
                |_| Err(Error::NotConfigured.into()),
                |line| lines.push(line),
            )
            .unwrap();
            assert_eq!(status, ExitCode::SUCCESS);
            assert_eq!(
                lines,
                [
                    format!(
                        "wifi=unavailable(denied) power=Unavailable(denied) idle={label} \
                         decision={decision} coarse-reason={reason} wake-audit=present \
                         [source=rules-only decision={wake} latency=unknown reason=unknown] \
                         top-brain:{top_brain} limb:not-wired journal=in-memory \
                         [Incomplete | sensed=Sensed@1m | wake_decision={wake_code}@1m | \
                         brief_sent=Unknown | plan_received=Unknown | action_proposed=Unknown | \
                         approval=Unknown | executed=NotRun@1m | result=Unknown]"
                    ),
                    format!("decision={decision} stage=local-gate"),
                    format!("residue={residue}"),
                ]
            );
        }
    }
}
