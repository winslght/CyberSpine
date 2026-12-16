use super::*;
use crate::unix::test_support::pair;
use cyberspine_agent::Agent;
use cyberspine_store::Store;
use std::{
    io::{Read, Write},
    sync::Arc,
    time::Duration,
};

struct UnexpectedApproval;

impl ApprovalHandler for UnexpectedApproval {
    fn approve(&self, _: u128) -> Result<ActionReceipt, ApprovalFailure> {
        panic!("unauthorized approval reached the resident");
    }

    fn approve_winui(
        &self,
        _: u128,
        _: &mut dyn FnMut() -> Result<(), ApprovalFailure>,
    ) -> Result<ActionReceipt, ApprovalFailure> {
        panic!("approval without platform evidence reached the resident");
    }

    fn recent_receipts(&self) -> Option<Vec<ActionReceipt>> {
        panic!("unauthorized receipt read reached the resident");
    }

    fn judgement_history(&self) -> Option<Vec<JudgementRound>> {
        panic!("unauthorized judgement history read reached the resident");
    }
}

#[test]
fn approval_is_ui_only_and_rejects_extra_payload() {
    for (role, token, method, window, extra_path) in [
        (Role::Mcp, [1; 32], "approve", None, false),
        (Role::Ui, [1; 32], "approve", None, false),
        (Role::Ui, [2; 32], "approve", None, true),
        (Role::Ui, [2; 32], "approve", Some(1), false),
        (Role::Ui, [2; 32], "approve_winui", None, false),
        (Role::Mcp, [1; 32], "approve_winui", Some(1), false),
        (Role::Ui, [1; 32], "approve_winui", Some(1), false),
        (Role::Mcp, [1; 32], RECEIPTS_METHOD, None, false),
        (Role::Mcp, [1; 32], JUDGEMENT_HISTORY_METHOD, None, false),
        (Role::Ui, [1; 32], JUDGEMENT_HISTORY_METHOD, None, false),
        (Role::Ui, [2; 32], JUDGEMENT_HISTORY_METHOD, None, true),
    ] {
        let (server, client) = pair(role).unwrap();
        let server = server.with_approval_handler(Arc::new(UnexpectedApproval));
        let reads = Agent::new(Store::open_in_memory().unwrap(), Duration::ZERO).unwrap();
        let mut frame = serde_json::json!({ "version": VERSION, "method": method, "token": token });
        if matches!(method, "approve" | "approve_winui") {
            frame["proposal_id"] = serde_json::json!(u128::MAX.to_string());
        }
        if let Some(window) = window {
            frame["window"] = serde_json::json!(window);
        }
        if extra_path {
            frame["path"] = serde_json::json!("unexpected");
        }
        let frame = serde_json::to_vec(&frame).unwrap();
        let mut stream = client.endpoint.connect().unwrap();
        stream
            .write_all(&(frame.len() as u32).to_be_bytes())
            .unwrap();
        stream.write_all(&frame).unwrap();
        server.serve_one(&reads.provider()).unwrap();
        let mut response = Vec::new();
        stream.read_to_end(&mut response).unwrap();
        assert!(response.is_empty());
    }
}

#[test]
fn winui_request_without_platform_evidence_never_falls_back_to_legacy() {
    let (server, client) = pair(Role::Ui).unwrap();
    let server = server.with_approval_handler(Arc::new(UnexpectedApproval));
    let agent = Agent::new(Store::open_in_memory().unwrap(), Duration::ZERO).unwrap();
    let provider = agent.provider();
    std::thread::scope(|scope| {
        scope.spawn(|| server.serve_one(&provider).unwrap());
        assert_eq!(
            client.approve_winui(123, 1),
            Some(Err(ApprovalFailure::ContextUnverified))
        );
    });
}

impl crate::WorkspaceResumeHandler for UnexpectedApproval {
    fn request_workspace_resume(&self) -> crate::WorkspaceResumeReply {
        panic!("unauthorized resume request reached the resident");
    }
}

#[test]
fn workspace_resume_rejects_wrong_role_token_and_parameters() {
    for (role, token, with_path) in [
        (Role::Mcp, [1; 32], false),
        (Role::Ui, [1; 32], false),
        (Role::Ui, [2; 32], true),
    ] {
        let (server, client) = pair(role).unwrap();
        let server = server.with_workspace_resume_handler(Arc::new(UnexpectedApproval));
        let reads = Agent::new(Store::open_in_memory().unwrap(), Duration::ZERO).unwrap();
        let mut frame = serde_json::json!({
            "version": VERSION, "method": crate::workspace_resume::METHOD, "token": token,
        });
        if with_path {
            frame["path"] = serde_json::json!("unexpected");
        }
        let frame = serde_json::to_vec(&frame).unwrap();
        let mut stream = client.endpoint.connect().unwrap();
        stream
            .write_all(&(frame.len() as u32).to_be_bytes())
            .unwrap();
        stream.write_all(&frame).unwrap();
        server.serve_one(&reads.provider()).unwrap();
        let mut response = Vec::new();
        stream.read_to_end(&mut response).unwrap();
        assert!(response.is_empty());
    }
}
