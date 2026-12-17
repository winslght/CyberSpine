//! Multi-turn DeepSeek Chat Completions transport for CyberSpine dialogue.

use super::{ChatError, ChatTurn, MAX_CHAT_REQUEST_BYTES, RefusalReason, validate_reply_text};
use crate::{
    Cancellation, Scheme, TransportError,
    deepseek::{API_KEY_ENV, BASE_URL, MODEL, PATH},
    endpoint::curl,
    http::valid_bearer,
    wire::{ChatReply, chat_reply, valid_brief_model},
};
use cyberspine_secrets::Secret;
use serde_json::{Value, json};
use std::{env, ffi::OsString, process::Command, time::Duration};

pub const MODEL_ENV: &str = "CYBERSPINE_DEEPSEEK_MODEL";
const MAX_COMPLETION_TOKENS: u16 = 1024;

mod credentials;
pub use credentials::{KeyStatus, clear_key, environment_key_present, key_status, save_key};

pub fn configuration() -> Result<(), ChatError> {
    key_status().configuration()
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
        || {
            let (_, key) = credentials::resolve().map_err(KeyStatus::chat_error)?;
            let model = env::var_os(MODEL_ENV)
                .filter(|model| !model.is_empty())
                .unwrap_or_else(|| MODEL.into());
            Ok((key, model))
        },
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
    configuration: impl FnOnce() -> Result<(Secret, OsString), ChatError>,
    post: impl FnOnce(&[u8], &str, usize, Duration, &Cancellation) -> Result<Vec<u8>, TransportError>,
) -> Result<String, ChatError> {
    if cancel.is_cancelled() {
        return Err(ChatError::Cancelled);
    }
    if system_prompt.trim().is_empty() || user_message.trim().is_empty() || timeout.is_zero() {
        return Err(ChatError::InvalidInput);
    }
    let (key, model) = configuration()?;
    let key = std::str::from_utf8(key.expose())
        .ok()
        .filter(|key| valid_bearer(key))
        .ok_or(ChatError::InvalidCredential)?;
    let model = model
        .into_string()
        .map_err(|_| ChatError::InvalidConfiguration)?;
    if !valid_brief_model(&model) {
        return Err(ChatError::InvalidConfiguration);
    }
    let (body, included_history) = shape_chat_body(&model, system_prompt, history, user_message)?;
    let authorization = format!("Bearer {key}");
    let reply_bytes = post(&body, &authorization, included_history, timeout, cancel)
        .map_err(map_transport_error)?;
    match chat_reply(&reply_bytes).map_err(map_wire_error)? {
        // Keep an echoed authorization value out of transcript and diagnostics.
        ChatReply::Text(content) if !content.contains(key) => validate_reply_text(&content),
        ChatReply::Text(_) => Err(ChatError::InvalidReply),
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

    fn synthetic_configuration() -> Result<(Secret, OsString), ChatError> {
        Ok((
            Secret::new(b"fixture".as_slice().into()).unwrap(),
            MODEL.into(),
        ))
    }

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
                synthetic_configuration,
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
    fn deepseek_chat_discards_a_reply_that_echoes_authorization() {
        assert_eq!(
            send_with(
                "sys",
                &[],
                "hi",
                Duration::from_secs(5),
                &Cancellation::default(),
                synthetic_configuration,
                |_, auth, _, _, _| {
                    let reply = json!({"choices": [{
                        "finish_reason": "stop",
                        "message": {"role": "assistant", "content": auth}
                    }]});
                    Ok(reply.to_string().into_bytes())
                }
            ),
            Err(ChatError::InvalidReply)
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
                || Err(ChatError::NotConfigured),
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
                synthetic_configuration,
                |_, auth, included, _, _| {
                    assert_eq!(included, 0);
                    assert_eq!(auth, "Bearer fixture");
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
                synthetic_configuration,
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
