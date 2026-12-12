use cyberspine_resident::governor::{Denial::*, Reading::*, WakeDecision::*, *};
use cyberspine_resident::*;
use std::num::NonZeroU32;

const SAFE: WakeFacts = WakeFacts {
    session: Session::Unlocked,
    thermal: Observed(Thermal::Cool),
    noise: Observed(Noise::Quiet),
    activity: Observed(Activity::Idle),
    on_battery: Observed(false),
};
const MODEL: WakeOrigin = WakeOrigin::Model(Urgency::Routine);

fn clock(ms: i64) -> Clock {
    Clock {
        unix_ms: ms,
        offset_minutes_east: 0,
    }
}

fn start(mut resident: Resident) -> Resident {
    assert_eq!(
        resident.apply(clock(0), Command::Start(Startup::FirstLaunch)),
        None
    );
    resident
}

fn wake(r: &mut Resident, ms: i64, tokens: u32) -> WakeDecision {
    r.request_wake(clock(ms), SAFE, MODEL, NonZeroU32::new(tokens).unwrap())
}

#[test]
fn flood_is_dropped_without_extending_cooldown_or_banking_retries() {
    let mut r = start(Resident::new(None));
    assert_eq!(wake(&mut r, 0, 1), AdmitWithinBudget);
    for _ in 0..10_000 {
        assert_eq!(wake(&mut r, 0, 1), Deny(Coalesced));
    }
    assert_eq!(wake(&mut r, 1, 1), AdmitWithinBudget);
    for ms in 2..30_001 {
        assert_eq!(wake(&mut r, ms, 1), Deny(Cooldown));
    }
    assert_eq!(wake(&mut r, 30_001, 510), AdmitWithinBudget);
    assert_eq!(wake(&mut r, 59_999, 1), Deny(WakeLimit));
    assert_eq!(wake(&mut r, 60_000, 1), AdmitWithinBudget);
}

#[test]
fn rolling_tokens_expire_individually_and_large_requests_cannot_wrap() {
    let mut r = start(Resident::with_wake_limits(
        None,
        WakeLimits {
            tokens_per_minute: NonZeroU32::MAX,
            ..WakeLimits::default()
        },
    ));
    assert_eq!(wake(&mut r, 59_999, 1), AdmitWithinBudget);
    assert_eq!(wake(&mut r, 60_000, u32::MAX), Deny(TokenLimit));
    assert_eq!(wake(&mut r, 60_000, u32::MAX - 1), AdmitWithinBudget);
    assert_eq!(wake(&mut r, 119_998, 1), Deny(TokenLimit));
    assert_eq!(wake(&mut r, 119_999, 2), Deny(TokenLimit));
    assert_eq!(wake(&mut r, 119_999, 1), AdmitWithinBudget);
}

#[test]
fn cooldown_outlives_minute_and_never_overflows() {
    let mut r = start(Resident::with_wake_limits(
        None,
        WakeLimits {
            burst: 1.try_into().unwrap(),
            cooldown_ms: 90_000.try_into().unwrap(),
            ..WakeLimits::default()
        },
    ));
    assert_eq!(wake(&mut r, 0, 1), AdmitWithinBudget);
    assert_eq!(wake(&mut r, 89_999, 1), Deny(Cooldown));
    assert_eq!(wake(&mut r, 90_000, 1), AdmitWithinBudget);
    assert_eq!(wake(&mut r, i64::MAX - 1, 1), AdmitWithinBudget);
    assert_eq!(wake(&mut r, i64::MAX, 1), Deny(Cooldown));
}

#[test]
fn rollback_after_denial_latches_recovery_and_preserves_budget() {
    let mut r = start(Resident::new(None));
    assert_eq!(wake(&mut r, 10, 512), AdmitWithinBudget);
    assert_eq!(wake(&mut r, 20, 1), Deny(TokenLimit));
    assert_eq!(wake(&mut r, 19, 1), Deny(ClockRollback));
    assert_eq!(wake(&mut r, 21, 1), Deny(Inactive));
    for command in [Command::AcknowledgeRecovery, Command::Resume] {
        assert_eq!(r.apply(clock(21), command), None);
    }
    assert_eq!(wake(&mut r, 21, 1), Deny(TokenLimit));
    assert_eq!(wake(&mut r, 60_010, 1), AdmitWithinBudget);
}

