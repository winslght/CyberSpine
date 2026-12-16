use super::*;
use crate::{Judgement, Snapshot, overview::OverviewCards};
use cyberspine_ipc::{
    JudgementOutcome, JudgementRound, LocalVerdict, PendingProposalCountBucket, ResidentState,
    UiResidentStatus,
};

#[test]
fn v2_keeps_v1_fields_and_adds_lossless_judgement_ids() {
    let with_cards = |version| {
        let mut snapshot = Snapshot::disconnected(version);
        snapshot.overview_cards = Some(OverviewCards::from(UiResidentStatus {
            control: None,
            state: ResidentState::Running,
            pending_proposal_count_bucket: PendingProposalCountBucket::Zero,
            last_episode_kind: None,
            situation: None,
            escalation_draft: None,
            perception_freshness: Default::default(),
            draft_absence_reason: Default::default(),
            daily_counts: Default::default(),
            weekly_counts: Default::default(),
        }));
        serde_json::to_value(snapshot).unwrap()
    };
    let v1 = with_cards(1);
    let mut v2 = with_cards(2);
    assert_eq!(v2["version"], 2);
    v2["version"] = 1.into();
    assert_eq!(v1, v2);
    for card in ["situation", "draft", "weekly"] {
        assert!(v2["overview_cards"][card]["text"].is_string(), "{card}");
    }
    assert!(v2["overview_cards"]["days"].is_array());
    let round = JudgementRound {
        id: u128::MAX,
        at_ms: 4,
        local: LocalVerdict::NotRun,
        top_called: Some(false),
        outcome: JudgementOutcome::ContextBlocked,
        observations: None,
        block: None,
        decision_outcome: None,
    };
    let old = serde_json::to_value(Judgement::from_round(round.clone(), 1)).unwrap();
    assert!(old.get("id").is_none());
    let row = serde_json::to_value(Judgement::from_round(round, 2)).unwrap();
    assert_eq!(row["id"], u128::MAX.to_string());
}

#[test]
fn malformed_requests_and_short_buffers_do_not_write() {
    let mut byte = 42;
    let request = br#"{"view":"page","day_start_ms":57600000,"offset":0,"limit":201}"#;
    unsafe {
        assert_eq!(
            cyberspine_history_v1(request.as_ptr(), request.len() as u32, &mut byte, 1),
            -1
        );
        assert_eq!(cyberspine_history_v1(std::ptr::null(), 1, &mut byte, 1), -1);
        assert_eq!(
            write_json_bounded(&mut byte, 1, 1024, || Ok("too long")),
            -1
        );
    }
    assert_eq!(byte, 42);
}
