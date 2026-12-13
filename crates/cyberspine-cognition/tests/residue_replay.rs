use cyberspine_cognition::Error;
use cyberspine_cognition::wake_gate::residue::{
    CoarseReadings, IdlePeriod, Reading, Residue, ResidueProvider, TimedReading, WakeAdvice,
    WakeAssessment,
};
use cyberspine_cognition::wake_gate::{
    CoarseDecision, Connectivity, Power, SessionLock, WakeReason,
};

const NOW: i64 = 100;

const fn fresh<T>(value: T) -> TimedReading<T> {
    TimedReading {
        value,
        observed_at_ms: NOW - 1,
        valid_until_ms: NOW + 1,
    }
}

const fn expired<T>(value: T) -> TimedReading<T> {
    TimedReading {
        value,
        observed_at_ms: NOW - 1,
        valid_until_ms: NOW,
    }
}

const CLEAR: CoarseReadings<'static> = CoarseReadings {
    wifi: &[fresh(Connectivity::Online)],
    power: &[fresh(Power::Ac)],
    idle: &[fresh(IdlePeriod::BelowLongIdle)],
    session_lock: &[fresh(SessionLock::Unlocked)],
};

const ALL_GAPS: CoarseReadings<'static> = CoarseReadings {
    wifi: &[fresh(Connectivity::Offline), fresh(Connectivity::Online)],
    power: &[fresh(Power::Unknown)],
    idle: &[expired(IdlePeriod::LongIdle)],
    session_lock: &[],
};

struct FakeProvider {
    calls: Vec<Residue>,
    result: Result<WakeAdvice, Error>,
}

impl ResidueProvider for FakeProvider {
    fn advise(&mut self, residue: Residue) -> Result<WakeAdvice, Error> {
        self.calls.push(residue);
        self.result
    }
}

#[test]
fn rule_replay_bypasses_the_provider_even_when_it_would_fail() {
    use CoarseDecision::*;
    use WakeReason::*;

    let mut fake = FakeProvider {
        calls: vec![],
        result: Err(Error::ProviderUnavailable),
    };
    for (case, inputs, urgent, confidence, decision, reason, code) in [
        (
            "all clear",
            CLEAR,
            false,
            0,
            AllowEscalation,
            CoarseContextClear,
            "coarse_context_clear",
        ),
        (
            "confirmed lock overrides other gaps and urgency",
            CoarseReadings {
                session_lock: &[fresh(SessionLock::Locked)],
                ..ALL_GAPS
            },
            true,
            1000,
            Suppress,
            LockedSuppressed,
            "locked_suppressed",
        ),
        (
            "confirmed long idle overrides other gaps",
            CoarseReadings {
                idle: &[fresh(IdlePeriod::LongIdle)],
                ..ALL_GAPS
            },
            false,
            1000,
            Suppress,
            LongIdleSuppressed,
            "long_idle_suppressed",
        ),
        (
            "confirmed offline overrides other gaps",
            CoarseReadings {
                wifi: &[fresh(Connectivity::Offline)],
                ..ALL_GAPS
            },
            true,
            1000,
            Defer,
            OfflineDeferred,
            "offline_deferred",
        ),
        (
            "confirmed battery overrides other gaps below threshold",
            CoarseReadings {
                power: &[fresh(Power::Battery)],
                ..ALL_GAPS
            },
            true,
            99,
            Suppress,
            BatteryThreshold,
            "battery_threshold",
        ),
        (
            "urgent at battery threshold with immaterial gaps",
            CoarseReadings {
                power: &[fresh(Power::Battery), fresh(Power::Ac)],
                idle: &[expired(IdlePeriod::LongIdle)],
                ..CLEAR
            },
            true,
            100,
            AllowEscalation,
            CoarseContextClear,
            "coarse_context_clear",
        ),
        (
            "duplicate current readings agree and expired dissent is ignored",
            CoarseReadings {
                wifi: &[
                    expired(Connectivity::Offline),
                    fresh(Connectivity::Online),
                    fresh(Connectivity::Unknown),
                    fresh(Connectivity::Online),
                ],
                ..CLEAR
            },
            false,
            0,
            AllowEscalation,
            CoarseContextClear,
            "coarse_context_clear",
        ),
    ] {
        assert_eq!(
            inputs.assess(NOW, urgent, confidence, &mut fake),
            Ok(WakeAssessment::Rule(decision, reason)),
            "{case}",
        );
        assert_eq!(reason.code(), code, "{case}");
        assert!(fake.calls.is_empty(), "{case}");
    }
}

