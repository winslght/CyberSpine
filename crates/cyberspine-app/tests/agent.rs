use std::process::Command;

#[test]
fn agent_checks_empty_ledger_and_exits() {
    let output = Command::new(env!("CARGO_BIN_EXE_CyberSpineResident"))
        .arg("--agent")
        .output()
        .unwrap();
    assert!(output.status.success());
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&output.stdout).unwrap(),
        serde_json::json!({
            "mode": "in_memory_smoke",
            "resident": false,
            "verified_audit_entries": 2
        })
    );
}
