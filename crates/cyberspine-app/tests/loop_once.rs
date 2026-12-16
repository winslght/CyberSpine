use cyberspine_topbrain::{API_KEY_ENV, BASE_URL_ENV, MODEL_ENV};
use std::process::Command;

fn child() -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_CyberSpineResident"));
    command.arg("--loop-once");
    for name in [BASE_URL_ENV, MODEL_ENV, API_KEY_ENV] {
        command.env_remove(name);
    }
    command
}

#[test]
fn defaults_report_denied_and_one_incomplete_episode() {
    let output = child().output().unwrap();
    assert!(output.status.success());
    assert!(output.stderr.is_empty());
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert_eq!(stdout.lines().count(), 3);
    assert!(stdout.starts_with(
        "wifi=unavailable(denied) power=Unavailable(denied) idle=off decision=allow-escalation coarse-reason=session_lock_unknown "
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
    assert!(stdout.ends_with(
        " | result=Unknown]\ndecision=allow-escalation stage=local-gate\nresidue=ambiguous-shadow\n"
    ));
}

#[test]
fn invalid_endpoint_configuration_fails_closed_with_a_journal_episode() {
    const CANARY: &str = "synthetic-config-canary";
    let output = child()
        .env(BASE_URL_ENV, "invalid")
        .env(MODEL_ENV, "fixture-model")
        .env(API_KEY_ENV, CANARY)
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1));
    assert!(output.stderr.is_empty());
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert!(stdout.contains("journal=in-memory"));
    assert!(
        stdout
            .ends_with("top-brain:failed reason=InvalidConfiguration\nresidue=ambiguous-shadow\n")
    );
    assert!(!stdout.contains("stage=top-brain"));
    assert!(!stdout.contains(CANARY));
}

#[cfg(not(windows))]
#[test]
fn opting_in_to_power_still_reports_unknown_on_unsupported_platforms() {
    let output = child().arg("--sense-power").output().unwrap();
    assert!(output.status.success());
    assert!(output.stderr.is_empty());
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert!(stdout.starts_with(
        "wifi=unavailable(denied) power=Unknown idle=off decision=allow-escalation coarse-reason=session_lock_unknown "
    ));
}

#[cfg(not(windows))]
#[test]
fn sensor_opt_ins_are_independent_and_combinable() {
    use cyberspine_policy::sensor_permissions::{IDLE_SENSOR_ID, SensorPermissionRegistry};

    let wifi = if SensorPermissionRegistry::declaration("win.wifi").is_ok() {
        "unavailable(unsupported)"
    } else {
        "unavailable(denied)"
    };
    let idle = if SensorPermissionRegistry::declaration(IDLE_SENSOR_ID).is_ok() {
        "unavailable(unsupported)"
    } else {
        "unavailable(denied)"
    };
    for (flags, wifi, power, idle) in [
        (&["--sense-wifi"][..], wifi, "Unavailable(denied)", "off"),
        (
            &["--sense-wifi", "--sense-power"][..],
            wifi,
            "Unknown",
            "off",
        ),
        (
            &["--sense-power", "--sense-wifi"][..],
            wifi,
            "Unknown",
            "off",
        ),
        (
            &["--sense-idle"][..],
            "unavailable(denied)",
            "Unavailable(denied)",
            idle,
        ),
        (
            &["--sense-wifi", "--sense-idle", "--sense-power"][..],
            wifi,
            "Unknown",
            idle,
        ),
    ] {
        let output = child().args(flags).output().unwrap();
        assert!(output.status.success());
        assert!(output.stderr.is_empty());
        let stdout = String::from_utf8(output.stdout).unwrap();
        assert_eq!(stdout.lines().count(), 3);
        assert!(
            stdout.starts_with(&format!("wifi={wifi} power={power} idle={idle} decision=")),
            "{stdout}"
        );
    }
}
