use cyberspine_policy::settings::{
    Consent::{Absent, Explicit},
    Sensor, Settings,
    SettingsError::*,
};

const V0: &str = include_str!("fixtures/settings-v0.conf");
const DEFAULT: &str = "schema_version=3
session_lock=false
idle_time=false
foreground_app=false
power=false
cpu_load=false
memory_load=false
top_brain=false
limbs=false
quiet_start_minute=1320
quiet_end_minute=420
inferences_per_minute=0
generated_tokens_per_call=64
timeout_ms=2000
unlock_suggestion=false
";

#[test]
fn defaults_are_closed_and_canonical() {
    let current = Settings::default();
    assert_eq!(current.schema_version(), 3);
    assert_eq!(current.export(), DEFAULT);
    assert_eq!(current.local_model().inferences_per_minute, 0);
    assert!(!current.top_brain_enabled());
    assert!(!current.limbs_enabled());
    assert_eq!(current.import(DEFAULT, Absent), Ok(current));
}

#[test]
fn migration_cannot_launder_consent() {
    let current = Settings::default();
    assert_eq!(
        current.import(V0, Absent),
        Err(CollectionRequiresConsent(Sensor::IdleTime))
    );
    let migrated = current.import(V0, Explicit).unwrap();
    assert_eq!(
        migrated.export(),
        DEFAULT.replace("idle_time=false", "idle_time=true")
    );
    assert_eq!(migrated.import(V0, Absent), Ok(migrated.clone()));
    assert_eq!(
        migrated.import(&migrated.export(), Absent),
        Ok(migrated.clone())
    );
    assert_eq!(
        current.import(&migrated.export(), Absent),
        Err(CollectionRequiresConsent(Sensor::IdleTime))
    );
    let closed = V0.replace("idle_time=true", "idle_time=false");
    assert_eq!(migrated.import(&closed, Absent), Ok(current.clone()));
    for snapshot in [&closed[..], DEFAULT] {
        for (key, reason) in [
            ("top_brain", TopBrainRequiresConsent),
            ("limbs", LimbsRequireConsent),
        ] {
            let enabled = snapshot.replace(&format!("{key}=false"), &format!("{key}=true"));
            assert_eq!(current.import(&enabled, Absent), Err(reason));
            let active = current.import(&enabled, Explicit).unwrap();
            assert_eq!(active.import(&enabled, Absent), Ok(active.clone()));
            assert_eq!(active.import(snapshot, Absent), Ok(current.clone()));
        }
    }
}

#[test]
fn each_source_needs_consent_even_when_swapping_or_narrowing_others() {
    let current = Settings::default();
    for (key, sensor) in [
        ("session_lock", Sensor::SessionLock),
        ("idle_time", Sensor::IdleTime),
        ("foreground_app", Sensor::ForegroundApp),
        ("power", Sensor::Power),
        ("cpu_load", Sensor::CpuLoad),
        ("memory_load", Sensor::MemoryLoad),
    ] {
        let input = DEFAULT.replace(&format!("{key}=false"), &format!("{key}=true"));
        assert_eq!(
            current.import(&input, Absent),
            Err(CollectionRequiresConsent(sensor))
        );
        let active = current.import(&input, Explicit).unwrap();
        assert!(active.collects(sensor));
        if sensor != Sensor::IdleTime {
            assert_eq!(
                active.import(V0, Absent),
                Err(CollectionRequiresConsent(Sensor::IdleTime))
            );
        }
        assert_eq!(active.import(DEFAULT, Absent), Ok(current.clone()));
    }
    let all = current
        .import(&DEFAULT.replace("false", "true"), Explicit)
        .unwrap();
    assert_eq!(all.import(V0, Absent), current.import(V0, Explicit));
}

#[test]
fn reject_forged_consent_unknown_fields_and_conflicting_or_identical_duplicates() {
    let current = Settings::default();
    for input in [V0, DEFAULT] {
        for extra in [
            "consent=true",
            "user_consent=true",
            "window_titles=true",
            " limbs=true",
        ] {
            for consent in [Explicit, Absent] {
                assert_eq!(
                    current.import(&format!("{input}{extra}"), consent),
                    Err(UnknownField)
                );
            }
        }
        for extra in [
            "schema_version=0",
            "schema_version=3",
            "limbs=false",
            "limbs=true",
        ] {
            assert_eq!(
                current.import(&format!("{input}{extra}"), Explicit),
                Err(DuplicateKey)
            );
        }
    }
    assert_eq!(
        current.import(&format!("{V0}power=true"), Explicit),
        Err(UnknownField)
    );
    assert_eq!(
        current.import(
            &DEFAULT.replace("schema_version=3", "schema_version=4"),
            Explicit
        ),
        Err(UnsupportedVersion(4))
    );
    assert_eq!(
        current.import(&DEFAULT.replace("limbs=false\n", ""), Explicit),
        Err(Missing("limbs"))
    );
    assert_eq!(
        current.import(&DEFAULT.replace("limbs=false", "limbs=1"), Explicit),
        Err(InvalidBoolean("limbs"))
    );
    assert_eq!(current.import(&"x".repeat(4097), Explicit), Err(Malformed));
}

