use super::*;
use crate::{
    Advice, BriefPlan, ChangeKind, DispatchAudit, EscalationBrief, GatedProvider, Judgment,
};
use cyberspine_core::Availability;
use cyberspine_disclosure::TaintSet;
use serde_json::{Value, json};
use std::{
    io::{BufRead, BufReader, Read, Write},
    net::{TcpListener, TcpStream},
    thread,
    time::Instant,
};

const KEY: &str = "synthetic-endpoint-canary";
const MODEL: &str = "test-model";
const PROVIDER: ProviderId = ProviderId(109);

fn configured(base: &str) -> Result<EnvHttp, Error> {
    EnvHttp::from_settings(
        PROVIDER,
        [Some(base.into()), Some(MODEL.into()), Some(KEY.into())],
    )
}

#[test]
fn absent_partial_and_empty_settings_are_explicitly_unconfigured() {
    let names = [BASE_URL_ENV, MODEL_ENV, API_KEY_ENV];
    let values = ["https://provider.test/v1", MODEL, KEY];
    // Check the public environment entry point in isolated test processes.
    // No process-wide environment mutation is required in the test runner.
    for mask in 0..8 {
        let mut child = std::process::Command::new(std::env::current_exe().unwrap());
        child
            .args(["--exact", "endpoint::tests::read_test_environment"])
            .env(
                "TASK109_ENV_FIXTURE",
                if mask == 7 { "complete" } else { "partial" },
            );
        for (i, (name, value)) in names.into_iter().zip(values).enumerate() {
            if mask & (1 << i) != 0 {
                child.env(name, value);
            } else {
                child.env_remove(name);
            }
        }
        let output = child.output().unwrap();
        assert!(
            output.status.success(),
            "isolated environment fixture failed for mask {mask}"
        );
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(stdout.contains("1 passed"));
        assert!(!stdout.contains(KEY));
        assert!(!String::from_utf8_lossy(&output.stderr).contains(KEY));
    }
    assert!(matches!(
        EnvHttp::from_settings(
            PROVIDER,
            [Some(values[0].into()), Some(MODEL.into()), Some("".into())]
        ),
        Err(Error::NotConfigured)
    ));
}

#[test]
fn read_test_environment() {
    let Ok(fixture) = env::var("TASK109_ENV_FIXTURE") else {
        return;
    };
    let config = EnvHttp::from_env(PROVIDER);
    if fixture == "complete" {
        let config = config.unwrap();
        assert_eq!(config.origin.host(), "provider.test");
        assert_eq!(config.origin.port.get(), 443);
        assert_eq!(
            config.endpoint,
            "https://provider.test:443/v1/chat/completions"
        );
        assert_eq!(config.model(), MODEL);
    } else {
        assert!(matches!(config, Err(Error::NotConfigured)));
    }
}

#[test]
fn configuration_rejects_unsafe_urls_and_redacts_errors_and_debug() {
    for base in [
        "http://provider.test/v1",
        "http://192.0.2.2/v1",
        "http://localhost/v1",
        "http://127.1/v1",
        "https://provider.test:0/v1",
        "https://provider.test//",
        "https://provider.test/v1/../other",
        "https://provider.test/v1?key=secret",
        "https://provider.test/v1#fragment",
        "https://provider.test/v1\\elsewhere",
        &format!("https://user:{KEY}@provider.test/v1"),
    ] {
        let result = configured(base);
        assert!(!format!("{result:?}").contains(KEY));
        assert_eq!(result.unwrap_err(), Error::InvalidConfiguration);
    }
    let result = EnvHttp::from_settings(
        PROVIDER,
        [
            Some("https://provider.test/v1".into()),
            Some(MODEL.into()),
            Some(format!("{KEY}\r\nX-Injected: bad").into()),
        ],
    );
    assert!(!format!("{result:?}").contains(KEY));
    assert_eq!(result.unwrap_err(), Error::InvalidCredential);
    let result = configured("http://127.0.0.1:3000/v1/");
    assert_eq!(format!("{result:?}"), "Ok(EnvHttp { .. })");
}

struct TestClock(Instant);

impl Clock for TestClock {
    fn now_ms(&self) -> i64 {
        self.elapsed_ms() as i64
    }

    fn elapsed_ms(&self) -> u64 {
        self.0.elapsed().as_millis() as u64
    }
}

fn brief() -> EscalationBrief {
    EscalationBrief::builder(
        Availability::TemporarilyUnavailable,
        Judgment::Prioritize,
        0,
        10_000,
    )
    .with_change(ChangeKind::Activity, 1)
    .unwrap()
    .build(0)
    .unwrap()
}

#[test]
fn disclosure_refusal_has_a_payload_free_audit_outcome() {
    let mut adapter = configured("http://127.0.0.1:1/v1").unwrap().into_adapter(
        TestClock(Instant::now()),
        Cancellation::default(),
        TimeoutMs(1500),
    );
    let mut events = Vec::new();
    let mut blocked = Vec::new();
    let result = GatedProvider {
        provider: &mut adapter,
        sensitive: &TaintSet::new(vec![]),
        approve: &mut |review| {
            assert!(!String::from_utf8_lossy(review.payload).contains(KEY));
            false
        },
        audit: &mut |event| events.push(event),
        on_block: &mut |at| blocked.push(at),
    }
    .plan_brief(&brief());
    assert_eq!(result, Err(Error::DisclosureBlocked));
    assert_eq!(
        events,
        [DispatchAudit::BriefFailed {
            at: blocked[0],
            kind: Error::DisclosureBlocked,
        }]
    );
    assert!(!format!("{events:?}").contains(KEY));
}

