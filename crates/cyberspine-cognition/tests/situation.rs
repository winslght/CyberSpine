use cyberspine_cognition::wake_gate::situation::{
    SituationDecision::{Escalate, Quiet, Unjudged, Watch},
    SituationJudge, SituationTelemetry,
};
use cyberspine_cognition::wake_gate::{Activity, CoarseContext, Connectivity, Power, SessionLock};
use cyberspine_cognition::{CognitionLoop, Limits};
use std::time::Duration;

const ONLINE: CoarseContext = CoarseContext {
    activity: Activity::Active,
    session_lock: SessionLock::Unlocked,
    connectivity: Connectivity::Online,
    power: Power::Ac,
};
const OFFLINE: CoarseContext = CoarseContext {
    connectivity: Connectivity::Offline,
    ..ONLINE
};

#[test]
fn sustained_offline_escalates_once_until_sustained_recovery() {
    let mut judge = SituationJudge::default();
    for (index, (context, expected)) in [
        (OFFLINE, (Watch, "offline_observed")),
        (OFFLINE, (Watch, "offline_observed")),
        (OFFLINE, (Escalate, "offline_sustained")),
        (OFFLINE, (Watch, "already_escalated")),
        (ONLINE, (Watch, "recovering")),
        (OFFLINE, (Watch, "already_escalated")),
        (ONLINE, (Watch, "recovering")),
        (ONLINE, (Quiet, "context_clear")),
        (OFFLINE, (Watch, "offline_observed")),
        (OFFLINE, (Watch, "offline_observed")),
        (OFFLINE, (Escalate, "offline_sustained")),
    ]
    .into_iter()
    .enumerate()
    {
        let assessment = judge.step(index as i64, context, false);
        assert_eq!((assessment.decision, assessment.reason.code()), expected);
    }
}

#[test]
fn isolated_offline_blips_never_escalate() {
    let mut judge = SituationJudge::default();
    assert_eq!(judge.step(0, ONLINE, false).decision, Quiet);
    for now in [1, 100_000, 200_000] {
        assert_eq!(judge.step(now, OFFLINE, false).decision, Watch);
        assert_eq!(judge.step(now + 1, ONLINE, false).decision, Watch);
        assert_eq!(judge.step(now + 2, ONLINE, false).decision, Quiet);
    }
}

#[test]
fn locked_unknown_and_long_idle_break_the_offline_streak() {
    for (blocked, expected) in [
        (
            CoarseContext {
                session_lock: SessionLock::Locked,
                ..OFFLINE
            },
            (Quiet, "locked"),
        ),
        (
            CoarseContext {
                activity: Activity::Locked,
                ..OFFLINE
            },
            (Quiet, "locked"),
        ),
        (
            CoarseContext {
                session_lock: SessionLock::Unknown,
                ..OFFLINE
            },
            (Unjudged, "unknown_context"),
        ),
        (
            CoarseContext {
                activity: Activity::Unknown,
                ..OFFLINE
            },
            (Unjudged, "unknown_context"),
        ),
        (
            CoarseContext {
                activity: Activity::IdleBucketUnknown,
                ..OFFLINE
            },
            (Unjudged, "unknown_context"),
        ),
        (
            CoarseContext {
                connectivity: Connectivity::Unknown,
                ..OFFLINE
            },
            (Unjudged, "unknown_context"),
        ),
        (
            CoarseContext {
                power: Power::Unknown,
                ..OFFLINE
            },
            (Unjudged, "unknown_context"),
        ),
        (
            CoarseContext {
                activity: Activity::Idle { long: true },
                ..OFFLINE
            },
            (Quiet, "long_idle"),
        ),
    ] {
        let mut judge = SituationJudge::default();
        assert_eq!(judge.step(0, OFFLINE, false).decision, Watch);
        assert_eq!(judge.step(1, OFFLINE, false).decision, Watch);
        for now in 2..6 {
            let assessment = judge.step(now, blocked, false);
            assert_eq!((assessment.decision, assessment.reason.code()), expected);
        }
        assert_eq!(judge.step(6, OFFLINE, false).decision, Watch);
        assert_eq!(judge.step(7, OFFLINE, false).decision, Watch);
    }
}

