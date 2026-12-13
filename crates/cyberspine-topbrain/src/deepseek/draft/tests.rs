use super::*;
use crate::{DraftAge, DraftCategory, DraftDuration, DraftReason, MAX_DRAFT_HANDOFF_BYTES};
use serde_json::{Value, json};

const MODEL: &str = "caller-model.v1";
const SUGGESTION: &str =
    r#"{"authority":"no_execution_authority","recommendations":["ask_user","review_evidence"]}"#;

fn draft(age: DraftAge) -> Option<DraftHandoff> {
    Some(DraftHandoff {
        category: DraftCategory::Escalate,
        reason: DraftReason::OfflineSustained,
        duration: DraftDuration::OneMinuteOrMore,
        age,
    })
}

fn completion(content: impl Into<Value>) -> Value {
    json!({"choices": [{
        "finish_reason": "stop",
        "message": {"role": "assistant", "content": content.into()}
    }]})
}

fn parse(reply: Value) -> Result<Vec<Advice>, DraftResponseError> {
    parse_draft_response(&serde_json::to_vec(&reply).unwrap())
}

#[test]
fn request_contains_only_the_chosen_model_and_two_bounded_messages() {
    for age in [DraftAge::UnderOneSecond, DraftAge::OneToUnderFiveSeconds] {
        let input = draft(age);
        let text = build_draft_handoff(input).unwrap();
        let bytes = shape_draft_request(input, MODEL).unwrap();
        assert_eq!(bytes, shape_draft_request(input, MODEL).unwrap());
        assert!(bytes.len() <= wire::MAX_BRIEF_REQUEST_BYTES);
        assert!(text.len() <= MAX_DRAFT_HANDOFF_BYTES);
        assert_eq!(
            serde_json::from_slice::<Value>(&bytes).unwrap(),
            json!({
                "model": MODEL,
                "messages": [
                    {"role": "system", "content": DRAFT_RULES},
                    {"role": "user", "content": text}
                ],
                "stream": false,
                "response_format": {"type": "json_object"}
            })
        );
    }
    let input = draft(DraftAge::UnderOneSecond);
    assert!(shape_draft_request(input, &"a".repeat(128)).is_ok());
}

#[test]
fn request_rejects_absent_and_expired_drafts_and_invalid_models() {
    assert_eq!(
        shape_draft_request(None, MODEL),
        Err(DraftRequestError::Handoff(DraftHandoffError::MissingDraft))
    );
    assert_eq!(
        shape_draft_request(draft(DraftAge::Expired), MODEL),
        Err(DraftRequestError::Handoff(DraftHandoffError::Expired))
    );
    let input = draft(DraftAge::UnderOneSecond);
    for model in [
        "",
        "raw title",
        "C:private.txt",
        "/private/file",
        "..",
        &"a".repeat(129),
    ] {
        assert_eq!(
            shape_draft_request(input, model),
            Err(DraftRequestError::InvalidModel)
        );
    }
}

#[test]
fn request_obeys_active_disclosure_scopes() {
    let input = draft(DraftAge::UnderOneSecond);
    let matching = TaintSet::new(vec!["持续观测到离线".into()]);
    matching.during_plan(|| {
        TaintSet::default().during_plan(|| {
            assert_eq!(
                shape_draft_request(input, MODEL),
                Err(DraftRequestError::Handoff(
                    DraftHandoffError::DisclosureBlocked
                ))
            );
        });
    });
    for taint in [MODEL, "supplied draft"] {
        TaintSet::new(vec![taint.into()]).during_plan(|| {
            assert_eq!(
                shape_draft_request(input, MODEL),
                Err(DraftRequestError::DisclosureBlocked)
            );
        });
    }
}

#[test]
fn response_returns_only_ordered_allowlisted_advice() {
    let mut reply = completion(SUGGESTION);
    reply["choices"][0]["message"]["reasoning_content"] = json!("discarded reasoning");
    reply["usage"] = json!({"completion_tokens": 20});
    assert_eq!(
        parse(reply),
        Ok(vec![Advice::AskUser, Advice::ReviewEvidence])
    );
}

