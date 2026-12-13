#![cfg(unix)]

use cyberspine_agent::{
    Agent, ResidentController,
    resident::{
        Clock, Pause, Session,
        desktop::{PollSelection, PollSource, PollUnavailable},
    },
};
use cyberspine_core::{Availability, Fact, PrivacyLevel};
use cyberspine_ipc::{Client, Server};
use cyberspine_mcp::Provider;
use cyberspine_store::Store;
use serde_json::json;
use std::{
    fs::{self, DirBuilder, Permissions},
    io::{ErrorKind, Read, Write},
    net::Shutdown,
    os::unix::{
        fs::{DirBuilderExt, PermissionsExt, symlink},
        net::{UnixListener, UnixStream},
    },
    path::PathBuf,
    sync::{
        Arc, Mutex,
        mpsc::{self, TryRecvError},
    },
    time::{Duration, SystemTime, UNIX_EPOCH},
};

struct Dir(PathBuf);
impl Dir {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!(
            "ipc-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        DirBuilder::new().mode(0o700).create(&path).unwrap();
        Self(path)
    }
    fn token(&self) -> Vec<u8> {
        fs::read(self.0.join("mcp.token")).unwrap()
    }
    fn socket(&self) -> PathBuf {
        self.0.join("agent.sock")
    }
    fn exchange(&self, size: u32, body: &[u8]) -> Vec<u8> {
        self.exchange_at("agent.sock", size, body)
    }
    fn exchange_at(&self, socket: &str, size: u32, body: &[u8]) -> Vec<u8> {
        let mut stream = UnixStream::connect(self.0.join(socket)).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        stream.write_all(&size.to_be_bytes()).unwrap();
        stream.write_all(body).unwrap();
        stream.shutdown(Shutdown::Write).unwrap();
        let mut reply = vec![];
        stream.read_to_end(&mut reply).unwrap();
        reply
    }
}
impl Drop for Dir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn coarse_status_is_an_authenticated_payload_free_ui_read() {
    struct DesktopSample;
    impl PollSource for DesktopSample {
        fn foreground_app(&mut self) -> Result<String, PollUnavailable> {
            Ok("private-app-canary.exe".into())
        }
        fn idle_seconds(&mut self) -> Result<u32, PollUnavailable> {
            Ok(35)
        }
    }

