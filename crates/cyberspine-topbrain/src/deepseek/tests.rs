use super::*;
use crate::{Advice, Judgment};
use cyberspine_core::Availability;
use serde_json::{Value, json};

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
fn deepseek_request_keeps_the_openai_brief_shape_without_store() {
    assert_eq!(BASE_URL, "https://api.deepseek.com");
    assert_eq!(PATH, "/chat/completions");
    let brief = brief();
    let request: Value = serde_json::from_slice(&shape_brief(&brief, 0).unwrap()).unwrap();
    assert_eq!(request["model"], "deepseek-flash");
    assert!(request.get("store").is_none());

    let mut openai = wire::shape_brief(MODEL, &brief, 0).unwrap();
    assert_eq!(
        openai.as_object_mut().unwrap().remove("store"),
        Some(json!(false))
    );
    assert_eq!(request, openai);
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
