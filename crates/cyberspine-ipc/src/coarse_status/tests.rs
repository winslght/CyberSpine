use super::*;
use crate::{
    EscalationDraftCategory, EscalationDraftProvider, EscalationDraftReason,
    EscalationDurationBucket, Listener, Reads, Response, Role, VERSION, View,
    unix::test_support::pair,
};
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

const DRAFT: EscalationDraftSummary = EscalationDraftSummary {
    category: EscalationDraftCategory::Escalate,
    reason: EscalationDraftReason::OfflineSustained,
    duration: EscalationDurationBucket::UnderOneMinute,
};

struct Draft(Option<EscalationDraftSummary>);

impl EscalationDraftProvider for Draft {
    fn escalation_draft(&self) -> Option<EscalationDraftSummary> {
        self.0
    }
}

#[test]
fn ui_status_preserves_resident_judgments_drafts_and_absence() {
    use SituationStatus::*;
    for (situation, draft) in [
        (None, None),
        (Some(None), Some(Draft(None))),
        (Some(Some(QuietContextClear)), None),
        (Some(Some(UnjudgedEmptyTelemetry)), None),
        (Some(Some(UnjudgedUnavailableTelemetry)), None),
        (Some(Some(UnjudgedStaleTelemetry)), None),
        (Some(Some(EscalateOfflineSustained)), None),
        (Some(Some(WatchAlreadyEscalated)), Some(Draft(Some(DRAFT)))),
        (
            None,
            Some(Draft(Some(EscalationDraftSummary {
                duration: EscalationDurationBucket::OneMinuteOrMore,
                ..DRAFT
            }))),
        ),
    ] {
        let (mut server, client) = pair(Role::Ui).unwrap();
        if let Some(situation) = situation {
            server = server.with_situation_provider(Arc::new(Situation(situation)));
        }
        let expected_draft = draft.as_ref().and_then(|draft| draft.0);
        if let Some(draft) = draft {
            server = server.with_escalation_draft_provider(Arc::new(draft));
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
            assert_eq!(status.situation, situation.flatten());
            assert_eq!(status.escalation_draft, expected_draft);
            assert_eq!(status.draft_absence_reason, DraftAbsenceReason::Unknown);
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
    assert_eq!(status.perception_freshness, PerceptionFreshness::Unknown);
    assert_eq!(status.escalation_draft, None);
    assert_eq!(status.draft_absence_reason, DraftAbsenceReason::Unknown);
    status.situation = Some(SituationStatus::UnjudgedStaleTelemetry);
    reply["result"][METHOD]["situation"] = json!("unjudged_stale_telemetry");
    assert_eq!(serde_json::to_value(&decoded).unwrap(), reply);

    reply["result"][METHOD]["situation"] = json!({"reason": "unjudged_stale_telemetry"});
    assert!(serde_json::from_value::<Response>(reply).is_err());
}

#[test]
fn wire_draft_accepts_only_fixed_category_reason_and_duration_bucket() {
    let draft = json!({
        "category": "escalate",
        "reason": "offline_sustained",
        "duration": "under_one_minute",
    });
    let reply = json!({
        "version": VERSION,
        "result": { METHOD: {
            "state": "running",
            "pending_proposal_count_bucket": "zero",
            "last_episode_kind": null,
            "escalation_draft": draft,
            "perception_freshness": "recent",
        }},
    });
    let decoded = serde_json::from_value::<Response>(reply.clone()).unwrap();
    let View::CoarseResidentStatus(status) = &decoded.result else {
        panic!("expected coarse status");
    };
    assert_eq!(status.escalation_draft, Some(DRAFT));
    assert_eq!(status.perception_freshness, PerceptionFreshness::Recent);
    assert_eq!(serde_json::to_value(&decoded).unwrap(), reply);
    assert!(serde_json::to_vec(&decoded).unwrap().len() <= MAX_RESPONSE);

    for (field, injected) in [
        ("category", json!("action")),
        ("reason", json!("model-generated explanation")),
        ("duration", json!(59321)),
        ("offline_since_ms", json!(1721234)),
        ("text", json!("model-generated explanation")),
        ("telemetry", json!({"offline_samples": 3})),
    ] {
        let mut invalid = reply.clone();
        invalid["result"][METHOD]["escalation_draft"][field] = injected;
        assert!(
            serde_json::from_value::<Response>(invalid).is_err(),
            "{field}"
        );
    }
}

#[test]
fn wire_perception_freshness_preserves_stale_and_rejects_raw_values() {
    let mut reply = json!({
        "state": "running",
        "pending_proposal_count_bucket": "zero",
        "last_episode_kind": null,
        "perception_freshness": "stale",
    });
    let status = serde_json::from_value::<UiResidentStatus>(reply.clone()).unwrap();
    assert_eq!(status.perception_freshness, PerceptionFreshness::Stale);
    assert_eq!(serde_json::to_value(status).unwrap(), reply);
    reply["perception_freshness"] = json!(5000);
    assert!(serde_json::from_value::<UiResidentStatus>(reply).is_err());
}

#[test]
fn wire_draft_absence_reason_round_trips_only_coarse_codes() {
    let mut reply = json!({
        "version": VERSION,
        "result": { METHOD: {
            "state": "running",
            "pending_proposal_count_bucket": "zero",
            "last_episode_kind": null,
            "situation": "unjudged_unavailable_telemetry",
            "escalation_draft": {
                "category": "escalate",
                "reason": "offline_sustained",
                "duration": "one_minute_or_more",
            },
            "perception_freshness": "recent",
        }},
    });
    for (code, expected) in [
        ("present", DraftAbsenceReason::Present),
        ("no_draft", DraftAbsenceReason::NoDraft),
        ("expired", DraftAbsenceReason::Expired),
        ("unreadable", DraftAbsenceReason::Unreadable),
        ("unknown", DraftAbsenceReason::Unknown),
    ] {
        reply["result"][METHOD]["draft_absence_reason"] = json!(code);
        let decoded = serde_json::from_value::<Response>(reply.clone()).unwrap();
        let View::CoarseResidentStatus(status) = &decoded.result else {
            panic!("expected coarse status");
        };
        assert_eq!(status.draft_absence_reason, expected);
        if expected == DraftAbsenceReason::Unknown {
            reply["result"][METHOD]
                .as_object_mut()
                .unwrap()
                .remove("draft_absence_reason");
        }
        assert_eq!(serde_json::to_value(&decoded).unwrap(), reply);
        assert!(serde_json::to_vec(&decoded).unwrap().len() <= MAX_RESPONSE);
    }

    for invalid in [
        json!("disk error"),
        json!({"detail": "disk error"}),
        json!(7),
    ] {
        reply["result"][METHOD]["draft_absence_reason"] = invalid;
        assert!(serde_json::from_value::<Response>(reply.clone()).is_err());
    }
}

#[test]
fn mcp_and_wrong_ui_tokens_cannot_read_the_situation_or_draft() {
    struct MustNotRun;
    impl SituationProvider for MustNotRun {
        fn situation(&self) -> Option<SituationStatus> {
            panic!("unauthorized request reached the situation provider");
        }
    }
    impl EscalationDraftProvider for MustNotRun {
        fn escalation_draft(&self) -> Option<EscalationDraftSummary> {
            panic!("unauthorized request reached the draft provider");
        }
    }

    for role in [Role::Mcp, Role::Ui] {
        let (server, mut client) = pair(role).unwrap();
        let server = server
            .with_situation_provider(Arc::new(MustNotRun))
            .with_escalation_draft_provider(Arc::new(MustNotRun));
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