#[test]
fn ambiguous_replay_sends_the_exact_coarse_residue_once_per_case() {
    let clear = Residue {
        wifi: Reading::Current(Connectivity::Online),
        power: Reading::Current(Power::Ac),
        idle: Reading::Current(IdlePeriod::BelowLongIdle),
        session_lock: Reading::Current(SessionLock::Unlocked),
        urgent: false,
        below_battery_threshold: true,
    };
    let cases = [
        (
            "mixed gaps",
            ALL_GAPS,
            Residue {
                wifi: Reading::Conflicting,
                power: Reading::Unknown,
                idle: Reading::Stale,
                session_lock: Reading::Unknown,
                ..clear
            },
        ),
        (
            "current wifi conflict in reverse order",
            CoarseReadings {
                wifi: &[fresh(Connectivity::Online), fresh(Connectivity::Offline)],
                ..CLEAR
            },
            Residue {
                wifi: Reading::Conflicting,
                ..clear
            },
        ),
        (
            "power conflict matters below threshold",
            CoarseReadings {
                power: &[fresh(Power::Battery), fresh(Power::Ac)],
                ..CLEAR
            },
            Residue {
                power: Reading::Conflicting,
                ..clear
            },
        ),
        (
            "idle expires at its validity boundary",
            CoarseReadings {
                idle: &[expired(IdlePeriod::LongIdle)],
                ..CLEAR
            },
            Residue {
                idle: Reading::Stale,
                ..clear
            },
        ),
        (
            "lock conflict",
            CoarseReadings {
                session_lock: &[fresh(SessionLock::Locked), fresh(SessionLock::Unlocked)],
                ..CLEAR
            },
            Residue {
                session_lock: Reading::Conflicting,
                ..clear
            },
        ),
        (
            "future and malformed readings cannot establish a lock",
            CoarseReadings {
                session_lock: &[
                    TimedReading {
                        value: SessionLock::Locked,
                        observed_at_ms: NOW + 1,
                        valid_until_ms: NOW + 2,
                    },
                    TimedReading {
                        value: SessionLock::Unlocked,
                        observed_at_ms: NOW - 1,
                        valid_until_ms: NOW - 1,
                    },
                ],
                ..CLEAR
            },
            Residue {
                session_lock: Reading::Unknown,
                ..clear
            },
        ),
    ];
    let mut fake = FakeProvider {
        calls: vec![],
        result: Ok(WakeAdvice::Quiet),
    };
    for (index, (case, inputs, expected)) in cases.into_iter().enumerate() {
        let advice = if index % 2 == 0 {
            WakeAdvice::Quiet
        } else {
            WakeAdvice::Escalate
        };
        fake.result = Ok(advice);
        assert_eq!(
            inputs.assess(NOW, false, 99, &mut fake),
            Ok(WakeAssessment::ModelAdvice(advice, expected)),
            "{case}",
        );
        assert_eq!(fake.calls.len(), index + 1, "{case}");
        assert_eq!(fake.calls[index], expected, "{case}");
    }
}

#[test]
fn unavailable_residue_provider_does_not_produce_advice() {
    let mut fake = FakeProvider {
        calls: vec![],
        result: Err(Error::ProviderUnavailable),
    };
    assert_eq!(
        ALL_GAPS.assess(NOW, false, 99, &mut fake),
        Err(Error::ProviderUnavailable),
    );
    assert_eq!(fake.calls.len(), 1);
}
