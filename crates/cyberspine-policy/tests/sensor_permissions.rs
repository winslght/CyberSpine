use cyberspine_core::PrivacyLevel::{Internal, Public, Restricted, Sensitive};
use cyberspine_policy::sensor_permissions::{
    IDLE_SENSOR_ID, SESSION_SENSOR_ID, SensorOptIn, SensorPermissionRegistry, UnknownSensor,
};

#[test]
fn declared_sensors_start_off_and_list_their_fact_fields() {
    let registry = SensorPermissionRegistry::default();
    let expected: &[(_, _, &[&str])] = &[
        ("win.session", Internal, &["state"]),
        ("win.session_lock", Internal, &["locked"]),
        ("win.idle", Internal, &["bucket"]),
        ("win.foreground_app", Sensitive, &["app"]),
        (
            "win.power",
            Internal,
            &["ac_online", "battery_present", "battery_percent"],
        ),
        ("win.wifi", Internal, &["wifi_connected"]),
        ("win.cpu_load", Internal, &["cpu_percent"]),
        ("win.memory_load", Internal, &["memory_percent"]),
    ];
    assert_eq!(
        SensorPermissionRegistry::declarations().len(),
        expected.len()
    );
    for &(id, privacy_tier, fact_fields) in expected {
        let declaration = SensorPermissionRegistry::declaration(id).unwrap();
        assert_eq!(declaration.privacy_tier, privacy_tier);
        assert_eq!(declaration.fact_fields, fact_fields);
        assert!(!declaration.enabled_by_default());
        assert!(!registry.is_enabled(id));
        assert_eq!(registry.active_opt_in(id), Ok(None));
    }
}

#[test]
fn opt_in_only_enables_the_bound_sensor_and_disable_removes_its_record() {
    let mut registry = SensorPermissionRegistry::default();
    let declarations = SensorPermissionRegistry::declarations();
    for sensor in declarations {
        let id = sensor.id;
        registry.enable(SensorOptIn::record_explicit(id, 100).unwrap());
        for other in declarations {
            assert_eq!(registry.is_enabled(other.id), other.id == id);
        }
        let record = registry.active_opt_in(id).unwrap().unwrap();
        assert_eq!(record.sensor_id(), id);
        assert_eq!(record.confirmed_at_ms(), 100);
        assert!(!SensorPermissionRegistry::default().is_enabled(id));

        let other_id = if id == "win.power" {
            IDLE_SENSOR_ID
        } else {
            "win.power"
        };
        registry.enable(SensorOptIn::record_explicit(other_id, 101).unwrap());
        for _ in 0..2 {
            assert_eq!(registry.disable(id), Ok(()));
            assert!(!registry.is_enabled(id));
            assert_eq!(registry.active_opt_in(id), Ok(None));
            assert!(registry.is_enabled(other_id));
        }

        registry.enable(SensorOptIn::record_explicit(id, 102).unwrap());
        assert_eq!(
            registry
                .active_opt_in(id)
                .unwrap()
                .unwrap()
                .confirmed_at_ms(),
            102
        );
        registry.disable(id).unwrap();
        registry.disable(other_id).unwrap();
    }
}

#[test]
fn unknown_ids_cannot_acquire_or_affect_permission() {
    let mut registry = SensorPermissionRegistry::default();
    registry.enable(SensorOptIn::record_explicit("win.power", 100).unwrap());
    for id in [
        "",
        "power",
        "win.power ",
        "win.window_title",
        "win.wifi ",
        "win.idle_time",
        "win.idle ",
    ] {
        assert_eq!(
            SensorPermissionRegistry::declaration(id),
            Err(UnknownSensor)
        );
        assert_eq!(SensorOptIn::record_explicit(id, 101), Err(UnknownSensor));
        assert_eq!(registry.disable(id), Err(UnknownSensor));
        assert_eq!(registry.active_opt_in(id), Err(UnknownSensor));
        assert_eq!(
            SensorPermissionRegistry::effective_privacy(id, Public),
            Err(UnknownSensor)
        );
        assert!(!registry.is_enabled(id));
        assert!(registry.is_enabled("win.power"));
    }
}

#[test]
fn caller_cannot_lower_coarse_sensor_privacy_floors() {
    for id in ["win.wifi", "win.power", "win.session", IDLE_SENSOR_ID] {
        for (reported, expected) in [
            (Public, Internal),
            (Internal, Internal),
            (Sensitive, Sensitive),
            (Restricted, Restricted),
        ] {
            assert_eq!(
                SensorPermissionRegistry::effective_privacy(id, reported),
                Ok(expected)
            );
        }
    }
}

#[test]
fn session_poll_requires_its_own_active_opt_in() {
    let mut registry = SensorPermissionRegistry::default();
    let must_not_poll = || -> &'static str { panic!("denied session sensor was polled") };
    assert_eq!(registry.poll_session(must_not_poll), None);
    for id in ["win.wifi", "win.power", "win.session_lock"] {
        registry.enable(SensorOptIn::record_explicit(id, 100).unwrap());
        assert_eq!(registry.poll_session(must_not_poll), None);
    }

    registry.enable(SensorOptIn::record_explicit(SESSION_SENSOR_ID, 101).unwrap());
    assert_eq!(registry.poll_session(|| "unknown"), Some("unknown"));

    registry.disable(SESSION_SENSOR_ID).unwrap();
    assert_eq!(registry.poll_session(must_not_poll), None);
}

#[test]
fn idle_poll_requires_its_own_active_opt_in() {
    let mut registry = SensorPermissionRegistry::default();
    let must_not_poll = || -> &'static str { panic!("denied idle sensor was polled") };
    assert_eq!(registry.poll_idle(must_not_poll), None);
    for id in [SESSION_SENSOR_ID, "win.wifi", "win.session_lock"] {
        registry.enable(SensorOptIn::record_explicit(id, 100).unwrap());
        assert_eq!(registry.poll_idle(must_not_poll), None);
    }

    registry.enable(SensorOptIn::record_explicit(IDLE_SENSOR_ID, 101).unwrap());
    assert_eq!(registry.poll_idle(|| "unknown"), Some("unknown"));

    registry.disable(IDLE_SENSOR_ID).unwrap();
    assert_eq!(registry.poll_idle(must_not_poll), None);
}