    let dir = Dir::new();
    let server = Server::bind(&dir.0).unwrap();
    let clock = Clock {
        unix_ms: 12_345,
        offset_minutes_east: 0,
    };
    let mut host = ResidentController::start_with_desktop(
        clock,
        vec![],
        DesktopSample,
        PollSelection {
            foreground: true,
            idle: true,
        },
    )
    .unwrap();
    assert!(host.poll_with_session(clock, 0, Session::Unlocked).unwrap() > 0);
    host.pause(clock, Pause::Full);
    let audit_before = host.verify_empty_audit_details().unwrap();
    let host = Arc::new(Mutex::new(host));
    let count = Arc::new(Mutex::new(Some(7)));
    let provider = ResidentController::coarse_status_provider(&host, {
        let count = Arc::clone(&count);
        move || Some((clock, Session::Unlocked, *count.lock().unwrap()))
    });
    let client = Client::open_ui(&dir.0).unwrap();
    let ui_token: Vec<u8> = fs::read(dir.0.join("ui.token")).unwrap();
    let request = |socket, token: &[u8]| {
        let body = json!({"version":1,"method":"coarse_resident_status","token":token}).to_string();
        dir.exchange_at(socket, body.len() as u32, body.as_bytes())
    };
    let expected = json!({
        "state": "paused",
        "pending_proposal_count_bucket": "two_or_more",
        "last_episode_kind": "fact"
    });
    // Keep each group within the two-worker per-role admission limit.
    let exchange_group = |test: &dyn Fn()| {
        let (stop, watch_stop) = mpsc::channel::<()>();
        let server = &server;
        let provider = &provider;
        std::thread::scope(|scope| {
            scope.spawn(move || {
                server
                    .serve_coarse_until(provider, || {
                        watch_stop.try_recv() == Err(TryRecvError::Disconnected)
                    })
                    .unwrap();
            });
            let _stop_on_exit = stop;
            test();
        });
    };
    exchange_group(&|| {
        let frame = request("ui.sock", &ui_token);
        assert_eq!(frame[..4], ((frame.len() - 4) as u32).to_be_bytes());
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(&frame[4..]).unwrap(),
            json!({"version": 1, "result": {"coarse_resident_status": expected}})
        );
        assert_eq!(json!(client.coarse_resident_status().unwrap()), expected);
    });
    exchange_group(&|| {
        assert!(request("agent.sock", &dir.token()).is_empty());
        assert!(request("ui.sock", &dir.token()).is_empty());
        let missing_token = br#"{"version":1,"method":"coarse_resident_status"}"#;
        assert!(
            dir.exchange_at("ui.sock", missing_token.len() as u32, missing_token)
                .is_empty()
        );
    });
    exchange_group(&|| {
        *count.lock().unwrap() = Some(0);
        assert_eq!(
            json!(client.coarse_resident_status().unwrap())["pending_proposal_count_bucket"],
            "zero"
        );
        *count.lock().unwrap() = None;
        assert!(client.coarse_resident_status().is_none());
    });
    assert_eq!(server.shed_connections(cyberspine_ipc::Role::Ui), 0);
    assert_eq!(server.shed_connections(cyberspine_ipc::Role::Mcp), 0);
    drop(server);
    assert!(!dir.0.join("ui.sock").exists());
    assert_eq!(
        host.lock().unwrap().verify_empty_audit_details().unwrap() - audit_before,
        4,
        "only authenticated Ui reads reach the resident"
    );
}

#[test]
fn rejects_before_dispatch_and_survives_bad_frames() {
    let dir = Dir::new();
    let server = Server::bind(&dir.0).unwrap();
    let agent = Agent::new(Store::open_in_memory().unwrap(), Duration::ZERO).unwrap();
    let token = dir.token();
    let mut wrong = token.clone();
    wrong[31] ^= 1;
    let invalid = [
        json!({"version":1,"method":"context_snapshot","token":wrong}).to_string(),
        json!({"version":1,"method":"sensor_status"}).to_string(),
        json!({"version":1,"method":"sensor_status","token":token,"extra":true}).to_string(),
        json!({"version":2,"method":"sensor_status","token":token}).to_string(),
        json!({"version":1,"method":"execute","token":token}).to_string(),
        json!([1, token, "sensor_status"]).to_string(),
        format!(
            r#"{{"version":1,"version":1,"method":"sensor_status","token":{}}}"#,
            json!(token)
        ),
        "{".to_owned(),
    ];
    let provider = agent.provider();
    std::thread::scope(|s| {
        s.spawn(|| {
            for _ in 0..invalid.len() + 3 {
                server.serve_one(&provider).unwrap();
            }
        });
        for body in &invalid {
            assert!(dir.exchange(body.len() as u32, body.as_bytes()).is_empty());
        }
        for size in [0, u32::MAX, 10] {
            assert!(dir.exchange(size, &[]).is_empty());
        }
    });
    assert_eq!(agent.verify_audit().unwrap(), 0);
    let client = Client::open(&dir.0).unwrap();
    std::thread::scope(|s| {
        s.spawn(|| server.serve_one(&provider).unwrap());
        assert!(client.sensors().unwrap().is_empty());
    });
    assert_eq!(agent.verify_audit().unwrap(), 1);
}

