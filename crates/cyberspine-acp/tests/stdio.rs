//! Run this same test executable as a credential-free ACP peer.
use cyberspine_acp::*;
use serde_json::{Value, json};
use std::{
    env, fs,
    io::{self, Write},
    path::{Path, PathBuf},
    process::Command,
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, Instant, SystemTime},
};

fn read() -> Value {
    let mut line = String::new();
    io::stdin().read_line(&mut line).unwrap();
    serde_json::from_str(&line).unwrap()
}
fn send(frame: Value) -> usize {
    let line = format!("{frame}\n");
    let mut stdout = io::stdout().lock();
    stdout.write_all(line.as_bytes()).unwrap();
    stdout.flush().unwrap();
    line.len()
}
fn fixture(mode: &str) {
    assert!(env::var_os("CYBERSPINE_TEST_SECRET").is_none());
    assert!(env::var_os("CYBERSPINE_COMMAND_SECRET").is_none());
    #[cfg(unix)]
    {
        assert_eq!(env::var("PATH").unwrap(), "/usr/bin:/bin");
        assert_eq!(env::vars_os().count(), 1);
    }
    assert!(env::current_dir().unwrap().ends_with("inside"));
    let init = read();
    assert_eq!(init["method"], "initialize");
    assert_eq!(
        init["params"],
        json!({"protocolVersion":1,"clientCapabilities":{}})
    );
    let initialized = send(
        json!({"jsonrpc":"2.0","id":init["id"],"result":{"protocolVersion":1,"agentCapabilities":{},"authMethods":[]}}),
    );
    let new = read();
    assert_eq!(
        new["params"]["cwd"],
        json!(env::current_dir().unwrap().canonicalize().unwrap())
    );
    assert_eq!(new["method"], "session/new");
    assert_eq!(new["params"]["mcpServers"], json!([]));
    let opened = send(json!({"jsonrpc":"2.0","id":new["id"],"result":{"sessionId":"private"}}));
    let prompt = read();
    assert_eq!(prompt["method"], "session/prompt");
    assert_eq!(
        prompt["params"],
        json!({"sessionId":"private","prompt":[{"type":"text","text":"private\n你好"}]})
    );
    if mode == "crash" {
        send(
            json!({"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"private","update":{"sessionUpdate":"agent_message_chunk","content":{"text":"sensitive-update"}}}}),
        );
        eprintln!("sensitive-diagnostics");
        std::process::exit(17);
    }
    if mode == "oversize" {
        io::stdout()
            .write_all(&vec![b'x'; 1024 * 1024 + 1])
            .unwrap();
        return;
    }
    if mode == "flood" {
        io::stderr().write_all(&vec![b'e'; 256 * 1024]).unwrap();
        // Stop exactly at the first over-budget byte, even counting the
        // handshake. No extra writes racing pipe closure or broken-pipe exit.
        let frame = json!({"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"private","update":{"sessionUpdate":"agent_message_chunk","content":{"text":"PAYLOAD"}}}});
        let line = format!("{frame}\n").replace("PAYLOAD", &"x".repeat(900_000));
        let mut stdout = io::stdout().lock();
        for _ in 0..4 {
            stdout.write_all(line.as_bytes()).unwrap();
        }
        let remaining = 4 * 1024 * 1024 + 1 - initialized - opened - 4 * line.len();
        stdout.write_all(&line.as_bytes()[..remaining]).unwrap();
        stdout.flush().unwrap();
        return;
    }
    if matches!(mode, "stall" | "ignore") {
        #[cfg(target_os = "linux")]
        {
            // Exit the leader immediately. Its child holds the pipes open
            // and is adopted by the test subreaper, the sole waiter for it.
            #[allow(clippy::zombie_processes)]
            let _descendant = Command::new(env::current_exe().unwrap())
                .arg("grandchild")
                .spawn()
                .unwrap();
        }
        #[cfg(not(target_os = "linux"))]
        if mode == "ignore" {
            send(
                json!({"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"private","update":{"sessionUpdate":"agent_message_chunk","content":{"text":"ready"}}}}),
            );
        }
        #[cfg(not(target_os = "linux"))]
        io::copy(&mut io::stdin(), &mut io::sink()).unwrap();
        return;
    }
    for text in ["one", "two"] {
        send(
            json!({"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"private","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":text}}}}),
        );
    }
    let ask = json!({"jsonrpc":"2.0","id":"ask","method":"session/request_permission","params":{"sessionId":"private","toolCall":{"toolCallId":"call","rawInput":"sensitive-tool"},"options":[{"optionId":"yes","name":"Yes","kind":"allow_once"},{"optionId":"no","name":"No","kind":"reject_once"}]}});
    send(ask.clone());
    let (outcome, stop) = if matches!(mode, "cancel" | "late") {
        assert_eq!(
            read(),
            json!({"jsonrpc":"2.0","method":"session/cancel","params":{"sessionId":"private"}})
        );
        (
            json!({"outcome":"cancelled"}),
            if mode == "late" {
                "end_turn"
            } else {
                "cancelled"
            },
        )
    } else {
        (json!({"outcome":"selected","optionId":"no"}), "end_turn")
    };
    assert_eq!(
        read(),
        json!({"jsonrpc":"2.0","id":"ask","result":{"outcome":outcome}})
    );
    if mode == "replay" {
        send(ask);
        assert_eq!(
            read(),
            json!({"jsonrpc":"2.0","id":"ask","result":{"outcome":{"outcome":"cancelled"}}})
        );
        for kind in ["tool_call", "tool_call_update"] {
            send(
                json!({"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"private","update":{"sessionUpdate":kind,"toolCallId":"call","rawInput":"sensitive-tool"}}}),
            );
        }
    }
    send(json!({"jsonrpc":"2.0","id":prompt["id"],"result":{"stopReason":stop}}));
}

struct Stream<'a> {
    cancel: Option<&'a AtomicBool>,
    chunks: Vec<String>,
    large_chunks: usize,
}
impl Handler for Stream<'_> {
    fn forward_tool(&mut self, _: &Value) {
        panic!("unexpected tool dispatch");
    }
    fn update(&mut self, update: &Value) {
        let text = update["content"]["text"].as_str().unwrap();
        if text.len() > 64 {
            self.large_chunks += 1;
        } else {
            self.chunks.push(text.into());
        }
        if let Some(cancel) = self.cancel {
            cancel.store(true, Ordering::Release);
        }
    }
}

struct Scratch(PathBuf);

impl Drop for Scratch {
    fn drop(&mut self) {
        if let Err(error) = fs::remove_dir_all(&self.0)
            && !std::thread::panicking()
        {
            panic!("fixture cleanup failed: {error}");
        }
    }
}

fn main() {
    let exe = env::current_exe().unwrap();
    match env::args().nth(1).as_deref() {
        // This harness-free binary has no ignored cases of its own.
        #[cfg(windows)]
        Some("--ignored") => return,
        Some("grandchild") => {
            send(
                json!({"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"private","update":{"sessionUpdate":"agent_message_chunk","content":{"text":std::process::id().to_string()}}}}),
            );
            // Ignore cancellation. If containment fails, closing stdin on
            // transport drop releases us with a failing (normal) exit status.
            io::copy(&mut io::stdin(), &mut io::sink()).unwrap();
            return;
        }
        Some("parent") => assert!(env::var_os("CYBERSPINE_TEST_SECRET").is_some()),
        Some(mode) => return fixture(mode),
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
    let nonce = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let base = env::temp_dir().join(format!("acp-test-{}-{nonce}", std::process::id()));
    fs::create_dir(&base).unwrap();
    let _scratch = Scratch(base.clone());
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
    for mode in [
        "normal", "cancel", "late", "ignore", "replay", "stall", "oversize", "flood", "crash",
    ] {
        let mut command = Command::new(&exe);
        command
            .arg(mode)
            .env("CYBERSPINE_COMMAND_SECRET", "synthetic")
            .current_dir(&base);
        let flag = AtomicBool::new(false);
        let mut stream = Stream {
            cancel: matches!(mode, "cancel" | "ignore" | "late").then_some(&flag),
            chunks: vec![],
            large_chunks: 0,
        };
        #[cfg(target_os = "linux")]
        let mut adopted = AdoptedChild {
            pending: matches!(mode, "stall" | "ignore"),
        };
        let start = Instant::now();
        let report = workspace.run(
            &command,
            Turn {
                cwd: Path::new("inside"),
                prompt: "private\n你好",
                timeout: Duration::from_secs(if matches!(mode, "flood" | "ignore") {
                    10
                } else {
                    2
                }),
                cancel: &flag,
            },
            &mut stream,
        );
        #[cfg(target_os = "linux")]
        if adopted.pending {
            let [pid] = stream.chunks.as_slice() else {
                panic!("missing grandchild update: {report:?}");
            };
            let pid = pid.parse::<i32>().unwrap();
            assert!(pid > 0);
            let status = adopted.reap(pid).unwrap();
            assert!(libc::WIFSIGNALED(status));
            assert_eq!(libc::WTERMSIG(status), libc::SIGKILL);
        }
        let report = report.unwrap();
        assert_eq!(report.cleanup, Cleanup::Reaped);
        assert_eq!(report.phase, Phase::Prompt);
        use SessionState::*;
        let terminal = match mode {
            "crash" => Failed(Failure::Transport),
            "stall" => Failed(Failure::Timeout),
            "flood" | "oversize" => Failed(Failure::OutputLimit),
            "cancel" | "late" | "ignore" => Failed(Failure::Cancelled),
            _ => Closed,
        };
        assert_eq!(report.state(), terminal, "{mode}: {report:?}");
        assert_eq!(report.audit(), [Starting, Ready, Busy, Closing, terminal]);
        let receipt = report.receipt(LimbKind::Codex);
        assert_eq!(
            receipt.outcome,
            match mode {
                "crash" => OutcomeCode::Unknown,
                "stall" => OutcomeCode::Timeout,
                "flood" | "oversize" => OutcomeCode::Failed,
                "cancel" | "late" | "ignore" => OutcomeCode::Cancelled,
                _ => OutcomeCode::Completed,
            },
            "{mode}"
        );
        let line = receipt.to_string();
        let audit = format!("{report:?}");
        for marker in [
            "private",
            "你好",
            "sensitive",
            "inside",
            "synthetic",
            "eeeeeeee",
            "xxxxxxxx",
        ] {
            assert!(!audit.contains(marker));
            assert!(!line.contains(marker));
        }
        use AuditEvent::*;
        assert_eq!(report.events().last(), Some(&Termination(Cleanup::Reaped)));
        match mode {
            "ignore" => {
                assert!(start.elapsed() < Duration::from_secs(2));
                assert!(report.cancel_sent && !report.cancel_confirmed);
                assert_eq!(
                    report.events(),
                    [CancelRequested, CancelSent, Termination(Cleanup::Reaped)]
                );
            }
            "oversize" => {
                assert!(report.stdout_truncated);
                assert_eq!(report.updates, 0);
            }
            "replay" => {
                assert_eq!(report.updates, 4);
                assert_eq!(stream.chunks, ["one", "two"]);
                assert_eq!(
                    report.events(),
                    [
                        PermissionRequested,
                        Denied,
                        PermissionRequested,
                        Denied,
                        Termination(Cleanup::Reaped)
                    ]
                );
            }
            "crash" => {
                assert_eq!(report.outcome, Err(Failure::Transport));
                assert_eq!(stream.chunks, ["sensitive-update"]);
                assert_eq!(report.updates, 1);
                assert!(report.stderr_complete && !report.stderr_truncated);
                assert_eq!(report.stderr_bytes, b"sensitive-diagnostics\n".len() as u64);
            }
            "flood" => {
                assert_eq!(report.stdout_bytes, 4 * 1024 * 1024 + 1);
                assert!(report.stderr_complete);
                assert_eq!(report.stderr_bytes, 256 * 1024);
                assert_eq!(report.outcome, Err(Failure::OutputLimit));
                assert!(report.stdout_truncated && report.stderr_truncated);
                assert_eq!(stream.large_chunks, 4);
                assert!(stream.chunks.is_empty());
            }
            "stall" => {
                assert_eq!(report.outcome, Err(Failure::Timeout));
                assert!(report.cancel_sent && !report.cancel_confirmed);
            }
            "cancel" | "late" => {
                assert_eq!(report.outcome, Err(Failure::Cancelled));
                assert!(report.cancel_sent);
                assert_eq!(report.cancel_confirmed, mode == "cancel");
                assert_eq!(report.events().contains(&CancelConfirmed), mode == "cancel");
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

// This standalone parent runs one peer at a time. Workspace::run joins
// the leader's watchdog (also on unwind) before we wait for the orphan.
#[cfg(target_os = "linux")]
struct AdoptedChild {
    pending: bool,
}

#[cfg(target_os = "linux")]
impl AdoptedChild {
    fn reap(&mut self, child: i32) -> io::Result<i32> {
        self.pending = false;
        use std::time::Instant;
        let deadline = Instant::now() + Duration::from_secs(1);
        loop {
            let mut status = 0;
            // SAFETY: valid status buffer. Only the adopted child remains.
            let pid = unsafe { libc::waitpid(child, &mut status, libc::WNOHANG) };
            if pid > 0 {
                return Ok(status);
            }
            if pid < 0 {
                let error = io::Error::last_os_error();
                if error.kind() != io::ErrorKind::Interrupted {
                    return Err(error);
                }
            }
            if Instant::now() >= deadline {
                return Err(io::ErrorKind::TimedOut.into());
            }
            if pid == 0 {
                std::thread::park_timeout(Duration::from_millis(5));
            }
        }
    }
}

#[cfg(target_os = "linux")]
impl Drop for AdoptedChild {
    fn drop(&mut self) {
        if self.pending {
            // On unwind the PID update may never have arrived.
            let _ = self.reap(-1);
        }
    }
}
