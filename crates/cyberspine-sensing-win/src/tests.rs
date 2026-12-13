use super::*;
use normalize::*;
use serde_json::json;

#[cfg(not(windows))]
#[test]
fn session_poll_is_explicitly_unknown_without_windows() {
    assert_eq!(poll_session_lock(), SessionLock::Unknown);
}

#[cfg(not(windows))]
#[test]
fn idle_poll_is_explicitly_unknown_without_windows() {
    assert_eq!(poll_idle(), IdleBucket::Unknown);
}

#[cfg(windows)]
#[test]
#[ignore = "requires an interactive Windows session and manual lock/unlock"]
fn interactive_session_lock_smoke() {
    use std::thread::sleep;
    use std::time::{Duration, Instant};

    assert_eq!(poll_session_lock(), SessionLock::Unlocked);
    println!("Lock this Windows session, then unlock it again within 45 seconds.");
    let deadline = Instant::now() + Duration::from_secs(45);
    let mut saw_lock = false;
    while Instant::now() < deadline {
        match poll_session_lock() {
            SessionLock::Locked => saw_lock = true,
            SessionLock::Unlocked if saw_lock => return,
            _ => {}
        }
        sleep(Duration::from_millis(250));
    }
    panic!("did not observe a complete lock and unlock cycle (saw lock: {saw_lock})");
}

#[test]
fn foreground_fact_contains_only_basename_even_for_unc_and_mixed_paths() {
    let kind = Kind::Foreground;
    let poll = Poll {
        kind,
        descriptor: kind.descriptor(),
        session: Arc::default(),
    };
    for path in [
        r"C:\Users\PRIVATE\Editor.exe",
        r"\\PRIVATE\share/Editor.exe",
        r"\\?\C:\PRIVATE\Editor.exe",
    ] {
        let fact = poll.fact(100, foreground(&path.encode_utf16().collect::<Vec<_>>()));
        fact.validate().unwrap();
        assert_eq!(fact.kind, "foreground_app");
        assert_eq!(fact.payload, json!({"app":"Editor.exe"}));
        assert_eq!(fact.privacy, PrivacyLevel::Sensitive);
        assert_eq!(fact.availability, Availability::Observed);
        assert_eq!(fact.valid_until_ms, Some(5100));
        assert!(!serde_json::to_string(&fact).unwrap().contains("PRIVATE"));
        assert_eq!(
            cyberspine_sensing::summarize_focus(&[fact], 100, 200).attributed_ms_by_app["Editor.exe"],
            100
        );
    }
    for path in [
        "",
        "C:/",
        "C:PRIVATE.exe",
        "bad\n.exe",
        "name.exe:stream.exe",
        "file.txt",
        "bad\0.exe",
    ] {
        assert!(foreground(&path.encode_utf16().collect::<Vec<_>>()).is_none());
    }
    assert!(foreground(&[0xd800, 46, 101, 120, 101]).is_none());
}

#[test]
fn unknowns_are_distinct_from_zero_or_absence() {
    assert_eq!(power(255, 255, 255), None);
    assert_eq!(
        power(1, 128, 0),
        Some(json!({"ac_online":true,"battery_present":false,"battery_percent":null}))
    );
    assert_eq!(
        power(0, 1, 0),
        Some(json!({"ac_online":false,"battery_present":true,"battery_percent":0}))
    );
    assert_eq!(power(255, 255, 101), None);
    assert_eq!(memory(100), Some(json!({"memory_percent":100})));
    assert_eq!(memory(101), None);
}

#[test]
fn idle_fact_contains_only_the_bucket_and_unknown_is_unobserved() {
    let kind = Kind::Idle;
    let poll = Poll {
        kind,
        descriptor: kind.descriptor(),
        session: Arc::default(),
    };
    assert_eq!(poll.descriptor().collected_fields, ["bucket"]);
    for (bucket, label) in [
        (IdleBucket::Active, "active"),
        (IdleBucket::OneToFiveMinutes, "1-5m"),
        (IdleBucket::FiveToThirtyMinutes, "5-30m"),
        (IdleBucket::ThirtyMinutesOrMore, "30m+"),
        (IdleBucket::Unknown, "unknown"),
    ] {
        let fact = poll.fact(100, idle(bucket));
        fact.validate().unwrap();
        assert_eq!(fact.source, "win.idle");
        assert_eq!(fact.privacy, PrivacyLevel::Internal);
        assert_eq!(fact.payload, json!({"bucket": label}));
        let expected_availability = match bucket {
            IdleBucket::Unknown if cfg!(windows) => Availability::TemporarilyUnavailable,
            IdleBucket::Unknown => Availability::Unavailable,
            _ => Availability::Observed,
        };
        assert_eq!(fact.availability, expected_availability);
    }
}

