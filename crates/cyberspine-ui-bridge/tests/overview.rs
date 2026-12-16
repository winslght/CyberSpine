#[path = "../src/overview.rs"]
mod overview;

use cyberspine_ipc::today::{
    LiveSensors, OverviewActivity, PerceptionPlugin, PluginState, SensorSwitches,
};
use cyberspine_ipc::{
    ControlState, DailyCount, DraftAbsenceReason, EscalationDraftCategory, EscalationDraftReason,
    EscalationDraftSummary, EscalationDurationBucket, PendingProposalCountBucket,
    PerceptionFreshness, ResidentState, SituationStatus, SituationView, UiResidentStatus,
    WeeklyCountsBucket, WeeklyDayCounts,
};
use cyberspine_ui::weekly_focus::{
    FocusCountBucket, RecordedDays, WeeklyFocusCountsInput, weekly_focus_counts_line,
};
use overview::{Live, OverviewCards};
use serde_json::{Value, json};

fn snapshot_cards(status: UiResidentStatus) -> Value {
    serde_json::to_value(OverviewCards::from(status)).unwrap()
}

fn status() -> UiResidentStatus {
    UiResidentStatus {
        control: None,
        state: ResidentState::Running,
        pending_proposal_count_bucket: PendingProposalCountBucket::Zero,
        last_episode_kind: None,
        situation: None,
        escalation_draft: None,
        perception_freshness: PerceptionFreshness::Recent,
        draft_absence_reason: DraftAbsenceReason::Unknown,
        daily_counts: Default::default(),
        weekly_counts: Default::default(),
    }
}

#[test]
fn paused_projection_keeps_host_switches_without_live_readings() {
    let mut snapshot = OverviewActivity {
        recording: ControlState::Paused,
        foreground_enabled: true,
        plugins: Some(vec![PerceptionPlugin {
            id: "foreground-perception".into(),
            name: "前台应用".into(),
            description: "记录当前使用的应用".into(),
            icon: "apps".into(),
            version: "0.0.1.1".into(),
            category: "perception".into(),
            state: PluginState::InstalledEnabled,
        }]),
        sensor_switches: Some(SensorSwitches {
            idle: Some(false),
            wifi: None,
            power: Some(true),
        }),
        fresh_for_ms: None,
        sensors: None,
        foreground: None,
        distribution: None,
        changes: vec![],
    };
    let read = |snapshot: &OverviewActivity| {
        serde_json::to_value(Live::from_activity(snapshot, true)).unwrap()
    };
    let paused = read(&snapshot);
    assert_eq!(paused["recording"], "paused");
    assert_eq!(paused["plugins"][0]["state"], "installed_enabled");
    assert_eq!(
        paused["sensor_switches"],
        json!({"idle": false, "wifi": null, "power": true})
    );
    assert_eq!(paused["sensors"], Value::Null);
    assert_eq!(paused["foreground"], Value::Null);

    snapshot.plugins = None;
    snapshot.sensor_switches = None;
    let unreadable = read(&snapshot);
    assert!(unreadable.get("plugins").is_none());
    assert!(unreadable.get("sensor_switches").is_none());
}

#[test]
fn live_json_preserves_switches_unknown_and_negative_observations_within_budget() {
    let mut live = Live {
        recording: ControlState::Running,
        enabled: true,
        foreground: None,
        sensors: None,
        plugins: None,
        sensor_switches: None,
        fresh_for_ms: None,
    };
    let without_field = r#"{"recording":"running","enabled":true,"foreground":null}"#;
    assert_eq!(serde_json::to_string(&live).unwrap(), without_field);
    live.sensors = Some(None);
    assert_eq!(
        serde_json::to_string(&live).unwrap(),
        r#"{"recording":"running","enabled":true,"foreground":null,"sensors":null}"#
    );
    for wifi_connected in [None, Some(false), Some(true)] {
        live.sensors = Some(Some(LiveSensors {
            idle_enabled: false,
            wifi_enabled: true,
            wifi_connected,
            power_enabled: false,
            power_on_battery: None,
            screen_enabled: Some(false),
            observed_ms: Some(i64::MIN),
        }));
        let bytes = serde_json::to_vec(&live).unwrap();
        assert!(bytes.len() - without_field.len() <= 157);
        let json: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(json["sensors"]["wifi_connected"], json!(wifi_connected));
        assert_eq!(json["sensors"]["screen_enabled"], false);
        assert_eq!(json["sensors"]["power_enabled"], false);
        assert_eq!(json["sensors"]["observed_ms"], i64::MIN);
    }
    let sensors = live.sensors.as_mut().unwrap().as_mut().unwrap();
    sensors.wifi_enabled = false;
    sensors.wifi_connected = Some(false);
    assert_eq!(
        serde_json::to_vec(&live).unwrap().len() - without_field.len(),
        157
    );
    for on_battery in [false, true] {
        let sensors = live.sensors.as_mut().unwrap().as_mut().unwrap();
        sensors.power_enabled = true;
        sensors.power_on_battery = Some(on_battery);
        let json = serde_json::to_value(&live).unwrap();
        assert_eq!(json["sensors"]["power_on_battery"], on_battery);
    }
}

