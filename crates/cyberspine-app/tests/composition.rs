use std::process::Command;

#[test]
fn composition_prints_only_repeatable_status() {
    let run = || {
        let output = Command::new(env!("CARGO_BIN_EXE_CyberSpineResident"))
            .arg("--composition-demo")
            .output()
            .unwrap();
        assert!(output.status.success());
        assert!(output.stderr.is_empty());
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(&output.stdout).unwrap(),
            serde_json::json!({
                "mode": "synthetic",
                "context_facts": 1,
                "verified_audit_entries": 4
            })
        );
        output.stdout
    };
    assert_eq!(run(), run());
}
