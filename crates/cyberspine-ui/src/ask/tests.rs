use super::*;

fn compose(state: &mut AskState, query: &str) {
    state.compose(query.into()).unwrap();
}

fn submitting() -> AskState {
    let mut state = AskState::default();
    compose(&mut state, "synthetic question");
    state.submit(7, 10, 100).unwrap();
    state
}

fn answer(text: impl Into<String>) -> AskReply {
    AskReply::Answered(AskAnswer {
        text: text.into(),
        context_used: true,
        fields_dropped: 3,
    })
}

#[test]
fn cancel_discards_and_counts_late_reply() {
    let mut state = submitting();
    state.cancel().unwrap();
    assert_eq!(state.phase(), &AskPhase::CancelledLocally);
    assert!(state.phase().label().contains("may still finish"));
    assert_eq!(state.remaining_ms(102), None);
    assert_eq!(
        state.receive_reply(7, answer("late answer"), 102),
        Err(AskError::ReplyDiscarded)
    );
    assert_eq!(state.phase(), &AskPhase::CancelledLocally);
    assert_eq!(state.discarded_replies(), 1);
}

#[test]
fn superseded_id_cannot_match_a_new_submission() {
    let mut state = submitting();
    state.cancel().unwrap();
    compose(&mut state, "another question");
    for id in [0, 6, 7] {
        assert_eq!(state.submit(id, 10, 101), Err(AskError::InvalidRequestId));
    }
    state.submit(8, 10, 101).unwrap();
    assert_eq!(
        state.receive_reply(7, answer("old answer"), 102),
        Err(AskError::ReplyDiscarded)
    );
    assert_eq!(state.discarded_replies(), 1);
    assert_eq!(
        state.phase(),
        &AskPhase::Submitting {
            request_id: 8,
            expires_at_ms: 111,
        }
    );
    state
        .receive_reply(8, answer("current answer"), 103)
        .unwrap();
    assert_eq!(
        state.phase(),
        &AskPhase::Answered(AskAnswer {
            text: "current answer".into(),
            context_used: true,
            fields_dropped: 3,
        })
    );
    assert_eq!(
        state.receive_reply(8, AskReply::Denied, 104),
        Err(AskError::ReplyDiscarded)
    );
    assert!(matches!(state.phase(), AskPhase::Answered(_)));
    assert_eq!(state.discarded_replies(), 2);
}

#[test]
fn invalid_phase_transitions_leave_state_unchanged() {
    let mut idle = AskState::default();
    assert_eq!(idle.submit(7, 10, 100), Err(AskError::InvalidPhase));
    assert_eq!(idle.cancel(), Err(AskError::InvalidPhase));
    assert_eq!(idle.set_include_context(true), Err(AskError::InvalidPhase));
    assert_eq!(idle.expire(100), None);
    assert_eq!(idle, AskState::default());

    let mut state = submitting();
    assert_eq!(state.submit(8, 10, 101), Err(AskError::InvalidPhase));
    assert_eq!(
        state.compose("another question".into()),
        Err(AskError::InvalidPhase)
    );
    assert_eq!(state.set_include_context(true), Err(AskError::InvalidPhase));
    assert_eq!(state, submitting());
}

#[test]
fn query_caps_count_bytes_before_trimming() {
    let mut state = AskState::default();
    compose(&mut state, " \t\u{2003} ");
    assert_eq!(state.submit(7, 10, 100), Err(AskError::EmptyQuery));
    for oversized in [
        format!("{} ", "a".repeat(1024)),
        format!("{}€", "é".repeat(511)),
    ] {
        compose(&mut state, &oversized);
        assert_eq!(state.submit(7, 10, 100), Err(AskError::QueryTooLong));
        assert!(matches!(state.phase(), AskPhase::Composing(query) if query.text == oversized));
    }
    for (id, limit) in [(7, "a".repeat(1024)), (8, "é".repeat(512))] {
        compose(&mut state, &limit);
        let submission = state.submit(id, 10, 100).unwrap();
        assert_eq!(submission.query.text, limit);
        state.cancel().unwrap();
    }
}

#[test]
fn context_is_an_explicit_opt_in_for_each_draft() {
    let mut state = AskState::default();
    compose(&mut state, "draft");
    assert!(matches!(state.phase(), AskPhase::Composing(query) if !query.include_context));
    state.set_include_context(true).unwrap();
    compose(&mut state, "revised draft");
    let submission = state.submit(7, 1, 100).unwrap();
    assert_eq!(submission.query.text, "revised draft");
    assert!(submission.query.include_context);
    state.cancel().unwrap();
    compose(&mut state, "fresh draft");
    assert!(!state.submit(8, 1, 100).unwrap().query.include_context);
}