#[test]
fn missing_and_unsafe_facts_never_consume_capacity() {
    let mut r = start(Resident::new(None));
    for (facts, reason) in [
        (
            WakeFacts {
                thermal: Unavailable,
                ..SAFE
            },
            ThermalUnknown,
        ),
        (
            WakeFacts {
                thermal: TemporarilyUnavailable,
                ..SAFE
            },
            ThermalUnknown,
        ),
        (
            WakeFacts {
                thermal: Observed(Thermal::Elevated),
                ..SAFE
            },
            TooHot,
        ),
        (
            WakeFacts {
                noise: Unavailable,
                ..SAFE
            },
            NoiseUnknown,
        ),
        (
            WakeFacts {
                noise: TemporarilyUnavailable,
                ..SAFE
            },
            NoiseUnknown,
        ),
        (
            WakeFacts {
                noise: Observed(Noise::Loud),
                ..SAFE
            },
            TooLoud,
        ),
        (
            WakeFacts {
                activity: Unavailable,
                ..SAFE
            },
            ActivityUnknown,
        ),
        (
            WakeFacts {
                activity: TemporarilyUnavailable,
                ..SAFE
            },
            ActivityUnknown,
        ),
        (
            WakeFacts {
                activity: Observed(Activity::Active),
                ..SAFE
            },
            UserActive,
        ),
        (
            WakeFacts {
                on_battery: Unavailable,
                ..SAFE
            },
            PowerUnknown,
        ),
        (
            WakeFacts {
                on_battery: Observed(true),
                ..SAFE
            },
            OnBattery,
        ),
        (
            WakeFacts {
                session: Session::Unknown,
                ..SAFE
            },
            SessionBlocked,
        ),
    ] {
        assert_eq!(
            r.request_wake(clock(0), facts, MODEL, NonZeroU32::MAX),
            Deny(reason)
        );
    }
    assert_eq!(wake(&mut r, 0, 512), AdmitWithinBudget);
}

#[test]
fn local_quiet_hours_are_half_open_across_midnight() {
    let mut r = start(Resident::new(cyberspine_resident::QuietHours::new(
        22 * 60,
        7 * 60,
    )));
    for (ms, expected) in [
        (14 * 3_600_000 - 1, AdmitWithinBudget),
        (14 * 3_600_000, Deny(QuietHours)),
        (23 * 3_600_000 - 1, Deny(QuietHours)),
        (23 * 3_600_000, AdmitWithinBudget),
    ] {
        let local = Clock {
            offset_minutes_east: 480,
            ..clock(ms)
        };
        assert_eq!(
            r.request_wake(local, SAFE, MODEL, NonZeroU32::MIN),
            expected
        );
    }
}

#[test]
fn claimed_high_urgency_cannot_escalate_or_evade_limits() {
    let mut r = start(Resident::new(cyberspine_resident::QuietHours::new(1, 2)));
    assert_eq!(wake(&mut r, 0, 512), AdmitWithinBudget);
    for (ms, facts, reason) in [
        (1, SAFE, TokenLimit),
        (
            2,
            WakeFacts {
                activity: Observed(Activity::Active),
                ..SAFE
            },
            UserActive,
        ),
        (
            3,
            WakeFacts {
                thermal: Observed(Thermal::Critical),
                ..SAFE
            },
            TooHot,
        ),
        (60_000, SAFE, QuietHours),
    ] {
        for origin in [
            WakeOrigin::Advisory(Urgency::High),
            WakeOrigin::Model(Urgency::High),
        ] {
            assert_eq!(
                r.request_wake(clock(ms), facts, origin, NonZeroU32::MIN),
                Deny(reason)
            );
        }
    }
}

