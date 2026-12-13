#![cfg(windows)]

use cyberspine_agent::Agent;
use cyberspine_ipc::{
    AskHandler, AskReply, AskRequest, Role,
    windows::{Client, Server},
};
use cyberspine_store::Store;
use cyberspine_ui::ask::{AskPhase, AskState};
use std::{
    fs::File,
    io::{self, Read, Write},
    num::NonZeroU128,
    os::windows::io::AsRawHandle,
    process::{Command, Stdio},
    sync::Arc,
    time::{Duration, Instant},
};
use windows_sys::Win32::System::{
    Pipes::GetNamedPipeServerProcessId, RemoteDesktop::ProcessIdToSessionId,
};

const PARENT: &str = "CYBERSPINE_SYNTHETIC_PARENT_PID";

struct SyntheticAnswer;

impl AskHandler for SyntheticAnswer {
    fn ask(&self, request: AskRequest) -> AskReply {
        assert_eq!(request.query, "test question");
        assert!(request.include_context);
        AskReply::Answered {
            text: "test answer".into(),
            context_used: true,
            fields_dropped: 0,
        }
    }
}

fn verify_parent(file: &File) -> io::Result<()> {
    let mut pid = 0;
    // SAFETY: the client handle and output DWORD are live through the call.
    if unsafe { GetNamedPipeServerProcessId(file.as_raw_handle(), &mut pid) } == 0 {
        let error = io::Error::last_os_error();
        eprintln!("pipe child verify_server win32={:?}", error.raw_os_error());
        return Err(error);
    }
    if std::env::var(PARENT).ok() != Some(pid.to_string()) {
        eprintln!("pipe child verify_server reason=unexpected_server_pid");
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    Ok(())
}

#[test]
#[ignore = "requires a Windows test account with CYBERSPINE_TEST_USER_SID and child processes"]
fn child_pipe_identity() {
    let mut ui = [0; 32];
    if std::env::var_os(PARENT).is_some() {
        // Only synthetic bytes passed over inherited stdin, never arguments.
        io::stdin().read_exact(&mut ui).unwrap();
        let client = Client::open_pipe(Role::Ui, ui, verify_parent);
        assert!(client.probe());
        let mut state = AskState::new(NonZeroU128::MIN);
        state.connect().unwrap();
        state.compose("test question".into()).unwrap();
        state.set_include_context(true).unwrap();
        let start = Instant::now();
        let now_ms = || start.elapsed().as_millis() as u64;
        let submission = state.submit(8_000, now_ms()).unwrap();
        client
            .dispatch_ask(submission, now_ms())
            .deliver(&mut state, now_ms())
            .unwrap();
        assert!(matches!(state.phase(), AskPhase::Answered(answer)
            if answer.text == "test answer" && answer.context_used));
        return;
    }

    let sid = std::env::var("CYBERSPINE_TEST_USER_SID").unwrap();
    let mut mcp = [0; 32];
    getrandom::fill(&mut mcp).unwrap();
    getrandom::fill(&mut ui).unwrap();
    let pid = std::process::id();
    let mut session = 0;
    // SAFETY: session is a live DWORD output for this synchronous call.
    if unsafe { ProcessIdToSessionId(pid, &mut session) } == 0 {
        let error = io::Error::last_os_error();
        panic!(
            "pipe parent ProcessIdToSessionId win32={:?}",
            error.raw_os_error()
        );
    }
    eprintln!("pipe child_identity parent_session={session}");
    let dir = std::env::temp_dir().join(format!("cyberspine-pipe-{pid}"));
    std::fs::create_dir(&dir).unwrap();
    let path = dir.join("audit.db");
    let server = Server::bind_pipe(&sid, mcp, ui, Store::open(&path).unwrap())
        .unwrap()
        .with_ask_handler(Arc::new(SyntheticAnswer));
    let (done, finished) = std::sync::mpsc::channel();
    let worker = std::thread::spawn(move || {
        let agent = Agent::new(Store::open_in_memory().unwrap(), Duration::ZERO).unwrap();
        server.serve_one(&agent.provider()).unwrap();
        server.serve_one(&agent.provider()).unwrap();
        assert_eq!(agent.verify_audit().unwrap(), 0);
        done.send(()).unwrap();
    });
    let mut child = Command::new(std::env::current_exe().unwrap())
        .args([
            "--ignored",
            "--exact",
            "child_pipe_identity",
            "--test-threads=1",
            "--nocapture",
        ])
        .env(PARENT, pid.to_string())
        .stdin(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(&ui).unwrap();
    assert!(child.wait().unwrap().success());
    finished.recv_timeout(Duration::from_secs(10)).unwrap();
    worker.join().unwrap();

    let db = rusqlite::Connection::open(&path).unwrap();
    let detail: String = db
        .query_row(
            "SELECT detail_json FROM audit WHERE actor='ui' AND action='ipc_accepted'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&detail).unwrap(),
        serde_json::json!({
            "pid": child.id(), "session_id": session, "pipe_session_id": session,
            "image_path_hash": null, "integrity_level": null
        })
    );
    let accepted: u32 = db
        .query_row(
            "SELECT count(*) FROM audit WHERE actor='ui' AND action='ipc_accepted' AND detail_json=?1",
            [&detail],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(accepted, 2);
    drop(db);
    std::fs::remove_dir_all(dir).unwrap();
}
