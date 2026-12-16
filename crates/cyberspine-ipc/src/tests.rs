use super::*;
use cyberspine_agent::Agent;
use std::{
    cell::{Cell, RefCell},
    collections::VecDeque,
    rc::Rc,
    sync::mpsc,
};

#[cfg(unix)]
mod fairness;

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

struct Connections(Mutex<mpsc::Receiver<(Role, Connection)>>);

impl Listener for Connections {
    type Stream = Connection;

    fn accept(&self) -> io::Result<(Role, Connection)> {
        self.0
            .lock()
            .unwrap()
            .recv()
            .map_err(|_| io::ErrorKind::UnexpectedEof.into())
    }

    fn identity(&self, _: &Connection) -> PeerIdentity {
        PeerIdentity {
            boundary: admission::Boundary::UnixSocket,
            ..PeerIdentity::default()
        }
    }
}

enum ConnectionEvent {
    Started,
    Closed(Vec<u8>),
}

struct Connection {
    input: Option<io::Cursor<Vec<u8>>>,
    output: Vec<u8>,
    events: mpsc::Sender<ConnectionEvent>,
    release: Option<mpsc::Receiver<()>>,
}

impl Connection {
    fn new(request: Option<Request>, events: &mpsc::Sender<ConnectionEvent>) -> Self {
        let input = request.map(|request| {
            let mut frame = Vec::new();
            write_frame(&mut frame, &request, MAX_REQUEST).unwrap();
            frame
        });
        Self::with_input(input, events)
    }

    fn with_input(input: Option<Vec<u8>>, events: &mpsc::Sender<ConnectionEvent>) -> Self {
        Self {
            input: input.map(io::Cursor::new),
            output: Vec::new(),
            events: events.clone(),
            release: None,
        }
    }
}

impl FrameStream for Connection {
    fn set_remaining(&self, _: Duration) -> io::Result<()> {
        Ok(())
    }
}

impl Read for Connection {
    fn read(&mut self, bytes: &mut [u8]) -> io::Result<usize> {
        self.input.as_mut().expect("fixture read panic").read(bytes)
    }
}