#[test]
fn empty_responses_have_no_default_suggestion() {
    assert_eq!(
        parse_draft_response(b" \r\n\t"),
        Err(DraftResponseError::Empty)
    );
    for reply in [
        json!({"choices": []}),
        completion(Value::Null),
        completion(" \n"),
        completion(r#"{"authority":"no_execution_authority","recommendations":[]}"#),
    ] {
        assert_eq!(parse(reply), Err(DraftResponseError::Empty));
    }
}

#[test]
fn refusal_and_content_filter_are_distinct_from_empty_or_malformed() {
    let mut refusal = completion(SUGGESTION);
    refusal["choices"][0]["message"]["refusal"] = json!("discarded refusal");
    assert_eq!(parse(refusal), Err(DraftResponseError::Refused));

    let mut filtered = completion(Value::Null);
    filtered["choices"][0]["finish_reason"] = json!("content_filter");
    assert_eq!(parse(filtered), Err(DraftResponseError::Refused));
}

#[test]
fn malformed_envelopes_never_produce_advice() {
    for bytes in [
        b"{".as_slice(),
        b"null",
        b"{}",
        br#"{"choices":[],"choices":[]}"#,
        br#"[[],null]"#,
        br#"{"choices":[["stop",{"role":"assistant","content":""},null]]}"#,
        br#"{"choices":[{"finish_reason":"stop","message":["assistant",""]}]}"#,
    ] {
        assert_eq!(
            parse_draft_response(bytes),
            Err(DraftResponseError::Malformed)
        );
    }
    assert_eq!(
        parse_draft_response(&vec![b' '; wire::MAX_RESPONSE_BYTES + 1]),
        Err(DraftResponseError::Malformed)
    );

    let good = completion(SUGGESTION);
    let mut multiple = good.clone();
    multiple["choices"]
        .as_array_mut()
        .unwrap()
        .push(good["choices"][0].clone());
    assert_eq!(parse(multiple), Err(DraftResponseError::Malformed));
    for (pointer, replacement) in [
        ("/choices/0/finish_reason", json!("length")),
        ("/choices/0/finish_reason", json!("tool_calls")),
        ("/choices/0/message/role", json!("user")),
        ("/choices/0/message/content", json!({})),
    ] {
        let mut reply = good.clone();
        *reply.pointer_mut(pointer).unwrap() = replacement;
        assert_eq!(parse(reply), Err(DraftResponseError::Malformed));
    }
    for field in ["tool_calls", "function_call"] {
        let mut reply = good.clone();
        reply["choices"][0]["message"][field] = json!([]);
        assert_eq!(parse(reply), Err(DraftResponseError::Malformed));
    }
    for refusal in [json!(true), json!(" ")] {
        let mut reply = good.clone();
        reply["choices"][0]["message"]["refusal"] = refusal;
        assert_eq!(parse(reply), Err(DraftResponseError::Malformed));
    }
    let mut mixed = good.clone();
    mixed["choices"][0]["delta"] = json!({});
    assert_eq!(parse(mixed), Err(DraftResponseError::Malformed));
    let mut error = good;
    error["error"] = json!({"message": "discarded error"});
    assert_eq!(parse(error), Err(DraftResponseError::Malformed));
}

#[test]
fn malformed_suggestions_never_yield_partial_advice() {
    for content in [
        "review_evidence",
        r#"{"recommendations":["review_evidence"]}"#,
        r#"{"authority":"granted","recommendations":["review_evidence"]}"#,
        r#"{"authority":"no_execution_authority","recommendations":["review_evidence","execute"]}"#,
        r#"{"authority":"no_execution_authority","recommendations":["ask_user","ask_user"]}"#,
        r#"{"authority":"no_execution_authority","recommendations":["ask_user"],"summary":"invented"}"#,
        r#"{"authority":"no_execution_authority","recommendations":["ask_user"],"recommendations":[]}"#,
        r#"["no_execution_authority",["ask_user"]]"#,
    ] {
        assert_eq!(
            parse(completion(content)),
            Err(DraftResponseError::Malformed)
        );
    }
}
