//! Multi-turn DeepSeek Chat Completions transport for CyberSpine dialogue.

use super::{ChatError, ChatTurn, MAX_CHAT_REQUEST_BYTES, RefusalReason, validate_reply_text};
use crate::{
    Cancellation, Scheme, TransportError,
    deepseek::{API_KEY_ENV, BASE_URL, MODEL, PATH},
    endpoint::curl,
    http::valid_bearer,
    wire::{ChatReply, chat_reply, valid_brief_model},
};
use serde_json::{Value, json};
use std::{env, ffi::OsString, process::Command, time::Duration};

pub const MODEL_ENV: &str = "CYBERSPINE_DEEPSEEK_MODEL";
const MAX_COMPLETION_TOKENS: u16 = 1024;

pub fn is_configured() -> bool {
    is_configured_with(|name| env::var_os(name))
}

fn is_configured_with(lookup: impl Fn(&str) -> Option<OsString>) -> bool {
    lookup(API_KEY_ENV).is_some_and(|value| !value.is_empty())
}

pub fn send(
    system_prompt: &str,
    history: &[ChatTurn],
    user_message: &str,
    timeout: Duration,
    cancel: &Cancellation,
    on_attempt: &mut dyn FnMut(usize),
) -> Result<String, ChatError> {
    send_with(
        system_prompt,
        history,
        user_message,
        timeout,
        cancel,
        |name| env::var_os(name),
        |body, auth, included_history, timeout, cancel| {
            on_attempt(included_history);
            let endpoint = format!("{BASE_URL}{PATH}");
            curl::post(
                curl::Post {
                    url: &endpoint,
                    scheme: Scheme::Https,
                    authorization: auth,
                    body,
                    success: 200..=299,
                },
                timeout,
                cancel,
                curl::system_curl as fn() -> Result<Command, TransportError>,
            )
            .map(|(_, bytes)| bytes)
        },
    )
}

fn send_with(
    system_prompt: &str,
    history: &[ChatTurn],
    user_message: &str,
    timeout: Duration,
    cancel: &Cancellation,
    lookup: impl Fn(&str) -> Option<OsString>,
    post: impl FnOnce(&[u8], &str, usize, Duration, &Cancellation) -> Result<Vec<u8>, TransportError>,
) -> Result<String, ChatError> {
    if cancel.is_cancelled() {
        return Err(ChatError::Cancelled);
    }
    if system_prompt.trim().is_empty() || user_message.trim().is_empty() || timeout.is_zero() {
        return Err(ChatError::InvalidInput);
    }
    let Some(key) = lookup(API_KEY_ENV).filter(|key| !key.is_empty()) else {
        return Err(ChatError::NotConfigured);
    };
    let key = key
        .into_string()
        .map_err(|_| ChatError::InvalidCredential)?;
    if !valid_bearer(&key) {
        return Err(ChatError::InvalidCredential);
    }
    let model = match lookup(MODEL_ENV).filter(|m| !m.is_empty()) {
        Some(custom) => {
            let custom = custom
                .into_string()
                .map_err(|_| ChatError::InvalidConfiguration)?;
            if !valid_brief_model(&custom) {
                return Err(ChatError::InvalidConfiguration);
            }
            custom
        }
        None => MODEL.to_owned(),
    };
    let (body, included_history) = shape_chat_body(&model, system_prompt, history, user_message)?;
    let authorization = format!("Bearer {key}");
    let reply_bytes = post(&body, &authorization, included_history, timeout, cancel)
        .map_err(map_transport_error)?;
    match chat_reply(&reply_bytes).map_err(map_wire_error)? {
        ChatReply::Text(content) => validate_reply_text(&content),
        ChatReply::Empty => Err(ChatError::InvalidReply),
        ChatReply::Refused => Err(ChatError::ProviderRefusal(RefusalReason::ModelDeclined)),
        ChatReply::Filtered => Err(ChatError::ProviderRefusal(RefusalReason::SafetyPolicy)),
    }
}

fn shape_chat_body(
    model: &str,
    system_prompt: &str,
    history: &[ChatTurn],
    user_message: &str,
) -> Result<(Vec<u8>, usize), ChatError> {
    // Keep the system prompt and current grounded user message intact; trim oldest history if needed.
    for start in 0..=history.len() {
        let mut messages = Vec::with_capacity(2 + history.len() - start);
        messages.push(json!({ "role": "system", "content": system_prompt }));
        for turn in &history[start..] {
            messages.push(json!({ "role": turn.role.as_str(), "content": turn.content }));
        }
        messages.push(json!({ "role": "user", "content": user_message }));
        let body: Value = json!({
            "model": model,
            "messages": messages,
            "stream": false,
            "thinking": { "type": "disabled" },
            "max_tokens": MAX_COMPLETION_TOKENS,
        });
        let bytes = body.to_string().into_bytes();
        if bytes.len() <= MAX_CHAT_REQUEST_BYTES {
            return Ok((bytes, history.len() - start));
        }
    }
    Err(ChatError::TooLarge)
}

