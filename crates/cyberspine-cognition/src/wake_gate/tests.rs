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
        r#"{"app":"editor.exe"}"#,
        r#"{"app":"browser.exe"}"#,
        "null",
    ] {
        let mut foreground = fact("foreground_app", PrivacyLevel::Sensitive, app);
        let input = DesktopSignals::from_facts(0, Some(&active), Some(&foreground));
        let (mut gate, decision) = decide(WakeGate::default(), 0, input, WakeRequest::None);
        assert_eq!(decision, Reevaluate { coalesced: 0 });

        foreground.availability = Availability::Unavailable;
        let input = DesktopSignals::from_facts(1, Some(&active), Some(&foreground));
        assert_eq!(gate.step(1, input, WakeRequest::None), Quiet);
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
