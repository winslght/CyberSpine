use super::*;

fn compose(state: &mut AskState, query: &str) {
    state.compose(query.into()).unwrap();
}

fn new_state(incarnation: u128) -> AskState {
    AskState::new(NonZeroU128::new(incarnation).unwrap())
}

fn connected() -> AskState {
    let mut state = new_state(1);
    state.connect().unwrap();
    state
}

fn submitting() -> (AskState, AskRequestId) {
    let mut state = connected();
    compose(&mut state, "synthetic question");
    let submission = state.submit(10, 100).unwrap();
    (state, submission.request_id)
}

fn answer(text: impl Into<String>) -> AskReply {
    AskReply::Answered(AskAnswer {
        text: text.into(),
        context_used: true,
        fields_dropped: 3,
    })
}

#[test]
fn refused_answer_can_be_edited_and_resubmitted() {
    let mut state = connected();
    compose(&mut state, "synthetic draft");
    state.set_include_context(true).unwrap();
    let first = state.submit(10, 100).unwrap();
    assert_eq!(
        state.receive_reply(first.request_id, answer("invalid\ranswer"), 101),
        Err(AskError::InvalidAnswer)
    );
    assert!(matches!(
        state.phase(),
        AskPhase::InvalidAnswer { draft }
            if draft.text == "synthetic draft" && draft.include_context
    ));
    assert_eq!(state.remaining_ms(101), None);
    assert_eq!(state.expire(110), None);
    assert_eq!(
        state.receive_reply(first.request_id, answer("second reply"), 101),
        Err(AskError::ReplyDiscarded)
    );

    if let AskPhase::InvalidAnswer { draft } = state.phase() {
        let edited = format!("{}, edited", draft.text);
        compose(&mut state, &edited);
    }
    let retry = state.submit(10, 102).unwrap();
    assert_ne!(retry.request_id, first.request_id);
    assert_eq!(retry.query.text, "synthetic draft, edited");
    assert!(retry.query.include_context);
    state
        .receive_reply(retry.request_id, answer("valid answer"), 103)
        .unwrap();
    assert!(matches!(state.phase(), AskPhase::Answered(_)));
}

#[test]
fn model_replacement_and_new_epoch_cannot_reuse_request_ids() {
    let (mut first, original) = submitting();
    let (mut second, replacement) = submitting();
    assert_eq!(original.sequence, replacement.sequence);
    assert_ne!(original, replacement);

    let (epoch, cancel) = first.connect().unwrap();
    assert_eq!(
        cancel,
        Some(AskCancel {
            request_id: original
        })
    );
    compose(&mut first, "new epoch question");
    let next_epoch = first.submit(10, 102).unwrap().request_id;
    assert_eq!(original.sequence, next_epoch.sequence);
    assert_eq!(next_epoch.connection(), epoch);
    assert_ne!(original, next_epoch);
    assert_ne!(replacement, next_epoch);

    let mut restarted = new_state(2);
    restarted.connect().unwrap();
    compose(&mut restarted, "new client process question");
    let restarted_id = restarted.submit(10, 102).unwrap().request_id;
    // Recreate a counter reset to isolate the process-incarnation component.
    let reset_counter = AskRequestId {
        connection: AskConnectionId {
            generation: original.connection.generation,
            ..restarted_id.connection
        },
        ..restarted_id
    };
    assert_ne!(original, reset_counter);
    assert_eq!(
        second.receive_reply(original, answer("previous model reply"), 103),
        Err(AskError::ReplyDiscarded)
    );
    assert!(
        matches!(second.phase(), AskPhase::Submitting { request_id, .. }
        if *request_id == replacement)
    );
}

#[test]
fn request_sequence_exhaustion_keeps_draft_and_cannot_wrap() {
    let mut state = connected();
    state.last_sequence = u64::MAX - 1;
    compose(&mut state, "last request");
    let last = state.submit(10, 100).unwrap().request_id;
    assert_eq!(last.sequence, u64::MAX);
    assert_eq!(state.cancel(), Ok(AskCancel { request_id: last }));
    compose(&mut state, "pending draft");
    assert_eq!(state.submit(10, 101), Err(AskError::IdentityExhausted));
    assert!(matches!(state.phase(), AskPhase::Composing(query) if query.text == "pending draft"));

    let (new_connection, effect) = state.connect().unwrap();
    assert_eq!(effect, None);
    let request = state.submit(10, 102).unwrap();
    assert_eq!(request.request_id.connection(), new_connection);
    assert_eq!(request.request_id.sequence, 1);
    assert_eq!(request.query.text, "pending draft");
}

#[test]
fn cancel_discards_and_counts_late_reply() {
    let (mut state, request_id) = submitting();
    assert_eq!(state.cancel(), Ok(AskCancel { request_id }));
    assert_eq!(state.cancel(), Err(AskError::InvalidPhase));
    assert_eq!(state.expire(110), None);
    assert_eq!(state.disconnect(request_id.connection()), None);
    assert_eq!(state.phase(), &AskPhase::CancelledLocally);
    assert!(state.phase().label().contains("may still finish"));
    assert_eq!(state.remaining_ms(102), None);
    assert_eq!(
        state.receive_reply(request_id, answer("late answer"), 102),
        Err(AskError::ReplyDiscarded)
    );
    assert_eq!(state.phase(), &AskPhase::CancelledLocally);
    assert_eq!(state.discarded_replies(), 1);
}

