use super::*;
use crate::{
    Adapter, Advice, BriefPlan, ChangeKind, Clock, DispatchAudit, EscalationBrief, GatedProvider,
    Judgment, TimeoutMs, wire,
};
use cyberspine_core::Availability;
use cyberspine_disclosure::TaintSet;
use serde_json::{Value, json};
use std::{net::TcpListener, sync::mpsc, thread};

const KEY: &str = "synthetic-loopback-key";
const RAW_CANARY: &str = "private-input-canary";
const VALID: &str =
    r#"{"authority":"no_execution_authority","recommendations":["ask_user","review_evidence"]}"#;
const SUMMARY: &str = "changes=activity=2 context=temporarily_unavailable judgment=prioritize";

fn brief() -> EscalationBrief {
    EscalationBrief::builder(
        Availability::TemporarilyUnavailable,
        Judgment::Prioritize,
        0,
        10_000,
    )
    .with_change(ChangeKind::Activity, 2)
    .unwrap()
    .build(0)
    .unwrap()
}

fn completion(content: &str, refusal: Value) -> Vec<u8> {
    serde_json::to_vec(&json!({
        "id": "chatcmpl-fixture",
        "choices": [{
            "finish_reason": "stop",
            "message": {"role": "assistant", "content": content, "refusal": refusal}
        }]
    }))
    .unwrap()
}

fn response(body: &[u8]) -> Vec<u8> {
    let mut wire = format!(
        "HTTP/1.1 200 OK\r\ncontent-type: Application/JSON; charset=utf-8\r\nContent-Length: {}\r\n\r\n",
        body.len(),
    )
    .into_bytes();
    wire.extend_from_slice(body);
    wire
}

#[test]
fn request_uses_the_brief_only() {
    let brief = brief();
    let approved = wire::shape_brief("test-model", &brief, 0).unwrap();
    assert_eq!(approved["model"], "test-model");
    assert_eq!(approved["stream"], false);
    assert_eq!(approved["store"], false);
    assert_eq!(approved["response_format"], json!({"type":"json_object"}));
    let messages = approved["messages"].as_array().unwrap();
    assert_eq!(messages.len(), 2);
    assert_eq!(messages[0]["role"], "system");
    assert_eq!(messages[1], json!({"role":"user", "content":SUMMARY}));

    let body = serde_json::to_vec(&approved).unwrap();
    let mut request = Vec::new();
    send_request(&mut request, 1234, KEY, &body).unwrap();
    let request = String::from_utf8(request).unwrap();
    let (headers, payload) = request.split_once("\r\n\r\n").unwrap();
    assert!(headers.starts_with("POST /v1/chat/completions HTTP/1.1\r\nHost: 127.0.0.1:1234\r\n"));
    assert!(headers.contains(&format!("\r\nAuthorization: Bearer {KEY}")));
    assert!(headers.contains(&format!("\r\nContent-Length: {}\r\n", body.len())));
    assert_eq!(payload.as_bytes(), body);
    assert!(!payload.contains(KEY));
    assert!(!request.contains(RAW_CANARY));
}

#[test]
fn rejects_malformed_and_oversized_http_responses() {
    let valid = completion(VALID, Value::Null);
    let framed = response(&valid);
    assert!(read_response(&framed[..]).is_ok_and(|body| body == valid));

    for headers in [
        "Content-Length: 3\r\nContent-Length: 3\r\n",
        "Transfer-Encoding: chunked\r\nContent-Length: 3\r\n",
        "Content-Encoding: gzip\r\nContent-Length: 3\r\n",
        "Content-Length : 3\r\n",
        "Content-Length: 3\r\n Content-Length: 3\r\n",
        "Content-Length: -3\r\n",
        "Content-Length: 4\r\n",
        "",
    ] {
        let reply =
            format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\n{headers}\r\nabc");
        assert!(matches!(
            read_response(reply.as_bytes()),
            Err(TransportError::InvalidEnvelope)
        ));
    }
    let body = vec![b' '; MAX_RESPONSE_BYTES + 1];
    assert!(matches!(
        read_response(&response(&body)[..]),
        Err(TransportError::TooLarge)
    ));
    let huge_head = format!("HTTP/1.1 200 OK\r\nX-Wide: {}\r\n", "x".repeat(8192));
    assert!(matches!(
        read_response(huge_head.as_bytes()),
        Err(TransportError::TooLarge)
    ));
    let redirect = b"HTTP/1.1 302 Found\r\nLocation: http://127.0.0.1:5/\r\n\r\n";
    assert!(matches!(
        read_response(&redirect[..]),
        Err(TransportError::HttpStatus)
    ));
}