#[test]
fn telemetry_gaps_are_distinct_and_break_recovery_streaks() {
    use SituationTelemetry::{Empty, Sample, Unavailable};

    let online = |valid_until_ms| Sample {
        context: ONLINE,
        valid_until_ms,
    };
    let offline = |valid_until_ms| Sample {
        context: OFFLINE,
        valid_until_ms,
    };
    let mut judge = SituationJudge::default();
    for (now, telemetry, expected) in [
        (0, online(1), (Quiet, "context_clear")),
        (1, Empty, (Unjudged, "empty_telemetry")),
        (2, Unavailable, (Unjudged, "unavailable_telemetry")),
        (3, online(3), (Unjudged, "stale_telemetry")),
        (4, online(6), (Quiet, "context_clear")),
    ] {
        let assessment = judge.step_with_telemetry(now, telemetry, false);
        assert_eq!((assessment.decision, assessment.reason.code()), expected);
    }

    let mut judge = SituationJudge::default();
    for (now, telemetry, expected) in [
        (1, offline(2), (Watch, "offline_observed")),
        (2, offline(3), (Watch, "offline_observed")),
        (3, offline(4), (Escalate, "offline_sustained")),
        (4, online(5), (Watch, "recovering")),
        (5, offline(4), (Unjudged, "stale_telemetry")),
        (6, online(7), (Watch, "recovering")),
        (7, online(8), (Quiet, "context_clear")),
    ] {
        let assessment = judge.step_with_telemetry(now, telemetry, false);
        assert_eq!((assessment.decision, assessment.reason.code()), expected);
    }
}

#[test]
fn existing_dismissal_cooldown_keeps_a_sustained_episode_at_watch_until_expiry() {
    let mut cognition = CognitionLoop::new(Limits::default(), Duration::ZERO);
    let mut judge = SituationJudge::default();
    let kind = "open_workspace";
    cognition.record_dismissal(kind, 0);
    for (now, expected) in [
        (1, (Watch, "offline_observed")),
        (2, (Watch, "offline_observed")),
        (3, (Watch, "dismissal_cooldown")),
        (59_999, (Watch, "dismissal_cooldown")),
        (60_000, (Escalate, "offline_sustained")),
        (60_001, (Watch, "already_escalated")),
    ] {
        let assessment = judge.step(now, OFFLINE, !cognition.allows_proposal(kind, now));
        assert_eq!((assessment.decision, assessment.reason.code()), expected);
    }
}

#[test]
fn rollback_cannot_complete_a_streak_or_rearm_an_escalated_episode() {
    let mut judge = SituationJudge::default();
    assert_eq!(judge.step(10, OFFLINE, false).decision, Watch);
    assert_eq!(judge.step(20, OFFLINE, false).decision, Watch);
    for now in [19, 19, 20] {
        let assessment = judge.step(now, OFFLINE, false);
        assert_eq!(
            (assessment.decision, assessment.reason.code()),
            (Quiet, "clock_not_advanced"),
        );
    }
    assert_eq!(judge.step(21, OFFLINE, false).decision, Watch);
    assert_eq!(judge.step(22, OFFLINE, false).decision, Watch);
    assert_eq!(judge.step(23, OFFLINE, false).decision, Escalate);

    assert_eq!(judge.step(24, ONLINE, false).decision, Watch);
    assert_eq!(judge.step(23, ONLINE, false).decision, Quiet);
    assert_eq!(judge.step(25, ONLINE, false).decision, Watch);
    let assessment = judge.step(26, OFFLINE, false);
    assert_eq!(
        (assessment.decision, assessment.reason.code()),
        (Watch, "already_escalated")
    );
}