#[test]
fn reject_overflow_signs_fractions_and_out_of_range_limits() {
    let current = Settings::default();
    for (key, old, outside) in [
        ("quiet_start_minute", "1320", "1440"),
        ("quiet_end_minute", "420", "1440"),
        ("inferences_per_minute", "0", "7"),
        ("generated_tokens_per_call", "64", "65"),
        ("generated_tokens_per_call", "64", "0"),
        ("timeout_ms", "2000", "0"),
        ("timeout_ms", "2000", "5001"),
        ("schema_version", "3", "4294967296"),
    ] {
        for bad in [
            outside,
            "-1",
            "+1",
            "1.0",
            "1e9",
            "",
            "18446744073709551616",
        ] {
            let input = DEFAULT.replace(&format!("{key}={old}"), &format!("{key}={bad}"));
            assert_eq!(current.import(&input, Explicit), Err(OutOfRange(key)));
        }
    }
}

#[test]
fn reordered_crlf_input_and_budget_boundaries_round_trip() {
    let canonical = DEFAULT
        .replace("minute=0", "minute=6")
        .replace("timeout_ms=2000", "timeout_ms=5000");
    let reversed = canonical.lines().rev().collect::<Vec<_>>().join("\r\n");
    let settings = Settings::default().import(&reversed, Absent).unwrap();
    assert_eq!(settings.export(), canonical);
    assert_eq!(settings.local_model().inferences_per_minute, 6);
    assert_eq!(settings.local_model().timeout_ms, 5000);
}

#[test]
fn quiet_hours_are_half_open_and_wrap_midnight() {
    let current = Settings::default();
    let quiet = current.quiet_hours();
    for minute in [1320, 1439, 0, 419] {
        assert!(quiet.contains(minute));
    }
    for minute in [420, 1319, 1440, u32::MAX] {
        assert!(!quiet.contains(minute));
    }
    let day = current
        .import(&DEFAULT.replace("1320", "0"), Absent)
        .unwrap()
        .quiet_hours();
    assert!(day.contains(0));
    assert!(!day.contains(420));
    assert!(!day.contains(1439));
    assert_eq!(
        current.import(&DEFAULT.replace("1320", "420"), Explicit),
        Err(EqualQuietEndpoints)
    );
}

#[test]
fn consent_free_transitions_are_exactly_the_subsets() {
    // Exhaust all 512 x 512 transitions, including mixed grants and revocations.
    let snapshots: Vec<_> = (0u16..512)
        .map(|mask| {
            let mut bit = 1;
            let mut text = String::new();
            for line in DEFAULT.lines() {
                if let Some(key) = line.strip_suffix("=false") {
                    text.push_str(key);
                    text.push_str(if mask & bit == 0 { "=false" } else { "=true" });
                    bit <<= 1;
                } else {
                    text.push_str(line);
                }
                text.push('\n');
            }
            let settings = Settings::default().import(&text, Explicit).unwrap();
            assert_eq!(settings.export(), text);
            (text, settings)
        })
        .collect();
    for (old, (_, current)) in snapshots.iter().enumerate() {
        for (new, (input, expected)) in snapshots.iter().enumerate() {
            let result = current.import(input, Absent);
            if new & !old == 0 {
                assert_eq!(result.as_ref(), Ok(expected));
            } else {
                assert!(result.is_err(), "accepted {old} -> {new}");
            }
        }
    }
}

#[test]
fn legacy_utc_round_trips_and_basis_changes_require_consent_both_ways() {
    let current = Settings::default();
    let v1 = DEFAULT
        .replace("schema_version=3", "schema_version=1")
        .replace("unlock_suggestion=false\n", "");
    assert_eq!(current.import(&v1, Absent), Err(QuietBasisRequiresConsent));
    let legacy = current.import(&v1, Explicit).unwrap();
    assert_eq!(legacy.export(), v1);
    assert_eq!(legacy.import(&v1, Absent), Ok(legacy.clone()));
    assert_eq!(
        legacy.import(DEFAULT, Absent),
        Err(QuietBasisRequiresConsent)
    );
    assert_eq!(legacy.import(DEFAULT, Explicit), Ok(current));
}

#[test]
fn v2_migrates_closed_and_both_versions_enforce_their_exact_fields() {
    let v2 = DEFAULT
        .replace("schema_version=3", "schema_version=2")
        .replace("unlock_suggestion=false\n", "");
    let (migrated, rewrite) = Settings::read_desktop_file(&v2).unwrap();
    assert!(rewrite);
    assert_eq!(migrated.export(), DEFAULT);
    assert_eq!(
        Settings::read_desktop_file(DEFAULT),
        Ok((migrated.clone(), false))
    );
    assert_eq!(
        Settings::read_desktop_file(&format!("{v2}unlock_suggestion=true")),
        Err(UnknownField)
    );
    let incomplete = DEFAULT.replace("unlock_suggestion=false\n", "");
    assert_eq!(
        Settings::read_desktop_file(&incomplete),
        Err(Missing("unlock_suggestion"))
    );
    let enabled = migrated.with_unlock_suggestion(true).unwrap();
    assert_eq!(
        migrated.import(&enabled.export(), Absent),
        Err(UnlockSuggestionRequiresConsent)
    );
    assert!(!enabled.revoked().unlock_suggestion_enabled());
}
