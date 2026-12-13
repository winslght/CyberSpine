use super::*;
use crate::{Listener, Reads, Response, Role, VERSION, View, unix::test_support::pair};
use cyberspine_core::ContextSnapshot;
use cyberspine_mcp::{Provider, SensorStatus};
use serde_json::json;
use std::{sync::Arc, time::Instant};

struct Resident;

impl Provider for Resident {
    fn snapshot(&self) -> Option<ContextSnapshot> {
        None
    }

    fn sensors(&self) -> Option<Vec<SensorStatus>> {
        None
    }

    fn coarse_resident_status(&self) -> Option<CoarseResidentStatus> {
        Some(CoarseResidentStatus {
            state: ResidentState::Running,
            pending_proposal_count_bucket: PendingProposalCountBucket::Zero,
            last_episode_kind: None,
        })
    }
}

struct Situation(Option<SituationStatus>);

impl SituationProvider for Situation {
    fn situation(&self) -> Option<SituationStatus> {
        self.0
    }
}

#[test]
fn ui_status_preserves_resident_judgments_and_absence() {
    use SituationStatus::*;
    for (attach_provider, expected) in [
        (false, None),
        (true, None),
        (true, Some(QuietContextClear)),
        (true, Some(UnjudgedEmptyTelemetry)),
        (true, Some(UnjudgedUnavailableTelemetry)),
        (true, Some(UnjudgedStaleTelemetry)),
    ] {
        let (mut server, client) = pair(Role::Ui).unwrap();
        if attach_provider {
            server = server.with_situation_provider(Arc::new(Situation(expected)));
        }
        std::thread::scope(|scope| {
            scope.spawn(|| {
                let (role, stream) = server.listener.accept().unwrap();
                let peer = server.listener.identity(&stream);
                server
                    .handle(
                        role,
                        stream,
                        peer,
                        Reads::CoarseStatus(&Resident),
                        server.timeout,
                        Instant::now,
                    )
                    .unwrap();
            });
            let status = client.ui_resident_status().unwrap();
            assert!(matches!(status.state, ResidentState::Running));
            assert_eq!(status.situation, expected);
        });
    }
}

#[test]
fn wire_status_omits_an_absent_assessment_and_accepts_only_coarse_codes() {
    let mut reply = json!({
        "version": VERSION,
        "result": { METHOD: {
            "state": "running",
            "pending_proposal_count_bucket": "zero",
            "last_episode_kind": null,
        }},
    });
    let mut decoded = serde_json::from_value::<Response>(reply.clone()).unwrap();
    assert_eq!(serde_json::to_value(&decoded).unwrap(), reply);
    let View::CoarseResidentStatus(status) = &mut decoded.result else {
        panic!("expected an existing coarse status response");
    };
    assert_eq!(status.situation, None);
    status.situation = Some(SituationStatus::UnjudgedStaleTelemetry);
    reply["result"][METHOD]["situation"] = json!("unjudged_stale_telemetry");
    assert_eq!(serde_json::to_value(&decoded).unwrap(), reply);

    reply["result"][METHOD]["situation"] = json!({"reason": "unjudged_stale_telemetry"});
    assert!(serde_json::from_value::<Response>(reply).is_err());
}

#[test]
fn mcp_and_wrong_ui_tokens_cannot_read_the_situation() {
    struct MustNotRun;
    impl SituationProvider for MustNotRun {
        fn situation(&self) -> Option<SituationStatus> {
            panic!("unauthorized request reached the situation provider");
        }
    }

    for role in [Role::Mcp, Role::Ui] {
        let (server, mut client) = pair(role).unwrap();
        let server = server.with_situation_provider(Arc::new(MustNotRun));
        client.token = [1; 32]; // Valid MCP token only.
        std::thread::scope(|scope| {
            scope.spawn(|| {
                let (role, stream) = server.listener.accept().unwrap();
                let peer = server.listener.identity(&stream);
                server
                    .handle(
                        role,
                        stream,
                        peer,
                        Reads::CoarseStatus(&Resident),
                        server.timeout,
                        Instant::now,
                    )
                    .unwrap();
            });
            // Bypass the client role check to exercise server authorization.
            assert!(client.request(METHOD).is_none());
        });
    }
}
