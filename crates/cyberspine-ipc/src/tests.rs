use super::*;
use cyberspine_agent::Agent;
use std::{
    cell::{Cell, RefCell},
    collections::VecDeque,
    rc::Rc,
};

struct Queue(RefCell<VecDeque<(Role, Peer)>>);
impl Listener for Queue {
    type Stream = Peer;

    fn identity(&self, stream: &Self::Stream) -> PeerIdentity {
        stream.identity.take()
    }

    fn accept(&self) -> io::Result<(Role, Peer)> {
        Ok(self.0.borrow_mut().pop_front().unwrap())
    }
}

struct Peer {
    identity: Cell<PeerIdentity>,
    input: io::Cursor<Vec<u8>>,
    output: Rc<RefCell<Vec<u8>>>,
    clock: Rc<Cell<Instant>>,
    tick: Duration,
    budgets: Rc<Cell<Vec<Duration>>>,
}

impl FrameStream for Peer {
    fn set_remaining(&self, d: Duration) -> io::Result<()> {
        let mut budgets = self.budgets.take();
        budgets.push(d);
        self.budgets.set(budgets);
        Ok(())
    }
}

impl Read for Peer {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.clock.set(self.clock.get() + self.tick);
        self.input.read(&mut buf[..1])
    }
}

impl Write for Peer {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.output.borrow_mut().write(buf)
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[test]
fn trickle_drops_at_total_budget_and_next_peer_succeeds() {
    let agent = Agent::new(Store::open_in_memory().unwrap(), Duration::ZERO).unwrap();
    let clock = Rc::new(Cell::new(Instant::now()));
    let budgets = Rc::new(Cell::default());
    let mut peers = VecDeque::new();
    let mut connect = |tick, role, token, method: &str| {
        let output = Rc::new(RefCell::new(Vec::new()));
        let mut input = Vec::new();
        write_frame(
            &mut input,
            &Request {
                version: VERSION,
                token,
                method: method.into(),
                query: None,
                include_context: false,
                deadline_ms: None,
                request_id: None,
            },
            MAX_REQUEST,
        )
        .unwrap();
        peers.push_back((
            role,
            Peer {
                identity: Cell::new(PeerIdentity {
                    boundary: admission::Boundary::UnixSocket,
                    ..PeerIdentity::default()
                }),
                input: io::Cursor::new(input),
                output: output.clone(),
                clock: clock.clone(),
                tick,
                budgets: budgets.clone(),
            },
        ));
        output
    };
    let slow = connect(
        Duration::from_millis(1),
        Role::Mcp,
        [1; 32],
        "sensor_status",
    );
    let next = connect(Duration::ZERO, Role::Ui, [2; 32], "probe");
    let wrong_ui = connect(Duration::ZERO, Role::Ui, [1; 32], "probe");
    let wrong_mcp = connect(Duration::ZERO, Role::Mcp, [2; 32], "sensor_status");
    let private = connect(
        Duration::ZERO,
        Role::Ui,
        [2; 32],
        "payload --private-command",
    );
    let mcp = connect(Duration::ZERO, Role::Mcp, [1; 32], "sensor_status");
    let other_session = connect(Duration::ZERO, Role::Mcp, [1; 32], "sensor_status");
    peers.back().unwrap().1.identity.set(PeerIdentity {
        boundary: admission::Boundary::NamedPipe { server_session: 9 },
        facts: admission::Facts {
            pid: Some(42),
            session_id: Some(7),
            pipe_session_id: Some(7),
            integrity_level: Some(8192),
            image_path_hash: Some([5; 32]),
        },
    });
    let dir = std::env::temp_dir().join(format!(
        "ipc-audit-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir(&dir).unwrap();
    let path = dir.join("audit.db");
    let server = ReadServer {
        listener: Queue(RefCell::new(peers)),
        token: [1; 32],
        ui_token: Some([2; 32]),
        timeout: Duration::from_millis(6),
        audit: Mutex::new(Store::open(&path).unwrap()),
        ask: None,
        seen_asks: Mutex::new(std::collections::VecDeque::new()),
    };
    let serve = || {
        server
            .serve_one_with_clock(&agent.provider(), || clock.get())
            .unwrap()
    };
    serve();
    assert_eq!(
        budgets.take(),
        (1..=6).rev().map(Duration::from_millis).collect::<Vec<_>>()
    );
    assert!(slow.borrow().is_empty());
    serve();
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&next.borrow()[4..]).unwrap()["result"],
        "ready"
    );
    for peer in [wrong_ui, wrong_mcp, private] {
        serve();
        assert!(peer.borrow().is_empty());
    }
    assert_eq!(agent.verify_audit().unwrap(), 0);
    serve();
    assert!(!mcp.borrow().is_empty());
    serve();
    assert!(other_session.borrow().is_empty());
    assert_eq!(agent.verify_audit().unwrap(), 1);
    assert_eq!(
        server.audit.lock().unwrap().verify_audit_chain().unwrap(),
        7
    );
    drop(server);
    let db = rusqlite::Connection::open(&path).unwrap();
    let mut query = db
        .prepare(
            "SELECT actor || '/' || action || '/' || subject, detail_json FROM audit ORDER BY id",
        )
        .unwrap();
    let events = query
        .query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })
        .unwrap()
        .collect::<Result<Vec<_>, _>>()
        .unwrap();
    assert_eq!(
        events
            .iter()
            .map(|(event, _)| event.as_str())
            .collect::<Vec<_>>(),
        [
            "mcp/ipc_rejected/deadline",
            "ui/ipc_accepted/request",
            "ui/ipc_rejected/authentication",
            "mcp/ipc_rejected/authentication",
            "ui/ipc_rejected/invalid_request",
            "mcp/ipc_accepted/request",
            "mcp/ipc_rejected/authentication",
        ]
    );
    let (_, rejected) = events.last().unwrap();
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(rejected).unwrap(),
        serde_json::json!({
            "pid": 42, "session_id": 7, "pipe_session_id": 7,
            "integrity_level": 8192, "image_path_hash": vec![5; 32]
        })
    );
    for (_, detail) in &events[..events.len() - 1] {
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(detail).unwrap(),
            serde_json::json!({
                "pid":null,"session_id":null,"pipe_session_id":null,"integrity_level":null,"image_path_hash":null
            })
        );
    }
    drop(query);
    drop(db);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn response_final_byte_at_deadline_is_rejected() {
    let start = Instant::now();
    let clock = Rc::new(Cell::new(start));
    let mut peer = Peer {
        identity: Cell::default(),
        input: io::Cursor::new(b"\0\0\0\x02{}".to_vec()),
        output: Rc::default(),
        clock: clock.clone(),
        tick: Duration::from_millis(1),
        budgets: Rc::default(),
    };
    let result = read_frame(&mut peer, MAX_RESPONSE, Duration::from_millis(6), || {
        clock.get()
    });
    assert_eq!(result.unwrap_err().kind(), io::ErrorKind::TimedOut);
    assert_eq!(peer.input.position(), 6);
}

