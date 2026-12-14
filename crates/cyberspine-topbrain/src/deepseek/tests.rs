use super::*;
use crate::{
    Adapter, Advice, Api, BriefDisclosureBlock, DispatchAudit, Judgment, ProviderId, TimeoutMs,
};
use cyberspine_core::Availability;
use cyberspine_disclosure::{DisclosureGate, Reason, TaintSet, Verdict};
use serde_json::{Value, json};

#[cfg(unix)]
mod curl;

fn brief() -> EscalationBrief {
    EscalationBrief::for_current_context(Availability::Observed, Judgment::Prioritize, 0, 100)
        .unwrap()
}

fn completion() -> Value {
    json!({
        "choices": [{
            "finish_reason": "stop",
            "message": {
                "role": "assistant",
                "reasoning_content": "Fixture reasoning to discard",
                "content": r#"{"authority":"no_execution_authority","recommendations":["ask_user","review_evidence"]}"#
            }
        }],
        "usage": {"prompt_tokens": 20, "completion_tokens": 15, "total_tokens": 35}
    })
}

#[test]
fn deepseek_request_keeps_the_brief_shape_and_bounds_completion() {
    assert_eq!(BASE_URL, "https://api.deepseek.com");
    assert_eq!(PATH, "/chat/completions");
    let brief = brief();
    let mut request: Value = serde_json::from_slice(&shape_brief(&brief, 0).unwrap()).unwrap();
    assert_eq!(request["model"], "deepseek-flash");
    assert!(request.get("store").is_none());
    let fields = request.as_object_mut().unwrap();
    assert_eq!(fields.remove("thinking"), Some(json!({"type": "disabled"})));
    assert_eq!(fields.remove("max_tokens"), Some(json!(128)));

    let mut openai = wire::shape_brief(MODEL, &brief, 0).unwrap();
    assert_eq!(
        openai.as_object_mut().unwrap().remove("store"),
        Some(json!(false))
    );
    assert_eq!(request, openai);
}

#[test]
fn judgement_seats_send_distinct_reviewed_prompts_with_the_same_closed_advice_schema() {
    for (seat, prompt) in [
        (JudgementSeat::Local, "You coordinate attention"),
        (
            JudgementSeat::TopBrain,
            "You judge whether to suggest opening",
        ),
    ] {
        let mut sends = 0;
        let (result, reviewed, _) = call_with(
            0,
            FakeTransport(|request: &Request<'_>| {
                sends += 1;
                let body: Value = serde_json::from_slice(request.body).unwrap();
                assert!(
                    body["messages"][0]["content"]
                        .as_str()
                        .unwrap()
                        .starts_with(prompt)
                );
                assert_eq!(
                    body["messages"][1]["content"],
                    "changes=unknown context=observed judgment=prioritize"
                );
                Response {
                    status: 200,
                    body: completion().to_string().into_bytes(),
                }
            }),
            |gate| gate.judge_deepseek_brief_with_env(seat, &brief(), |_| Some("test-only".into())),
        );
        assert!(
            matches!(result, Ok(Outcome::Plan(plan)) if plan.recommendations.first() == Some(&Advice::AskUser))
        );
        assert_eq!(reviewed.len(), 1);
        assert_eq!(sends, 1);
    }
}

#[test]
fn a_million_observations_fit_in_a_coarse_reviewed_summary_request() {
    use crate::ChangeKind::*;

    let brief = EscalationBrief::from_observations(
        cyberspine_core::Availability::TemporarilyUnavailable,
        Judgment::AssessUncertainty,
        0,
        100,
        [Activity, WorkContext, Resource, Schedule, Availability]
            .into_iter()
            .cycle()
            .take(1_000_000),
    )
    .unwrap();
    let expected = "changes=availability=17+,resource=17+,schedule=17+,omitted=17+ \
                    context=temporarily_unavailable judgment=assess_uncertainty";
    assert_eq!(brief.summary_line(0).unwrap(), expected);
    assert!(shape_brief(&brief, 0).unwrap().len() <= wire::MAX_BRIEF_REQUEST_BYTES);
    let generic = wire::shape_brief(&"a".repeat(128), &brief, 0).unwrap();
    assert!(generic.to_string().len() <= wire::MAX_BRIEF_REQUEST_BYTES);

    let mut sent = Vec::new();
    let (result, reviewed, audits) = call_with(
        0,
        FakeTransport(|request: &Request<'_>| {
            sent.extend_from_slice(request.body);
            let mut reply = completion();
            reply["choices"][0]["message"]["content"] =
                json!(r#"{"summary":"Coarse evidence only."}"#);
            Response {
                status: 200,
                body: reply.to_string().into_bytes(),
            }
        }),
        |gate| gate.summarize_deepseek_brief_with_env(&brief, |_| Some("test-only".into())),
    );
    assert_eq!(result.unwrap().unwrap().text(), "Coarse evidence only.");
    assert_eq!(audits, [DispatchAudit::ResponseReceived(0)]);
    assert!(sent.len() <= wire::MAX_BRIEF_REQUEST_BYTES);
    let request: Value = serde_json::from_slice(&sent).unwrap();
    assert_eq!(reviewed, [sent]);
    assert_eq!(request["messages"][1]["content"], expected);
}

