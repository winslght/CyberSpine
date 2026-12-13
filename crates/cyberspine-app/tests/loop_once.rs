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
    let lines: Vec<_> = stdout.lines().collect();
    let [sensing, wifi, power, decision, journal, next] = lines.as_slice() else {
        panic!("expected six status lines, got {stdout:?}");
    };
    assert_eq!(*sensing, "sensing: wifi=unknown power=unknown");
    assert_eq!(*wifi, "permission: wifi denied/off (unregistered)");
    assert_eq!(*power, "permission: power denied/off");
    assert_eq!(*decision, "decision: quiet (rules-only)");
    assert!(journal.starts_with(
        "journal: in-memory | Incomplete | sensed=Unknown | wake_decision=WakeQuiet@"
    ));
    assert!(journal.ends_with(" | brief_sent=Unknown | plan_received=Unknown | action_proposed=Unknown | approval=Unknown | executed=Unknown | result=Unknown"));
    assert_eq!(*next, "next: top-brain: not-connected");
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
    assert!(stdout.contains("sensing: wifi=unknown power=unknown\n"));
    assert!(stdout.contains("permission: power allowed (this run)\n"));
    assert!(stdout.contains("decision: quiet (rules-only)\n"));
    assert!(stdout.contains("sensed=Unknown | wake_decision=WakeQuiet@"));
}