#[test]
fn ask_is_ui_only_capped_and_panic_safe() {
    use std::sync::atomic::{AtomicBool, Ordering};
    struct Recording {
        calls: Arc<Mutex<Vec<AskRequest>>>,
        panic: AtomicBool,
    }
    impl AskHandler for Recording {
        fn ask(&self, request: AskRequest) -> AskReply {
            self.calls.lock().unwrap().push(request);
            if self.panic.load(Ordering::SeqCst) {
                panic!("handler boom");
            }
            AskReply::Answered {
                text: "ok".into(),
                context_used: false,
                fields_dropped: 0,
            }
        }
    }
    let agent = Agent::new(Store::open_in_memory().unwrap(), Duration::ZERO).unwrap();
    let clock = Rc::new(Cell::new(Instant::now()));
    let mut peers = VecDeque::new();
    let mut connect =
        |role, token, method: &str, query: Option<String>, deadline_ms, request_id| {
            let output = Rc::new(RefCell::new(Vec::new()));
            let mut input = Vec::new();
            write_frame(
                &mut input,
                &Request {
                    version: VERSION,
                    token,
                    method: method.into(),
                    query,
                    include_context: false,
                    deadline_ms,
                    request_id,
                },
                MAX_REQUEST,
            )
            .unwrap();
            peers.push_back((
                role,
                Peer {
                    identity: Cell::new(PeerIdentity {
                        boundary: admission::Boundary::UnixSocket,
                        ..PeerIdentity::default()
                    }),
                    input: io::Cursor::new(input),
                    output: output.clone(),
                    clock: clock.clone(),
                    tick: Duration::ZERO,
                    budgets: Rc::default(),
                },
            ));
            output
        };
    // Valid Ui ask at the deadline cap; include_context omitted on the
    // wire (false is skip-serialized) must reach the handler as false.
    let ok = connect(
        Role::Ui,
        [2; 32],
        "ask",
        Some("how is power".into()),
        Some(MAX_ASK_DEADLINE_MS),
        Some(41),
    );
    // Over-large deadline is refused, never silently clamped.
    let over = connect(
        Role::Ui,
        [2; 32],
        "ask",
        Some("how is power".into()),
        Some(MAX_ASK_DEADLINE_MS + 1),
        Some(42),
    );
    // Replay of the identical request_id must not re-execute.
    let replay = connect(
        Role::Ui,
        [2; 32],
        "ask",
        Some("how is power".into()),
        Some(MAX_ASK_DEADLINE_MS),
        Some(41),
    );
    // Missing request_id is refused.
    let noid = connect(
        Role::Ui,
        [2; 32],
        "ask",
        Some("how is power".into()),
        None,
        None,
    );
    // Mcp token can never ask, even with a well-formed query.
    let mcp_ask = connect(
        Role::Mcp,
        [1; 32],
        "ask",
        Some("how is power".into()),
        None,
        Some(43),
    );
    // Oversized query is refused at transport, handler never sees it.
    let big = connect(
        Role::Ui,
        [2; 32],
        "ask",
        Some("x".repeat(1025)),
        None,
        Some(44),
    );
    // Ask params smuggled onto a plain method are refused.
    let smuggled = connect(
        Role::Ui,
        [2; 32],
        "probe",
        Some("how is power".into()),
        None,
        Some(45),
    );
    // Zero deadline is invalid, not clamped to something surprising.
    let zero = connect(
        Role::Ui,
        [2; 32],
        "ask",
        Some("how is power".into()),
        Some(0),
        Some(46),
    );
    let calls = Arc::new(Mutex::new(Vec::new()));
    let handler = Arc::new(Recording {
        calls: Arc::clone(&calls),
        panic: AtomicBool::new(false),
    });
    let server = ReadServer {
        listener: Queue(RefCell::new(peers)),
        token: [1; 32],
        ui_token: Some([2; 32]),
        timeout: Duration::from_secs(3),
        audit: Mutex::new(Store::open_in_memory().unwrap()),
        ask: Some(handler.clone() as Arc<dyn AskHandler>),
        seen_asks: Mutex::new(std::collections::VecDeque::new()),
    };
    for _ in 0..8 {
        server
            .serve_one_with_clock(&agent.provider(), || clock.get())
            .unwrap();
    }
    let view: serde_json::Value = serde_json::from_slice(&ok.borrow()[4..]).unwrap();
    assert_eq!(view["result"]["ask_answered"]["text"], "ok");
    for peer in [over, replay, noid, mcp_ask, big, smuggled, zero] {
        assert!(peer.borrow().is_empty());
    }
    let calls = calls.lock().unwrap();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].deadline_ms, MAX_ASK_DEADLINE_MS);
    assert!(!calls[0].include_context);
    assert_eq!(calls[0].request_id, 41);
    // Debug output must never carry the query.
    assert!(!format!("{:?}", calls[0]).contains("how is power"));
    drop(calls);
    // One transport audit row per connection; record() only ever writes
    // peer identity facts, never the query.
    assert_eq!(
        server.audit.lock().unwrap().verify_audit_chain().unwrap(),
        8
    );
}
