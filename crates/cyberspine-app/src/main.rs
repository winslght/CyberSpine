use cyberspine_context::{GateConfig, SensoryGate};
use cyberspine_core::{Availability, Fact, PrivacyLevel};
use serde_json::json;
use std::process::ExitCode;
use std::time::{SystemTime, UNIX_EPOCH};

fn main() -> ExitCode {
    let args = std::env::args().skip(1).collect::<Vec<_>>();
    match args.first().map(String::as_str) {
        None | Some("--help" | "-h") => {
            print_help();
            ExitCode::SUCCESS
        }
        Some("--version" | "-V") => {
            println!("cyberspine {}", env!("CARGO_PKG_VERSION"));
            ExitCode::SUCCESS
        }
        Some("--diagnose") => {
            println!(
                "{}",
                serde_json::to_string_pretty(&diagnose()).expect("diagnose JSON")
            );
            ExitCode::SUCCESS
        }
        Some("--context-demo") => {
            println!(
                "{}",
                serde_json::to_string_pretty(&context_demo()).expect("context demo JSON")
            );
            ExitCode::SUCCESS
        }
        Some("--mcp-stdio") => match cyberspine_mcp::serve_stdio(cyberspine_mcp::Disconnected) {
            Ok(()) => ExitCode::SUCCESS,
            Err(_) => {
                eprintln!("MCP stdio transport failed");
                ExitCode::FAILURE
            }
        },
        Some("--agent") => match cyberspine_agent::smoke() {
            Ok(count) => {
                println!(
                    "{}",
                    json!({"mode":"in_memory_smoke", "resident":false, "verified_audit_entries":count})
                );
                ExitCode::SUCCESS
            }
            Err(_) => {
                eprintln!("Agent smoke check failed");
                ExitCode::FAILURE
            }
        },
        Some(role @ "--ui") => {
            eprintln!(
                "cyberspine {role} is not implemented yet in the M0 foundation build; see docs/roadmap.md"
            );
            ExitCode::from(2)
        }
        Some(other) => {
            eprintln!("unknown argument: {other}\n");
            print_help();
            ExitCode::from(2)
        }
    }
}

fn print_help() {
    println!(
        "CyberSpine — local fact and permission layer for AI agents\n\n\
         Usage:\n  \
         cyberspine --diagnose       Print redacted foundation diagnostics as JSON\n  \
         cyberspine --context-demo   Print a synthetic gated context snapshot\n  \
         cyberspine --agent          Check in-memory agent reads and audit, then exit\n  \
         cyberspine --ui             Native GPUI interface (planned, M3)\n  \
         cyberspine --mcp-stdio      Read-only MCP spike (agent unavailable)\n  \
         cyberspine --version        Print version"
    );
}

fn diagnose() -> serde_json::Value {
    json!({
        "name": "CyberSpine",
        "version": env!("CARGO_PKG_VERSION"),
        "phase": "M0 foundation",
        "platform": std::env::consts::OS,
        "arch": std::env::consts::ARCH,
        "roles": {
            "agent": "in_memory_smoke",
            "ui": "planned",
            "mcp_stdio": "spike_agent_unavailable",
            "diagnose": "available"
        },
        "privacy_defaults": {
            "window_titles": "never_collect",
            "typed_content": "never_collect",
            "clipboard_contents": "never_collect",
            "mouse_coordinates": "never_collect",
            "screen_pixels": "never_collect",
            "notification_bodies": "never_collect"
        }
    })
}

fn context_demo() -> serde_json::Value {
    let now_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis() as i64)
        .unwrap_or_default();
    let facts = vec![
        Fact {
            id: "demo-fact-foreground".into(),
            source: "demo.synthetic".into(),
            kind: "foreground_app".into(),
            observed_at_ms: now_ms,
            valid_until_ms: Some(now_ms + 60_000),
            privacy: PrivacyLevel::Internal,
            availability: Availability::Observed,
            dedupe_key: Some("Code.exe".into()),
            payload: json!({"app": "Code.exe", "synthetic": true}),
        },
        Fact {
            id: "demo-fact-restricted".into(),
            source: "demo.synthetic".into(),
            kind: "restricted_example".into(),
            observed_at_ms: now_ms,
            valid_until_ms: Some(now_ms + 60_000),
            privacy: PrivacyLevel::Restricted,
            availability: Availability::Observed,
            dedupe_key: None,
            payload: json!({"synthetic": true}),
        },
    ];
    let mut gate = SensoryGate::new(GateConfig::default());
    let outcome = gate.project(facts, vec![], now_ms);
    json!({
        "synthetic": true,
        "snapshot": outcome.snapshot,
        "gate_stats": outcome.stats
    })
}
