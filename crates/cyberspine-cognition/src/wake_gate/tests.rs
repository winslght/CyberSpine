use super::*;
use WakeDecision::*;
use WakeRequest::{NonUrgent, Urgent};
use std::str::FromStr;

fn fact(kind: &str, privacy: PrivacyLevel, payload: &str) -> Fact {
    Fact {
        id: kind.into(),
        source: format!("win.{kind}"),
        kind: kind.into(),
        privacy,
        observed_at_ms: 0,
        valid_until_ms: None,
        availability: Availability::Observed,
        dedupe_key: None,
        payload: FromStr::from_str(payload).unwrap(),
    }
}

fn signal(idle: Bucket) -> DesktopSignals {
    DesktopSignals {
        idle: Some(idle),
        foreground_change: false,
    }
}

#[test]
fn away_coalesces_with_a_bound_and_active_releases_once() {
    let mut gate = WakeGate::default();
    let away = signal(Bucket::Away);
    let active = signal(Bucket::Active);
    for _ in 0..=u16::MAX {
        assert_eq!(gate.step(0, away, NonUrgent), Suppressed);
    }
    assert_eq!(gate.step(0, away, Urgent), Legacy);
    assert_eq!(gate.step(1, active, WakeRequest::None), Quiet);
    assert_eq!(
        gate.step(1 + BUCKET_DWELL_MS, active, WakeRequest::None),
        Reevaluate {
            coalesced: u16::MAX
        }
    );
    assert_eq!(
        gate.step(1 + BUCKET_DWELL_MS, active, WakeRequest::None),
        Quiet
    );
}

#[test]
fn flapping_cannot_switch_the_stable_bucket() {
    let mut gate = WakeGate::default();
    for (now, bucket) in [
        (0, Bucket::Away),
        (1, Bucket::Active),
        (3_001, Bucket::Idle),
        (6_001, Bucket::Active),
        (9_001, Bucket::Away),
    ] {
        assert_eq!(gate.step(now, signal(bucket), NonUrgent), Suppressed);
    }
}

