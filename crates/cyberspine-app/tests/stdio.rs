//! Black-box CLI contract. No SDK in the client.
use serde_json::{Value, json};
use std::{
    io::{BufRead, BufReader, Write},
    process::{Command, Stdio},
    sync::mpsc,
    time::Duration,
};

#[test]
fn legacy_stdio() {
    exchange(false);
}

#[test]
fn stateless_stdio() {
    exchange(true);
}

fn exchange(stateless: bool) {
    let mut child = Command::new(env!("CARGO_BIN_EXE_cyberspine"))
        .arg("--mcp-stdio")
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
    assert_eq!(tools.len(), 2);
    for (id, name) in [(3, "context_snapshot"), (4, "sensor_status")] {
        let tool = tools.iter().find(|t| t["name"] == name).unwrap();
        assert_eq!(
            tool["inputSchema"],
            json!({"type":"object","properties":{},"additionalProperties":false})
        );
        assert_eq!(tool["annotations"]["readOnlyHint"], true);
        let reply = request(id, "tools/call", json!({"name":name,"arguments":{}}));
        let result = &reply["result"];
        assert_eq!(result["isError"], true, "{reply}");
        assert_eq!(
            result["structuredContent"],
            json!({"availability":"unavailable"})
        );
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
    ] {
        assert!(request(id, "tools/call", params)["error"].is_object());
    }
    drop(input);
    assert!(rx.recv_timeout(Duration::from_secs(10)) == Err(mpsc::RecvTimeoutError::Disconnected));
    reader.join().unwrap();
    assert!(child.wait().unwrap().success());
}