fn receive(listener: &TcpListener) -> (TcpStream, Vec<u8>) {
    let deadline = Instant::now() + Duration::from_secs(3);
    let stream = loop {
        match listener.accept() {
            Ok((stream, _)) => break stream,
            Err(error)
                if error.kind() == std::io::ErrorKind::WouldBlock && Instant::now() < deadline =>
            {
                thread::sleep(Duration::from_millis(5));
            }
            Err(error) => panic!("loopback server could not accept request: {error}"),
        }
    };
    // Windows accepted sockets inherit the listener nonblocking mode;
    // without this the stalled-response read returns WouldBlock at once.
    stream.set_nonblocking(false).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(2)))
        .unwrap();
    let mut reader = BufReader::new(stream);
    let mut headers = String::new();
    while reader.read_line(&mut headers).unwrap() != 0 && !headers.ends_with("\r\n\r\n") {}
    assert!(headers.starts_with("POST /compatible/v1/chat/completions HTTP/1.1\r\n"));
    assert!(headers.contains(&format!("\r\nAuthorization: Bearer {KEY}\r\n")));
    let length = headers
        .lines()
        .find_map(|line| line.strip_prefix("Content-Length: "))
        .unwrap()
        .parse()
        .unwrap();
    let mut body = vec![0; length];
    reader.read_exact(&mut body).unwrap();
    assert!(!String::from_utf8_lossy(&body).contains(KEY));
    (reader.into_inner(), body)
}

fn json_response(mut stream: TcpStream, status: &str, body: &str) {
    write!(stream, "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).unwrap();
}

#[test]
fn configured_transport_sends_reviewed_bytes_and_audits_only_outcomes() {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    listener.set_nonblocking(true).unwrap();
    let port = listener.local_addr().unwrap().port();
    let server = thread::spawn(move || {
        let (stream, sent) = receive(&listener);
        let body = json!({"id": KEY, "choices": [{
            "finish_reason": "stop",
            "message": {
                "role": "assistant",
                "content": r#"{"authority":"no_execution_authority","recommendations":["ask_user"]}"#
            }
        }]});
        json_response(stream, "200 OK", &body.to_string());
        let (mut stream, _) = receive(&listener);
        write!(stream, "HTTP/1.1 302 Found\r\nLocation: http://127.0.0.1:{port}/redirect\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").unwrap();
        let (stream, _) = receive(&listener);
        json_response(stream, "500 Internal Server Error", KEY);
        let (stream, _) = receive(&listener);
        json_response(stream, "200 OK", KEY);
        let (mut stalled, _) = receive(&listener);
        stalled.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 100\r\n\r\n{").unwrap();
        // The client must close the unfinished response without a server timeout.
        let mut byte = [0];
        match stalled.read(&mut byte) {
            Ok(0) => {}
            Err(error) if error.kind() == std::io::ErrorKind::ConnectionReset => {}
            _ => panic!("client did not close the stalled connection"),
        }
        assert!(listener.accept().is_err());
        sent
    });
    let mut adapter = configured(&format!("http://127.0.0.1:{port}/compatible/v1/"))
        .unwrap()
        .into_adapter(
            TestClock(Instant::now()),
            Cancellation::default(),
            TimeoutMs(1500),
        );
    let brief = brief();
    let mut reviewed = Vec::new();
    let mut events = Vec::new();
    let mut call = |adapter: &mut Adapter<EnvHttp, TestClock>| {
        GatedProvider {
            provider: adapter,
            sensitive: &TaintSet::new(vec![]),
            approve: &mut |review| {
                reviewed.push(review.payload.to_vec());
                true
            },
            audit: &mut |event| events.push(event),
            on_block: &mut |_| {},
        }
        .plan_brief(&brief)
    };
    for expected in [
        Ok(BriefPlan {
            recommendations: vec![Advice::AskUser],
            expires_at_ms: 10_000,
        }),
        Err(Error::HttpStatus),
        Err(Error::HttpStatus),
        Err(Error::InvalidEnvelope),
        Err(Error::Timeout),
    ] {
        if expected == Err(Error::Timeout) {
            adapter.timeout = TimeoutMs(300);
        }
        let result = call(&mut adapter);
        assert!(!format!("{result:?}").contains(KEY));
        assert_eq!(result, expected);
    }
    assert_eq!(server.join().unwrap(), reviewed[0]);
    let body: Value = serde_json::from_slice(&reviewed[0]).unwrap();
    assert_eq!(body["model"], MODEL);
    assert!(!format!("{events:?}").contains(KEY));
    assert!(matches!(events[0], DispatchAudit::ResponseReceived(_)));
    let failures: Vec<_> = events
        .into_iter()
        .filter_map(|event| match event {
            DispatchAudit::BriefFailed { kind, .. } => Some(kind),
            _ => None,
        })
        .collect();
    assert_eq!(
        failures,
        [
            Error::HttpStatus,
            Error::HttpStatus,
            Error::InvalidEnvelope,
            Error::Timeout
        ]
    );
}
