#[path = "../src/judgement.rs"]
mod judgement;

use cyberspine_ipc::{JudgementOutcome, JudgementRound};
use judgement::Judgement;
use serde_json::{Value, json};

#[test]
fn judgement_projection_keeps_the_wire_outcome_for_every_snapshot_version() {
    let outcomes = [
        "interrupted",
        "context_blocked",
        "not_configured",
        "timed_out",
        "offline",
        "provider_unavailable",
        "invalid_advice",
        "quiet",
        "no_action_advised",
        "review_advised",
        "card_pending",
        "card_unavailable",
        "superseded",
    ];
    for outcome in outcomes {
        let payload = json!({
            "id": "340282366920938463463374607431768211455",
            "at_ms": 1797379200000_i64,
            "local": "escalate",
            "top_called": true,
            "observations": { "app": "Editor", "wifi_connected": false, "on_battery": true },
            "outcome": outcome
        });
        let round: JudgementRound = serde_json::from_value(payload.clone()).unwrap();
        for version in 1..=3 {
            let serialized =
                serde_json::to_string(&Judgement::from_round(round.clone(), version)).unwrap();
            let projected: Value = serde_json::from_str(&serialized).unwrap();
            assert_eq!(projected["outcome"], outcome);
            assert_eq!(
                serde_json::from_value::<JudgementOutcome>(projected["outcome"].clone()).unwrap(),
                round.outcome
            );
            assert_eq!(projected["at_ms"], payload["at_ms"]);
            assert_eq!(
                projected["observed"],
                "前台：Editor，Wi-Fi 未连接，电池供电"
            );
            assert_eq!(projected["assessment"], round.assessment_text());
            assert_eq!(projected["suggestion"], json!(round.suggestion_text()));
            assert_eq!(
                projected["evidence"],
                json!({"local": "escalate", "top_called": true, "observation_coverage": "complete"})
            );
            if version == 1 {
                assert!(projected.get("id").is_none());
            } else {
                assert_eq!(projected["id"], payload["id"]);
            }
        }
    }
}

#[test]
fn judgement_projection_preserves_quiet_hours_and_accepts_older_rounds() {
    let old = json!({
        "id": "42", "at_ms": 0, "local": "not_run", "top_called": false,
        "outcome": "context_blocked"
    });
    let round: JudgementRound = serde_json::from_value(old.clone()).unwrap();
    let projected = serde_json::to_value(Judgement::from_round(round, 3)).unwrap();
    assert!(projected.get("block").is_none());
    assert_eq!(projected["observed"], "只记下了应用切换");
    assert_eq!(
        projected["evidence"],
        json!({"local": "not_run", "top_called": false, "observation_coverage": "none"})
    );

    let mut blocked = old;
    blocked["block"] = json!("quiet_hours");
    let round: JudgementRound = serde_json::from_value(blocked).unwrap();
    let projected = serde_json::to_value(Judgement::from_round(round, 3)).unwrap();
    assert_eq!(projected["outcome"], "context_blocked");
    assert_eq!(projected["block"], "quiet_hours");
    assert!(projected["assessment"].as_str().unwrap().contains("免打扰"));
}

#[test]
fn judgement_history_preserves_available_empty_and_missing_states() {
    use cyberspine_ipc::JUDGEMENT_HISTORY_LIMIT;
    use judgement::History;

    assert_eq!(
        serde_json::to_value(History::available(vec![])).unwrap(),
        json!({"status": "available", "limit": JUDGEMENT_HISTORY_LIMIT, "rounds": []})
    );
    assert_eq!(
        serde_json::to_value(History::Unavailable).unwrap(),
        json!({"status": "unavailable"})
    );
    assert_eq!(
        serde_json::to_value(History::Disconnected).unwrap(),
        json!({"status": "disconnected"})
    );
}

#[test]
fn judgement_history_keeps_missing_call_state_and_pre_cancellation_advice() {
    use judgement::History;

    let pending = serde_json::from_value(json!({
        "id": "1", "at_ms": 0, "local": "pending", "top_called": null,
        "outcome": "interrupted", "observations": {}
    }))
    .unwrap();
    let cancelled = serde_json::from_value(json!({
        "id": "2", "at_ms": 0, "local": "escalate", "top_called": true,
        "outcome": "superseded", "decision_outcome": "review_advised",
        "observations": {"wifi_connected": false}
    }))
    .unwrap();
    let available = serde_json::to_value(History::available(vec![pending, cancelled])).unwrap();

    assert_eq!(
        available["rounds"][0]["evidence"],
        json!({
            "local": "pending", "top_called": null, "observation_coverage": "none"
        })
    );
    assert_eq!(available["rounds"][1]["outcome"], "superseded");
    assert_eq!(available["rounds"][1]["observed"], "Wi-Fi 未连接");
    assert_eq!(
        available["rounds"][1]["evidence"],
        json!({
            "local": "escalate", "top_called": true, "observation_coverage": "partial",
            "decision_outcome": "review_advised"
        })
    );
}
