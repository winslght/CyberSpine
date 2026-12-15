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

    fn recent_receipts(&self) -> Option<Vec<ActionReceipt>> {
        panic!("unauthorized receipt read reached the resident");
    }
}

#[test]
fn approval_is_ui_only_and_rejects_extra_payload() {
    for (role, token, method, extra_path) in [
        (Role::Mcp, [1; 32], "approve", false),
        (Role::Ui, [1; 32], "approve", false),
        (Role::Ui, [2; 32], "approve", true),
        (Role::Mcp, [1; 32], RECEIPTS_METHOD, false),
    ] {
        let (server, client) = pair(role).unwrap();
        let server = server.with_approval_handler(Arc::new(UnexpectedApproval));
        let reads = Agent::new(Store::open_in_memory().unwrap(), Duration::ZERO).unwrap();
        let mut frame = serde_json::json!({ "version": VERSION, "method": method, "token": token });
        if method == "approve" {
            frame["proposal_id"] = serde_json::json!(u128::MAX.to_string());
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