impl Write for Connection {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if let Some(release) = self.release.take() {
            self.events.send(ConnectionEvent::Started).unwrap();
            let _ = release.recv();
        }
        self.output.write(bytes)
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Drop for Connection {
    fn drop(&mut self) {
        let _ = self
            .events
            .send(ConnectionEvent::Closed(std::mem::take(&mut self.output)));
    }
}

fn concurrent_server() -> (ReadServer<Connections>, mpsc::Sender<(Role, Connection)>) {
    let (incoming, waiting) = mpsc::channel();
    let server = ReadServer {
        listener: Connections(Mutex::new(waiting)),
        token: [1; 32],
        ui_token: Some([2; 32]),
        timeout: FRAME_TIMEOUT,
        audit: Mutex::new(Store::open_in_memory().unwrap()),
        ask: None,
        dialogue: None,
        dismissal: None,
        approval: None,
        plugins: None,
        workspace_resume: None,
        control: None,
        review_feed: None,
        daily_focus: None,
        today_activity: None,
        screen_status: None,
        situation: None,
        escalation_draft: None,
        perception_heartbeat: None,
        draft_absence_reason: None,
        daily_counts: None,
        weekly_counts: None,
        resident_version: None,
        seen_asks: Mutex::default(),
        shed: Default::default(),
    };
    (server, incoming)
}

fn sensor_request() -> Request {
    Request {
        version: VERSION,
        token: [1; 32],
        method: "sensor_status".into(),
        query: None,
        include_context: false,
        deadline_ms: None,
        request_id: None,
    }
}

fn connection_reply(event: ConnectionEvent) -> View {
    let ConnectionEvent::Closed(frame) = event else {
        panic!("expected a response frame");
    };
    let mut reader = io::Cursor::new(frame);
    let mut header = [0; 4];
    reader.read_exact(&mut header).unwrap();
    let payload = &reader.get_ref()[4..];
    assert_eq!(payload.len(), u32::from_be_bytes(header) as usize);
    let response: Response = serde_json::from_slice(payload).unwrap();
    assert_eq!(response.version, VERSION);
    response.result
}

#[cfg(unix)]
#[test]
fn version_probe_round_trips_over_authenticated_ui_frames() {
    let (server, mut ui) = unix::test_support::connected(Role::Ui).unwrap();
    let server = server.with_resident_version("0.0.1+7");
    let agent = Agent::new(Store::open_in_memory().unwrap(), Duration::ZERO).unwrap();
    let provider = agent.provider();
    std::thread::scope(|scope| {
        scope.spawn(|| {
            for _ in 0..4 {
                server.serve_one(&provider).unwrap();
            }
        });
        assert_eq!(
            ui.probe_version().unwrap().resident_version.as_deref(),
            Some("0.0.1+7")
        );
        assert!(ui.probe());
        ui.token = [1; 32];
        assert!(ui.probe_version().is_none());
    });
    drop(server);
    assert!(ui.probe_version().is_none());
}

#[cfg(unix)]
#[test]
fn version_probe_falls_back_to_legacy_readiness() {
    let (server, ui) = unix::test_support::connected(Role::Ui).unwrap();
    std::thread::scope(|scope| {
        scope.spawn(|| {
            for method in [PROBE_VERSION_METHOD, "probe"] {
                let (_, mut stream) = server.listener.accept().unwrap();
                let bytes =
                    read_frame(&mut stream, MAX_REQUEST, FRAME_TIMEOUT, Instant::now).unwrap();
                assert_eq!(
                    serde_json::from_slice::<Request>(&bytes).unwrap().method,
                    method
                );
                if method == "probe" {
                    write_frame(
                        &mut stream,
                        &Response {
                            version: VERSION,
                            result: View::Ready,
                        },
                        MAX_PROBE_VERSION_REPLY,
                    )
                    .unwrap();
                }
            }
        });
        assert!(ui.probe_version().unwrap().resident_version.is_none());
    });
}

#[test]
fn four_slow_ui_asks_leave_capacity_for_mcp() {
    struct Slow(mpsc::Sender<ConnectionEvent>);
    impl AskHandler for Slow {
        fn ask(&self, _: AskRequest) -> AskReply {
            self.0.send(ConnectionEvent::Started).unwrap();
            std::thread::sleep(Duration::from_millis(1500));
            AskReply::Answered {
                text: "ok".into(),
                context_used: false,
                fields_dropped: 0,
            }
        }
    }

    let (server, incoming) = concurrent_server();
    let (ui, ui_events) = mpsc::channel();
    let (mcp, mcp_events) = mpsc::channel();
    let server = server.with_ask_handler(Arc::new(Slow(ui.clone())));
    let agent = Agent::new(Store::open_in_memory().unwrap(), Duration::ZERO).unwrap();
    let provider = agent.provider();
    for request_id in 1..=4 {
        let ask = Request {
            version: VERSION,
            token: [2; 32],
            method: "ask".into(),
            query: Some("how is power".into()),
            include_context: false,
            deadline_ms: Some(5000),
            request_id: Some(request_id),
        };
        incoming
            .send((Role::Ui, Connection::new(Some(ask), &ui)))
            .ok()
            .unwrap();
    }

    std::thread::scope(|scope| {
        let serving = scope.spawn(|| server.serve_n(&provider, 5));
        // Observe all four arriving or being shed before introducing MCP.
        let admission_started = Instant::now();
        let mut started = 0;
        let mut shed = 0;
        for _ in 0..4 {
            let remaining = Duration::from_secs(1).saturating_sub(admission_started.elapsed());
            match ui_events.recv_timeout(remaining) {
                Ok(ConnectionEvent::Started) => started += 1,
                Ok(ConnectionEvent::Closed(frame)) if frame.is_empty() => shed += 1,
                _ => break,
            }
        }

        let read_started = Instant::now();
        incoming
            .send((Role::Mcp, Connection::new(Some(sensor_request()), &mcp)))
            .ok()
            .unwrap();
        drop(incoming);
        let response = mcp_events.recv_timeout(Duration::from_secs(2)).unwrap();
        let read_elapsed = read_started.elapsed();
        assert!(
            matches!(connection_reply(response), View::SensorStatus(status) if status.is_empty())
        );
        assert!(
            read_elapsed < Duration::from_millis(300),
            "MCP read took {read_elapsed:?}"
        );
        assert_eq!((started, shed), (2, 2));
        serving.join().unwrap().unwrap();
        for _ in 0..2 {
            assert!(matches!(
                connection_reply(ui_events.try_recv().unwrap()),
                View::AskAnswered { .. }
            ));
        }
    });
    assert_eq!(agent.verify_audit().unwrap(), 1);
    assert_eq!(
        server.audit.lock().unwrap().verify_audit_chain().unwrap(),
        3
    );
    assert_eq!(server.seen_asks.lock().unwrap().len(), 2);
    assert_eq!(server.shed_connections(Role::Ui), 2);
    assert_eq!(server.shed_connections(Role::Mcp), 0);
}

#[test]
fn connection_panic_is_isolated_and_all_worker_slots_return() {
    let (server, incoming) = concurrent_server();
    let agent = Agent::new(Store::open_in_memory().unwrap(), Duration::ZERO).unwrap();
    let provider = agent.provider();
    let (panicking, _) = mpsc::channel();
    incoming
        .send((Role::Ui, Connection::new(None, &panicking)))
        .ok()
        .unwrap();
    let (valid, observed) = mpsc::channel();
    let mut releases = Vec::new();
    std::thread::scope(|scope| {
        let mut queue = |role| {
            let (release, wait) = mpsc::channel();
            let request = match role {
                Role::Mcp => sensor_request(),
                Role::Ui => Request {
                    token: [2; 32],
                    method: "probe".into(),
                    ..sensor_request()
                },
            };
            let mut connection = Connection::new(Some(request), &valid);
            connection.release = Some(wait);
            incoming.send((role, connection)).ok().unwrap();
            releases.push(release);
        };
        for role in [Role::Mcp, Role::Mcp, Role::Ui] {
            queue(role);
        }
        let serving = scope.spawn(|| server.serve(&provider));
        let initial_capacity = (0..3).all(|_| {
            matches!(
                observed.recv_timeout(Duration::from_secs(2)),
                Ok(ConnectionEvent::Started)
            )
        });
        // The first replacement can arrive while the panic still holds its
        // Ui permit. Retry unread closes until that slot becomes usable.
        let started = Instant::now();
        let mut replacement_started = false;
        while initial_capacity && started.elapsed() < Duration::from_secs(2) {
            queue(Role::Ui);
            match observed.recv_timeout(Duration::from_secs(2)) {
                Ok(ConnectionEvent::Started) => {
                    replacement_started = true;
                    break;
                }
                Ok(ConnectionEvent::Closed(frame)) if frame.is_empty() => {
                    std::thread::sleep(Duration::from_millis(10));
                }
                _ => break,
            }
        }
        drop(incoming);
        drop(releases);
        assert_eq!(
            serving.join().unwrap().unwrap_err().kind(),
            io::ErrorKind::UnexpectedEof
        );
        assert!(
            initial_capacity && replacement_started,
            "worker slot leaked after connection panic"
        );
        let mut reads = 0;
        let mut probes = 0;
        for _ in 0..4 {
            match connection_reply(observed.try_recv().unwrap()) {
                View::SensorStatus(status) if status.is_empty() => reads += 1,
                View::Ready => probes += 1,
                _ => panic!("unexpected response"),
            }
        }
        assert_eq!((reads, probes), (2, 2));
    });
    assert_eq!(agent.verify_audit().unwrap(), 2);
    assert_eq!(
        server.audit.lock().unwrap().verify_audit_chain().unwrap(),
        4
    );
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
        dialogue: None,
        dismissal: None,
        approval: None,
        plugins: None,
        workspace_resume: None,
        control: None,
        review_feed: None,
        daily_focus: None,
        today_activity: None,
        screen_status: None,
        situation: None,
        escalation_draft: None,
        perception_heartbeat: None,
        draft_absence_reason: None,
        daily_counts: None,
        weekly_counts: None,
        resident_version: None,
        seen_asks: Mutex::new(std::collections::VecDeque::new()),
        shed: Default::default(),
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
        dialogue: None,
        dismissal: None,
        approval: None,
        plugins: None,
        workspace_resume: None,
        control: None,
        review_feed: None,
        daily_focus: None,
        today_activity: None,
        screen_status: None,
        situation: None,
        escalation_draft: None,
        perception_heartbeat: None,
        draft_absence_reason: None,
        daily_counts: None,
        weekly_counts: None,
        resident_version: None,
        seen_asks: Mutex::new(std::collections::VecDeque::new()),
        shed: Default::default(),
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

#[test]
fn screen_status_frames_require_the_ui_role_and_token() {
    use cyberspine_sensing::screen::ScreenSummary;
    use std::sync::atomic::AtomicUsize;

    #[derive(Default)]
    struct Projection(AtomicUsize);

    impl ScreenStatusProvider for Projection {
        fn screen_status(&self) -> Option<ScreenStatus> {
            self.0.fetch_add(1, Ordering::Relaxed);
            Some(ScreenStatus::Observed {
                summary: ScreenSummary::start(Some("sample.exe"), "Local title".chars()),
                at_ms: 10,
            })
        }
    }

    let (server, incoming) = concurrent_server();
    let projection = Arc::new(Projection::default());
    let server = server.with_screen_status_provider(projection.clone());
    let agent = Agent::new(Store::open_in_memory().unwrap(), Duration::ZERO).unwrap();
    let (events, replies) = mpsc::channel();
    for (role, token) in [
        (Role::Mcp, [1; 32]),
        (Role::Ui, [1; 32]),
        (Role::Ui, [2; 32]),
    ] {
        let request = Request {
            token,
            method: SCREEN_STATUS_METHOD.into(),
            ..sensor_request()
        };
        incoming
            .send((role, Connection::new(Some(request), &events)))
            .unwrap();
        server.serve_one(&agent.provider()).unwrap();
        let event = replies.recv().unwrap();
        if token == [2; 32] {
            let View::ScreenStatus(ScreenStatus::Observed { summary, .. }) =
                connection_reply(event)
            else {
                panic!("expected a local screen summary");
            };
            assert_eq!(summary.title.as_deref(), Some("Local title"));
        } else {
            assert!(matches!(event, ConnectionEvent::Closed(bytes) if bytes.is_empty()));
        }
    }
    assert_eq!(projection.0.load(Ordering::Relaxed), 1);
    assert_eq!(
        server.audit.lock().unwrap().verify_audit_chain().unwrap(),
        3
    );
}

#[test]
fn control_and_suggestion_frames_require_the_authenticated_ui_role_and_bounded_schema() {
    use std::sync::atomic::AtomicUsize;

    #[derive(Default)]
    struct Handler(AtomicUsize);

    impl ControlHandler for Handler {
        fn status(&self) -> Option<ControlStatus> {
            None
        }

        fn set_target(&self, _: ControlRequest) -> ControlReply {
            self.0.fetch_add(1, Ordering::Relaxed);
            ControlReply::Completed
        }

        fn workspace_suggestions(&self, command: SuggestionCommand) -> Option<SuggestionStatus> {
            let SuggestionCommand::Disable(revision) = command else {
                panic!("expected the exact settings command");
            };
            self.0.fetch_add(1, Ordering::Relaxed);
            Some(SuggestionStatus {
                enabled: false,
                can_enable: true,
                can_disable: false,
                revision,
                confirmation: None,
                notice: None,
            })
        }
    }

    let (server, _) = concurrent_server();
    let handler = Arc::new(Handler::default());
    let server = server.with_control_handler(handler.clone());
    let agent = Agent::new(Store::open_in_memory().unwrap(), Duration::ZERO).unwrap();
    let provider = agent.provider();
    let revision = ControlRevision::new_instance().unwrap();
    let (events, replies) = mpsc::channel();
    for suggestions in [false, true] {
        for (role, token, session, extra, allowed) in [
            (Role::Mcp, [1u8; 32], 7, false, false),
            (Role::Ui, [1; 32], 7, false, false),
            (Role::Ui, [2; 32], 9, false, false),
            (Role::Ui, [2; 32], 7, true, false),
            (Role::Ui, [2; 32], 7, false, true),
        ] {
            let mut body = serde_json::json!({
                "version": VERSION, "token": token, "method": "pause_full", "revision": revision
            });
            if suggestions {
                body = serde_json::json!({
                    "version": VERSION, "token": token, "workspace_suggestions": {"disable": revision}
                });
            }
            if extra {
                body["payload"] = serde_json::json!("synthetic canary");
            }
            let mut frame = Vec::new();
            write_frame(&mut frame, &body, MAX_REQUEST).unwrap();
            let peer = PeerIdentity {
                boundary: admission::Boundary::NamedPipe { server_session: 7 },
                facts: admission::Facts {
                    pid: Some(42),
                    session_id: Some(session),
                    pipe_session_id: Some(7),
                    ..Default::default()
                },
            };
            server
                .handle(
                    role,
                    Connection::with_input(Some(frame), &events),
                    peer,
                    Reads::Agent(&provider),
                    FRAME_TIMEOUT,
                    Instant::now,
                )
                .unwrap();
            let reply = replies.recv().unwrap();
            if allowed && suggestions {
                assert!(matches!(connection_reply(reply),
                    View::WorkspaceSuggestions(status) if !status.enabled && status.revision == revision
                ));
            } else if allowed {
                assert!(matches!(
                    connection_reply(reply),
                    View::ControlReply(ControlReply::Completed)
                ));
            } else {
                assert!(matches!(reply, ConnectionEvent::Closed(bytes) if bytes.is_empty()));
            }
        }
    }
    assert_eq!(handler.0.load(Ordering::Relaxed), 2);
    assert_eq!(
        server.audit.lock().unwrap().verify_audit_chain().unwrap(),
        11
    );
}

#[test]
fn plugin_management_reaches_only_the_authenticated_ui_handler() {
    use plugins::{Command, Failure, Handler, Reply};
    use std::sync::atomic::AtomicUsize;

    #[derive(Default)]
    struct PluginHandler(AtomicUsize);
    impl Handler for PluginHandler {
        fn plugins(&self, command: Option<Command>) -> Reply {
            assert_eq!(command.unwrap().operation, plugins::Operation::Disable);
            self.0.fetch_add(1, Ordering::Relaxed);
            Reply::failed(Failure::NotInstalled)
        }
    }

    let (server, _) = concurrent_server();
    let handler = Arc::new(PluginHandler::default());
    let server = server.with_plugin_handler(handler.clone());
    let agent = Agent::new(Store::open_in_memory().unwrap(), Duration::ZERO).unwrap();
    let provider = agent.provider();
    let (events, replies) = mpsc::channel();
    for (role, token, extra, allowed) in [
        (Role::Mcp, [1u8; 32], false, false),
        (Role::Ui, [1; 32], false, false),
        (Role::Ui, [2; 32], true, false),
        (Role::Ui, [2; 32], false, true),
    ] {
        let mut body = serde_json::json!({
            "version": VERSION, "token": token,
            "plugin_change": {"id": "foreground-perception", "operation": "disable"}
        });
        if extra {
            body["plugin_change"]["path"] = serde_json::json!("synthetic canary");
        }
        let mut frame = Vec::new();
        write_frame(&mut frame, &body, MAX_REQUEST).unwrap();
        server
            .handle(
                role,
                Connection::with_input(Some(frame), &events),
                PeerIdentity {
                    boundary: admission::Boundary::UnixSocket,
                    ..PeerIdentity::default()
                },
                Reads::Agent(&provider),
                FRAME_TIMEOUT,
                Instant::now,
            )
            .unwrap();
        let event = replies.recv().unwrap();
        if allowed {
            assert!(matches!(
                connection_reply(event),
                View::Plugins(Reply {
                    error: Some(Failure::NotInstalled),
                    ..
                })
            ));
        } else {
            assert!(matches!(event, ConnectionEvent::Closed(bytes) if bytes.is_empty()));
        }
    }
    assert_eq!(handler.0.load(Ordering::Relaxed), 1);
}
