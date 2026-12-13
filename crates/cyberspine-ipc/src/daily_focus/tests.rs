use super::*;
use crate::{Response, VERSION, unix::test_support::pair};
use cyberspine_agent::Agent;
use cyberspine_store::Store;
use serde_json::json;
use std::{sync::Arc, time::Duration};

const SUMMARY: DailyFocusSummary = DailyFocusSummary::Summarized {
    total_focus: Some(DurationBucket::ThirtyMinutesOrMore),
    longest_stretch: Some(DurationBucket::FiveToThirtyMinutes),
    interruptions: InterruptionBucket::Few,
    has_unknown_gaps: true,
};

const GAP_ONLY: DailyFocusSummary = DailyFocusSummary::Summarized {
    total_focus: None,
    longest_stretch: None,
    interruptions: InterruptionBucket::None,
    has_unknown_gaps: true,
};

struct Focus(Option<DailyFocusSummary>);

impl DailyFocusProvider for Focus {
    fn daily_focus(&self) -> Option<DailyFocusSummary> {
        self.0
    }
}

#[test]
fn ui_reads_summary_no_data_and_unavailable() {
    let agent = Agent::new(Store::open_in_memory().unwrap(), Duration::ZERO).unwrap();
    let reads = agent.provider();
    for (provider, expected) in [
        (Some(Focus(Some(SUMMARY))), Some(SUMMARY)),
        (Some(Focus(Some(GAP_ONLY))), Some(GAP_ONLY)),
        (
            Some(Focus(Some(DailyFocusSummary::NoData))),
            Some(DailyFocusSummary::NoData),
        ),
        (Some(Focus(None)), None),
        (None, None),
    ] {
        let (mut server, client) = pair(Role::Ui).unwrap();
        if let Some(provider) = provider {
            server = server.with_daily_focus_provider(Arc::new(provider));
        }
        std::thread::scope(|scope| {
            scope.spawn(|| server.serve_one(&reads).unwrap());
            assert_eq!(client.daily_focus(), expected);
        });
    }
}

#[test]
fn mcp_and_wrong_ui_tokens_are_rejected_before_calling_the_provider() {
    struct MustNotRun;
    impl DailyFocusProvider for MustNotRun {
        fn daily_focus(&self) -> Option<DailyFocusSummary> {
            panic!("unauthorized request reached the provider");
        }
    }

    let agent = Agent::new(Store::open_in_memory().unwrap(), Duration::ZERO).unwrap();
    let reads = agent.provider();
    for role in [Role::Mcp, Role::Ui] {
        let (server, mut client) = pair(role).unwrap();
        let server = server.with_daily_focus_provider(Arc::new(MustNotRun));
        client.token = [1; 32]; // Valid MCP token, invalid Ui token.
        std::thread::scope(|scope| {
            scope.spawn(|| server.serve_one(&reads).unwrap());
            // Bypass the public role guard so the server must reject the read.
            assert!(client.request(DAILY_FOCUS_METHOD).is_none());
        });
    }
}

#[test]
fn wire_summary_contains_only_coarse_buckets_and_requires_explicit_credit() {
    let reply = Response {
        version: VERSION,
        result: View::DailyFocus(SUMMARY),
    };
    let mut expected = json!({
        "version": VERSION,
        "result": {
            "daily_focus": {
                "status": "summarized",
                "total_focus": "thirty_minutes_or_more",
                "longest_stretch": "five_to_thirty_minutes",
                "interruptions": "few",
                "has_unknown_gaps": true
            }
        }
    });
    assert_eq!(serde_json::to_value(reply).unwrap(), expected);

    expected["result"]["daily_focus"]["title"] = json!("extra");
    assert!(serde_json::from_value::<Response>(expected.clone()).is_err());
    let fields = expected["result"]["daily_focus"].as_object_mut().unwrap();
    fields.remove("title");
    fields.remove("total_focus");
    assert!(serde_json::from_value::<Response>(expected).is_err());
    assert!(
        serde_json::from_value::<Response>(json!({
            "version": VERSION,
            "result": {"daily_focus": {"status": "no_data", "title": "extra"}}
        }))
        .is_err()
    );
}

#[test]
fn adapter_preserves_buckets_and_reports_no_data_and_gaps() {
    use cyberspine_ui::daily_focus::daily_focus_sentence;

    assert_eq!(
        daily_focus_input(DailyFocusSummary::NoData),
        DailyFocusInput::NoData,
    );
    assert_eq!(
        daily_focus_sentence(daily_focus_input(SUMMARY)),
        "今天的累计专注时间至少有30分钟，最长的一段连续专注时间至少有5分钟，记录到1至3次中断，但记录覆盖不完整。",
    );
    assert_eq!(
        daily_focus_input(DailyFocusSummary::Summarized {
            total_focus: Some(DurationBucket::OneToFiveMinutes),
            longest_stretch: Some(DurationBucket::UnderMinute),
            interruptions: InterruptionBucket::Many,
            has_unknown_gaps: false,
        }),
        DailyFocusInput::Summarized {
            total_focus: Some(FocusDurationBucket::OneToFiveMinutes),
            longest_stretch: Some(FocusDurationBucket::UnderMinute),
            interruptions: FocusInterruptionBucket::Many,
            has_unknown_gaps: false,
        },
    );
    assert_eq!(
        daily_focus_input(GAP_ONLY),
        DailyFocusInput::Summarized {
            total_focus: None,
            longest_stretch: None,
            interruptions: FocusInterruptionBucket::None,
            has_unknown_gaps: true,
        },
    );
}
