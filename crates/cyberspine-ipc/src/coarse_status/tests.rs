use super::*;
use crate::{
    EscalationDraftCategory, EscalationDraftProvider, EscalationDraftReason,
    EscalationDurationBucket, Listener, Reads, Response, Role, VERSION, View,
    unix::test_support::pair,
};
use cyberspine_core::ContextSnapshot;
use cyberspine_mcp::{Provider, SensorStatus};
use serde_json::json;
use std::{
    cell::Cell,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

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
fn ui_status_preserves_heartbeat_buckets_and_uses_unknown_without_data() {
    struct Heartbeat(Option<PerceptionFreshness>);

    impl PerceptionHeartbeatProvider for Heartbeat {
        fn perception_freshness(&self) -> Option<PerceptionFreshness> {
            self.0
        }
    }

    use PerceptionFreshness::{Recent, Stale, Unknown};
    for (provider, expected) in [
        (None, Unknown),
        (Some(Heartbeat(None)), Unknown),
        (Some(Heartbeat(Some(Unknown))), Unknown),
        (Some(Heartbeat(Some(Recent))), Recent),
        (Some(Heartbeat(Some(Stale))), Stale),
    ] {
        let (mut server, client) = pair(Role::Ui).unwrap();
        if let Some(provider) = provider {
            server = server.with_perception_heartbeat_provider(Arc::new(provider));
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
            assert_eq!(
                client.ui_resident_status().unwrap().perception_freshness,
                expected,
            );
        });
    }
}

#[test]
fn failed_heartbeat_reads_use_unknown() {
    struct Panicking;

    impl PerceptionHeartbeatProvider for Panicking {
        fn perception_freshness(&self) -> Option<PerceptionFreshness> {
            panic!("test provider panicked");
        }
    }

    struct LateRecent;

    impl PerceptionHeartbeatProvider for LateRecent {
        fn perception_freshness(&self) -> Option<PerceptionFreshness> {
            Some(PerceptionFreshness::Recent)
        }
    }

    let timeout = Duration::from_millis(10);
    assert_eq!(
        read_perception_freshness(&Panicking, timeout, &Instant::now),
        PerceptionFreshness::Unknown,
    );

    let simulated_time = Cell::new(Instant::now());
    let now = || {
        let time = simulated_time.get();
        simulated_time.set(time + timeout);
        time
    };
    assert_eq!(
        read_perception_freshness(&LateRecent, timeout, &now),
        PerceptionFreshness::Unknown,
    );
}

struct DraftAbsence(Option<DraftAbsenceReason>);

impl DraftAbsenceReasonProvider for DraftAbsence {
    fn draft_absence_reason(&self) -> Option<DraftAbsenceReason> {
        self.0
    }
}

#[test]
fn ui_status_preserves_draft_absence_buckets_and_uses_unknown_without_data() {
    use DraftAbsenceReason::{Expired, NoDraft, Present, Unknown, Unreadable};
    for (provider, expected) in [
        (None, Unknown),
        (Some(DraftAbsence(None)), Unknown),
        (Some(DraftAbsence(Some(Unknown))), Unknown),
        (Some(DraftAbsence(Some(Present))), Present),
        (Some(DraftAbsence(Some(NoDraft))), NoDraft),
        (Some(DraftAbsence(Some(Expired))), Expired),
        (Some(DraftAbsence(Some(Unreadable))), Unreadable),
    ] {
        let (mut server, client) = pair(Role::Ui).unwrap();
        if let Some(provider) = provider {
            server = server.with_draft_absence_reason_provider(Arc::new(provider));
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
            assert_eq!(
                client.ui_resident_status().unwrap().draft_absence_reason,
                expected,
            );
        });
    }
}

