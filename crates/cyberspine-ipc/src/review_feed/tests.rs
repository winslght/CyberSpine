use super::*;
use crate::{MAX_REQUEST, Response, VERSION, read_frame, unix::test_support::pair, write_frame};
use cyberspine_agent::Agent;
use cyberspine_store::Store;
use serde_json::{Value, json};
use std::{
    io::Write,
    sync::Arc,
    time::{Duration, Instant},
};

struct Feed(Option<Vec<PendingReviewItem>>);

impl ReviewFeedProvider for Feed {
    fn pending_reviews(&self) -> Option<Vec<PendingReviewItem>> {
        self.0.clone()
    }
}

const ITEM: PendingReviewItem = PendingReviewItem {
    details: None,
    proposal_id: u128::MAX,
    action_kind: DismissalActionKind::OpenWorkspace,
    expiry_bucket: ReviewExpiryBucket::OneMinuteOrLess,
    approve_enabled: false,
    target_label: None,
    trial: None,
};

fn read_feed(provider: Option<Feed>) -> Option<Vec<PendingReviewItem>> {
    let (mut server, client) = pair(Role::Ui).unwrap();
    if let Some(provider) = provider {
        server = server.with_review_feed_provider(Arc::new(provider));
    }
    let agent = Agent::new(Store::open_in_memory().unwrap(), Duration::ZERO).unwrap();
    let reads = agent.provider();
    std::thread::scope(|scope| {
        scope.spawn(|| server.serve_one(&reads).unwrap());
        client.pending_reviews()
    })
}

#[test]
fn authenticated_ui_reads_the_full_bounded_feed() {
    let items: Vec<_> = (0..MAX_PENDING_REVIEW_ITEMS)
        .map(|offset| PendingReviewItem {
            proposal_id: u128::MAX - offset as u128,
            approve_enabled: true,
            ..ITEM
        })
        .collect();
    assert_eq!(read_feed(Some(Feed(Some(items.clone())))), Some(items));
}

#[test]
fn empty_unavailable_and_over_limit_provider_results_stay_distinct() {
    assert_eq!(read_feed(Some(Feed(Some(vec![])))), Some(vec![]));
    assert_eq!(read_feed(Some(Feed(None))), None);
    assert_eq!(read_feed(None), None);
    let oversized = vec![ITEM; MAX_PENDING_REVIEW_ITEMS + 1];
    assert_eq!(read_feed(Some(Feed(Some(oversized)))), None);
}

#[test]
fn server_refuses_mcp_requests_and_wrong_ui_tokens() {
    struct MustNotRun;
    impl ReviewFeedProvider for MustNotRun {
        fn pending_reviews(&self) -> Option<Vec<PendingReviewItem>> {
            panic!("unauthorized request reached the provider");
        }
    }

    let agent = Agent::new(Store::open_in_memory().unwrap(), Duration::ZERO).unwrap();
    let reads = agent.provider();
    for role in [Role::Mcp, Role::Ui] {
        let (server, mut client) = pair(role).unwrap();
        let server = server.with_review_feed_provider(Arc::new(MustNotRun));
        client.token = [1; 32]; // Valid MCP token, invalid Ui token.
        std::thread::scope(|scope| {
            scope.spawn(|| server.serve_one(&reads).unwrap());
            // Bypass the public client's role guard to exercise server authorization.
            assert!(client.request(REVIEW_FEED_METHOD).is_none());
        });
    }
}

#[test]
fn serialized_feed_contains_only_the_opaque_id_kind_and_expiry() {
    let reply = Response {
        version: VERSION,
        result: View::PendingReviews(vec![ITEM]),
    };
    assert_eq!(
        serde_json::to_value(reply).unwrap(),
        json!({
            "version": VERSION,
            "result": {
                "pending_reviews": [{
                    "proposal_id": u128::MAX.to_string(),
                    "action_kind": "open_workspace",
                    "expiry_bucket": "one_minute_or_less"
                }]
            }
        })
    );
}

fn read_wire_reply(
    write_reply: impl FnOnce(&mut dyn Write) + Send,
) -> Option<Vec<PendingReviewItem>> {
    let (server, client) = pair(Role::Ui).unwrap();
    std::thread::scope(|scope| {
        scope.spawn(move || {
            let mut stream = server.listener.connect().unwrap();
            read_frame(
                &mut stream,
                MAX_REQUEST,
                Duration::from_secs(3),
                Instant::now,
            )
            .unwrap();
            write_reply(&mut stream);
        });
        client.pending_reviews()
    })
}

