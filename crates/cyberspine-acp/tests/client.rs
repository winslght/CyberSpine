use cyberspine_acp::*;
use serde_json::{Value, json};
use std::{
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, Instant},
};

struct Fake<'a> {
    frames: std::vec::IntoIter<Value>,
    sent: &'a mut Vec<Value>,
}
impl Transport for Fake<'_> {
    fn send(&mut self, frame: Value, _: Instant) -> Result<(), Failure> {
        self.sent.push(frame);
        Ok(())
    }
    fn receive(&mut self, _: Instant) -> Result<Option<Value>, Failure> {
        self.frames.next().map(Some).ok_or(Failure::Transport)
    }
    fn cleanup(&mut self) -> Cleanup {
        Cleanup::NoProcess
    }
}

fn drive(
    frames: Vec<Value>,
    flag: &AtomicBool,
    handler: &mut impl Handler,
) -> (Report, Vec<Value>) {
    let mut sent = vec![];
    let peer = Fake {
        frames: frames.into_iter(),
        sent: &mut sent,
    };
    let report = run(
        peer,
        Turn {
            cwd: &std::env::current_dir().unwrap(),
            prompt: "secret",
            timeout: Duration::from_secs(1),
            cancel: flag,
        },
        handler,
    );
    assert_eq!(report.cleanup, Cleanup::NoProcess);
    (report, sent)
}

fn script() -> Vec<Value> {
    vec![
        json!({"jsonrpc":"2.0","id":1,"result":{"protocolVersion":1}}),
        json!({"jsonrpc":"2.0","id":2,"result":{"sessionId":"s"}}),
        json!({"jsonrpc":"2.0","method":"session/request_permission","id":3,"params":{"sessionId":"s","toolCall":{"toolCallId":"c","rawInput":{"scope":"test"}},"options":[
            {"name":"always","kind":"allow_always","optionId":"persist"},
            {"name":"once","kind":"allow_once","optionId":"once"}
        ]}}),
        json!({"jsonrpc":"2.0","id":3,"result":{"stopReason":"end_turn"}}),
    ]
}

struct Policy<'a>(Option<&'a AtomicBool>);
impl Handler for Policy<'_> {
    fn approve_once(&mut self, request: &PermissionRequest<'_>) -> Option<Grant> {
        if let Some(flag) = self.0 {
            flag.store(true, Ordering::Release);
        }
        (request.params["toolCall"]["rawInput"] == json!({"scope":"test"}))
            .then(|| request.grant_once())
    }
}

#[test]
fn approval_is_explicit_and_one_shot() {
    let flag = AtomicBool::new(false);
    let (report, sent) = drive(script(), &flag, &mut Deny);
    assert_eq!(report.denied, 1);
    assert_eq!(sent[3]["result"]["outcome"], json!({"outcome":"cancelled"}));
    let mut frames = script();
    frames.insert(3, frames[2].clone());
    frames[3]["id"] = json!("second");
    frames[3]["params"]["toolCall"]["rawInput"]["scope"] = json!("changed");
    let (report, sent) = drive(frames, &flag, &mut Policy(None));
    assert_eq!((report.allowed, report.denied), (1, 1));
    assert_eq!(
        sent[3]["result"]["outcome"],
        json!({"outcome":"selected","optionId":"once"})
    );
    assert_eq!(sent[4]["result"]["outcome"], json!({"outcome":"cancelled"}));
}

#[test]
fn ambiguous_or_persistent_options_never_grant() {
    for kind in ["duplicate", "persistent", "missing"] {
        let mut frames = script();
        let p = &mut frames[2]["params"];
        match kind {
            "duplicate" => p["options"][1]["optionId"] = json!("persist"),
            "persistent" => p["options"][1]["kind"] = json!("allow_always"),
            _ => p["toolCall"]["toolCallId"] = Value::Null,
        }
        let (report, sent) = drive(frames, &AtomicBool::new(false), &mut Policy(None));
        assert_eq!(report.allowed, 0);
        assert_eq!(sent[3]["result"]["outcome"], json!({"outcome":"cancelled"}));
    }
}

#[test]
fn cancellation_during_policy_overrides_allow() {
    let flag = AtomicBool::new(false);
    let (report, sent) = drive(script(), &flag, &mut Policy(Some(&flag)));
    assert_eq!(report.outcome, Err(Failure::Cancelled));
    assert_eq!(
        report.receipt(LimbKind::Agy).outcome,
        OutcomeCode::Cancelled
    );
    assert!(!report.cancel_confirmed);
    assert_eq!(sent[3]["result"]["outcome"], json!({"outcome":"cancelled"}));
    assert_eq!(sent[4]["method"], "session/cancel");
}

#[test]
fn invalid_peer_stops_and_redacts() {
    for (path, value, error) in [
        ("/0/result/protocolVersion", json!(2), Failure::Version),
        ("/1/id", json!(4), Failure::Protocol),
        ("/2/params/sessionId", json!("other"), Failure::Protocol),
        ("/2/method", json!("terminal/create"), Failure::Protocol),
        ("/2/jsonrpc", json!("1.0"), Failure::Protocol),
    ] {
        let mut frames = Value::Array(script());
        *frames.pointer_mut(path).unwrap() = value;
        let (report, sent) = drive(
            frames.as_array().unwrap().clone(),
            &AtomicBool::new(false),
            &mut Policy(None),
        );
        assert_eq!(report.outcome, Err(error));
        assert!(sent.len() <= 3);
    }
    let (report, _) = drive(
        vec![json!({"jsonrpc":"2.0","id":1,"error":{"code":-1,"message":"secret"}})],
        &AtomicBool::new(false),
        &mut Deny,
    );
    use SessionState::*;
    assert_eq!(report.audit(), [Starting, Closing, Failed(Failure::Remote)]);
    assert_eq!(report.outcome, Err(Failure::Remote));
    assert!(!format!("{report:?}").contains("secret"));
}