#[test]
fn cpu_requires_consecutive_valid_deltas_and_resets_on_disable() {
    let mut sensors = WindowsSensors::default();
    sensors.set_enabled("win.cpu_load", true);
    let session = &sensors.session;
    assert_eq!(cpu(session, 0, Some([10, 20, 5])), None);
    assert_eq!(
        cpu(session, 1000, Some([15, 30, 15])),
        Some(json!({"cpu_percent":75}))
    );
    assert_eq!(cpu(session, 2000, Some([15, 30, 15])), None);
    assert_eq!(cpu(session, 3000, Some([10, 30, 16])), None);
    assert_eq!(cpu(session, 3500, Some([13, 31, 26])), None);
    assert_eq!(cpu(session, 9000, Some([20, 40, 26])), None);
    assert_eq!(cpu(session, 9500, None), None);
    assert_eq!(cpu(session, 10000, Some([25, 45, 30])), None);
    sensors.set_enabled("win.cpu_load", false);
    assert_eq!(*sensors.session.baseline.lock().unwrap(), None);
}

#[test]
fn locked_unknown_and_disabled_sessions_never_call_other_samplers() {
    let mut sensors = WindowsSensors::default();
    for state in [Some(json!({"locked":true})), None, Some(json!({}))] {
        let session = &sensors.session;
        session.admit(Kind::Lock, || Some(json!({"locked":false})));
        assert!(
            session
                .admit(Kind::Idle, || idle(IdleBucket::Active))
                .is_some()
        );
        session.admit(Kind::Lock, || state);
        assert_eq!(session.admit(Kind::Idle, || panic!("collected")), None);
        assert_eq!(
            session.admit(Kind::Foreground, || panic!("collected")),
            None
        );
    }
    sensors
        .session
        .unlocked
        .store(true, std::sync::atomic::Ordering::SeqCst);
    *sensors.session.baseline.lock().unwrap() = Some((0, [1, 2, 3]));
    sensors.set_enabled("win.cpu_load", true);
    let facts = sensors.collect_all(1);
    assert_eq!(facts.len(), 1);
    assert_eq!(facts[0].payload, json!({}));
    assert_eq!(*sensors.session.baseline.lock().unwrap(), None);
    assert!(
        !sensors
            .session
            .unlocked
            .load(std::sync::atomic::Ordering::SeqCst)
    );
}

#[test]
fn descriptors_are_poll_only_and_disabled_by_default() {
    let mut sensors = WindowsSensors::default();
    assert!(sensors.collect_all(1).is_empty());
    assert!(sensors.health().iter().all(|status| !status.enabled));
    assert!(!sensors.set_enabled("win.idle_time", true));
    assert_eq!(sensors.descriptors().len(), 6);
    for d in sensors.descriptors() {
        assert!(!d.event_driven);
        assert!(!d.collected_fields.is_empty());
        assert_eq!(d.id, format!("win.{}", d.capabilities[0]));
        for field in [
            "window_title",
            "typed_content",
            "clipboard_contents",
            "screen_pixels",
            "mouse_coordinates",
            "notification_bodies",
            "credentials",
            "raw_private_communications",
            "keystrokes",
        ] {
            assert!(d.never_collected_fields.iter().any(|s| s == field));
            assert!(!d.collected_fields.iter().any(|s| s == field));
        }
    }
}

#[cfg(not(windows))]
#[test]
fn stubs_report_unavailable_in_facts_and_health() {
    let mut sensors = WindowsSensors::default();
    for d in sensors.descriptors().to_vec() {
        assert!(sensors.set_enabled(&d.id, true));
    }
    let facts = sensors.collect_all(42);
    assert_eq!(facts.len(), 6);
    for f in facts {
        f.validate().unwrap();
        assert_eq!(f.availability, Availability::Unavailable);
        let expected = if f.source == "win.idle" {
            json!({"bucket": "unknown"})
        } else {
            json!({})
        };
        assert_eq!(f.payload, expected);
    }
    for h in sensors.health() {
        assert_eq!(h.availability, Availability::Unavailable);
        assert_eq!(h.last_success_at_ms, None);
        assert_eq!(h.last_error, None);
    }
}

#[cfg(windows)]
#[test]
#[ignore = "requires consent and an unlocked interactive Windows desktop"]
fn interactive_smoke() {
    use std::time::{Duration, SystemTime, UNIX_EPOCH};
    let mut sensors = WindowsSensors::default();
    for d in sensors.descriptors().to_vec() {
        assert!(sensors.set_enabled(&d.id, true));
    }
    let now = || {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_millis() as i64
    };
    sensors.collect_all(now());
    std::thread::sleep(Duration::from_secs(1));
    let facts = sensors.collect_all(now());
    assert_eq!(facts.len(), 6);
    for (fact, descriptor) in facts.iter().zip(sensors.descriptors()) {
        fact.validate().unwrap();
        assert_eq!(fact.source, descriptor.id);
        assert_eq!(fact.availability, Availability::Observed, "{}", fact.source);
        let fields = fact.payload.as_object().unwrap();
        assert_eq!(fields.len(), descriptor.collected_fields.len());
        assert!(
            descriptor
                .collected_fields
                .iter()
                .all(|key| fields.contains_key(key))
        );
    }
}