#[test]
fn restricted_data_absent_from_raw_frame() {
    let dir = Dir::new();
    let server = Server::bind(&dir.0).unwrap();
    let db = dir.0.join("state.db");
    let mut store = Store::open(&db).unwrap();
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_millis() as i64;
    for (id, privacy) in [
        ("visible", PrivacyLevel::Internal),
        ("hidden", PrivacyLevel::Restricted),
    ] {
        store
            .append_fact(&Fact {
                id: id.into(),
                source: "sensor".into(),
                kind: id.into(),
                privacy,
                observed_at_ms: now,
                valid_until_ms: Some(now + 60000),
                availability: Availability::Observed,
                dedupe_key: Some("dedupe-marker".into()),
                payload: json!({"level":id}),
            })
            .unwrap();
    }
    drop(store);
    let config = json!([{"id":"sensor","display_name":"Sensor","capabilities":["visible","hidden"],
    "collected_fields":["level"],"never_collected_fields":["title"],"privacy":"internal","event_driven":false}]);
    let agent = Agent::open_for_reads(&db, config.to_string().as_bytes()).unwrap();
    let provider = agent.provider();
    let body = json!({"version":1,"method":"context_snapshot","token":dir.token()}).to_string();
    let reply = std::thread::scope(|s| {
        s.spawn(|| server.serve_one(&provider).unwrap());
        dir.exchange(body.len() as u32, body.as_bytes())
    });
    assert_eq!(reply[..4], ((reply.len() - 4) as u32).to_be_bytes());
    let text = std::str::from_utf8(&reply[4..]).unwrap();
    assert!(text.contains("visible"));
    for marker in ["hidden", "restricted", "dedupe-marker"] {
        assert!(!text.contains(marker));
    }
    assert_eq!(agent.verify_audit().unwrap(), 1);
}

#[test]
fn exclusive_bind_recovers_stale_socket_only() {
    let dir = Dir::new();
    let server = Server::bind(&dir.0).unwrap();
    let token = dir.token();
    assert_eq!(
        Server::bind(&dir.0).err().unwrap().kind(),
        ErrorKind::AddrInUse
    );
    drop(server);
    assert!(!dir.socket().exists());
    let unrelated = UnixListener::bind(dir.socket()).unwrap();
    assert_eq!(
        Server::bind(&dir.0).err().unwrap().kind(),
        ErrorKind::AddrInUse
    );
    drop(unrelated);
    let restarted = Server::bind(&dir.0).unwrap();
    assert!(dir.token() == token);
    drop(restarted);
    fs::write(dir.socket(), b"keep").unwrap();
    assert!(Server::bind(&dir.0).is_err());
    assert_eq!(fs::read(dir.socket()).unwrap(), b"keep");
}

#[test]
fn insecure_paths_and_corrupt_tokens_fail_closed() {
    let dir = Dir::new();
    drop(Server::bind(&dir.0).unwrap());
    let file = dir.0.join("mcp.token");
    assert_eq!(dir.token().len(), 32);
    assert_eq!(file.metadata().unwrap().permissions().mode() & 0o777, 0o600);
    let reject = || {
        assert!(Client::open(&dir.0).is_err());
        assert!(Server::bind(&dir.0).is_err());
    };
    fs::set_permissions(&dir.0, Permissions::from_mode(0o755)).unwrap();
    reject();
    fs::set_permissions(&dir.0, Permissions::from_mode(0o700)).unwrap();
    fs::set_permissions(&file, Permissions::from_mode(0o644)).unwrap();
    reject();
    fs::set_permissions(&file, Permissions::from_mode(0o600)).unwrap();
    let backup = dir.0.join("backup");
    fs::rename(&file, &backup).unwrap();
    symlink(&backup, &file).unwrap();
    reject();
    fs::remove_file(&file).unwrap();
    fs::rename(backup, &file).unwrap();
    fs::write(&file, b"short").unwrap();
    reject();
}