#[test]
fn failed_draft_absence_reads_use_unknown() {
    struct Panicking;

    impl DraftAbsenceReasonProvider for Panicking {
        fn draft_absence_reason(&self) -> Option<DraftAbsenceReason> {
            panic!("test provider panicked");
        }
    }

    let timeout = Duration::from_millis(10);
    assert_eq!(
        read_draft_absence_reason(&Panicking, timeout, &Instant::now),
        DraftAbsenceReason::Unknown,
    );

    let simulated_time = Cell::new(Instant::now());
    let now = || {
        let time = simulated_time.get();
        simulated_time.set(time + timeout);
        time
    };
    assert_eq!(
        read_draft_absence_reason(
            &DraftAbsence(Some(DraftAbsenceReason::NoDraft)),
            timeout,
            &now
        ),
        DraftAbsenceReason::Unknown,
    );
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

struct DailyCounts(Option<DailyCountsBucket>);

impl DailyCountsProvider for DailyCounts {
    fn daily_counts(&self) -> Option<DailyCountsBucket> {
        self.0
    }
}

fn daily_counts_sample() -> DailyCountsBucket {
    DailyCountsBucket::Counts {
        rounds: DailyCount::from_capped_count(99).unwrap(),
        quiet: DailyCount::from_capped_count(0).unwrap(),
        escalated: DailyCount::from_capped_count(99).unwrap(),
    }
}

#[test]
fn ui_status_distinguishes_recorded_counts_no_data_and_unknown() {
    use DailyCountsBucket::{NoData, Unknown};
    let counts = daily_counts_sample();
    for (provider, expected) in [
        (None, Unknown {}),
        (Some(DailyCounts(None)), Unknown {}),
        (Some(DailyCounts(Some(Unknown {}))), Unknown {}),
        (Some(DailyCounts(Some(NoData {}))), NoData {}),
        (Some(DailyCounts(Some(counts))), counts),
    ] {
        let (mut server, client) = pair(Role::Ui).unwrap();
        if let Some(provider) = provider {
            server = server.with_daily_counts_provider(Arc::new(provider));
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
            assert_eq!(client.ui_resident_status().unwrap().daily_counts, expected);
        });
    }
}

#[test]
fn failed_daily_counts_reads_use_unknown() {
    struct Panicking;

    impl DailyCountsProvider for Panicking {
        fn daily_counts(&self) -> Option<DailyCountsBucket> {
            panic!("test provider panicked");
        }
    }

    let timeout = Duration::from_millis(10);
    assert_eq!(
        read_daily_counts(&Panicking, timeout, &Instant::now),
        DailyCountsBucket::Unknown {},
    );

    let simulated_time = Cell::new(Instant::now());
    let now = || {
        let time = simulated_time.get();
        simulated_time.set(time + timeout);
        time
    };
    assert_eq!(
        read_daily_counts(&DailyCounts(Some(daily_counts_sample())), timeout, &now),
        DailyCountsBucket::Unknown {},
    );
}

fn full_status_reply() -> serde_json::Value {
    json!({
        "version": VERSION,
        "result": { METHOD: {
            "state": "running",
            "pending_proposal_count_bucket": "two_or_more",
            "last_episode_kind": "action_result",
            "situation": "unjudged_unavailable_telemetry",
            "escalation_draft": {
                "category": "escalate",
                "reason": "offline_sustained",
                "duration": "one_minute_or_more",
            },
            "perception_freshness": "recent",
            "draft_absence_reason": "unreadable",
        }},
    })
}

#[test]
fn wire_daily_counts_preserves_independent_cap_flags_and_fits_status_frame() {
    let mut reply = full_status_reply();
    let decoded = serde_json::from_value::<Response>(reply.clone()).unwrap();
    let View::CoarseResidentStatus(status) = decoded.result else {
        panic!("expected coarse status");
    };
    assert_eq!(status.daily_counts, DailyCountsBucket::Unknown {});

    let counts = daily_counts_sample();
    let counts_json = json!({
        "status": "counts",
        "rounds": {"count": 99, "capped": true},
        "quiet": {"count": 0, "capped": false},
        "escalated": {"count": 99, "capped": true},
    });
    for (wire, expected) in [
        (json!({"status": "no_data"}), DailyCountsBucket::NoData {}),
        (counts_json, counts),
    ] {
        reply["result"][METHOD]["daily_counts"] = wire;
        let decoded = serde_json::from_value::<Response>(reply.clone()).unwrap();
        let View::CoarseResidentStatus(status) = &decoded.result else {
            panic!("expected coarse status");
        };
        assert_eq!(status.daily_counts, expected);
        assert_eq!(serde_json::to_value(&decoded).unwrap(), reply);
        assert!(serde_json::to_vec(&decoded).unwrap().len() <= MAX_RESPONSE);
    }

    let DailyCountsBucket::Counts { rounds, quiet, .. } = counts else {
        panic!("expected counts");
    };
    assert_eq!((rounds.count(), rounds.is_capped()), (99, true));
    assert_eq!((quiet.count(), quiet.is_capped()), (0, false));
}

#[test]
fn wire_daily_counts_rejects_invalid_counts_flags_and_extra_detail() {
    for invalid in [
        json!({"count": 100, "capped": true}),
        json!({"count": 99, "capped": false}),
        json!({"count": 98, "capped": true}),
        json!({"count": 98}),
        json!({"count": 98, "capped": false, "timestamp": 12}),
    ] {
        let mut counts = serde_json::to_value(daily_counts_sample()).unwrap();
        counts["rounds"] = invalid;
        assert!(serde_json::from_value::<DailyCountsBucket>(counts).is_err());
    }
    for invalid in [
        json!({"status": "no_data", "timestamp": 12}),
        json!({"status": "unknown", "content": "text"}),
        json!({"status": "counts", "rounds": {"count": 1, "capped": false}}),
    ] {
        assert!(serde_json::from_value::<DailyCountsBucket>(invalid).is_err());
    }
}

