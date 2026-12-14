use super::*;
use crate::unix::test_support::pair;
use cyberspine_agent::Agent;
use cyberspine_store::Store;
use serde_json::{Value, json};
use std::{
    io::{Read, Write},
    sync::{Arc, Mutex},
    time::Duration,
};

struct Dismissals {
    calls: Mutex<Vec<DismissalRequest>>,
    result: Result<(), DismissalFailure>,
}

impl DismissalHandler for Dismissals {
    fn dismiss(&self, request: DismissalRequest) -> Result<(), DismissalFailure> {
        self.calls.lock().unwrap().push(request);
        self.result
    }
}

const REQUEST: DismissalRequest = DismissalRequest {
    proposal_id: u128::MAX,
    action_kind: DismissalActionKind::OpenWorkspace,
    timestamp_ms: 1_765_432_109_876,
};

fn body(token: Token) -> Value {
    json!({
        "version": VERSION,
        "token": token,
        "method": "dismiss",
        "proposal_id": REQUEST.proposal_id.to_string(),
        "action_kind": "open_workspace",
        "timestamp_ms": REQUEST.timestamp_ms,
    })
}

fn check_rejected(role: Role, body: &str) {
    let (server, client) = pair(role).unwrap();
    let handler = Arc::new(Dismissals {
        calls: Mutex::default(),
        result: Ok(()),
    });
    let server = server.with_dismissal_handler(handler.clone());
    let agent = Agent::new(Store::open_in_memory().unwrap(), Duration::ZERO).unwrap();
    let mut stream = client.endpoint.connect().unwrap();
    stream
        .write_all(&(body.len() as u32).to_be_bytes())
        .unwrap();
    stream.write_all(body.as_bytes()).unwrap();
    server.serve_one(&agent.provider()).unwrap();
    let mut response = Vec::new();
    stream.read_to_end(&mut response).unwrap();
    assert!(response.is_empty());
    assert!(handler.calls.lock().unwrap().is_empty());
}

#[test]
fn mcp_token_cannot_dismiss_at_either_endpoint() {
    let request = body([1; 32]).to_string();
    check_rejected(Role::Mcp, &request);
    check_rejected(Role::Ui, &request);
}

#[test]
fn malformed_ui_dismissals_never_reach_the_handler() {
    let valid = body([2; 32]);
    check_rejected(Role::Ui, "{\"method\":\"dismiss\",");
    for (field, value) in [
        ("title", json!("extra")),
        ("include_context", json!(false)),
        ("proposal_id", json!("1".repeat(40))),
        (
            "proposal_id",
            json!("340282366920938463463374607431768211456"),
        ),
        ("action_kind", json!("unknown")),
        ("timestamp_ms", json!("1765432109876")),
    ] {
        let mut invalid = valid.clone();
        invalid[field] = value;
        check_rejected(Role::Ui, &invalid.to_string());
    }
    let mut missing = valid.clone();
    missing.as_object_mut().unwrap().remove("timestamp_ms");
    check_rejected(Role::Ui, &missing.to_string());
    let repeated = format!("{{\"proposal_id\":\"1\",{}", &valid.to_string()[1..]);
    check_rejected(Role::Ui, &repeated);
}

fn check_reply(result: Result<(), DismissalFailure>, expected: DismissalReply) {
    let (server, client) = pair(Role::Ui).unwrap();
    let handler = Arc::new(Dismissals {
        calls: Mutex::default(),
        result,
    });
    let server = server.with_dismissal_handler(handler.clone());
    let agent = Agent::new(Store::open_in_memory().unwrap(), Duration::ZERO).unwrap();
    let provider = agent.provider();
    std::thread::scope(|s| {
        s.spawn(|| server.serve_one(&provider).unwrap());
        assert_eq!(client.dismiss(REQUEST), Some(expected));
    });
    assert_eq!(*handler.calls.lock().unwrap(), [REQUEST]);
}

#[test]
fn valid_ui_dismissal_invokes_handler_once_and_acknowledges() {
    check_reply(Ok(()), DismissalReply::Ack);
}

#[test]
fn handler_rejection_surfaces_as_a_typed_reject() {
    for reason in [
        DismissalFailure::Denied,
        DismissalFailure::UnknownProposal,
        DismissalFailure::ExpiredProposal,
    ] {
        check_reply(
            Err(reason),
            DismissalReply::Rejected(DismissalRejectReason::Denied),
        );
    }
}
