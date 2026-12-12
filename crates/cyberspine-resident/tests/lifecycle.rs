use Command::{
    AcknowledgeRecovery, DrainProgress, Report, Resume, SetEnabled, Shutdown, Start, Tick,
};
use SourceId::{IdleTime, Power};
use cyberspine_resident::*;
use std::time::Duration;

fn clock(unix_ms: i64) -> Clock {
    Clock {
        unix_ms,
        offset_minutes_east: 0,
    }
}

fn step(r: &mut Resident, ms: i64, command: Command) {
    assert_eq!(r.apply(clock(ms), command), None);
}

fn running() -> Resident {
    let mut r = Resident::new(None);
    step(&mut r, 0, Start(Startup::FirstLaunch));
    step(&mut r, 0, SetEnabled(Power, true));
    r
}

const LIMITS: Budget = Budget {
    idle_tick: Duration::from_millis(2),
    local_model_burst: Duration::from_millis(50),
};
const AC: Conditions = Conditions {
    on_battery: false,
    fan_noise: false,
};

#[test]
fn only_start_can_open_the_gate() {
    let mut r = Resident::new(None);
    for cmd in [Resume, SetEnabled(Power, true), DrainProgress(0)] {
        step(&mut r, 1, cmd);
        assert_eq!(r.state(), State::Starting);
        assert_eq!(r.budget(LIMITS, AC), Budget::default());
    }
    step(&mut r, 1, Start(Startup::FirstLaunch));
    assert_eq!(r.state(), State::Running);
    assert!(!r.may_collect(Power));
}

#[test]
fn pause_modes_preserve_source_choices() {
    let mut r = running();
    step(&mut r, 1, Command::Pause(Pause::Sensing));
    assert!(!r.may_collect(Power));
    assert_eq!(r.budget(LIMITS, AC), LIMITS);
    step(&mut r, 2, Command::Pause(Pause::Full));
    assert_eq!(r.budget(LIMITS, AC), Budget::default());
    step(&mut r, 3, Start(Startup::FirstLaunch));
    assert!(!r.may_collect(Power));
    step(&mut r, 4, Resume);
    assert!(r.may_collect(Power));
}

#[test]
fn snapshot_is_exactly_four_typed_fields_and_changes_only_on_transition() {
    let mut r = running();
    step(&mut r, 1, Report(Power, Health::Observed));
    step(&mut r, 2, Report(Power, Health::Observed));
    step(&mut r, 3, SetEnabled(Power, true));
    let [
        SourceStatus {
            id,
            enabled,
            health,
            changed_at_ms,
        },
    ] = r.snapshot()[..]
    else {
        panic!()
    };
    assert_eq!(
        (id, enabled, health, changed_at_ms),
        (Power, true, Health::Observed, 1)
    );
}

#[test]
fn disabling_is_independent_and_rejects_late_reports() {
    let mut r = running();
    step(&mut r, 1, SetEnabled(IdleTime, true));
    step(&mut r, 2, SetEnabled(Power, false));
    step(&mut r, 3, Report(Power, Health::Observed));
    assert!(r.may_collect(IdleTime));
    assert!(!r.may_collect(Power));
    let status = *r.snapshot().last().unwrap();
    assert_eq!(
        status,
        SourceStatus {
            id: Power,
            enabled: false,
            health: Health::Unavailable,
            changed_at_ms: 2
        }
    );
    step(&mut r, 4, SetEnabled(Power, true));
    assert_eq!(r.snapshot()[1].health, Health::TemporarilyUnavailable);
}