struct WeeklyCounts(Option<WeeklyCountsBucket>);

impl WeeklyCountsProvider for WeeklyCounts {
    fn weekly_counts(&self) -> Option<WeeklyCountsBucket> {
        self.0
    }
}

fn recorded_day(rounds: u8, quiet: u8, escalated: u8) -> WeeklyDayCounts {
    WeeklyDayCounts::Counts {
        rounds: DailyCount::from_capped_count(rounds).unwrap(),
        quiet: DailyCount::from_capped_count(quiet).unwrap(),
        escalated: DailyCount::from_capped_count(escalated).unwrap(),
    }
}

#[test]
fn ui_status_preserves_weekly_gaps_and_distinguishes_no_data_from_unknown() {
    use WeeklyCountsBucket::{NoData, Unknown};
    let mut days = [WeeklyDayCounts::NoData {}; 7];
    days[1] = recorded_day(0, 0, 0);
    let counts = WeeklyCountsBucket::from_days(days);
    for (provider, expected) in [
        (None, Unknown {}),
        (Some(WeeklyCounts(None)), Unknown {}),
        (
            Some(WeeklyCounts(Some(WeeklyCountsBucket::from_days(
                [WeeklyDayCounts::NoData {}; 7],
            )))),
            NoData {},
        ),
        (Some(WeeklyCounts(Some(counts))), counts),
    ] {
        let (mut server, client) = pair(Role::Ui).unwrap();
        if let Some(provider) = provider {
            server = server.with_weekly_counts_provider(Arc::new(provider));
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
            assert_eq!(status.weekly_counts, expected);
            if let WeeklyCountsBucket::Counts(week) = status.weekly_counts {
                assert_eq!(week.days(), &days);
                assert_eq!(week.recorded_days(), 1);
                for total in [week.rounds(), week.quiet(), week.escalated()] {
                    assert_eq!((total.count(), total.is_capped()), (0, false));
                }
            }
        });
    }
}

#[test]
fn panicking_and_late_weekly_counts_reads_use_unknown() {
    struct Panicking;

    impl WeeklyCountsProvider for Panicking {
        fn weekly_counts(&self) -> Option<WeeklyCountsBucket> {
            panic!("test provider panicked");
        }
    }

    let timeout = Duration::from_millis(10);
    assert_eq!(
        read_weekly_counts(&Panicking, timeout, &Instant::now),
        WeeklyCountsBucket::Unknown {},
    );
    let simulated_time = Cell::new(Instant::now());
    let now = || {
        let time = simulated_time.get();
        simulated_time.set(time + timeout);
        time
    };
    let counts = WeeklyCountsBucket::from_days([recorded_day(0, 0, 0); 7]);
    assert_eq!(
        read_weekly_counts(&WeeklyCounts(Some(counts)), timeout, &now),
        WeeklyCountsBucket::Unknown {},
    );
}

#[test]
fn weekly_counts_wire_is_backward_readable_and_fits_the_status_frame() {
    let mut reply = full_status_reply();
    let decoded = serde_json::from_value::<Response>(reply.clone()).unwrap();
    let View::CoarseResidentStatus(status) = &decoded.result else {
        panic!("expected coarse status");
    };
    assert_eq!(status.weekly_counts, WeeklyCountsBucket::Unknown {});
    assert_eq!(serde_json::to_value(&decoded).unwrap(), reply);

    // Two-digit, uncapped counts have the longest wire representation.
    reply["result"][METHOD]["daily_counts"] = serde_json::to_value(DailyCountsBucket::Counts {
        rounds: DailyCount::from_capped_count(98).unwrap(),
        quiet: DailyCount::from_capped_count(98).unwrap(),
        escalated: DailyCount::from_capped_count(98).unwrap(),
    })
    .unwrap();
    let counts = WeeklyCountsBucket::from_days([recorded_day(98, 98, 98); 7]);
    reply["result"][METHOD]["weekly_counts"] = serde_json::to_value(counts).unwrap();
    let decoded = serde_json::from_value::<Response>(reply.clone()).unwrap();
    let View::CoarseResidentStatus(status) = &decoded.result else {
        panic!("expected coarse status");
    };
    assert_eq!(status.weekly_counts, counts);
    assert_eq!(serde_json::to_value(&decoded).unwrap(), reply);
    assert_eq!(reply["result"][METHOD]["weekly_counts"]["recorded_days"], 7);
    let mut frame = Vec::new();
    assert!(crate::write_frame(&mut frame, &decoded, 512 + 160).is_err());
    crate::write_frame(&mut frame, &decoded, MAX_RESPONSE).unwrap();
}

