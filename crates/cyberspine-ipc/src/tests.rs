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