#[test]
fn client_fails_closed_on_invalid_items_or_response_limits() {
    let item = json!({
        "proposal_id": "1",
        "action_kind": "open_workspace",
        "expiry_bucket": "over_one_minute",
    });
    let read_items = |items: Vec<Value>| {
        let reply = json!({"version": VERSION, "result": {"pending_reviews": items}});
        read_wire_reply(|mut stream| {
            write_frame(&mut stream, &reply, MAX_REVIEW_FEED_RESPONSE).unwrap();
        })
    };
    for (field, value) in [
        ("title", json!("unexpected text")),
        ("target_label", json!("unexpected label on legacy feed")),
        ("proposal_id", json!("01")),
        ("proposal_id", json!(1)),
        ("action_kind", json!("unknown")),
        ("expiry_bucket", json!(42)),
        ("approve_enabled", json!("true")),
    ] {
        let mut invalid = item.clone();
        invalid[field] = value;
        assert_eq!(read_items(vec![item.clone(), invalid]), None, "{field}");
    }
    let oversized = (1..=MAX_PENDING_REVIEW_ITEMS + 1)
        .map(|id| {
            let mut item = item.clone();
            item["proposal_id"] = json!(id.to_string());
            item
        })
        .collect();
    assert_eq!(read_items(oversized), None);
    assert_eq!(
        read_wire_reply(|stream| {
            let size = (MAX_REVIEW_FEED_RESPONSE as u32 + 1).to_be_bytes();
            stream.write_all(&size).unwrap();
        }),
        None
    );
}

#[test]
fn review_details_are_ui_only_and_older_feeds_keep_their_wire_shape() {
    let agent = Agent::new(Store::open_in_memory().unwrap(), Duration::ZERO).unwrap();
    let provider = agent.provider();
    let named = PendingReviewItem {
        target_label: Some("Project Alpha".into()),
        ..ITEM
    };
    let detailed = PendingReviewItem {
        details: Some(crate::ReviewDetails {
            proactivity: None,
            reason: crate::ReviewReason::Unlock,
            expires_at_ms: 65_000,
        }),
        ..named.clone()
    };
    for (role, method, expected) in [
        (
            Role::Ui,
            DETAILED_REVIEW_FEED_METHOD,
            Some(detailed.clone()),
        ),
        (Role::Mcp, DETAILED_REVIEW_FEED_METHOD, None),
        (Role::Ui, NAMED_REVIEW_FEED_METHOD, Some(named.clone())),
        (Role::Ui, REVIEW_FEED_METHOD, Some(ITEM)),
        (Role::Mcp, NAMED_REVIEW_FEED_METHOD, None),
    ] {
        let (server, client) = pair(role).unwrap();
        let server = server.with_review_feed_provider(Arc::new(Feed(Some(vec![detailed.clone()]))));
        std::thread::scope(|scope| {
            scope.spawn(|| server.serve_one(&provider).unwrap());
            let reply = client.request(method);
            match expected {
                Some(expected) => assert!(
                    matches!(reply, Some(View::PendingReviews(items)) if items == [expected])
                ),
                None => assert!(reply.is_none()),
            }
        });
    }
}

#[test]
fn proactive_workspace_items_only_reach_the_detailed_ui_feed() {
    let agent = Agent::new(Store::open_in_memory().unwrap(), Duration::ZERO).unwrap();
    let provider = agent.provider();
    let hint = |proposal_id, proactivity| PendingReviewItem {
        proposal_id,
        approve_enabled: false,
        target_label: Some("Workspace".into()),
        details: Some(ReviewDetails {
            reason: ReviewReason::AppReturn,
            expires_at_ms: 65_000,
            proactivity: Some(proactivity),
        }),
        ..ITEM
    };
    let items = vec![
        hint(1, SuggestionPresentation::Quiet),
        hint(2, SuggestionPresentation::Active),
        PendingReviewItem {
            approve_enabled: true,
            ..hint(3, SuggestionPresentation::Delegate)
        },
        PendingReviewItem {
            approve_enabled: true,
            ..hint(4, SuggestionPresentation::Prepared)
        },
    ];
    for method in [
        DETAILED_REVIEW_FEED_METHOD,
        NAMED_REVIEW_FEED_METHOD,
        REVIEW_FEED_METHOD,
    ] {
        let (server, client) = pair(Role::Ui).unwrap();
        let server = server.with_review_feed_provider(Arc::new(Feed(Some(items.clone()))));
        std::thread::scope(|scope| {
            scope.spawn(|| server.serve_one(&provider).unwrap());
            let expected = if method == DETAILED_REVIEW_FEED_METHOD {
                items.as_slice()
            } else {
                &[]
            };
            assert!(
                matches!(client.request(method), Some(View::PendingReviews(items)) if items == expected),
                "{method}"
            );
        });
    }
}