#[test]
fn accepts_only_a_complete_allowlisted_advisory_plan() {
    assert_eq!(
        wire::parse_brief(&completion(VALID, Value::Null), 10_000),
        Ok(BriefPlan {
            recommendations: vec![Advice::AskUser, Advice::ReviewEvidence],
            expires_at_ms: 10_000,
        })
    );
    assert_eq!(wire::parse_brief(b"{", 10_000), Err(Error::InvalidEnvelope));
    let refusal = wire::parse_brief(&completion(VALID, json!(KEY)), 10_000);
    assert!(!format!("{refusal:?}").contains(KEY));
    assert_eq!(refusal, Err(Error::ProviderRefusal));

    for kind in ["run_shell", "open_workspace"] {
        let content = json!({
            "authority": "no_execution_authority",
            "recommendations": ["ask_user", kind]
        });
        assert_eq!(
            wire::parse_brief(&completion(&content.to_string(), Value::Null), 10_000),
            Err(Error::ForbiddenAction)
        );
    }

    for content in [
        r#"{"authority":"no_execution_authority"}"#,
        r#"{"recommendations":["ask_user"]}"#,
        r#"["no_execution_authority",["ask_user"]]"#,
        r#"{"authority":"no_execution_authority","recommendations":null}"#,
        r#"{"authority":"no_execution_authority","recommendations":["ask_user","ask_user"]}"#,
        r#"{"authority":"no_execution_authority","recommendations":[],"instructions":"private"}"#,
        r#"{"authority":"no_execution_authority","recommendations":[],"recommendations":[]}"#,
        r#"{"authority":"no_execution_authority","recommendations":["ask_user"]"#,
    ] {
        assert_eq!(
            wire::parse_brief(&completion(content, Value::Null), 10_000),
            Err(Error::InvalidPlan)
        );
    }

    let mut reply: Value = serde_json::from_slice(&completion(VALID, Value::Null)).unwrap();
    reply["choices"][0]["finish_reason"] = json!("length");
    assert_eq!(
        wire::parse_brief(reply.to_string().as_bytes(), 10_000),
        Err(Error::InvalidEnvelope)
    );
    reply["choices"][0]["finish_reason"] = json!("stop");
    reply["choices"][0]["message"]["tool_calls"] = json!([]);
    assert_eq!(
        wire::parse_brief(reply.to_string().as_bytes(), 10_000),
        Err(Error::ForbiddenAction)
    );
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

struct TestSecret(Option<&'static str>);
impl SecretProvider for TestSecret {
    fn api_key(&self, provider: ProviderId, origin: &Origin) -> Option<&str> {
        assert!(provider == ProviderId(7));
        assert_eq!(origin.host(), "127.0.0.1");
        self.0
    }
}

fn adapter(
    port: u16,
    key: TestSecret,
    timeout: u32,
) -> Adapter<LoopbackHttp<TestSecret>, TestClock> {
    let recipient = ProviderId(7);
    let transport = LoopbackHttp::new(recipient, port, key).unwrap();
    Adapter {
        recipient,
        origin: transport.origin().clone(),
        api: Api::ChatCompletions,
        model: "test-model".into(),
        transport,
        clock: TestClock(Instant::now()),
        cancel: Cancellation::default(),
        timeout: TimeoutMs(timeout),
    }
}

#[test]
fn policy_and_credentials_fail_before_connect() {
    for (key, approve, expected) in [
        (Some(KEY), false, Error::DisclosureBlocked),
        (None, true, Error::MissingCredential),
        (
            Some("synthetic-loopback-key\r\nInjected: bad"),
            true,
            Error::InvalidCredential,
        ),
    ] {
        let mut adapter = adapter(1, TestSecret(key), 500);
        assert!(!format!("{:?}", adapter.transport).contains(KEY));
        let result = GatedProvider {
            provider: &mut adapter,
            sensitive: &TaintSet::new(vec![]),
            approve: &mut |_| approve,
            audit: &mut |_| {},
            on_block: &mut |_| {},
        }
        .plan_brief(&brief());
        assert!(!format!("{result:?}").contains(KEY));
        assert_eq!(result, Err(expected));
    }
}

#[test]
fn loopback_sends_reviewed_bytes_and_times_out_on_a_stalled_reply() {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).expect("loopback fake must bind");
    let port = listener.local_addr().unwrap().port();
    let (release, wait) = mpsc::channel();
    let server = thread::spawn(move || {
        let accept = || {
            let (stream, _) = listener.accept().unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(2)))
                .unwrap();
            let mut reader = BufReader::new(stream);
            let mut headers = String::new();
            while reader.read_line(&mut headers).unwrap() != 0 && !headers.ends_with("\r\n\r\n") {}
            let length: usize = headers
                .lines()
                .find_map(|line| line.strip_prefix("Content-Length: "))
                .unwrap()
                .parse()
                .unwrap();
            let mut body = vec![0; length];
            reader.read_exact(&mut body).unwrap();
            assert!(headers.starts_with("POST /v1/chat/completions HTTP/1.1\r\n"));
            assert!(headers.contains(&format!("\r\nAuthorization: Bearer {KEY}\r\n")));
            (reader.into_inner(), body)
        };
        let (mut stream, body) = accept();
        stream
            .write_all(&response(&completion(VALID, Value::Null)))
            .unwrap();
        let (mut stalled, _) = accept();
        stalled
            .write_all(b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\n")
            .unwrap();
        wait.recv_timeout(Duration::from_secs(2)).unwrap();
        body
    });

    let mut adapter = adapter(port, TestSecret(Some(KEY)), 500);
    let taints = TaintSet::new(vec![RAW_CANARY.into()]);
    let mut reviewed = Vec::new();
    let mut audits = Vec::new();
    let mut approve = |review: &crate::Review<'_>| {
        reviewed.push(review.payload.to_vec());
        true
    };
    let mut audit = |event| audits.push(event);
    let mut on_block = |_| {};
    let mut provider = GatedProvider {
        provider: &mut adapter,
        sensitive: &taints,
        approve: &mut approve,
        audit: &mut audit,
        on_block: &mut on_block,
    };
    assert!(provider.plan_brief(&brief()).is_ok());
    provider.provider.timeout = TimeoutMs(150);
    let timeout = provider.plan_brief(&brief());
    release.send(()).unwrap();
    let wire_body = server.join().unwrap();
    assert_eq!(timeout, Err(Error::Timeout));
    assert_eq!(reviewed, [wire_body.clone(), wire_body.clone()]);
    let body: Value = serde_json::from_slice(&wire_body).unwrap();
    assert_eq!(body["messages"][1]["content"], SUMMARY);
    assert!(!body.to_string().contains(RAW_CANARY));
    assert!(matches!(
        audits.as_slice(),
        [DispatchAudit::ResponseReceived(_), DispatchAudit::Failed(_)]
    ));
}