#[test]
fn overnight_utc_plus_eight_is_half_open() {
    let mut r = Resident::new(Some(QuietHours::new(22 * 60, 7 * 60).unwrap()));
    step(&mut r, 0, Start(Startup::FirstLaunch));
    let hour = 3_600_000;
    for (unix_ms, expected) in [
        (14 * hour - 1, false),
        (14 * hour, true),
        (16 * hour, true),
        (23 * hour - 1, true),
        (23 * hour, false),
    ] {
        assert_eq!(
            r.apply(
                Clock {
                    unix_ms,
                    offset_minutes_east: 480
                },
                Tick
            ),
            None
        );
        assert_eq!(r.quiet(), expected);
        assert_eq!(r.budget(LIMITS, AC).local_model_burst.is_zero(), expected);
    }
}

#[test]
fn offset_changes_do_not_trigger_rollback() {
    assert!(QuietHours::new(1, 1).is_none());
    assert!(QuietHours::new(0, 1440).is_none());
    let mut r = Resident::new(Some(QuietHours::new(60, 120).unwrap()));
    step(&mut r, 0, Start(Startup::FirstLaunch));
    for (offset, expected) in [(120, false), (60, true), (-60, false)] {
        assert_eq!(
            r.apply(
                Clock {
                    unix_ms: 0,
                    offset_minutes_east: offset
                },
                Tick
            ),
            None
        );
        assert_eq!(r.quiet(), expected);
    }
}

#[test]
fn invalid_offset_blocks_collection() {
    let mut r = running();
    assert_eq!(
        r.apply(
            Clock {
                unix_ms: 1,
                offset_minutes_east: 1440
            },
            Tick
        ),
        Some(RecoveryEvent::InvalidOffset)
    );
    assert!(!r.may_collect(Power));
}

#[test]
fn rollback_cannot_be_cleared_by_time_or_resume_alone() {
    let mut r = running();
    step(&mut r, 100, Tick);
    assert_eq!(
        r.apply(clock(99), AcknowledgeRecovery),
        Some(RecoveryEvent::ClockRollback)
    );
    assert_eq!(r.high_water_ms(), Some(100));
    step(&mut r, 100, Resume);
    step(&mut r, 101, Command::Pause(Pause::Sensing));
    assert_eq!(r.state(), State::Paused(Pause::Full));
    assert_eq!(r.recovery(), Some(RecoveryEvent::ClockRollback));
    step(&mut r, 102, AcknowledgeRecovery);
    assert!(!r.may_collect(Power));
    step(&mut r, 103, Resume);
    assert!(r.may_collect(Power));
}

#[test]
fn bad_restart_fails_closed() {
    for (input, reason) in [
        (Startup::Unknown, RecoveryEvent::UnknownState),
        (Startup::Corrupt, RecoveryEvent::CorruptState),
        (
            Startup::Verified {
                pause: None,
                last_unix_ms: 10,
            },
            RecoveryEvent::ClockRollback,
        ),
    ] {
        let mut r = Resident::new(None);
        assert_eq!(r.apply(clock(9), Start(input)), Some(reason));
        step(&mut r, 11, Resume);
        assert_eq!(r.state(), State::Paused(Pause::Full));
        assert_eq!(
            r.classify(RestartItem::PendingApproval { expires_at_ms: 12 }),
            Disposition::Expire
        );
    }
}

#[test]
fn verified_restart_preserves_pause_and_expires_at_deadline() {
    use RestartItem::*;
    for pause in [None, Some(Pause::Sensing), Some(Pause::Full)] {
        let mut r = Resident::new(None);
        step(
            &mut r,
            10,
            Start(Startup::Verified {
                pause,
                last_unix_ms: 9,
            }),
        );
        assert_eq!(r.state(), pause.map_or(State::Running, State::Paused));
        assert_eq!(r.classify(Ledger), Disposition::Retain);
        assert_eq!(r.classify(Cooldown), Disposition::Retain);
        assert_eq!(r.classify(InFlightTopBrainPlan), Disposition::Expire);
        for expires_at_ms in [9, 10] {
            assert_eq!(
                r.classify(PendingApproval { expires_at_ms }),
                Disposition::Expire
            );
        }
        assert_eq!(
            r.classify(PendingApproval { expires_at_ms: 11 }),
            Disposition::RequireReview
        );
    }
}