#[test]
fn deadline_caps_and_absolute_overflow_are_refused() {
    let mut state = AskState::default();
    compose(&mut state, "synthetic question");
    for (deadline_ms, now_ms) in [(0, 100), (30_001, 100), (1, u64::MAX)] {
        assert_eq!(
            state.submit(7, deadline_ms, now_ms),
            Err(AskError::InvalidDeadline)
        );
        assert!(
            matches!(state.phase(), AskPhase::Composing(query) if query.text == "synthetic question")
        );
    }
    assert_eq!(state.submit(7, 30_000, 100).unwrap().deadline_ms, 30_000);
    assert_eq!(state.remaining_ms(100), Some(30_000));
}

#[test]
fn inclusive_local_expiry_discards_replies_before_and_after_expiry_update() {
    let mut state = submitting();
    assert_eq!(state.remaining_ms(109), Some(1));
    assert_eq!(state.expire(109), None);
    assert_eq!(state, submitting());
    assert_eq!(state.remaining_ms(110), Some(0));
    assert_eq!(
        state.receive_reply(7, answer("at the deadline"), 110),
        Err(AskError::ReplyDiscarded)
    );
    assert_eq!(state.phase(), submitting().phase());
    assert_eq!(state.expire(110), Some(()));
    assert_eq!(state.phase(), &AskPhase::TimedOut { local: true });
    assert!(state.phase().label().contains("may still finish"));
    assert_eq!(state.remaining_ms(109), None);
    assert_eq!(
        state.receive_reply(7, answer("after expiry"), 111),
        Err(AskError::ReplyDiscarded)
    );
    assert_eq!(state.phase(), &AskPhase::TimedOut { local: true });
    assert_eq!(state.discarded_replies(), 2);
}

#[test]
fn matching_error_replies_map_to_fixed_labels() {
    for (reply, phase, label) in [
        (AskReply::Denied, AskPhase::Denied, "Ask denied"),
        (AskReply::Busy, AskPhase::Busy, "Ask is busy"),
        (
            AskReply::TimedOut,
            AskPhase::TimedOut { local: false },
            "Ask timed out",
        ),
        (
            AskReply::Unavailable,
            AskPhase::Unavailable,
            "Ask unavailable",
        ),
        (AskReply::Stale, AskPhase::Stale, "Ask is stale"),
    ] {
        let mut state = submitting();
        state.receive_reply(7, reply, 109).unwrap();
        assert_eq!(state.phase(), &phase);
        assert_eq!(state.phase().label(), label);
    }
}

#[test]
fn display_refuses_directional_controls_and_overlong_answers() {
    // A refused matching reply is terminal: one reply per request, so the
    // model must leave Submitting instead of waiting for a second reply.
    for text in [
        "",
        " \u{2003} ",
        "fake\u{202e}answer",
        "fake\u{2067}answer",
        "fake\u{200f}answer",
        "fake\u{001b}answer",
        "fake\u{0085}answer",
        "fake\ranswer",
    ] {
        let mut state = submitting();
        assert_eq!(
            state.receive_reply(7, answer(text), 101),
            Err(AskError::InvalidAnswer)
        );
        assert_eq!(state.phase(), &AskPhase::InvalidAnswer);
        assert_eq!(state.phase().label(), "The answer could not be displayed");
    }
    let limit = "é".repeat(4096);
    let mut state = submitting();
    assert_eq!(
        state.receive_reply(7, answer(format!("{limit}a")), 101),
        Err(AskError::InvalidAnswer)
    );
    assert_eq!(state.phase(), &AskPhase::InvalidAnswer);
    let mut state = submitting();
    state.receive_reply(7, answer(limit.clone()), 101).unwrap();
    assert!(matches!(state.phase(), AskPhase::Answered(answer) if answer.text == limit));
    // Ordinary multiline/tab formatting is displayable, matching the app layer.
    let mut state = submitting();
    state
        .receive_reply(7, answer("line one\n\tline two"), 101)
        .unwrap();
    assert!(matches!(state.phase(), AskPhase::Answered(_)));
}

#[test]
fn debug_redacts_draft_submission_reply_and_display() {
    let (query_canary, answer_canary) = ("synthetic query canary", "synthetic answer canary");
    let mut state = AskState::default();
    compose(&mut state, query_canary);
    let draft = format!("{state:?}");
    let submission = state.submit(7, 10, 100).unwrap();
    let reply = answer(answer_canary);
    let inbound = format!("{reply:#?}");
    state.receive_reply(7, reply, 101).unwrap();
    for debug in [
        draft,
        format!("{submission:#?}"),
        inbound,
        format!("{state:?}"),
    ] {
        assert!(debug.contains("<redacted>"));
        assert!(!debug.contains(query_canary));
        assert!(!debug.contains(answer_canary));
    }
}