#[test]
fn situation_uses_shared_sentences_for_current_stale_and_unavailable_reads() {
    let situation = SituationStatus::WatchAlreadyEscalated;
    let cards = snapshot_cards(UiResidentStatus {
        situation: Some(situation),
        ..status()
    });
    assert_eq!(
        cards["situation"],
        json!({
            "text": SituationView::Current(situation).sentence(),
            "stale_text": SituationView::Stale.sentence(),
        })
    );
    let cards = snapshot_cards(UiResidentStatus {
        situation: Some(situation),
        perception_freshness: PerceptionFreshness::Stale,
        ..status()
    });
    assert_eq!(
        cards["situation"]["text"],
        SituationView::StalePerception.sentence()
    );
    let cards = snapshot_cards(status());
    assert_eq!(
        cards["situation"]["text"],
        SituationView::Unavailable.sentence()
    );
    assert!(cards["situation"]["stale_text"].is_null());
}

#[test]
fn draft_summary_follows_the_shared_availability_and_expiry_rules() {
    let draft = EscalationDraftSummary {
        category: EscalationDraftCategory::Escalate,
        reason: EscalationDraftReason::OfflineSustained,
        duration: EscalationDurationBucket::UnderOneMinute,
    };
    let cards = snapshot_cards(UiResidentStatus {
        escalation_draft: Some(draft),
        draft_absence_reason: DraftAbsenceReason::Present,
        ..status()
    });
    assert_eq!(
        cards["draft"],
        json!({
            "text": "网络已断开一段时间，已准备一份情况说明。",
            "stale_text": "暂无数据",
        })
    );
    for (reason, summary, text) in [
        (DraftAbsenceReason::NoDraft, Some(draft), "暂无"),
        (DraftAbsenceReason::Expired, Some(draft), "暂无当前说明"),
        (DraftAbsenceReason::Present, None, "已准备好，摘要暂不可用"),
        (DraftAbsenceReason::Unreadable, None, "暂时读不到"),
        (DraftAbsenceReason::Unknown, None, "状态暂不可用"),
    ] {
        let cards = snapshot_cards(UiResidentStatus {
            escalation_draft: summary,
            draft_absence_reason: reason,
            ..status()
        });
        assert_eq!(cards["draft"]["text"], text);
    }
}

#[test]
fn week_preserves_caps_and_coverage_and_only_shows_breakdown_for_records() {
    for (bucket, input) in [
        (
            WeeklyCountsBucket::default(),
            WeeklyFocusCountsInput::Unknown,
        ),
        (
            WeeklyCountsBucket::NoData {},
            WeeklyFocusCountsInput::NoData,
        ),
    ] {
        let cards = snapshot_cards(UiResidentStatus {
            weekly_counts: bucket,
            ..status()
        });
        assert_eq!(
            cards["weekly"]["text"],
            weekly_focus_counts_line(input).text
        );
        assert_eq!(cards["days"], json!([]));
        assert_eq!(
            cards["weekly"]["stale_text"].is_null(),
            input == WeeklyFocusCountsInput::Unknown
        );
    }
    let day = |rounds, quiet, escalated| WeeklyDayCounts::Counts {
        rounds: DailyCount::from_capped_count(rounds).unwrap(),
        quiet: DailyCount::from_capped_count(quiet).unwrap(),
        escalated: DailyCount::from_capped_count(escalated).unwrap(),
    };
    let mut days = [WeeklyDayCounts::NoData {}; 7];
    days[1] = day(99, 98, 1);
    days[6] = day(2, 0, 2);
    let cards = snapshot_cards(UiResidentStatus {
        weekly_counts: WeeklyCountsBucket::from_days(days),
        ..status()
    });
    let count = |count| FocusCountBucket::from_capped_count(count).unwrap();
    let shared = weekly_focus_counts_line(WeeklyFocusCountsInput::Recorded {
        days: RecordedDays::new(2).unwrap(),
        sensed: count(99),
        quiet: count(98),
        escalated: count(3),
    });
    assert_eq!(cards["weekly"]["text"], shared.text);
    assert_eq!(cards["weekly"]["stale_text"], "暂未读到近七日计数。");
    assert_eq!(cards["days"].as_array().unwrap().len(), 7);
    assert_eq!(
        cards["days"][0],
        "今天判断2轮、不用打扰0次、需要再判断2次。"
    );
    assert_eq!(cards["days"][1], "昨天暂无记录。");
    assert_eq!(
        cards["days"][5],
        "5 天前判断99+轮、不用打扰98次、需要再判断1次。"
    );
}