#[test]
fn missing_or_invalid_idle_falls_back_to_legacy_after_away() {
    let away = fact("idle_state", PrivacyLevel::Internal, r#"{"bucket":"away"}"#);
    let mut unavailable = away.clone();
    unavailable.availability = Availability::TemporarilyUnavailable;
    let mut expired = away.clone();
    expired.valid_until_ms = Some(1);
    let unknown = fact(
        "idle_state",
        PrivacyLevel::Internal,
        r#"{"bucket":"unknown"}"#,
    );
    let mislabeled = fact(
        "idle_state",
        PrivacyLevel::Sensitive,
        r#"{"bucket":"away"}"#,
    );
    for invalid in [
        None,
        Some(&unavailable),
        Some(&expired),
        Some(&unknown),
        Some(&mislabeled),
    ] {
        let mut gate = WakeGate::default();
        assert_eq!(
            gate.step(
                1,
                DesktopSignals::from_facts(1, Some(&away), None),
                NonUrgent
            ),
            Suppressed
        );
        assert_eq!(
            gate.step(1, DesktopSignals::from_facts(1, invalid, None), NonUrgent),
            Legacy
        );
        assert_eq!(
            gate.step(1, signal(Bucket::Active), WakeRequest::None),
            Quiet
        );
    }
}

#[test]
fn foreground_reevaluation_depends_on_the_event_not_the_app() {
    let active = fact(
        "idle_state",
        PrivacyLevel::Internal,
        r#"{"bucket":"active"}"#,
    );
    for app in [
        r#"{"app":"editor.exe","title":"private title","text":"private text"}"#,
        r#"{"app":"browser.exe","title":"a different title"}"#,
        "null",
    ] {
        let mut foreground = fact("foreground_app", PrivacyLevel::Sensitive, app);
        let input = DesktopSignals::from_facts(0, Some(&active), Some(&foreground));
        let (mut gate, decision, explanation) =
            decide_explained(WakeGate::default(), 0, input, WakeRequest::None);
        assert_eq!(decision, Reevaluate { coalesced: 0 });
        assert_eq!(explanation.reason(), WakeReason::ForegroundChanged);
        assert_eq!(explanation.coalesced_count(), CoalescedCount::None);
        assert_eq!(explanation.line(), "Woke after a foreground change.");

        foreground.availability = Availability::Unavailable;
        let input = DesktopSignals::from_facts(1, Some(&active), Some(&foreground));
        assert_eq!(gate.step(1, input, WakeRequest::None), Quiet);
    }
}

#[test]
fn each_gate_reason_has_a_stable_code_and_line() {
    let now = BUCKET_DWELL_MS;
    let fresh = WakeGate::default();
    let active = signal(Bucket::Active);
    let idle = signal(Bucket::Idle);
    let foreground = DesktopSignals {
        foreground_change: true,
        ..active
    };
    let stable_idle = WakeGate {
        stable: Some(Bucket::Idle),
        last_idle_wake_ms: Some(0),
        ..fresh
    };

    for (gate, signals, request, expected, code, line) in [
        (
            fresh,
            DesktopSignals::default(),
            Urgent,
            Legacy,
            "idle_state_unavailable",
            "Used the regular schedule because desktop activity was unavailable.",
        ),
        (
            fresh,
            active,
            Urgent,
            Legacy,
            "urgent_request",
            "Passed the urgent request to regular checks.",
        ),
        (
            fresh,
            active,
            NonUrgent,
            Legacy,
            "scheduled_request",
            "Used the regular schedule for a non-urgent request.",
        ),
        (
            fresh,
            active,
            WakeRequest::None,
            Quiet,
            "no_wake_requested",
            "Stayed quiet because no wake was due.",
        ),
        (
            fresh,
            signal(Bucket::Away),
            NonUrgent,
            Suppressed,
            "away_deferred",
            "Deferred a wake while the desktop was away (1 deferred request).",
        ),
        (
            stable_idle,
            idle,
            NonUrgent,
            Suppressed,
            "idle_rate_limited",
            "Deferred a wake because the last idle check was too recent (1 deferred request).",
        ),
        (
            stable_idle,
            foreground,
            WakeRequest::None,
            Suppressed,
            "idle_foreground_deferred",
            "Deferred a foreground wake while the desktop was idle (1 deferred request).",
        ),
        (
            fresh,
            foreground,
            WakeRequest::None,
            Reevaluate { coalesced: 0 },
            "foreground_changed",
            "Woke after a foreground change.",
        ),
        (
            WakeGate {
                stable: Some(Bucket::Away),
                candidate: Some((Bucket::Active, 0)),
                pending: 2,
                ..fresh
            },
            foreground,
            WakeRequest::None,
            Reevaluate { coalesced: 2 },
            "active_with_deferred_requests",
            "Woke to review deferred requests while the desktop was active (2–5 deferred requests).",
        ),
        (
            fresh,
            idle,
            NonUrgent,
            Reevaluate { coalesced: 0 },
            "idle_interval_ready",
            "Woke for a scheduled idle check.",
        ),
    ] {
        let (next, decision, explanation) = decide_explained(gate, now, signals, request);
        assert_eq!(decision, expected);
        assert_eq!(explanation.reason().code(), code);
        assert_eq!(explanation.line(), line);
        assert_eq!(
            WakeExplanation::from_code(code, explanation.coalesced_count()),
            explanation
        );

        let mut stepped = gate;
        assert_eq!(
            stepped.step_explained(now, signals, request),
            (decision, explanation)
        );
        assert_eq!(stepped, next);
    }
}

#[test]
fn explanation_keeps_only_bucketed_counts() {
    for (raw, expected) in [
        (0, CoalescedCount::None),
        (1, CoalescedCount::One),
        (2, CoalescedCount::TwoToFive),
        (5, CoalescedCount::TwoToFive),
        (6, CoalescedCount::SixOrMore),
        (u16::MAX, CoalescedCount::SixOrMore),
    ] {
        let gate = WakeGate {
            stable: Some(Bucket::Away),
            candidate: Some((Bucket::Active, 0)),
            pending: raw,
            ..WakeGate::default()
        };
        let (_, _, explanation) = decide_explained(
            gate,
            BUCKET_DWELL_MS,
            signal(Bucket::Active),
            WakeRequest::None,
        );
        assert_eq!(explanation.coalesced_count(), expected);
    }
}

#[test]
fn unknown_reason_codes_have_one_safe_fallback() {
    for code in ["unknown", "future_reason", "private title\nprivate text"] {
        let explanation = WakeExplanation::from_code(code, CoalescedCount::SixOrMore);
        assert_eq!(explanation.reason(), WakeReason::Unknown);
        assert_eq!(explanation.reason().code(), "unknown");
        assert_eq!(explanation.coalesced_count(), CoalescedCount::None);
        assert_eq!(explanation.line(), "Wake decision reason unavailable.");
    }
}

#[test]
fn idle_rate_limits_and_releases_one_coalesced_request() {
    let mut gate = WakeGate::default();
    let idle = signal(Bucket::Idle);
    assert_eq!(gate.step(0, idle, NonUrgent), Reevaluate { coalesced: 0 });
    assert_eq!(gate.step(IDLE_INTERVAL_MS - 1, idle, NonUrgent), Suppressed);
    assert_eq!(gate.step(IDLE_INTERVAL_MS, idle, WakeRequest::None), Quiet);
    assert_eq!(
        gate.step(IDLE_INTERVAL_MS, idle, NonUrgent),
        Reevaluate { coalesced: 1 }
    );
    assert_eq!(gate.step(IDLE_INTERVAL_MS, idle, NonUrgent), Suppressed);
}
