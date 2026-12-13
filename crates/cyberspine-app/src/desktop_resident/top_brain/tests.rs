use super::*;
use cyberspine_topbrain::{Advice, Api, BriefPlan, TransportError};
use serde_json::{Value, json};
use std::{process::Command, time::Duration};

const CASE: &str = "CYBERSPINE_TASK154_TEST_CASE";
const TEST_KEY: &str = "deepseek-test-only-canary";
const RESPONSE_CANARY: &str = "private-response-canary";
const NOW: ResidentClock = ResidentClock {
    unix_ms: 43_200_000,
    offset_minutes_east: 0,
};

struct FixedClock;

impl Clock for FixedClock {
    fn now_ms(&self) -> i64 {
        NOW.unix_ms
    }

    fn elapsed_ms(&self) -> u64 {
        0
    }
}

struct FakeTransport {
    requests: Vec<Value>,
    reply: Option<Result<deepseek::Response, TransportError>>,
}

impl Transport for FakeTransport {
    fn send(
        &mut self,
        request: &deepseek::Request<'_>,
        _: u64,
        _: &Cancellation,
    ) -> Result<deepseek::Response, TransportError> {
        assert!(request.authorization().strip_prefix("Bearer ") == Some(TEST_KEY));
        self.requests
            .push(serde_json::from_slice(request.body).unwrap());
        self.reply.take().expect("at most one approved send")
    }
}

#[test]
fn deepseek_resident_falsifiers() {
    // The public adapter reads the process environment. Isolate each setting
    // in a child instead of mutating the concurrent test runner's environment.
    let test = "desktop_resident::top_brain::tests::deepseek_case";
    for (case, key, status, audit) in [
        ("absent", None, "NotConfigured", "NotConfigured"),
        ("empty", Some(""), "NotConfigured", "NotConfigured"),
        (
            "denied",
            Some(TEST_KEY),
            "Failed reason=DisclosureBlocked",
            "BriefFailed",
        ),
        (
            "mismatch",
            Some(TEST_KEY),
            "Failed reason=DisclosureBlocked",
            "BriefFailed",
        ),
        (
            "approved",
            Some(TEST_KEY),
            "ResponseReceived",
            "ResponseReceived",
        ),
        (
            "transport",
            Some(TEST_KEY),
            "Failed reason=Timeout",
            "BriefFailed",
        ),
        (
            "http",
            Some(TEST_KEY),
            "Failed reason=HttpStatus",
            "BriefFailed",
        ),
    ] {
        let mut child = Command::new(std::env::current_exe().unwrap());
        child.args(["--exact", test, "--nocapture"]).env(CASE, case);
        child.env_remove(deepseek::API_KEY_ENV);
        if let Some(key) = key {
            child.env(deepseek::API_KEY_ENV, key);
        }
        let output = child.output().unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success(), "{case}: {stdout}\n{stderr}");
        assert!(
            stdout.contains("1 passed"),
            "{case}: child test did not run"
        );
        assert_eq!(
            stdout
                .lines()
                .filter(|line| line.starts_with("Desktop top brain status="))
                .collect::<Vec<_>>(),
            [format!("Desktop top brain status={status}")]
        );
        assert_eq!(stderr.lines().count(), 1);
        assert!(stderr.contains(audit));
        for private in [
            TEST_KEY,
            RESPONSE_CANARY,
            "assess_uncertainty",
            deepseek::MODEL,
        ] {
            assert!(!stdout.contains(private) && !stderr.contains(private));
        }
    }
}

#[test]
fn deepseek_case() {
    let Ok(case) = std::env::var(CASE) else {
        return;
    };
    let reply = match case.as_str() {
        "approved" => Some(Ok(deepseek::Response {
            status: 200,
            body: serde_json::to_vec(&json!({
                "id": RESPONSE_CANARY,
                "choices": [{
                    "finish_reason": "stop",
                    "message": {
                        "role": "assistant",
                        "content": json!({
                            "authority": "no_execution_authority",
                            "recommendations": ["review_evidence"]
                        }).to_string()
                    }
                }]
            }))
            .unwrap(),
        })),
        "transport" => Some(Err(TransportError::Timeout)),
        "http" => Some(Ok(deepseek::Response {
            status: 503,
            body: RESPONSE_CANARY.as_bytes().to_vec(),
        })),
        _ => None,
    };
    let mut adapter = Adapter {
        recipient: PROVIDER,
        origin: deepseek::origin(),
        api: Api::ChatCompletions,
        model: deepseek::MODEL.into(),
        transport: FakeTransport {
            requests: Vec::new(),
            reply,
        },
        clock: FixedClock,
        cancel: Cancellation::default(),
        timeout: TIMEOUT,
    };
    let mut host = Host::new(NOW, None, Duration::ZERO, vec![]).unwrap();
    host.start(NOW);
    let host = Mutex::new(host);
    let taint = if case == "denied" {
        TaintSet::new(vec!["priority".into()])
    } else {
        TaintSet::default()
    };
    let approved = if case == "mismatch" {
        Availability::Unavailable
    } else {
        Availability::Observed
    };
    let mut audit = Vec::new();
    let result = taint.during_plan(|| {
        consult(
            &mut adapter,
            approved,
            Availability::Observed,
            || admit(&host, NOW, Session::Unlocked),
            |event| audit.push(event),
        )
    });
    let at = NOW.unix_ms;
    match case.as_str() {
        "absent" | "empty" => {
            assert_eq!(result, Ok(Outcome::NotConfigured));
            assert_eq!(audit, [Audit::NotConfigured(at)]);
            assert!(adapter.transport.requests.is_empty());
        }
        "approved" => {
            assert_eq!(
                result,
                Ok(Outcome::Plan(BriefPlan {
                    recommendations: vec![Advice::ReviewEvidence],
                    expires_at_ms: at + EscalationBrief::MAX_LIFETIME_MS,
                }))
            );
            assert_eq!(
                audit,
                [Audit::Dispatch(DispatchAudit::ResponseReceived(at))]
            );
            let [request] = adapter.transport.requests.as_slice() else {
                panic!("expected one reviewed send");
            };
            assert_eq!(request["model"], deepseek::MODEL);
            assert_eq!(
                request["messages"][1]["content"],
                "changes=unknown context=observed judgment=assess_uncertainty"
            );
        }
        other => {
            let (kind, sends) = match other {
                "denied" | "mismatch" => (Error::DisclosureBlocked, 0),
                "transport" => (Error::Timeout, 1),
                "http" => (Error::HttpStatus, 1),
                _ => panic!("unknown case"),
            };
            assert_eq!(result, Err(kind));
            assert_eq!(
                audit,
                [Audit::Dispatch(DispatchAudit::BriefFailed { at, kind })]
            );
            assert_eq!(adapter.transport.requests.len(), sends);
        }
    }
    for event in audit {
        report_audit(event);
    }
    let later = ResidentClock {
        unix_ms: at + 1_000,
        ..NOW
    };
    let mut host = host.lock().unwrap();
    host.poll_with_session(later, 1_000, Session::Unlocked)
        .unwrap();
    host.audited_status(later, Session::Unlocked).unwrap();
    host.verify_empty_audit_details().unwrap();
}
