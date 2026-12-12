use super::*;

fn event(at_ms: i64, id: u64) -> Event<'static> {
    Event {
        correlation_id: Some(id),
        ..Event::sensing(at_ms, Availability::Observed, PrivacyLevel::Internal)
    }
}

#[test]
fn stable_even_across_pages_and_within_one_minute() {
    let events = [
        event(4, 1),
        event(5, 9),
        event(4, 3),
        event(6, 2),
        event(4, 0),
    ];
    let first = page(&events, 7, None, 3);
    let second = page(&events, 7, first.next, 3);
    assert_eq!(second.next, None);
    let rows: Vec<_> = first.rows.into_iter().chain(second.rows).collect();
    assert_eq!(rows, page(&events, 7, None, 5).rows);
    assert_eq!(
        rows.iter()
            .map(|r| r.correlation_id.unwrap())
            .collect::<Vec<_>>(),
        [2, 9, 1, 3, 0]
    );
}

#[test]
fn protected_events_drop_both_summary_and_correlation() {
    for privacy in [PrivacyLevel::Sensitive, PrivacyLevel::Restricted] {
        let input = Event {
            privacy,
            redacted_summary: "PRIVATE_CANARY",
            ..event(0, 92837465)
        };
        let result = page(&[input], 0, None, 1);
        assert_eq!(result.rows[0].summary, Summary::Hidden);
        assert_eq!(result.rows[0].correlation_id, None);
        let debug = format!("{result:?}");
        assert!(!debug.contains("PRIVATE_CANARY"));
        assert!(!debug.contains("92837465"));
    }
}

#[test]
fn page_bounds_and_terminal_cursor() {
    let events = [event(1, 1); TIMELINE_CAP + 1];
    let first = page(&events, 2, None, usize::MAX);
    assert_eq!(first.rows.len(), TIMELINE_CAP);
    let last = page(&events, 2, first.next, 0);
    assert_eq!(last.rows.len(), 1);
    assert_eq!(last.next, None);
    assert_eq!(
        page(&events[..TIMELINE_CAP], 2, None, TIMELINE_CAP).next,
        None
    );
    assert!(page(&events[..1], 2, first.next, 1).rows.is_empty());
}

#[test]
fn empty_feed_has_no_continuation() {
    assert_eq!(
        page(&[], 0, None, 10),
        Page {
            rows: vec![],
            next: None
        }
    );
}

#[test]
fn labels_are_single_line_and_bounded_after_filtering() {
    let label = format!("a\r\n\t\0\u{85}\u{2028}\u{202e}b{}", "界".repeat(500));
    let input = Event {
        redacted_summary: &label,
        ..event(0, 4)
    };
    assert_eq!(
        page(&[input], 0, None, 1).rows[0].summary,
        Summary::Label(format!("ab{}", "界".repeat(MAX_SUMMARY_CHARS - 2)))
    );
}

#[test]
fn buckets_use_supplied_time_and_quiet_is_event_local() {
    let quiet = Event {
        resident: Some(Resident::Quiet),
        ..event(-60_000, 1)
    };
    let rows = page(&[quiet, event(1, 2), event(-59_999, 3)], 0, None, 3).rows;
    assert_eq!(rows[0].age, Age::Future);
    assert_eq!(rows[1].age, Age::Minutes(0));
    assert!(!rows[1].quiet);
    assert_eq!(rows[2].age, Age::Minutes(1));
    assert!(rows[2].quiet);
    assert_eq!(
        page(&[event(i64::MIN, 0)], i64::MAX, None, 1).rows[0].age,
        Age::Minutes(u64::MAX / 60_000)
    );
}

#[test]
fn existing_shell_metadata_preserves_review_and_outage_distinctions() {
    let review = TimelineEntry {
        id: 8,
        at_ms: 1,
        kind: AuditKind::WorkspaceReview,
    };
    let inputs = [
        Event::audit(&review, PrivacyLevel::Internal),
        Event::sensing(
            1,
            Availability::TemporarilyUnavailable,
            PrivacyLevel::Public,
        ),
        Event::sensing(1, Availability::Unavailable, PrivacyLevel::Public),
    ];
    let rows = page(&inputs, 2, None, 3).rows;
    assert_eq!(rows[0].category, Category::Confirmation);
    assert_eq!(rows[0].correlation_id, None);
    assert_eq!(rows[1].severity, Severity::Warning);
    assert_eq!(rows[2].severity, Severity::Error);
    assert_ne!(rows[1].summary, rows[2].summary);
}
