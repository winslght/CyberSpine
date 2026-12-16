use std::process::Command;

#[test]
fn status_without_an_endpoint_reports_only_known_state() {
    let output = Command::new(env!("CARGO_BIN_EXE_CyberSpineResident"))
        .arg("--status")
        .output()
        .unwrap();
    assert!(output.status.success());
    assert!(output.stderr.is_empty());
    assert_eq!(
        String::from_utf8(output.stdout).unwrap(),
        format!(
            "CyberSpine {} ({}) | Resident not connected (no resident endpoint selected) | Wake decision reason unavailable. | Pending escalations unknown\n",
            env!("CARGO_PKG_VERSION"),
            std::env::consts::OS,
        )
    );
}

#[test]
fn help_lists_status() {
    let output = Command::new(env!("CARGO_BIN_EXE_CyberSpineResident"))
        .arg("--help")
        .output()
        .unwrap();
    assert!(output.status.success());
    assert!(
        String::from_utf8(output.stdout)
            .unwrap()
            .contains("--status")
    );
}