#[test]
fn weekly_counts_cap_independently_and_reject_invalid_or_sensitive_fields() {
    let mut days = [WeeklyDayCounts::NoData {}; 7];
    days[0] = recorded_day(50, 0, 99);
    days[6] = recorded_day(49, 98, 1);
    let counts = WeeklyCountsBucket::from_days(days);
    let wire = serde_json::to_value(counts).unwrap();
    assert_eq!(wire["recorded_days"], 2);
    assert_eq!(wire["rounds"], json!({"count": 99, "capped": true}));
    assert_eq!(wire["quiet"], json!({"count": 98, "capped": false}));
    assert_eq!(wire["escalated"], json!({"count": 99, "capped": true}));
    assert_eq!(wire["days"][1], json!({"status": "no_data"}));
    assert_eq!(wire["days"][0]["escalated"], wire["escalated"]);
    for invalid in [
        json!({"recorded_days": 0}),
        json!({"recorded_days": 8}),
        json!({"recorded_days": 3}),
        json!({"days": []}),
        json!({"rounds": {"count": 98, "capped": false}}),
        json!({"timestamp": 123}),
    ] {
        let mut modified = wire.clone();
        modified
            .as_object_mut()
            .unwrap()
            .extend(invalid.as_object().unwrap().clone());
        assert!(serde_json::from_value::<WeeklyCountsBucket>(modified).is_err());
    }
    for invalid_day in [
        json!({"status": "unknown"}),
        json!({"status": "no_data", "content": "text"}),
        json!({"status": "counts", "rounds": {"count": 100, "capped": true}, "quiet": wire["quiet"], "escalated": wire["escalated"]}),
        json!({"status": "counts", "rounds": {"count": 99, "capped": false}, "quiet": wire["quiet"], "escalated": wire["escalated"]}),
    ] {
        let mut modified = wire.clone();
        modified["days"][1] = invalid_day;
        assert!(serde_json::from_value::<WeeklyCountsBucket>(modified).is_err());
    }
}

#[test]
fn mcp_and_wrong_ui_tokens_cannot_read_ui_status_providers() {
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

    #[derive(Default)]
    struct HeartbeatSpy(AtomicBool);

    impl PerceptionHeartbeatProvider for HeartbeatSpy {
        fn perception_freshness(&self) -> Option<PerceptionFreshness> {
            self.0.store(true, Ordering::Relaxed);
            Some(PerceptionFreshness::Recent)
        }
    }

    #[derive(Default)]
    struct DraftAbsenceSpy(AtomicBool);

    impl DraftAbsenceReasonProvider for DraftAbsenceSpy {
        fn draft_absence_reason(&self) -> Option<DraftAbsenceReason> {
            self.0.store(true, Ordering::Relaxed);
            Some(DraftAbsenceReason::NoDraft)
        }
    }

    #[derive(Default)]
    struct DailyCountsSpy(AtomicBool);

    impl DailyCountsProvider for DailyCountsSpy {
        fn daily_counts(&self) -> Option<DailyCountsBucket> {
            self.0.store(true, Ordering::Relaxed);
            Some(DailyCountsBucket::NoData {})
        }
    }

    #[derive(Default)]
    struct WeeklyCountsSpy(AtomicBool);

    impl WeeklyCountsProvider for WeeklyCountsSpy {
        fn weekly_counts(&self) -> Option<WeeklyCountsBucket> {
            self.0.store(true, Ordering::Relaxed);
            Some(WeeklyCountsBucket::NoData {})
        }
    }

    for role in [Role::Mcp, Role::Ui] {
        let (server, mut client) = pair(role).unwrap();
        let heartbeat = Arc::new(HeartbeatSpy::default());
        let draft_absence = Arc::new(DraftAbsenceSpy::default());
        let daily_counts = Arc::new(DailyCountsSpy::default());
        let weekly_counts = Arc::new(WeeklyCountsSpy::default());
        let server = server
            .with_situation_provider(Arc::new(MustNotRun))
            .with_escalation_draft_provider(Arc::new(MustNotRun))
            .with_perception_heartbeat_provider(heartbeat.clone())
            .with_draft_absence_reason_provider(draft_absence.clone())
            .with_daily_counts_provider(daily_counts.clone())
            .with_weekly_counts_provider(weekly_counts.clone());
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
        assert!(!heartbeat.0.load(Ordering::Relaxed));
        assert!(!draft_absence.0.load(Ordering::Relaxed));
        assert!(!daily_counts.0.load(Ordering::Relaxed));
        assert!(!weekly_counts.0.load(Ordering::Relaxed));
    }
}