#[test]
fn small_request_and_oversized_reply_are_independent() {
    let brief = brief();
    let request = summary_request(&brief, 0).unwrap();
    assert_eq!(
        request["messages"][1]["content"],
        "changes=unknown context=observed judgment=prioritize"
    );
    assert_eq!(request["thinking"], json!({"type": "disabled"}));
    assert_eq!(request["max_tokens"], 384);
    assert!(wire::serialize_brief_request(&request).is_some());

    let mut reply = completion();
    reply["choices"][0]["message"]["content"] = json!(r#"{"summary":"Coarse evidence only."}"#);
    reply["choices"][0]["message"]["reasoning_content"] =
        json!("x".repeat(wire::MAX_RESPONSE_BYTES));
    assert_eq!(
        parse_brief_summary(reply.to_string().as_bytes(), &brief),
        Err(Error::TooLarge)
    );
}

#[test]
fn deepseek_metadata_does_not_enter_advice() {
    let brief = brief();
    let body = serde_json::to_vec(&completion()).unwrap();
    assert_eq!(
        parse_brief(&body, &brief),
        Ok(BriefPlan {
            recommendations: vec![Advice::AskUser, Advice::ReviewEvidence],
            expires_at_ms: brief.expires_at_ms(),
        })
    );
}

#[test]
fn deepseek_metadata_does_not_bypass_tool_or_malformed_reply_checks() {
    let brief = brief();
    let mut reply = completion();
    reply["choices"][0]["message"]["tool_calls"] = json!([{}]);
    let body = serde_json::to_vec(&reply).unwrap();
    assert_eq!(parse_brief(&body, &brief), Err(Error::ForbiddenAction));

    let body = serde_json::to_vec(&completion()).unwrap();
    assert_eq!(
        parse_brief(&body[..body.len() - 1], &brief),
        Err(Error::InvalidEnvelope)
    );
}

struct FixedClock(TimestampMs);

impl Clock for FixedClock {
    fn now_ms(&self) -> TimestampMs {
        self.0
    }

    fn elapsed_ms(&self) -> u64 {
        0
    }
}

struct FakeTransport<F>(F);

impl<F: FnMut(&Request<'_>) -> Response> Transport for FakeTransport<F> {
    fn send(
        &mut self,
        request: &Request<'_>,
        _: u64,
        _: &Cancellation,
    ) -> Result<Response, TransportError> {
        Ok((self.0)(request))
    }
}

fn call(
    brief: &EscalationBrief,
    now: TimestampMs,
    key: Option<&str>,
    transport: impl Transport,
) -> (Result<Outcome, Error>, Vec<Vec<u8>>, Vec<DispatchAudit>) {
    call_with(now, transport, |gate| {
        gate.plan_deepseek_brief_with_env(brief, |name| {
            assert_eq!(name, "DEEPSEEK_API_KEY");
            key.map(OsString::from)
        })
    })
}

fn fake_adapter<T>(now: TimestampMs, transport: T) -> Adapter<T, FixedClock> {
    Adapter {
        recipient: ProviderId(1),
        origin: origin(),
        api: Api::ChatCompletions,
        model: MODEL.into(),
        transport,
        clock: FixedClock(now),
        cancel: Cancellation::default(),
        timeout: TimeoutMs(1_000),
    }
}

fn call_with<T: Transport, R>(
    now: TimestampMs,
    transport: T,
    consult: impl FnOnce(&mut GatedProvider<'_, T, FixedClock>) -> Result<R, Error>,
) -> (Result<R, Error>, Vec<Vec<u8>>, Vec<DispatchAudit>) {
    let mut adapter = fake_adapter(now, transport);
    let mut reviewed = Vec::new();
    let mut audits = Vec::new();
    let result = consult(&mut GatedProvider {
        provider: &mut adapter,
        sensitive: &TaintSet::default(),
        approve: &mut |review| {
            let body: Value = serde_json::from_slice(review.payload).unwrap();
            let gate = DisclosureGate::new(&[]);
            for field in [
                &body["model"],
                &body["messages"][0]["content"],
                &body["messages"][1]["content"],
            ] {
                assert_eq!(gate.check_text(field.as_str().unwrap()), Verdict::Allow);
            }
            reviewed.push(review.payload.to_vec());
            true
        },
        audit: &mut |event| audits.push(event),
        on_block: &mut |_| panic!("unexpected disclosure refusal"),
    });
    (result, reviewed, audits)
}

#[test]
fn summary_path_returns_only_bounded_plain_text_and_local_expiry() {
    let brief = brief();
    let text = "The evidence is limited. 当前上下文可用。";
    let mut reply = completion();
    reply["choices"][0]["message"]["content"] = json!(json!({"summary": text}).to_string());
    let body = serde_json::to_vec(&reply).unwrap();
    let (result, reviewed, audits) = call_with(
        0,
        FakeTransport(|_: &Request<'_>| Response {
            status: 200,
            body: body.clone(),
        }),
        |gate| gate.summarize_deepseek_brief_with_env(&brief, |_| Some("test-only".into())),
    );
    let summary = result.unwrap().unwrap();
    assert_eq!(summary, parse_brief_summary(&body, &brief).unwrap());
    assert_eq!(summary.text(), text);
    assert_eq!(summary.expires_at_ms(), brief.expires_at_ms());
    assert!(!format!("{summary:?}").contains(text));
    assert_eq!(audits, [DispatchAudit::ResponseReceived(0)]);
    let request: Value = serde_json::from_slice(&reviewed[0]).unwrap();
    let rules = request["messages"][0]["content"].as_str().unwrap();
    assert!(rules.contains("\"summary\""));
    assert!(rules.contains(&BriefSummary::MAX_BYTES.to_string()));

    let boundary = "é".repeat(BriefSummary::MAX_BYTES / 'é'.len_utf8());
    reply["choices"][0]["message"]["content"] = json!(json!({"summary": boundary}).to_string());
    let summary = parse_brief_summary(&serde_json::to_vec(&reply).unwrap(), &brief).unwrap();
    assert_eq!(summary.text(), boundary);
}

#[test]
fn inadmissible_summary_replies_fail_with_payload_free_audit() {
    let brief = brief();
    let mut reply = completion();
    for (draft, expected) in [
        (
            json!({"summary": "x".repeat(BriefSummary::MAX_BYTES + 1)}),
            Error::TooLarge,
        ),
        (json!({"summary": ""}), Error::EmptySummary),
        (json!({"summary": " \u{3000} "}), Error::EmptySummary),
        (
            json!({"summary": "observed\ncontext"}),
            Error::SummaryControlCharacter,
        ),
        (
            json!({"summary": "observed\u{202e} context"}),
            Error::SummaryControlCharacter,
        ),
        (
            json!({"summary": "limited evidence", "action": "review_evidence"}),
            Error::InvalidPlan,
        ),
        (
            json!({"summary": "limited evidence", "command": null}),
            Error::InvalidPlan,
        ),
        (
            json!({"summary": "limited evidence", "tool_calls": []}),
            Error::InvalidPlan,
        ),
        (
            json!({"summary": "limited evidence", "authority": "execute"}),
            Error::InvalidPlan,
        ),
    ] {
        reply["choices"][0]["message"]["content"] = json!(draft.to_string());
        let body = serde_json::to_vec(&reply).unwrap();
        let (result, _, audits) = call_with(
            0,
            FakeTransport(|_: &Request<'_>| Response {
                status: 200,
                body: body.clone(),
            }),
            |gate| gate.summarize_deepseek_brief_with_env(&brief, |_| Some("test-only".into())),
        );
        assert_eq!(result, Err(expected));
        assert_eq!(
            audits,
            [DispatchAudit::BriefFailed {
                at: 0,
                kind: expected
            }]
        );
    }

    reply["choices"][0]["message"]["content"] = json!(r#"{"summary":"limited evidence"}"#);
    reply["choices"][0]["message"]["tool_calls"] = json!([{}]);
    assert_eq!(
        parse_brief_summary(&serde_json::to_vec(&reply).unwrap(), &brief),
        Err(Error::ForbiddenAction),
    );
}

#[test]
fn absent_or_empty_environment_key_skips_request_construction() {
    let brief = brief();
    for key in [None, Some("")] {
        let (result, reviewed, audits) = call(
            &brief,
            brief.expires_at_ms(),
            key,
            FakeTransport(|_: &Request<'_>| panic!("transport called without a key")),
        );
        assert_eq!(result, Ok(Outcome::NotConfigured));
        assert!(reviewed.is_empty());
        assert!(audits.is_empty());
    }
}

#[test]
fn built_in_adapter_is_unconfigured_without_a_key() {
    let mut adapter = adapter(
        ProviderId(1),
        FixedClock(0),
        Cancellation::default(),
        TimeoutMs(1_000),
    );
    let result = GatedProvider {
        provider: &mut adapter,
        sensitive: &TaintSet::default(),
        approve: &mut |_| panic!("review requested without a key"),
        audit: &mut |_| panic!("dispatch audited without a key"),
        on_block: &mut |_| panic!("disclosure checked without a key"),
    }
    .plan_deepseek_brief_with_env(&brief(), |_| None);
    assert_eq!(result, Ok(Outcome::NotConfigured));
}

#[test]
fn approved_request_carries_bearer_and_keeps_it_out_of_diagnostics() {
    let key = format!("test-only-{}", std::process::id());
    let brief = brief();
    let body = shape_brief(&brief, 0).unwrap();
    let response = serde_json::to_vec(&completion()).unwrap();
    let (result, reviewed, audits) = call(
        &brief,
        0,
        Some(&key),
        FakeTransport(|request: &Request<'_>| {
            assert_eq!(request.method, "POST");
            assert_eq!(request.url, "https://api.deepseek.com/chat/completions");
            assert_eq!(request.content_type, "application/json");
            assert_eq!(request.accept, "application/json");
            assert!(request.authorization() == format!("Bearer {key}"));
            assert!(!format!("{request:?} {request:#?}").contains(&key));
            assert_eq!(request.body, body);
            Response {
                status: 200,
                body: response.clone(),
            }
        }),
    );
    assert_eq!(result, parse_brief(&response, &brief).map(Outcome::Plan));
    assert_eq!(reviewed, [body]);
    assert_eq!(audits, [DispatchAudit::ResponseReceived(0)]);
    assert!(!format!("{result:?} {audits:?}").contains(&key));
}

#[test]
fn non_success_status_and_malformed_json_fail_without_a_plan() {
    let key = format!("test-only-{}", std::process::id());
    let brief = brief();
    let valid = serde_json::to_vec(&completion()).unwrap();
    let malformed = &valid[..valid.len() - 1];
    for (status, body, expected) in [
        (302, valid.as_slice(), Error::HttpStatus),
        (500, valid.as_slice(), Error::HttpStatus),
        (200, malformed, Error::InvalidEnvelope),
    ] {
        let (result, _, audits) = call(
            &brief,
            0,
            Some(&key),
            FakeTransport(|_: &Request<'_>| Response {
                status,
                body: body.to_vec(),
            }),
        );
        assert_eq!(result, Err(expected));
        assert_eq!(
            audits,
            [DispatchAudit::BriefFailed {
                at: 0,
                kind: expected
            }]
        );
    }
}