#[test]
fn only_observed_critical_heat_escalates_once_per_episode_even_in_quiet_hours() {
    use ReflexDecision::{Deny as Block, EscalateCriticalHeat};
    let mut r = start(Resident::new(cyberspine_resident::QuietHours::new(0, 1)));
    let critical = Observed(Thermal::Critical);
    for (thermal, expected) in [
        (Observed(Thermal::Elevated), Block(NoCriticalReflex)),
        (critical, EscalateCriticalHeat),
        (Unavailable, Block(ThermalUnknown)),
        (critical, Block(Coalesced)),
        (Observed(Thermal::Cool), Block(NoCriticalReflex)),
        (critical, EscalateCriticalHeat),
    ] {
        assert_eq!(
            r.check_heat_reflex(clock(0), Session::Unlocked, thermal),
            expected
        );
    }
    assert_eq!(wake(&mut r, 60_000, 512), AdmitWithinBudget);
    assert_eq!(r.apply(clock(60_000), Command::Pause(Pause::Full)), None);
    assert_eq!(
        r.check_heat_reflex(clock(60_000), Session::Unlocked, critical),
        Block(Paused)
    );
}

#[test]
fn verified_restart_cannot_refill_a_spent_minute() {
    let mut r = start(Resident::new(None));
    assert_eq!(wake(&mut r, 0, 512), AdmitWithinBudget);
    let mut restored = Resident::restart(
        None,
        clock(1),
        r.lifecycle_snapshot().unwrap(),
        RestartPolicy::ResumeRunning,
    );
    assert_eq!(wake(&mut restored, 60_000, 1), Deny(RestartCooldown));
    assert_eq!(wake(&mut restored, 60_001, 1), AdmitWithinBudget);
}

#[test]
fn restart_rollback_cannot_age_out_the_hold_during_recovery() {
    let mut r = start(Resident::new(None));
    assert_eq!(wake(&mut r, 90_000, 512), AdmitWithinBudget);
    let mut restored = Resident::restart(
        None,
        clock(0),
        r.lifecycle_snapshot().unwrap(),
        RestartPolicy::ResumeRunning,
    );
    assert_eq!(restored.recovery(), Some(RecoveryEvent::ClockRollback));
    for command in [Command::AcknowledgeRecovery, Command::Resume] {
        assert_eq!(restored.apply(clock(90_000), command), None);
    }
    assert_eq!(wake(&mut restored, 90_000, 1), Deny(RestartCooldown));
    assert_eq!(wake(&mut restored, 150_000, 1), AdmitWithinBudget);
}

#[test]
fn settings_caps_share_reservations_with_wakes_and_bound_burst_duration() {
    use std::time::Duration;
    let mut resident = start(Resident::new(None));
    let caps = ModelCaps {
        calls_per_minute: 1,
        generated_tokens: 4,
        timeout: Duration::from_millis(25),
    };
    let burst = |r: &Resident| {
        r.budget(
            Budget {
                local_model_burst: Duration::from_secs(1),
                ..Budget::default()
            },
            Conditions {
                on_battery: false,
                fan_noise: false,
            },
        )
        .local_model_burst
    };
    resident.set_model_caps(ModelCaps {
        calls_per_minute: 0,
        ..caps
    });
    assert_eq!(burst(&resident), Duration::ZERO);
    assert_eq!(wake(&mut resident, 0, 1), Deny(WakeLimit));
    resident.set_model_caps(caps);
    assert_eq!(burst(&resident), caps.timeout);
    assert_eq!(
        resident
            .reserve_inference(clock(0))
            .unwrap()
            .generated_tokens,
        4
    );
    resident.set_model_caps(caps);
    assert_eq!(wake(&mut resident, 59_999, 1), Deny(WakeLimit));
    assert_eq!(wake(&mut resident, 60_000, 1), AdmitWithinBudget);
    assert!(resident.reserve_inference(clock(60_001)).is_none());
}

#[test]
fn missing_offset_suppresses_ordinary_wakes_without_spending_or_blocking_heat_reflex() {
    let mut r = start(Resident::new(None));
    let unknown = Clock::sample(1, &WindowsOffsetStub);
    assert_eq!(
        r.request_wake(unknown, SAFE, MODEL, NonZeroU32::MIN),
        Deny(QuietHours)
    );
    assert_eq!(
        r.check_heat_reflex(unknown, Session::Unlocked, Observed(Thermal::Critical)),
        ReflexDecision::EscalateCriticalHeat
    );
    assert_eq!(wake(&mut r, 2, 512), AdmitWithinBudget);
}