#[test]
fn superseded_id_cannot_match_a_new_submission() {
    let (mut state, original) = submitting();
    let _ = state.cancel().unwrap();
    compose(&mut state, "another question");
    let current = state.submit(10, 101).unwrap().request_id;
    assert_ne!(original, current);
    assert_eq!(
        state.receive_reply(original, answer("old answer"), 102),
        Err(AskError::ReplyDiscarded)
    );
    assert_eq!(state.discarded_replies(), 1);
    assert!(matches!(state.phase(), &AskPhase::Submitting {
        request_id, expires_at_ms: 111, ..
    } if request_id == current));
    state
        .receive_reply(current, answer("current answer"), 103)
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
        state.receive_reply(current, AskReply::Denied, 104),
        Err(AskError::ReplyDiscarded)
    );
    assert!(matches!(state.phase(), AskPhase::Answered(_)));
    assert_eq!(state.discarded_replies(), 2);
}

#[test]
fn disconnect_fails_pending_and_reconnect_ignores_old_events() {
    let (mut state, original) = submitting();
    let old_connection = original.connection();
    assert_eq!(
        state.disconnect(old_connection),
        Some(AskCancel {
            request_id: original
        })
    );
    assert_eq!(state.phase(), &AskPhase::Unavailable);
    assert_eq!(state.remaining_ms(101), None);
    assert_eq!(state.disconnect(old_connection), None);
    compose(&mut state, "offline draft");
    assert_eq!(state.submit(10, 101), Err(AskError::Disconnected));
    let (next_connection, effect) = state.connect().unwrap();
    assert_ne!(next_connection, old_connection);
    assert_eq!(effect, None);
    let current = state.submit(10, 102).unwrap().request_id;
    assert_eq!(state.disconnect(old_connection), None);
    assert_eq!(
        state.receive_reply(original, AskReply::Unavailable, 103),
        Err(AskError::ReplyDiscarded)
    );
    state
        .receive_reply(current, answer("new reply"), 104)
        .unwrap();
    assert!(matches!(state.phase(), AskPhase::Answered(_)));
}

#[test]
fn epoch_change_retires_pending_on_the_old_connection() {
    let (mut state, original) = submitting();
    let (next_connection, effect) = state.connect().unwrap();
    assert_eq!(
        effect,
        Some(AskCancel {
            request_id: original
        })
    );
    assert_eq!(state.phase(), &AskPhase::Stale);
    assert_eq!(state.remaining_ms(101), None);
    assert_eq!(state.expire(110), None);
    assert_eq!(state.disconnect(original.connection()), None);
    assert_eq!(
        state.receive_reply(original, answer("old epoch answer"), 102),
        Err(AskError::ReplyDiscarded)
    );
    assert_eq!(state.phase(), &AskPhase::Stale);
    compose(&mut state, "fresh question");
    assert_eq!(
        state.submit(10, 102).unwrap().request_id.connection(),
        next_connection
    );
}

#[test]
fn invalid_phase_transitions_leave_state_unchanged() {
    let mut idle = new_state(1);
    assert_eq!(idle.submit(10, 100), Err(AskError::InvalidPhase));
    assert_eq!(idle.cancel(), Err(AskError::InvalidPhase));
    assert_eq!(idle.set_include_context(true), Err(AskError::InvalidPhase));
    assert_eq!(idle.expire(100), None);
    assert_eq!(idle.phase(), &AskPhase::Idle);

    let (mut state, request_id) = submitting();
    assert_eq!(state.submit(10, 101), Err(AskError::InvalidPhase));
    assert_eq!(
        state.compose("another question".into()),
        Err(AskError::InvalidPhase)
    );
    assert_eq!(state.set_include_context(true), Err(AskError::InvalidPhase));
    assert!(matches!(state.phase(), &AskPhase::Submitting {
        request_id: current, expires_at_ms: 110, ..
    } if current == request_id));
}

#[test]
fn query_caps_count_bytes_before_trimming() {
    let mut state = connected();
    compose(&mut state, " \t\u{2003} ");
    assert_eq!(state.submit(10, 100), Err(AskError::EmptyQuery));
    for oversized in [
        format!("{} ", "a".repeat(1024)),
        format!("{}€", "é".repeat(511)),
    ] {
        compose(&mut state, &oversized);
        assert_eq!(state.submit(10, 100), Err(AskError::QueryTooLong));
        assert!(matches!(state.phase(), AskPhase::Composing(query) if query.text == oversized));
    }
    for limit in ["a".repeat(1024), "é".repeat(512)] {
        compose(&mut state, &limit);
        let submission = state.submit(10, 100).unwrap();
        assert_eq!(submission.query.text, limit);
        let _ = state.cancel().unwrap();
    }
}