#[test]
fn whole_field_gate_names_system_instruction_rules() {
    let brief = brief();
    for (rules, rule) in [
        ("Use coarse evidence.\nReturn one object.", Reason::Control),
        ("Use sk-test-canary as evidence.", Reason::Credential),
        ("Use fixture@example as evidence.", Reason::Address),
        ("Use C:\\fixture as evidence.", Reason::Path),
    ] {
        assert_eq!(
            deepseek_request(&brief, 0, rules, 128),
            Err(Error::BriefDisclosureBlocked(BriefDisclosureBlock {
                field: BriefField::SystemInstructions,
                rule,
            }))
        );
    }
}

#[test]
fn sensitive_brief_fields_are_named_in_the_audit_and_never_sent() {
    for (canary, field) in [
        ("deepseek-flash", BriefField::Model),
        ("context=observed", BriefField::CoarseBrief),
        ("no_execution_authority", BriefField::SystemInstructions),
    ] {
        let mut adapter = fake_adapter(
            0,
            FakeTransport(|_: &Request<'_>| panic!("blocked brief reached transport")),
        );
        let mut events = Vec::new();
        let mut blocked = Vec::new();
        let result = TaintSet::new(vec![canary.into()]).during_plan(|| {
            GatedProvider {
                provider: &mut adapter,
                sensitive: &TaintSet::default(),
                approve: &mut |_| panic!("blocked brief reached host approval"),
                audit: &mut |event| events.push(event),
                on_block: &mut |at| blocked.push(at),
            }
            .plan_deepseek_brief_with_env(&brief(), |_| Some("test-only".into()))
        });
        let kind = Error::BriefDisclosureBlocked(BriefDisclosureBlock {
            field,
            rule: Reason::Sensitive,
        });
        assert_eq!(result, Err(kind));
        assert_eq!(events, [DispatchAudit::BriefFailed { at: 0, kind }]);
        assert_eq!(blocked, [0]);
        assert!(!format!("{result:?} {events:?}").contains(canary));
    }
}
