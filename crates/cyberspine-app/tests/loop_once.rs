use std::process::Command;

#[test]
fn defaults_report_denied_and_one_incomplete_episode() {
    let output = Command::new(env!("CARGO_BIN_EXE_cyberspine"))
        .arg("--loop-once")
        .output()
        .unwrap();
    assert!(output.status.success());
    assert!(output.stderr.is_empty());
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert_eq!(stdout.lines().count(), 2);
    assert!(stdout.starts_with(
        "wifi=unavailable(denied) power=Unavailable(denied) decision=allow-escalation coarse-reason=coarse_context_clear "
    ));
    assert!(stdout.contains(
        "wake-audit=present [source=rules-only decision=escalate latency=unknown reason=unknown]"
    ));
    assert!(stdout.contains(
        "top-brain:not-connected limb:not-wired journal=in-memory [Incomplete | sensed=Unknown | wake_decision=WakeEscalate@"
    ));
    assert!(stdout.contains(
        " | brief_sent=Unknown | plan_received=Unknown | action_proposed=Unknown | approval=Unknown | executed=NotRun@"
    ));
    assert!(stdout.ends_with(" | result=Unknown]\ndecision=allow-escalation stage=local-gate\n"));
}

#[cfg(not(windows))]
#[test]
fn opting_in_to_power_still_reports_unknown_on_unsupported_platforms() {
    let output = Command::new(env!("CARGO_BIN_EXE_cyberspine"))
        .args(["--loop-once", "--sense-power"])
        .output()
        .unwrap();
    assert!(output.status.success());
    assert!(output.stderr.is_empty());
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert!(stdout.starts_with(
        "wifi=unavailable(denied) power=Unknown decision=allow-escalation coarse-reason=coarse_context_clear "
    ));
}

#[cfg(not(windows))]
#[test]
fn wifi_opt_in_respects_registry_and_is_independent_of_power() {
    use cyberspine_policy::sensor_permissions::SensorPermissionRegistry;

    let wifi = if SensorPermissionRegistry::declaration("win.wifi").is_ok() {
        "unavailable(unsupported)"
    } else {
        "unavailable(denied)"
    };
    for (flags, power) in [
        (&["--sense-wifi"][..], "Unavailable(denied)"),
        (&["--sense-wifi", "--sense-power"][..], "Unknown"),
        (&["--sense-power", "--sense-wifi"][..], "Unknown"),
    ] {
        let output = Command::new(env!("CARGO_BIN_EXE_cyberspine"))
            .arg("--loop-once")
            .args(flags)
            .output()
            .unwrap();
        assert!(output.status.success());
        assert!(output.stderr.is_empty());
        let stdout = String::from_utf8(output.stdout).unwrap();
        assert_eq!(stdout.lines().count(), 2);
        assert!(
            stdout.starts_with(&format!("wifi={wifi} power={power} ")),
            "{stdout}"
        );
    }
}