#[test]
fn shutdown_waits_for_host_and_never_reopens() {
    let mut r = running();
    for cmd in [Shutdown, DrainProgress(2), Resume, DrainProgress(1)] {
        step(&mut r, 5, cmd);
        assert_eq!(r.state(), State::Draining);
        assert!(!r.may_collect(Power));
        assert_eq!(r.budget(LIMITS, AC), Budget::default());
    }
    assert_eq!(
        r.apply(clock(4), DrainProgress(0)),
        Some(RecoveryEvent::ClockRollback)
    );
    step(&mut r, 6, Start(Startup::FirstLaunch));
    assert_eq!(r.state(), State::Stopped);
}

#[test]
fn battery_or_fan_noise_suppresses_only_bursts() {
    let r = running();
    for (on_battery, fan_noise) in [(true, false), (false, true), (true, true)] {
        assert_eq!(
            r.budget(
                LIMITS,
                Conditions {
                    on_battery,
                    fan_noise
                }
            ),
            Budget {
                local_model_burst: Duration::ZERO,
                ..LIMITS
            }
        );
    }
}

#[test]
fn disable_during_rollback_survives_recovery() {
    let mut r = running();
    step(&mut r, 5, Tick);
    assert_eq!(
        r.apply(clock(4), SetEnabled(Power, false)),
        Some(RecoveryEvent::ClockRollback)
    );
    step(&mut r, 5, SetEnabled(Power, true));
    step(&mut r, 6, AcknowledgeRecovery);
    step(&mut r, 7, Resume);
    assert!(!r.may_collect(Power));
    assert_eq!(r.snapshot()[0].changed_at_ms, 5);
}

#[test]
fn settings_follow_travel_in_both_directions_without_restarting() {
    let mut r = running();
    r.set_settings_hours(SettingsWindow::Local(QuietHours::new(1320, 420).unwrap()));
    // Hold UTC at 23:00. Travel east past the end, then west before the start.
    for (offset, quiet) in [
        (0, true),
        (480, false),
        (60, true),
        (-120, false),
        (-60, true),
    ] {
        let sample = Clock::sample(1380 * 60_000, &FixedOffset(offset));
        assert_eq!(r.apply(sample, Tick), None);
        assert_eq!(r.quiet(), quiet);
    }
    assert_eq!(
        r.apply(Clock::sample(0, &WindowsOffsetStub), Tick),
        Some(RecoveryEvent::ClockRollback)
    );
    assert_eq!(r.state(), State::Paused(Pause::Full));
}

#[test]
fn daylight_changes_use_the_offset_at_each_instant() {
    struct Transition {
        before: i16,
        after: i16,
    }
    impl LocalOffsetProvider for Transition {
        fn minutes_east(&self, unix_ms: i64) -> Option<i16> {
            Some(if unix_ms < 120 * 60_000 {
                self.before
            } else {
                self.after
            })
        }
    }
    for (zone, cases) in [
        // 01:59 -> 03:00 skips the 02:30 end.
        (
            Transition {
                before: 0,
                after: 60,
            },
            [
                (89, false),
                (90, true),
                (119, true),
                (120, false),
                (150, false),
            ],
        ),
        // 01:59 -> 01:00 repeats the 01:30 start.
        (
            Transition {
                before: 0,
                after: -60,
            },
            [
                (89, false),
                (90, true),
                (119, true),
                (120, false),
                (150, true),
            ],
        ),
    ] {
        let mut r = running();
        r.set_settings_hours(SettingsWindow::Local(QuietHours::new(90, 150).unwrap()));
        for (minute, quiet) in cases {
            assert_eq!(r.apply(Clock::sample(minute * 60_000, &zone), Tick), None);
            assert_eq!(r.quiet(), quiet);
        }
    }
}