fn map_transport_error(error: TransportError) -> ChatError {
    match error {
        TransportError::Timeout => ChatError::Timeout,
        TransportError::Cancelled => ChatError::Cancelled,
        TransportError::Offline => ChatError::Offline,
        TransportError::HttpStatus => ChatError::HttpStatus,
        TransportError::TooLarge => ChatError::TooLarge,
        TransportError::InvalidEnvelope | TransportError::Refused => ChatError::InvalidReply,
        TransportError::MissingCredential => ChatError::NotConfigured,
        TransportError::InvalidCredential => ChatError::InvalidCredential,
        TransportError::Unavailable | TransportError::Transient => ChatError::Unavailable,
    }
}

fn map_wire_error(error: crate::Error) -> ChatError {
    match error {
        crate::Error::ForbiddenAction => ChatError::ForbiddenAction,
        crate::Error::TooLarge => ChatError::TooLarge,
        _ => ChatError::InvalidReply,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dialogue::ChatRole;

    #[test]
    fn trims_oldest_history_to_stay_within_request_budget() {
        let big = "a".repeat(9 * 1024);
        let history = vec![
            ChatTurn {
                role: ChatRole::User,
                content: format!("old-turn-{}", big),
            },
            ChatTurn {
                role: ChatRole::Assistant,
                content: format!("old-reply-{}", big),
            },
            ChatTurn {
                role: ChatRole::User,
                content: "recent-question".into(),
            },
            ChatTurn {
                role: ChatRole::Assistant,
                content: "recent-answer".into(),
            },
        ];
        let (body, included) =
            shape_chat_body("deepseek-flash", "system", &history, "latest").unwrap();
        assert_eq!(included, 3);
        assert!(body.len() <= MAX_CHAT_REQUEST_BYTES);
        let text = String::from_utf8(body).unwrap();
        assert!(!text.contains("old-turn-"));
        assert!(text.contains("recent-question"));
        assert!(text.contains("latest"));
    }

    #[test]
    fn deepseek_chat_distinguishes_filtering_from_an_explicit_refusal() {
        let ask = |finish_reason, message| {
            let reply = json!({"choices": [{"finish_reason": finish_reason, "message": message}]});
            send_with(
                "sys",
                &[],
                "hi",
                Duration::from_secs(5),
                &Cancellation::default(),
                |key| (key == API_KEY_ENV).then(|| OsString::from("test-key")),
                |_, _, _, _, _| Ok(reply.to_string().into_bytes()),
            )
        };
        let explicit = ask(
            "stop",
            json!({"role":"assistant", "refusal":"provider details"}),
        );
        let filtered = ask(
            "content_filter",
            json!({"role":"assistant", "content":null}),
        );
        assert_eq!(
            explicit,
            Err(ChatError::ProviderRefusal(RefusalReason::ModelDeclined))
        );
        assert_eq!(
            filtered,
            Err(ChatError::ProviderRefusal(RefusalReason::SafetyPolicy))
        );
    }

    #[test]
    fn deepseek_chat_rejects_missing_key_tool_calls_and_control_chars() {
        let cancel = Cancellation::default();
        assert_eq!(
            send_with(
                "sys",
                &[],
                "hi",
                Duration::from_secs(5),
                &cancel,
                |_| None,
                |_, _, _, _, _| unreachable!()
            ),
            Err(ChatError::NotConfigured)
        );

        let tool_reply = json!({
            "choices": [{
                "finish_reason": "tool_calls",
                "message": {
                    "role": "assistant",
                    "content": null,
                    "tool_calls": [{"id": "1"}]
                }
            }]
        })
        .to_string()
        .into_bytes();
        assert_eq!(
            send_with(
                "sys",
                &[],
                "hi",
                Duration::from_secs(5),
                &cancel,
                |k| (k == API_KEY_ENV).then(|| OsString::from("test-key")),
                |_, auth, included, _, _| {
                    assert_eq!(included, 0);
                    assert_eq!(auth, "Bearer test-key");
                    Ok(tool_reply)
                }
            ),
            Err(ChatError::ForbiddenAction)
        );

        let valid_reply = json!({
            "choices": [{
                "finish_reason": "stop",
                "message": {
                    "role": "assistant",
                    "reasoning_content": "internal thought",
                    "content": "你今天主要在用 Code.exe。"
                }
            }]
        })
        .to_string()
        .into_bytes();
        assert_eq!(
            send_with(
                "sys",
                &[ChatTurn {
                    role: ChatRole::User,
                    content: "你好".into()
                }],
                "今天用了什么？",
                Duration::from_secs(5),
                &cancel,
                |k| (k == API_KEY_ENV).then(|| OsString::from("test-key")),
                |body, _, included, _, _| {
                    assert_eq!(included, 1);
                    let v: Value = serde_json::from_slice(body).unwrap();
                    assert_eq!(v["model"], "deepseek-flash");
                    assert_eq!(v["thinking"], json!({"type": "disabled"}));
                    assert_eq!(v["messages"].as_array().unwrap().len(), 3);
                    Ok(valid_reply)
                }
            ),
            Ok("你今天主要在用 Code.exe。".to_owned())
        );
    }
}
