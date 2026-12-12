//! Run this same test executable as a credential-free ACP peer.
use cyberspine_acp::*;
use serde_json::{Value, json};
use std::{
    env,
    io::{self, Write},
    process::Command,
    sync::atomic::{AtomicBool, Ordering},
    time::Duration,
};

fn read() -> Value {
    let mut line = String::new();
    io::stdin().read_line(&mut line).unwrap();
    serde_json::from_str(&line).unwrap()
}
fn send(frame: Value) {
    println!("{frame}");
    io::stdout().flush().unwrap();
}
fn fixture(mode: &str) {
    let init = read();
    assert_eq!(init["method"], "initialize");
    assert_eq!(
        init["params"],
        json!({"protocolVersion":1,"clientCapabilities":{}})
    );
    send(
        json!({"jsonrpc":"2.0","id":init["id"],"result":{"protocolVersion":1,"agentCapabilities":{},"authMethods":[]}}),
    );
    let new = read();
    assert_eq!(new["method"], "session/new");
    assert_eq!(new["params"]["mcpServers"], json!([]));
    send(json!({"jsonrpc":"2.0","id":new["id"],"result":{"sessionId":"private"}}));
    let prompt = read();
    assert_eq!(prompt["method"], "session/prompt");
    assert_eq!(
        prompt["params"],
        json!({"sessionId":"private","prompt":[{"type":"text","text":"private\n你好"}]})
    );
    if mode == "stall" {
        std::thread::sleep(Duration::from_secs(30));
        return;
    }
    for text in ["one", "two"] {
        send(
            json!({"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"private","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":text}}}}),
        );
    }
    send(
        json!({"jsonrpc":"2.0","id":"ask","method":"session/request_permission","params":{"sessionId":"private","toolCall":{"toolCallId":"call"},"options":[{"optionId":"yes","name":"Yes","kind":"allow_once"},{"optionId":"no","name":"No","kind":"reject_once"}]}}),
    );
    let (outcome, stop) = if mode == "cancel" {
        assert_eq!(
            read(),
            json!({"jsonrpc":"2.0","method":"session/cancel","params":{"sessionId":"private"}})
        );
        (json!({"outcome":"cancelled"}), "cancelled")
    } else {
        (json!({"outcome":"selected","optionId":"no"}), "end_turn")
    };
    assert_eq!(
        read(),
        json!({"jsonrpc":"2.0","id":"ask","result":{"outcome":outcome}})
    );
    send(json!({"jsonrpc":"2.0","id":prompt["id"],"result":{"stopReason":stop}}));
}

struct Stream<'a> {
    cancel: Option<&'a AtomicBool>,
    chunks: Vec<String>,
}
impl Handler for Stream<'_> {
    fn update(&mut self, update: &Value) {
        self.chunks
            .push(update["content"]["text"].as_str().unwrap().into());
        if let Some(cancel) = self.cancel {
            cancel.store(true, Ordering::Release);
        }
    }
}

fn main() {
    if let Ok(mode) = env::var("CYBERSPINE_ACP_FIXTURE") {
        return fixture(&mode);
    }
    for mode in ["normal", "cancel", "stall"] {
        let agent = StdioAgent::spawn(
            Command::new(env::current_exe().unwrap())
                .env_clear()
                .env("CYBERSPINE_ACP_FIXTURE", mode),
        )
        .unwrap();
        let flag = AtomicBool::new(false);
        let mut stream = Stream {
            cancel: (mode == "cancel").then_some(&flag),
            chunks: vec![],
        };
        let report = run(
            agent,
            Turn {
                cwd: &env::current_dir().unwrap(),
                prompt: "private\n你好",
                timeout: Duration::from_secs(2),
                cancel: &flag,
            },
            &mut stream,
        );
        assert_eq!(report.cleanup, Cleanup::Reaped);
        assert_eq!(report.phase, Phase::Prompt);
        assert!(!format!("{report:?}").contains("private"));
        match mode {
            "stall" => {
                assert_eq!(report.outcome, Err(Failure::Timeout));
                assert!(report.cancel_sent && !report.cancel_confirmed);
            }
            "cancel" => {
                assert_eq!(report.outcome, Err(Failure::Cancelled));
                assert!(report.cancel_sent && report.cancel_confirmed);
                assert_eq!(stream.chunks, ["one"]);
                assert_eq!(report.denied, 1);
            }
            _ => {
                assert_eq!(report.outcome, Ok(Stop::EndTurn));
                assert_eq!(stream.chunks, ["one", "two"]);
                assert_eq!((report.updates, report.denied, report.allowed), (2, 1, 0));
            }
        }
        println!("stdio fixture {mode} passed");
    }
}
