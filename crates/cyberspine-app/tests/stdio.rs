//! Black-box CLI contract. No SDK in the client.
use cyberspine_core::{Availability, Fact, PrivacyLevel};
use cyberspine_store::Store;
use serde_json::{Value, json};
use std::{
    io::{BufRead, BufReader, Write},
    path::PathBuf,
    process::{Command, Stdio},
    sync::mpsc,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

#[test]
fn legacy_stdio() {
    exchange(false, None);
}

#[test]
fn stateless_stdio() {
    exchange(true, None);
}

struct Fixture {
    dir: PathBuf,
    expect_unavailable: bool,
    attach_approvals: bool,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

impl Fixture {
    fn seeded() -> Self {
        let timestamp = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
        let dir = std::env::temp_dir().join(format!(
            "stdio-{}-{}",
            std::process::id(),
            timestamp.as_nanos()
        ));
        std::fs::create_dir(&dir).unwrap();
        let now = timestamp.as_millis() as i64;
        let mut store = Store::open(dir.join("state.db")).unwrap();
        let mut sensors = vec![];
        for id in ["live", "missing", "private", "stale", "unlisted"] {
            if id != "unlisted" {
                sensors.push(json!({
                    "id":id, "display_name":id, "capabilities":["load"],
                    "collected_fields":["level"], "never_collected_fields":["title"],
                    "privacy":"internal","event_driven":false
                }));
            }
            let mut fact = Fact {
                id: format!("{id}-reading"),
                source: id.into(),
                kind: "load".into(),
                observed_at_ms: now - 2000,
                valid_until_ms: Some(now + 120_000),
                privacy: PrivacyLevel::Internal,
                availability: Availability::Observed,
                dedupe_key: Some("local-only".into()),
                payload: json!({"level":"low"}),
            };
            match id {
                "private" => {
                    fact.privacy = PrivacyLevel::Restricted;
                    fact.payload = json!({"level":"secret-marker"});
                }
                "stale" => fact.valid_until_ms = Some(now - 1000),
                "missing" => {
                    fact.availability = Availability::Unavailable;
                    fact.payload = json!({});
                }
                _ => {}
            }
            assert!(store.append_fact(&fact).unwrap());
        }
        std::fs::write(dir.join("sensors.json"), json!(sensors).to_string()).unwrap();
        Self {
            dir,
            expect_unavailable: false,
            attach_approvals: false,
        }
    }

    fn connection(&self) -> rusqlite::Connection {
        rusqlite::Connection::open(self.dir.join("state.db")).unwrap()
    }
}

#[test]
fn missing_approval_ledger_is_unavailable_and_audited_over_stdio() {
    let mut fixture = Fixture::seeded();
    fixture.attach_approvals = true;
    exchange(false, Some(&fixture));
    assert!(!fixture.dir.join("approvals.db").exists());
    let reads: i64 = fixture
        .connection()
        .query_row(
            "SELECT count(*) FROM audit WHERE actor='mcp' AND action='context_read'
             AND subject='coarse_resident_status' AND detail_json='null'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(reads, 1);
}

#[test]
fn audited_agent_stdio() {
    for stateless in [false, true] {
        let fixture = Fixture::seeded();
        exchange(stateless, Some(&fixture));
        let store = Store::open(fixture.dir.join("state.db")).unwrap();
        assert_eq!(store.verify_audit_chain().unwrap(), 2);
        drop(store);
        let subjects: String = fixture
            .connection()
            .query_row(
                "SELECT group_concat(subject, ',') FROM
             (SELECT subject FROM audit WHERE actor='mcp' AND action='context_read'
              AND detail_json='null' ORDER BY id)",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(subjects, "context_snapshot,sensor_status");
    }
}

#[test]
fn audit_failure_withholds_both_views() {
    let mut fixture = Fixture::seeded();
    fixture
        .connection()
        .execute_batch(
            "CREATE TRIGGER block_audit BEFORE INSERT ON audit
         BEGIN SELECT RAISE(ABORT, 'secret-marker'); END;",
        )
        .unwrap();
    fixture.expect_unavailable = true;
    exchange(false, Some(&fixture));
}

#[test]
fn failed_projection_still_audits_each_attempt() {
    let mut fixture = Fixture::seeded();
    fixture
        .connection()
        .execute(
            "UPDATE events SET payload_json='secret-marker' WHERE source='live'",
            [],
        )
        .unwrap();
    fixture.expect_unavailable = true;
    exchange(false, Some(&fixture));
    let store = Store::open(fixture.dir.join("state.db")).unwrap();
    assert_eq!(store.verify_audit_chain().unwrap(), 2);
}

#[test]
fn ambiguous_consent_fails_before_serving() {
    let fixture = Fixture::seeded();
    let path = fixture.dir.join("sensors.json");
    let mut sensors: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    sensors[0]["enabled"] = json!(false);
    std::fs::write(&path, sensors.to_string()).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_cyberspine"))
        .args(["--mcp-stdio", "--store"])
        .arg(fixture.dir.join("state.db"))
        .arg("--sensors")
        .arg(path)
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(output.stdout.is_empty());
    assert_eq!(
        String::from_utf8(output.stderr).unwrap().trim(),
        "Cannot open agent ledger or sensor allowlist"
    );
}

fn exchange(stateless: bool, fixture: Option<&Fixture>) {
    run_bridge(stateless, fixture, false)
}

fn run_bridge(stateless: bool, fixture: Option<&Fixture>, ipc: bool) {
    let mut command = Command::new(env!("CARGO_BIN_EXE_cyberspine"));
    command.arg("--mcp-stdio");
    if ipc {
        command.arg("--ipc").arg(&fixture.unwrap().dir);
    } else if let Some(fixture) = fixture {
        command
            .arg("--store")
            .arg(fixture.dir.join("state.db"))
            .arg("--sensors")
            .arg(fixture.dir.join("sensors.json"));
        if fixture.attach_approvals {
            command
                .arg("--approvals")
                .arg(fixture.dir.join("approvals.db"));
        }
    }
    let mut child = command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let input = child.stdin.take().unwrap();
    let output = child.stdout.take().unwrap();
    let (tx, rx) = mpsc::channel();
    let reader = std::thread::spawn(move || {
        for line in BufReader::new(output).lines() {
            if tx.send(line.unwrap()).is_err() {
                break;
            }
        }
    });
    let client = json!({"name":"wire-test","version":"1"});
    let request = |id: u32, method: &str, mut params: Value| {
        if stateless {
            params["_meta"] = json!({
                "io.modelcontextprotocol/protocolVersion":"2026-07-28",
                "io.modelcontextprotocol/clientInfo":client,
                "io.modelcontextprotocol/clientCapabilities":{}
            });
        }
        let message = json!({"jsonrpc":"2.0","id":id,"method":method,"params":params});
        writeln!(&input, "{message}").unwrap();
        let line = rx
            .recv_timeout(Duration::from_secs(10))
            .expect("stdio response");
        for marker in [
            "private-reading",
            "secret-marker",
            "restricted",
            "local-only",
            "stale-reading",
            "unlisted",
        ] {
            assert!(!line.contains(marker), "unexpected data in response {id}");
        }
        let reply: Value = serde_json::from_str(&line).unwrap();
        assert_eq!(reply["jsonrpc"], "2.0");
        assert_eq!(reply["id"], id);
        reply
    };
    let hello = if stateless {
        let reply = request(1, "server/discover", json!({}));
        assert!(
            reply["result"]["supportedVersions"]
                .as_array()
                .unwrap()
                .contains(&json!("2026-07-28"))
        );
        reply
    } else {
        let reply = request(
            1,
            "initialize",
            json!({"protocolVersion":"2025-11-25","clientInfo":client,"capabilities":{}}),
        );
        assert_eq!(reply["result"]["protocolVersion"], "2025-11-25", "{reply}");
        writeln!(
            &input,
            "{}",
            json!({"jsonrpc":"2.0","method":"notifications/initialized"})
        )
        .unwrap();
        reply
    };
    assert!(
        hello["result"]["capabilities"]["tools"].is_object(),
        "{hello}"
    );
    let list = request(2, "tools/list", json!({}));
    let tools = list["result"]["tools"].as_array().unwrap();
    assert_eq!(tools.len(), 4);
    assert!(tools.iter().any(|t| t["name"] == "coarse_resident_status"));
    assert!(tools.iter().any(|t| t["name"] == "ask_resident"));
    for (id, name) in [(3, "context_snapshot"), (4, "sensor_status")] {
        let tool = tools.iter().find(|t| t["name"] == name).unwrap();
        assert_eq!(
            tool["inputSchema"],
            json!({"type":"object","properties":{},"additionalProperties":false})
        );
        assert_eq!(tool["annotations"]["readOnlyHint"], true);
        let reply = request(id, "tools/call", json!({"name":name,"arguments":{}}));
        let result = &reply["result"];
        let data = &result["structuredContent"];
        if fixture.is_some_and(|f| !f.expect_unavailable) {
            assert_eq!(result["isError"], false, "{reply}");
            if name == "context_snapshot" {
                let facts = data["snapshot"]["facts"].as_array().unwrap();
                assert_eq!(facts.len(), 2);
                assert_eq!(facts[0]["id"], "live-reading");
                assert_eq!(facts[0]["payload"], json!({"level":"low"}));
                assert_eq!(facts[1]["availability"], "unavailable");
            } else {
                assert_eq!(
                    data["sensors"],
                    json!([
                        {"sensor_id":"live","enabled":true,"availability":"observed"},
                        {"sensor_id":"missing","enabled":true,"availability":"unavailable"},
                        {"sensor_id":"private","enabled":true,"availability":"temporarily_unavailable"},
                        {"sensor_id":"stale","enabled":true,"availability":"temporarily_unavailable"}
                    ])
                );
            }
        } else {
            assert_eq!(result["isError"], true, "{reply}");
            assert_eq!(data, &json!({"availability":"unavailable"}));
            assert!(!reply.to_string().contains("live-reading"));
        }
        assert_eq!(
            result.get("resultType"),
            stateless.then(|| json!("complete")).as_ref()
        );
    }
    for (id, params) in [
        (
            5,
            json!({"name":"context_snapshot","arguments":{"include_private":true}}),
        ),
        (6, json!({"name":"execute"})),
        (7, json!({"name":"context_history","arguments":{}})),
    ] {
        assert!(request(id, "tools/call", params)["error"].is_object());
    }
    if fixture.is_some_and(|fixture| fixture.attach_approvals) {
        let reply = request(
            8,
            "tools/call",
            json!({"name":"coarse_resident_status","arguments":{}}),
        );
        let unavailable = json!({"availability":"unavailable"});
        assert_eq!(
            reply["result"],
            json!({
                "isError": true,
                "structuredContent": unavailable,
                "content": [{"type":"text","text":unavailable.to_string()}],
            })
        );
    }
    drop(input);
    assert!(rx.recv_timeout(Duration::from_secs(10)) == Err(mpsc::RecvTimeoutError::Disconnected));
    reader.join().unwrap();
    assert!(child.wait().unwrap().success());
}

#[cfg(unix)]
struct Resident(std::process::Child);

#[cfg(unix)]
impl Drop for Resident {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[cfg(unix)]
fn launch_resident(fixture: &Fixture) -> (Resident, Command) {
    use std::os::unix::fs::PermissionsExt;
    let dir = &fixture.dir;
    std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700)).unwrap();
    let mut launch = Command::new(env!("CARGO_BIN_EXE_cyberspine"));
    launch
        .args(["--agent", "--ipc"])
        .arg(dir)
        .arg("--store")
        .arg(dir.join("state.db"))
        .arg("--sensors")
        .arg(dir.join("sensors.json"));
    let mut resident = Resident(launch.spawn().unwrap());
    let start = std::time::Instant::now();
    while !dir.join("agent.sock").exists() {
        assert!(resident.0.try_wait().unwrap().is_none());
        assert!(start.elapsed() < Duration::from_secs(10));
        std::thread::sleep(Duration::from_millis(10));
    }
    (resident, launch)
}

#[cfg(unix)]
#[test]
fn status_probes_the_resident_and_reports_disconnection_after_exit() {
    let fixture = Fixture::seeded();
    let (resident, _) = launch_resident(&fixture);
    let status = || {
        let output = Command::new(env!("CARGO_BIN_EXE_cyberspine"))
            .args(["--status", "--ipc"])
            .arg(&fixture.dir)
            .output()
            .unwrap();
        assert!(output.status.success());
        String::from_utf8(output.stdout).unwrap()
    };

    let connected = status();
    assert!(
        connected.contains(" | Resident connected | "),
        "{connected}"
    );
    assert!(
        connected.ends_with(" | Wake decision reason unavailable. | Pending escalations unknown\n")
    );

    drop(resident);
    let disconnected = status();
    assert!(disconnected.contains(" | Resident not connected (resident probe failed) | "));
    assert!(
        disconnected
            .ends_with(" | Wake decision reason unavailable. | Pending escalations unknown\n")
    );

    let store = Store::open(fixture.dir.join("state.db")).unwrap();
    assert_eq!(store.verify_audit_chain().unwrap(), 0);
}

#[cfg(unix)]
#[test]
fn resident_cli_serves_ask_only_on_ui_endpoint() {
    use cyberspine_ipc::{AskReply, Client};

    let fixture = Fixture::seeded();
    let (resident, _) = launch_resident(&fixture);
    let mcp = Client::open(&fixture.dir).unwrap();
    let ui = Client::open_ui(&fixture.dir).unwrap();
    let deadline = Duration::from_secs(3);

    assert_eq!(mcp.ask("test query", false, deadline), None);
    assert_eq!(ui.ask("   ", true, deadline), Some(AskReply::Denied));
    assert_eq!(
        ui.ask("test query", true, deadline),
        Some(AskReply::Answered {
            text: "synthetic answer".into(),
            context_used: false,
            fields_dropped: 0,
        })
    );
    drop(resident);

    let audit = rusqlite::Connection::open(fixture.dir.join("ipc-audit.db")).unwrap();
    let events: String = audit
        .query_row(
            "SELECT group_concat(actor || '/' || action, ',') FROM (SELECT * FROM audit ORDER BY id)",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(events, "mcp/ipc_rejected,ui/ipc_accepted,ui/ipc_accepted");
}

#[cfg(unix)]
#[test]
fn separate_resident_serves_both_stdio_revisions() {
    let fixture = Fixture::seeded();
    let (resident, mut launch) = launch_resident(&fixture);
    let dir = &fixture.dir;
    let other = launch.output().unwrap();
    assert!(!other.status.success());
    assert_eq!(
        String::from_utf8(other.stderr).unwrap().trim(),
        "Local agent already running"
    );
    for stateless in [false, true] {
        run_bridge(stateless, Some(&fixture), true);
    }
    drop(resident);
    let store = Store::open(dir.join("state.db")).unwrap();
    assert_eq!(store.verify_audit_chain().unwrap(), 4);
    drop(store);
    let subjects: String = fixture
        .connection()
        .query_row(
            "SELECT group_concat(subject, ',') FROM
        (SELECT subject FROM audit WHERE action='context_read' AND detail_json='null' ORDER BY id)",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(
        subjects,
        "context_snapshot,sensor_status,context_snapshot,sensor_status"
    );
}