#[test]
fn context_is_an_explicit_opt_in_for_each_draft() {
    let mut state = connected();
    compose(&mut state, "draft");
    assert!(matches!(state.phase(), AskPhase::Composing(query) if !query.include_context));
    state.set_include_context(true).unwrap();
    compose(&mut state, "revised draft");
    let submission = state.submit(1, 100).unwrap();
    assert_eq!(submission.query.text, "revised draft");
    assert!(submission.query.include_context);
    let _ = state.cancel().unwrap();
    compose(&mut state, "fresh draft");
    assert!(!state.submit(1, 100).unwrap().query.include_context);
}

#[test]
fn deadline_caps_and_absolute_overflow_are_refused() {
    let mut state = connected();
    compose(&mut state, "synthetic question");
    for (deadline_ms, now_ms) in [(0, 100), (30_001, 100), (1, u64::MAX)] {
        assert_eq!(
            state.submit(deadline_ms, now_ms),
            Err(AskError::InvalidDeadline)
        );
        assert!(
            matches!(state.phase(), AskPhase::Composing(query) if query.text == "synthetic question")
        );
    }
    assert_eq!(state.submit(30_000, 100).unwrap().deadline_ms, 30_000);
    assert_eq!(state.remaining_ms(100), Some(30_000));
}

#[test]
fn inclusive_local_expiry_emits_one_cancel_and_discards_late_replies() {
    let (mut state, request_id) = submitting();
    assert_eq!(state.remaining_ms(109), Some(1));
    assert_eq!(state.expire(109), None);
    assert_eq!(state.remaining_ms(110), Some(0));
    assert_eq!(state.expire(110), Some(AskCancel { request_id }));
    assert_eq!(state.expire(111), None);
    assert_eq!(state.phase(), &AskPhase::TimedOut { local: true });
    assert!(state.phase().label().contains("may still finish"));
    assert_eq!(state.remaining_ms(109), None);
    assert_eq!(
        state.receive_reply(request_id, answer("after expiry"), 111),
        Err(AskError::ReplyDiscarded)
    );
    assert_eq!(state.phase(), &AskPhase::TimedOut { local: true });
    assert_eq!(state.discarded_replies(), 1);
}

#[test]
fn matching_reply_at_deadline_closes_pending_without_display_or_cancel() {
    let (mut state, request_id) = submitting();
    assert_eq!(
        state.receive_reply(request_id, answer("at the deadline"), 110),
        Err(AskError::ReplyDiscarded)
    );
    assert_eq!(state.phase(), &AskPhase::TimedOut { local: true });
    assert_eq!(state.expire(110), None);
    assert_eq!(state.discarded_replies(), 1);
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
        let (mut state, request_id) = submitting();
        state.receive_reply(request_id, reply, 109).unwrap();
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
        let (mut state, request_id) = submitting();
        assert_eq!(
            state.receive_reply(request_id, answer(text), 101),
            Err(AskError::InvalidAnswer)
        );
        assert!(matches!(state.phase(), AskPhase::InvalidAnswer { .. }));
        assert_eq!(state.phase().label(), "The answer could not be displayed");
    }
    let limit = "é".repeat(4096);
    let (mut state, request_id) = submitting();
    assert_eq!(
        state.receive_reply(request_id, answer(format!("{limit}a")), 101),
        Err(AskError::InvalidAnswer)
    );
    assert!(matches!(state.phase(), AskPhase::InvalidAnswer { .. }));
    let (mut state, request_id) = submitting();
    state
        .receive_reply(request_id, answer(limit.clone()), 101)
        .unwrap();
    assert!(matches!(state.phase(), AskPhase::Answered(answer) if answer.text == limit));
    // Ordinary multiline/tab formatting is displayable, matching the app layer.
    let (mut state, request_id) = submitting();
    state
        .receive_reply(request_id, answer("line one\n\tline two"), 101)
        .unwrap();
    assert!(matches!(state.phase(), AskPhase::Answered(_)));
}

#[test]
fn debug_redacts_draft_submission_reply_and_display() {
    let (query_canary, answer_canary) = ("synthetic query canary", "synthetic answer canary");
    let mut state = connected();
    compose(&mut state, query_canary);
    let draft = format!("{state:?}");
    let submission = state.submit(10, 100).unwrap();
    let pending = format!("{state:?}");
    let request_id = submission.request_id;
    let reply = answer(answer_canary);
    let inbound = format!("{reply:#?}");
    state.receive_reply(request_id, reply, 101).unwrap();
    let mut refused = connected();
    compose(&mut refused, query_canary);
    let refused_id = refused.submit(10, 100).unwrap().request_id;
    let error = refused.receive_reply(refused_id, answer(format!("{answer_canary}\r")), 101);
    assert_eq!(error, Err(AskError::InvalidAnswer));
    assert_eq!(format!("{error:?}"), "Err(InvalidAnswer)");
    for debug in [
        draft,
        pending,
        format!("{refused:?}"),
        format!("{submission:#?}"),
        inbound,
        format!("{state:?}"),
    ] {
        assert!(debug.contains("<redacted>"));
        assert!(!debug.contains(query_canary));
        assert!(!debug.contains(answer_canary));
    }
}
