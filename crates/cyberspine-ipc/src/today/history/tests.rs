use super::*;
use crate::today::ActivitySegment;

#[test]
fn history_query_checks_day_scope_filter_cursor_and_limits() {
    let query = |fields: &str| {
        serde_json::from_str::<HistoryQuery>(&format!(r#"{{"view":"page",{fields}}}"#))
            .is_ok_and(|query| query.valid())
    };
    assert!(query(
        r#""day_start_ms":57600000,"limit":200,"offset":0,"app":"编辑器.exe""#
    ));
    for fields in [
        r#""day_start_ms":0,"limit":1,"offset":0"#,
        r#""day_start_ms":57600000,"limit":0,"offset":0"#,
        r#""day_start_ms":57600000,"limit":201,"offset":0"#,
        r#""day_start_ms":57600000,"limit":1,"offset":1"#,
        r#""day_start_ms":57600000,"limit":1,"offset":0,"app":"C:\\Editor.exe""#,
        r#""day_start_ms":57600000,"limit":1,"offset":0,"scope":"locked","app":"Editor.exe""#,
        r#""day_start_ms":57600000,"limit":1,"offset":0,"snapshot":{"as_of_ms":0,"revision":"1111111111111111"}"#,
        r#""day_start_ms":57600000,"limit":1,"offset":0,"snapshot":{"as_of_ms":57600000,"revision":"invalid"}"#,
        r#""day_start_ms":57600000,"limit":1,"offset":0,"title":"private""#,
    ] {
        assert!(!query(fields), "{fields}");
    }
}

#[test]
fn maximum_history_responses_fit_their_frame_and_dll_caps() {
    let bounds = HistoryBounds {
        day_start_ms: i64::MIN,
        retained_from_day_start_ms: i64::MIN,
    };
    let snapshot = || HistorySnapshot {
        as_of_ms: i64::MIN,
        revision: "f".repeat(16),
    };
    let worst_name = "a".repeat(128);
    let page = HistoryReply::Page {
        bounds,
        snapshot: snapshot(),
        segments: (0..MAX_PAGE_SIZE)
            .map(|_| ActivitySegment {
                app: Some(worst_name.clone()),
                start_ms: i64::MIN,
                duration_ms: u64::MAX,
            })
            .collect(),
        offset: 47_000,
        total: 48_000,
        has_more: true,
    };
    let summary = HistoryReply::Summary {
        bounds,
        snapshot: snapshot(),
        recorded_segments: 48_000,
        active_ms: u64::MAX,
        locked_ms: u64::MAX,
        unassigned_ms: u64::MAX,
        longest_active_ms: Some(u64::MAX),
        apps: (0..MAX_SUMMARY_APPS)
            .map(|_| AppTotal {
                app: worst_name.clone(),
                duration_ms: u64::MAX,
            })
            .collect(),
        more_apps: true,
    };
    for (data, cap) in [(page, MAX_PAGE_REPLY), (summary, MAX_SUMMARY_REPLY)] {
        let dll_bytes = serde_json::to_vec(&data).unwrap().len();
        let envelope = crate::Response {
            version: VERSION,
            result: View::ActivityHistory(data),
        };
        let ipc_bytes = serde_json::to_vec(&envelope).unwrap().len();
        println!("history cap {cap}: DLL {dll_bytes} bytes, IPC JSON {ipc_bytes} bytes");
        assert!(dll_bytes < cap && ipc_bytes < cap);
    }
}

#[cfg(unix)]
#[test]
fn only_authenticated_ui_requests_reach_the_history_provider() {
    use crate::today::{TodayActivity, TodayActivityProvider};
    use crate::unix::test_support::pair;
    use cyberspine_agent::Agent;
    use cyberspine_store::Store;
    use std::{
        sync::{
            Arc,
            atomic::{AtomicUsize, Ordering},
        },
        time::Duration,
    };

    const DAY: i64 = 57_600_000;

    #[derive(Default)]
    struct History(AtomicUsize);
    impl TodayActivityProvider for History {
        fn today_activity(&self) -> Option<TodayActivity> {
            None
        }
        fn activity_history(&self, _: &HistoryQuery) -> Option<HistoryReply> {
            self.0.fetch_add(1, Ordering::Relaxed);
            Some(HistoryReply::NoRecords {
                bounds: HistoryBounds {
                    day_start_ms: DAY,
                    retained_from_day_start_ms: DAY,
                },
            })
        }
    }

    let agent = Agent::new(Store::open_in_memory().unwrap(), Duration::ZERO).unwrap();
    let reads = agent.provider();
    let provider = Arc::new(History::default());
    for (role, token_override, limit, accepted) in [
        (Role::Ui, None, 1, true),
        (Role::Ui, Some([9; 32]), 1, false),
        (Role::Ui, None, 201, false),
        (Role::Mcp, None, 1, false),
    ] {
        let (server, client) = pair(role).unwrap();
        let server = server.with_today_activity_provider(provider.clone());
        std::thread::scope(|scope| {
            scope.spawn(|| server.serve_one(&reads).unwrap());
            let frame = HistoryFrame {
                version: VERSION,
                token: token_override.unwrap_or(client.token),
                method: HistoryMethod::ActivityHistory,
                history: HistoryQuery::Page {
                    day_start_ms: DAY,
                    app: None,
                    scope: HistoryScope::Recorded,
                    offset: 0,
                    limit,
                    snapshot: None,
                },
            };
            let result = client.exchange(frame, client.timeout, MAX_PAGE_REPLY);
            assert_eq!(
                result.is_ok_and(|view| matches!(
                    view,
                    View::ActivityHistory(HistoryReply::NoRecords { .. })
                )),
                accepted
            );
        });
    }
    assert_eq!(provider.0.load(Ordering::Relaxed), 1);
}
