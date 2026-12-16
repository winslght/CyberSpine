use super::*;
use crate::unix::test_support::{PipeStream, streams};

#[derive(Default)]
struct QueuedPairs(Mutex<[VecDeque<PipeStream>; 2]>);

impl Listener for QueuedPairs {
    type Stream = PipeStream;

    fn accept(&self) -> io::Result<(Role, PipeStream)> {
        self.take_ready(Role::Mcp)
    }

    fn accept_for_serve(&self, preferred: Role) -> io::Result<(Role, PipeStream)> {
        self.take_ready(preferred)
    }

    fn identity(&self, _: &PipeStream) -> PeerIdentity {
        PeerIdentity {
            boundary: admission::Boundary::UnixSocket,
            ..PeerIdentity::default()
        }
    }
}

impl QueuedPairs {
    fn take_ready(&self, preferred: Role) -> io::Result<(Role, PipeStream)> {
        let mut queues = self.0.lock().unwrap();
        [preferred, preferred.other()]
            .into_iter()
            .find_map(|role| {
                queues[role as usize]
                    .pop_front()
                    .map(|stream| (role, stream))
            })
            .ok_or(io::ErrorKind::UnexpectedEof.into())
    }

    fn queue(&self, role: Role, request: Option<Request>) -> PipeStream {
        let (server, mut client) = streams().unwrap();
        if let Some(request) = request {
            write_frame(&mut client, &request, MAX_REQUEST).unwrap();
        } else {
            // A valid length and a partial JSON body keep the frame incomplete.
            client.write_all(&128_u32.to_be_bytes()).unwrap();
            client.write_all(b"{").unwrap();
        }
        self.0.lock().unwrap()[role as usize].push_back(server);
        client
    }
}

struct Answer;

impl AskHandler for Answer {
    fn ask(&self, _: AskRequest) -> AskReply {
        AskReply::Answered {
            text: "fixture answer".into(),
            context_used: false,
            fields_dropped: 0,
        }
    }
}

fn server() -> ReadServer<QueuedPairs> {
    ReadServer {
        listener: QueuedPairs::default(),
        token: [1; 32],
        ui_token: Some([2; 32]),
        timeout: FRAME_TIMEOUT,
        audit: Mutex::new(Store::open_in_memory().unwrap()),
        ask: Some(Arc::new(Answer)),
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
    }
}

fn ask() -> Request {
    Request {
        token: [2; 32],
        method: "ask".into(),
        query: Some("fixture query".into()),
        deadline_ms: Some(1000),
        request_id: Some(1),
        ..sensor_request()
    }
}

fn receive(mut client: PipeStream, bound: Duration) -> View {
    let body = read_frame(&mut client, MAX_RESPONSE, bound, Instant::now).unwrap();
    let response: Response = serde_json::from_slice(&body).unwrap();
    assert_eq!(response.version, VERSION);
    response.result
}

#[test]
fn stalled_frames_on_both_roles_release_within_admission_bound() {
    let server = server();
    let agent = Agent::new(Store::open_in_memory().unwrap(), Duration::ZERO).unwrap();
    let provider = agent.provider();
    let stalled: Vec<_> = [Role::Mcp, Role::Ui]
        .into_iter()
        .flat_map(|role| (0..3).map(move |_| role))
        .map(|role| server.listener.queue(role, None))
        .collect();
    let started = Instant::now();
    server.serve_n(&provider, stalled.len()).unwrap();
    for mut client in stalled {
        client.set_remaining(Duration::from_millis(100)).unwrap();
        assert_eq!(client.read(&mut [0]).unwrap(), 0);
    }
    assert_eq!(
        server.audit.lock().unwrap().verify_audit_chain().unwrap(),
        4
    );
    assert_eq!(server.shed_connections(Role::Mcp), 1);
    assert_eq!(server.shed_connections(Role::Ui), 1);
    let mcp = server.listener.queue(Role::Mcp, Some(sensor_request()));
    let ui = server.listener.queue(Role::Ui, Some(ask()));
    server.serve_n(&provider, 2).unwrap();
    assert!(matches!(
        receive(mcp, Duration::from_secs(1)),
        View::SensorStatus(status) if status.is_empty()
    ));
    assert!(matches!(
        receive(ui, Duration::from_secs(1)),
        View::AskAnswered { .. }
    ));
    let elapsed = started.elapsed();
    assert!(
        elapsed < Duration::from_millis(1500),
        "recovery took {elapsed:?}"
    );
}

#[test]
fn ready_ui_ask_gets_a_turn_during_mcp_backlog() {
    let server = server();
    let agent = Agent::new(Store::open_in_memory().unwrap(), Duration::ZERO).unwrap();
    let provider = agent.provider();
    let _flood: Vec<_> = (0..8)
        .map(|_| server.listener.queue(Role::Mcp, None))
        .collect();
    let ui = server.listener.queue(Role::Ui, Some(ask()));
    std::thread::scope(|scope| {
        // A ready Ui must get one of the first two turns even with MCP backlogged.
        scope.spawn(|| server.serve_n(&provider, 2).unwrap());
        assert!(matches!(
            receive(ui, Duration::from_secs(1)),
            View::AskAnswered { .. }
        ));
    });
}