#[test]
fn client_rejects_redirected_socket_and_invalid_responses() {
    let dir = Dir::new();
    drop(Server::bind(&dir.0).unwrap());
    let client = Client::open(&dir.0).unwrap();
    let target = dir.0.join("other.sock");
    let other = UnixListener::bind(&target).unwrap();
    symlink(target, dir.socket()).unwrap();
    assert!(client.sensors().is_none());
    other.set_nonblocking(true).unwrap();
    assert_eq!(other.accept().unwrap_err().kind(), ErrorKind::WouldBlock);
    fs::remove_file(dir.socket()).unwrap();
    let listener = UnixListener::bind(dir.socket()).unwrap();
    for body in [
        r#"{"version":2,"result":{"sensor_status":[]}}"#,
        r#"{"version":1,"result":{"sensor_status":[]},"extra":false}"#,
        r#"{"version":1,"result":{"sensor_status":[{"sensor_id":"a","enabled":true,"availability":"observed","extra":1}]}}"#,
        "",
    ] {
        std::thread::scope(|s| {
            s.spawn(|| {
                let (mut stream, _) = listener.accept().unwrap();
                let mut size = [0; 4];
                stream.read_exact(&mut size).unwrap();
                let mut request = vec![0; u32::from_be_bytes(size) as usize];
                stream.read_exact(&mut request).unwrap();
                let len = if body.is_empty() {
                    u32::MAX
                } else {
                    body.len() as u32
                };
                stream.write_all(&len.to_be_bytes()).unwrap();
                stream.write_all(body.as_bytes()).unwrap();
            });
            assert!(client.sensors().is_none());
        });
    }
}

#[test]
fn role_files_and_channels_are_distinct_and_legacy_is_explicit() {
    let dir = Dir::new();
    let agent = Agent::new(Store::open_in_memory().unwrap(), Duration::ZERO).unwrap();
    let provider = agent.provider();
    let legacy = Server::bind_legacy(&dir.0).unwrap();
    assert!(Client::open(&dir.0).is_err());
    assert!(Client::open_ui(&dir.0).is_err());
    let old = Client::open_legacy(&dir.0).unwrap();
    std::thread::scope(|s| {
        s.spawn(|| legacy.serve_one(&provider).unwrap());
        assert!(old.sensors().unwrap().is_empty());
    });
    drop(legacy);
    let server = Server::bind(&dir.0).unwrap();
    let ui = dir.0.join("ui.token");
    assert_eq!(ui.metadata().unwrap().permissions().mode() & 0o777, 0o600);
    let ui_bytes = fs::read(&ui).unwrap();
    assert!(ui_bytes != dir.token());
    let mcp = Client::open(&dir.0).unwrap();
    let client = Client::open_ui(&dir.0).unwrap();
    std::thread::scope(|s| {
        s.spawn(|| {
            for _ in 0..5 {
                server.serve_one(&provider).unwrap();
            }
        });
        assert!(old.sensors().is_none());
        assert!(client.probe());
        assert!(client.sensors().is_none());
        assert!(!mcp.probe());
        assert!(mcp.sensors().is_some());
    });
    drop(server);
    fs::write(&ui, dir.token()).unwrap();
    assert!(Server::bind(&dir.0).is_err());
}

