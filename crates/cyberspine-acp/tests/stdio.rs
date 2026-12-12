//! Run this same test executable as a credential-free ACP peer.
use cyberspine_acp::*;
use serde_json::{Value, json};
use std::{
    env, fs,
    io::{self, Write},
    path::Path,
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
    assert!(env::var_os("CYBERSPINE_TEST_SECRET").is_none());
    assert!(env::var_os("CYBERSPINE_COMMAND_SECRET").is_none());
    #[cfg(unix)]
    assert_eq!(env::var("PATH").unwrap(), "/usr/bin:/bin");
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
    assert_eq!(
        new["params"]["cwd"],
        json!(env::current_dir().unwrap().canonicalize().unwrap())
    );
    assert_eq!(new["method"], "session/new");
    assert_eq!(new["params"]["mcpServers"], json!([]));
    send(json!({"jsonrpc":"2.0","id":new["id"],"result":{"sessionId":"private"}}));
    let prompt = read();
    assert_eq!(prompt["method"], "session/prompt");
    assert_eq!(
        prompt["params"],
        json!({"sessionId":"private","prompt":[{"type":"text","text":"private\n你好"}]})
    );
    if mode == "flood" {
        io::stderr().write_all(&vec![b'e'; 256 * 1024]).unwrap();
        for _ in 0..6 {
            send(
                json!({"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"private","update":{"sessionUpdate":"agent_message_chunk","content":{"text":"x".repeat(900_000)}}}}),
            );
        }
        return;
    }
    #[cfg(target_os = "linux")]
    if mode == "stall" {
        let mut child = Command::new(env::current_exe().unwrap())
            .arg("grandchild")
            .spawn()
            .unwrap();
        child.wait().unwrap();
        return;
    }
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
    let exe = env::current_exe().unwrap();
    match env::args().nth(1).as_deref() {
        Some("grandchild") => {
            fs::write("grandchild.pid", std::process::id().to_string()).unwrap();
            std::thread::sleep(Duration::from_secs(30));
            return;
        }
        Some("parent") => assert!(env::var_os("CYBERSPINE_TEST_SECRET").is_some()),
        Some(mode @ ("normal" | "cancel" | "stall" | "flood")) => return fixture(mode),
        _ => {
            // Plant an inherited variable without mutating a multithreaded environment.
            assert!(
                Command::new(exe)
                    .arg("parent")
                    .env("CYBERSPINE_TEST_SECRET", "synthetic")
                    .status()
                    .unwrap()
                    .success()
            );
            return;
        }
    }
    let base = env::temp_dir().join(format!("acp-test-{}", std::process::id()));
    fs::create_dir(&base).unwrap();
    let root = base.join("work");
    fs::create_dir(&root).unwrap();
    fs::create_dir(root.join("inside")).unwrap();
    fs::create_dir(base.join("work-other")).unwrap();
    let workspace = Workspace::register(&root).unwrap();
    let reject = |cwd: &Path| {
        let error = workspace
            .run(
                Command::new(&exe).arg("normal"),
                Turn {
                    cwd,
                    prompt: "ignored",
                    timeout: Duration::from_secs(1),
                    cancel: &AtomicBool::new(false),
                },
                &mut Deny,
            )
            .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
    };
    reject(Path::new("../work-other"));
    reject(&base.join("work-other"));
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(base.join("work-other"), root.join("link")).unwrap();
        reject(Path::new("link"));
    }
    #[cfg(target_os = "linux")]
    // SAFETY: scalar prctl arguments. Adopt the orphan so we can verify its exit signal.
    assert_eq!(
        unsafe { libc::prctl(libc::PR_SET_CHILD_SUBREAPER, 1, 0, 0, 0) },
        0
    );
    for mode in ["normal", "cancel", "stall", "flood"] {
        let mut command = Command::new(&exe);
        command
            .arg(mode)
            .env("CYBERSPINE_COMMAND_SECRET", "synthetic")
            .current_dir(&base);
        let flag = AtomicBool::new(false);
        let mut stream = Stream {
            cancel: (mode == "cancel").then_some(&flag),
            chunks: vec![],
        };
        let report = workspace
            .run(
                &command,
                Turn {
                    cwd: Path::new("inside"),
                    prompt: "private\n你好",
                    timeout: Duration::from_secs(2),
                    cancel: &flag,
                },
                &mut stream,
            )
            .unwrap();
        assert_eq!(report.cleanup, Cleanup::Reaped);
        assert_eq!(report.phase, Phase::Prompt);
        assert!(!format!("{report:?}").contains("private"));
        match mode {
            "flood" => {
                assert_eq!(report.outcome, Err(Failure::OutputLimit));
                assert!(report.stdout_truncated && report.stderr_truncated);
                assert_eq!(stream.chunks.len(), 4);
            }
            "stall" => {
                #[cfg(target_os = "linux")]
                verify_grandchild(&root.join("inside/grandchild.pid"));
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
    fs::remove_dir_all(base).unwrap();
}

#[cfg(target_os = "linux")]
fn verify_grandchild(path: &Path) {
    let pid = fs::read_to_string(path).unwrap().parse::<i32>().unwrap();
    let mut status = 0;
    for _ in 0..100 {
        // SAFETY: valid status buffer, only wait for the specific adopted child.
        let result = unsafe { libc::waitpid(pid, &mut status, libc::WNOHANG) };
        if result == pid {
            assert!(libc::WIFSIGNALED(status));
            assert_eq!(libc::WTERMSIG(status), libc::SIGKILL);
            return;
        }
        assert_eq!(result, 0);
        std::thread::sleep(Duration::from_millis(10));
    }
    panic!("grandchild survived timeout");
}
