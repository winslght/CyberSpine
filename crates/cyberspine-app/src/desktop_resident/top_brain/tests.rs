use super::*;
use cyberspine_topbrain::{Api, Origin, TransportError};
use serde_json::{Value, json};
use std::{process::Command, time::Duration};

const CASE: &str = "CYBERSPINE_TASK154_TEST_CASE";
const TEST_KEY: &str = "deepseek-test-only-canary";
const RESPONSE_CANARY: &str = "private-response-canary";
const JOURNAL_PREFIX: &str = "Desktop top brain journal=untrusted-advisory";
const NOW: ResidentClock = ResidentClock {
    unix_ms: 43_200_000,
    offset_minutes_east: 0,
};

struct FixedClock(i64);

fn summary_text() -> String {
    let prefix = "  请审批：open the workspace <example>. ";
    format!(
        "{prefix}{}",
        " ".repeat(BriefSummary::MAX_BYTES - prefix.len())
    )
}

impl Clock for FixedClock {
    fn now_ms(&self) -> i64 {
        self.0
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
        ("no-route", Some(TEST_KEY), "NotConnected", None),
        ("absent", None, "NotConfigured", Some("NotConfigured")),
        ("empty", Some(""), "NotConfigured", Some("NotConfigured")),
        (
            "brief-text",
            Some(TEST_KEY),
            "Failed reason=DisclosureBlocked block=BriefTextDisclosure",
            Some("BriefFailed"),
        ),
        (
            "request-text",
            Some(TEST_KEY),
            "Failed reason=DisclosureBlocked block=RequestTextDisclosure",
            Some("BriefFailed"),
        ),
        (
            "mismatch",
            Some(TEST_KEY),
            "Failed reason=DisclosureBlocked block=AvailabilityMismatch",
            Some("BriefFailed"),
        ),
        (
            "wrong-provider",
            Some(TEST_KEY),
            "Failed reason=DisclosureBlocked block=RouteMismatch",
            Some("BriefFailed"),
        ),
        (
            "wrong-origin",
            Some(TEST_KEY),
            "Failed reason=ProviderMismatch",
            Some("kind: ProviderMismatch"),
        ),
        (
            "locked",
            Some(TEST_KEY),
            "Failed reason=DisclosureBlocked block=SessionLocked",
            Some("BriefFailed"),
        ),
        (
            "session-unknown",
            Some(TEST_KEY),
            "Failed reason=DisclosureBlocked block=SessionUnknown",
            Some("BriefFailed"),
        ),
        (
            "unreadable",
            Some(TEST_KEY),
            "Failed reason=DisclosureBlocked block=ResidentStatusUnreadable",
            Some("BriefFailed"),
        ),
        (
            "approved",
            Some(TEST_KEY),
            "ResponseReceived",
            Some("ResponseReceived"),
        ),
        (
            "approved-quiet",
            Some(TEST_KEY),
            "ResponseReceived",
            Some("ResponseReceived"),
        ),
        (
            "transport",
            Some(TEST_KEY),
            "Failed reason=Timeout",
            Some("BriefFailed"),
        ),
        (
            "http",
            Some(TEST_KEY),
            "Failed reason=HttpStatus",
            Some("BriefFailed"),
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
        let journal = stdout
            .lines()
            .filter(|line| line.starts_with(JOURNAL_PREFIX))
            .collect::<Vec<_>>();
        if matches!(case, "approved" | "approved-quiet") {
            let expiry = clock_for(case).unix_ms + EscalationBrief::MAX_LIFETIME_MS;
            assert_eq!(
                journal,
                [format!(
                    "{JOURNAL_PREFIX} expires_at_ms={expiry} text={}",
                    summary_text()
                )]
            );
        } else {
            assert!(journal.is_empty());
            assert!(!stdout.contains("open the workspace"));
        }
        if let Some((_, gate)) = status.split_once(" block=") {
            let at = clock_for(case).unix_ms;
            assert_eq!(
                stderr.lines().collect::<Vec<_>>(),
                [format!(
                    "Desktop top brain audit=Dispatch(BriefFailed {{ at: {at}, kind: DisclosureBlocked }}) block={gate}"
                )]
            );
        } else if let Some(audit) = audit {
            assert_eq!(stderr.lines().count(), 1);
            assert!(stderr.contains(audit));
        } else {
            assert!(stderr.is_empty());
        }
        assert!(!stderr.contains("open the workspace"));
        for private in [
            TEST_KEY,
            RESPONSE_CANARY,
            "assess_uncertainty",
            "coarse escalation brief",
            "wrong-origin.invalid",
            deepseek::MODEL,
        ] {
            assert!(!stdout.contains(private) && !stderr.contains(private));
        }
    }
}

fn clock_for(case: &str) -> ResidentClock {
    if case == "approved-quiet" {
        ResidentClock {
            unix_ms: 23 * 3_600_000,
            ..NOW
        }
    } else {
        NOW
    }
}

#[test]
fn deepseek_case() {
    let Ok(case) = std::env::var(CASE) else {
        return;
    };
    if case == "no-route" {
        report_idle(NOW.unix_ms);
        return;
    }
    let now = clock_for(&case);
    let reply = match case.as_str() {
        "approved" | "approved-quiet" => Some(Ok(deepseek::Response {
            status: 200,
            body: serde_json::to_vec(&json!({
                "id": RESPONSE_CANARY,
                "choices": [{
                    "finish_reason": "stop",
                    "message": {
                        "role": "assistant",
                        "content": json!({
                            "summary": summary_text()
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
        recipient: if case == "wrong-provider" {
            ProviderId(2)
        } else {
            PROVIDER
        },
        origin: if case == "wrong-origin" {
            Origin::new(deepseek::origin().scheme, "wrong-origin.invalid", 443).unwrap()
        } else {
            deepseek::origin()
        },
        api: Api::ChatCompletions,
        model: deepseek::MODEL.into(),
        transport: FakeTransport {
            requests: Vec::new(),
            reply,
        },
        clock: FixedClock(now.unix_ms),
        cancel: Cancellation::default(),
        timeout: TIMEOUT,
    };
    let mut host = Host::new(now, None, Duration::ZERO, vec![]).unwrap();
    if case != "unreadable" {
        host.start(now);
    }
    assert_eq!(host.policy().quiet(), case == "approved-quiet");
    let initial_audit_rows = host.verify_empty_audit_details().unwrap();
    let host = Mutex::new(host);
    let taint = match case.as_str() {
        "brief-text" => TaintSet::new(vec!["assess_uncertainty".into()]),
        // Only the system message contains this phrase, so request shaping succeeds.
        "request-text" => TaintSet::new(vec!["coarse escalation brief".into()]),
        _ => TaintSet::default(),
    };
    let approved = if case == "mismatch" {
        Availability::Unavailable
    } else {
        Availability::Observed
    };
    let session = match case.as_str() {
        "locked" => Session::Locked,
        "session-unknown" => Session::Unknown,
        _ => Session::Unlocked,
    };
    let mut audit = Vec::new();
    taint.during_plan(|| {
        consult(
            &mut adapter,
            approved,
            Availability::Observed,
            || admit(&host, now, session),
            |event| {
                report_audit(&event);
                audit.push(event);
            },
        )
    });
    let at = now.unix_ms;
    match case.as_str() {
        "absent" | "empty" => {
            assert_eq!(audit, [Audit::NotConfigured(at)]);
            assert!(adapter.transport.requests.is_empty());
        }
        "approved" | "approved-quiet" => {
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
        "mismatch" | "wrong-provider" | "brief-text" | "request-text" | "locked"
        | "session-unknown" | "unreadable" => {
            let gate = match case.as_str() {
                "mismatch" => BlockReason::AvailabilityMismatch,
                "wrong-provider" => BlockReason::RouteMismatch,
                "brief-text" => BlockReason::BriefTextDisclosure,
                "request-text" => BlockReason::RequestTextDisclosure,
                "locked" => BlockReason::SessionLocked,
                "session-unknown" => BlockReason::SessionUnknown,
                "unreadable" => BlockReason::ResidentStatusUnreadable,
                _ => unreachable!(),
            };
            assert_eq!(audit, [Audit::DisclosureBlocked { at, gate }]);
            assert!(adapter.transport.requests.is_empty());
        }
        other => {
            let (kind, sends) = match other {
                "wrong-origin" => (Error::ProviderMismatch, 0),
                "transport" => (Error::Timeout, 1),
                "http" => (Error::HttpStatus, 1),
                _ => panic!("unknown case"),
            };
            assert_eq!(
                audit,
                [Audit::Dispatch(DispatchAudit::BriefFailed { at, kind })]
            );
            assert_eq!(adapter.transport.requests.len(), sends);
        }
    }
    let later = ResidentClock {
        unix_ms: at + 1_000,
        ..now
    };
    let mut host = host.lock().unwrap();
    // The status read used by admission is the only resident audit write,
    // including the denied read when the host is still starting.
    assert_eq!(
        host.verify_empty_audit_details().unwrap() - initial_audit_rows,
        adapter.transport.requests.len() + usize::from(case == "unreadable")
    );
    assert_eq!(host.desktop_status().pending_escalations, 0);
    if case == "unreadable" {
        host.start(later);
    }
    host.poll_with_session(later, 1_000, Session::Unlocked)
        .unwrap();
    host.audited_status(later, Session::Unlocked).unwrap();
    host.verify_empty_audit_details().unwrap();
}