#[test]
fn byte_trickle_cannot_block_next_socket() {
    let dir = Dir::new();
    let server = Server::bind(&dir.0)
        .unwrap()
        .with_frame_timeout(Duration::from_millis(100));
    let agent = Agent::new(Store::open_in_memory().unwrap(), Duration::ZERO).unwrap();
    let provider = agent.provider();
    let mut stalled = UnixStream::connect(dir.socket()).unwrap();
    stalled.write_all(&1024_u32.to_be_bytes()).unwrap();
    let client = Client::open(&dir.0)
        .unwrap()
        .with_frame_timeout(Duration::from_secs(2));
    std::thread::scope(|s| {
        s.spawn(|| {
            server.serve_one(&provider).unwrap();
            server.serve_one(&provider).unwrap();
        });
        s.spawn(move || {
            // Progress every 10 ms would defeat a fresh 100 ms timeout per read.
            for _ in 0..300 {
                if stalled.write_all(b"x").is_err() {
                    return;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            panic!("connection outlived frame budget");
        });
        assert!(client.sensors().is_some());
    });
    assert_eq!(agent.verify_audit().unwrap(), 1);
}

#[test]
fn ui_ask_round_trips_over_socket_and_mcp_cannot_ask() {
    use cyberspine_ipc::{AskHandler, AskReply, AskRequest};
    use cyberspine_ui::ask::{AskAnswer, AskPhase, AskState};
    use std::{num::NonZeroU128, sync::Arc, time::Instant};
    struct Slow;
    impl AskHandler for Slow {
        fn ask(&self, request: AskRequest) -> AskReply {
            assert_eq!(request.query, "how is power");
            // Slower than the client's 50ms read-frame budget: only the
            // Ask deadline plus grace may govern the reply wait.
            std::thread::sleep(Duration::from_millis(300));
            AskReply::Answered {
                text: "ok".into(),
                context_used: request.include_context,
                fields_dropped: 0,
            }
        }
    }
    let dir = Dir::new();
    let server = Server::bind(&dir.0)
        .unwrap()
        .with_ask_handler(Arc::new(Slow));
    let agent = Agent::new(Store::open_in_memory().unwrap(), Duration::ZERO).unwrap();
    let provider = agent.provider();
    let serving = std::thread::spawn(move || {
        server.serve_one(&provider).unwrap();
        server.serve_one(&provider).unwrap();
    });
    let ui = Client::open_ui(&dir.0)
        .unwrap()
        .with_frame_timeout(Duration::from_millis(50));
    let mut state = AskState::new(NonZeroU128::MIN);
    state.connect().unwrap();
    state.compose("how is power".into()).unwrap();
    state.set_include_context(true).unwrap();
    let start = Instant::now();
    let now_ms = || start.elapsed().as_millis() as u64;
    let submission = state.submit(2_000, now_ms()).unwrap();
    ui.dispatch_ask(submission, now_ms())
        .deliver(&mut state, now_ms())
        .unwrap();
    assert_eq!(
        state.phase(),
        &AskPhase::Answered(AskAnswer {
            text: "ok".into(),
            context_used: true,
            fields_dropped: 0,
        })
    );
    let mcp = Client::open(&dir.0).unwrap();
    assert_eq!(mcp.ask("how is power", false, Duration::from_secs(2)), None);
    serving.join().unwrap();
}

#[test]
fn slow_ask_does_not_starve_mcp_reads() {
    use cyberspine_ipc::{AskHandler, AskReply, AskRequest};
    use std::sync::Arc;
    struct Slow;
    impl AskHandler for Slow {
        fn ask(&self, _request: AskRequest) -> AskReply {
            std::thread::sleep(Duration::from_millis(600));
            AskReply::Answered {
                text: "ok".into(),
                context_used: false,
                fields_dropped: 0,
            }
        }
    }
    let dir = Dir::new();
    let server = Server::bind(&dir.0)
        .unwrap()
        .with_ask_handler(Arc::new(Slow));
    let agent = Agent::new(Store::open_in_memory().unwrap(), Duration::ZERO).unwrap();
    let provider = agent.provider();
    let serving = std::thread::spawn(move || server.serve_n(&provider, 2).unwrap());
    let ui = Client::open_ui(&dir.0).unwrap();
    let asking = std::thread::spawn(move || ui.ask("how is power", false, Duration::from_secs(5)));
    // Let the Ask reach the handler, then an MCP read must complete
    // well before the 600ms Ask finishes.
    std::thread::sleep(Duration::from_millis(100));
    let mcp = Client::open(&dir.0)
        .unwrap()
        .with_frame_timeout(Duration::from_secs(2));
    let started = std::time::Instant::now();
    assert!(mcp.sensors().is_some());
    assert!(
        started.elapsed() < Duration::from_millis(300),
        "mcp read starved behind ask: {:?}",
        started.elapsed()
    );
    assert!(matches!(
        asking.join().unwrap(),
        Some(AskReply::Answered { .. })
    ));
    serving.join().unwrap();
}
