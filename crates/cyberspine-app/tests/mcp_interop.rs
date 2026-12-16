//! A top brain that knows only newline-delimited JSON-RPC.
use serde_json::{Value, json};
use std::{
    io::{BufRead, BufReader, Read, Write},
    process::{ChildStdin, ChildStdout, Command, Stdio},
    time::{Duration, Instant},
};

struct Client {
    input: ChildStdin,
    output: BufReader<ChildStdout>,
}

impl Client {
    fn reply(&mut self, id: u32) -> Value {
        let mut line = String::new();
        self.output
            .by_ref()
            .take(65536)
            .read_line(&mut line)
            .unwrap();
        assert!(line.ends_with('\n'), "missing or oversized response {id}");
        let reply: Value = serde_json::from_str(&line).unwrap();
        let decoded = reply.to_string().to_ascii_lowercase();
        for marker in [
            "private-canary",
            "blocked-detail",
            "power_detail",
            "sensitive",
            "restricted",
        ] {
            assert!(
                !line.contains(marker) && !decoded.contains(marker),
                "disclosure in frame {id}"
            );
        }
        assert_eq!(reply["jsonrpc"], "2.0");
        assert_eq!(reply["id"], id);
        assert_ne!(reply.get("result").is_some(), reply.get("error").is_some());
        reply
    }

    fn request(&mut self, id: u32, method: &str, params: Value) -> Value {
        let frame = json!({"jsonrpc":"2.0","id":id,"method":method,"params":params});
        writeln!(self.input, "{frame}").unwrap();
        self.reply(id)
    }

    fn read(&mut self, id: u32, name: &str) -> Value {
        let reply = self.request(id, "tools/call", json!({"name":name,"arguments":{}}));
        let result = &reply["result"];
        assert_eq!(result["isError"], false);
        let data = &result["structuredContent"];
        assert_eq!(
            result["content"],
            json!([{"type":"text","text":data.to_string()}])
        );
        data.clone()
    }

    fn exchange(mut self) {
        let hello = self.request(
            1,
            "initialize",
            json!({
                "protocolVersion":"2025-11-25","capabilities":{},
                "clientInfo":{"name":"offline-top-brain","version":"1"}
            }),
        );
        assert_eq!(hello["result"]["protocolVersion"], "2025-11-25");
        assert!(hello["result"]["capabilities"]["tools"].is_object());
        writeln!(
            self.input,
            r#"{{"jsonrpc":"2.0","method":"notifications/initialized"}}"#
        )
        .unwrap();
        let list = self.request(2, "tools/list", json!({}));
        let tools = list["result"]["tools"].as_array().unwrap();
        for name in ["context_snapshot", "context_history"] {
            let tool = tools.iter().find(|tool| tool["name"] == name).unwrap();
            assert_eq!(tool["annotations"]["readOnlyHint"], true);
            assert_eq!(
                tool["inputSchema"],
                json!({"type":"object","properties":{},"additionalProperties":false})
            );
        }

        let live = self.read(3, "context_snapshot");
        let facts = live["snapshot"]["facts"].as_array().unwrap();
        assert_eq!(facts.len(), 1);
        assert_eq!(live["snapshot"]["suppressed_fact_count"], 1);
        assert_eq!(facts[0]["id"], "synthetic-power");
        assert_eq!(facts[0]["privacy"], "internal");
        assert_eq!(facts[0]["payload"], json!({"value":"online"}));

        for (id, name) in [(4, "context_snapshot"), (5, "context_history")] {
            let denied = self.request(
                id,
                "tools/call",
                json!({"name":name,"arguments":{"clearance":"restricted"}}),
            );
            assert_eq!(denied["error"]["code"], -32602);
        }

        // rmcp drops truncated JSON. A valid call padded beyond its 16 MiB
        // line limit has a recoverable ID and must fail before dispatch.
        writeln!(
            self.input,
            r#"{{"jsonrpc":"2.0","id":6,"method":"tools/call","params":"#
        )
        .unwrap();
        write!(
            self.input,
            r#"{{"jsonrpc":"2.0","id":7,"method":"tools/call","params":"#
        )
        .unwrap();
        let padding = [b' '; 16384];
        for _ in 0..1024 {
            self.input.write_all(&padding).unwrap();
        }
        writeln!(
            self.input,
            r#"{{"name":"context_history","arguments":{{}}}}}}"#
        )
        .unwrap();
        assert_eq!(self.reply(7)["error"]["code"], -32600);

        let history = self.read(8, "context_history");
        let at = facts[0]["observed_at_ms"].as_i64().unwrap();
        let item = json!({
            "kind":"history.admission",
            "text":format!("Sensor admission at {at} ms, expires {} ms (Internal)", at + 300_000)
        });
        assert_eq!(history, json!({"history":[item,item]}));
        assert_eq!(
            self.read(9, "context_snapshot")["snapshot"]["facts"],
            live["snapshot"]["facts"]
        );

        drop(self.input);
        assert!(
            self.output.fill_buf().unwrap().is_empty(),
            "unexpected trailing frame"
        );
    }
}

#[test]
fn synthetic_resident_over_stdio() {
    let mut child = Command::new(env!("CARGO_BIN_EXE_CyberSpineResident"))
        .args(["--mcp-stdio", "--synthetic"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let client = Client {
        input: child.stdin.take().unwrap(),
        output: BufReader::new(child.stdout.take().unwrap()),
    };
    // Supervise writes too. An unread full pipe must not hang the test.
    let worker = std::thread::spawn(move || client.exchange());
    let deadline = Instant::now() + Duration::from_secs(20);
    while child.try_wait().unwrap().is_none() {
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            panic!("stdio session timed out");
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    let output = child.wait_with_output().unwrap();
    worker.join().unwrap();
    assert!(output.status.success());
    // One settings apply, three admissions, two snapshot reads with one taint denial each,
    // one history read. Rejected frames must cause no additional reads.
    assert_eq!(
        String::from_utf8(output.stderr).unwrap().trim(),
        "Verified 9 synthetic audit rows with null details"
    );
}