#[test]
fn final_response_must_verify_the_receipt_outcome() {
    for (stop, expected) in [
        ("end_turn", OutcomeCode::Completed),
        ("max_tokens", OutcomeCode::Failed),
        ("max_turn_requests", OutcomeCode::Failed),
        ("refusal", OutcomeCode::Failed),
        ("cancelled", OutcomeCode::Cancelled),
        ("unrecognized-payload", OutcomeCode::Unknown),
    ] {
        let mut frames = script();
        frames[3]["result"]["stopReason"] = json!(stop);
        let (mut report, _) = drive(frames, &AtomicBool::new(false), &mut Deny);
        let receipt = report.receipt(LimbKind::Agy);
        assert_eq!(receipt.outcome, expected);
        assert!(!receipt.to_string().contains("unrecognized-payload"));
        report.outcome = Ok(Stop::EndTurn);
        assert_eq!(report.receipt(LimbKind::Agy), receipt);
    }
}

#[test]
fn pre_cancel_sends_nothing() {
    let (report, sent) = drive(script(), &AtomicBool::new(true), &mut Deny);
    assert_eq!(report.outcome, Err(Failure::Cancelled));
    assert!(sent.is_empty());
}

#[derive(Default)]
struct Recorder {
    stale: Option<Grant>,
    decisions: usize,
    forwarded: Vec<Value>,
    deny_first: bool,
}

impl Handler for Recorder {
    fn update(&mut self, _: &Value) {
        panic!("tool notification reached display handler");
    }

    fn approve_once(&mut self, request: &PermissionRequest<'_>) -> Option<Grant> {
        self.decisions += 1;
        if self.deny_first && self.decisions == 1 {
            return None;
        }
        if let Some(stale) = self.stale.take() {
            return Some(stale);
        }
        self.stale = Some(request.grant_once());
        Some(request.grant_once())
    }

    fn forward_tool(&mut self, params: &Value) {
        self.forwarded.push(params.clone());
    }
}

#[test]
fn stale_grant_cannot_authorize_another_request_or_another_run() {
    for same_turn in [true, false] {
        let mut recorder = Recorder::default();
        let flag = AtomicBool::new(false);
        let mut frames = script();
        let original = frames[2]["params"].clone();
        if same_turn {
            frames.insert(3, frames[2].clone());
            frames[3]["id"] = json!("b");
            frames[3]["params"]["toolCall"] = json!({"toolCallId":"other","rawInput":"sensitive"});
        } else {
            drive(script(), &flag, &mut recorder);
        }
        let (report, sent) = drive(frames, &flag, &mut recorder);
        assert_eq!(recorder.decisions, 2);
        assert_eq!(recorder.forwarded, [original]);
        assert_eq!(report.denied, 1);
        assert_eq!(
            sent.last().unwrap()["result"]["outcome"]["outcome"],
            "cancelled"
        );
        assert!(!format!("{report:?}").contains("sensitive"));
    }
}

#[test]
fn deny_closes_forwarding_even_with_new_ids_and_tool_notifications() {
    use AuditEvent::*;
    let mut frames = script();
    let replay = frames[2].clone();
    let mut changed = replay.clone();
    changed["id"] = json!("new");
    changed["params"]["toolCall"]["toolCallId"] = json!("new");
    frames.splice(3..3, [replay, changed, json!({"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"s","update":{"sessionUpdate":"tool_call","toolCallId":"new"}}})]);
    let mut recorder = Recorder {
        deny_first: true,
        ..Default::default()
    };
    let (report, _) = drive(frames, &AtomicBool::new(false), &mut recorder);
    assert_eq!(recorder.decisions, 1);
    assert!(recorder.forwarded.is_empty());
    assert_eq!(
        report.events(),
        [
            PermissionRequested,
            Denied,
            PermissionRequested,
            Denied,
            PermissionRequested,
            Denied,
            Termination(Cleanup::NoProcess)
        ]
    );
}

#[test]
fn repeated_rpc_or_tool_id_never_reaches_policy_twice() {
    for changed in ["/id", "/params/toolCall/toolCallId"] {
        let mut frames = script();
        frames.insert(3, frames[2].clone());
        *frames[3].pointer_mut(changed).unwrap() = json!("different");
        let mut recorder = Recorder::default();
        let (report, _) = drive(frames, &AtomicBool::new(false), &mut recorder);
        assert_eq!(recorder.decisions, 1);
        use AuditEvent::*;
        assert_eq!(
            report.events(),
            [
                PermissionRequested,
                GrantedOnce,
                PermissionRequested,
                Denied,
                Termination(Cleanup::NoProcess)
            ]
        );
        assert_eq!(recorder.forwarded.len(), 1);
        assert_eq!((report.allowed, report.denied), (1, 1));
    }
}
