use std::time::Duration;

use cyberspine_ipc::{
    DialogueBackendPreference, DialogueSendReply, DialogueState,
    dialogue::{
        DialogueDetails, DialogueSendFailure, MAX_DIALOGUE_QUERY_BYTES, UsageShareReply,
        UsageShareRequest,
    },
};
use serde::{Deserialize, Serialize};

use super::{resident_image, settings::settings_output, ui_client};

// A JSON encoder can escape a single ASCII byte as six characters.
const MAX_REQUEST: u32 = (MAX_DIALOGUE_QUERY_BYTES as u32) * 6 + 256;

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
enum DialogueAction {
    Send {
        query: String,
        backend: Option<DialogueBackendPreference>,
    },
    Details {
        message_id: Option<u64>,
    },
    ShareUsage {
        request: UsageShareRequest,
    },
    Reset,
    SetBackend {
        backend: DialogueBackendPreference,
    },
}

#[derive(Serialize)]
struct DialogueBridgeReply {
    version: u32,
    connected: bool,
    send_reply: Option<DialogueSendReply>,
    // Forward the resident's ordered transcript unchanged, including optional
    // process message kinds when provided by IPC. New kinds are opaque to the
    // bridge. The additive fields share the existing version 1 reply.
    state: Option<DialogueState>,
    details: Option<DialogueDetails>,
    notice: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    usage_share: Option<UsageShareReply>,
}

fn send_notice(
    result: Result<DialogueSendReply, DialogueSendFailure>,
    state: Option<&DialogueState>,
) -> Option<&'static str> {
    use DialogueSendFailure as Failure;
    use DialogueSendReply as Reply;

    Some(match result {
        Ok(Reply::Accepted { .. }) => return None,
        Ok(Reply::Busy) => "这一句没发出。上一句还在处理。",
        Ok(Reply::EmptyInput) => "请先输入要说的话。",
        Ok(Reply::InputTooLong) => "这条消息太长了，请精简后再发送。",
        Ok(Reply::Denied) => "隐私检查拦下了这条消息，消息和记录都没发出。请删去敏感内容后再试。",
        Ok(Reply::NotConfigured)
            if state.is_some_and(|state| {
                state.active_backend.is_none() && state.status_notice.is_some()
            }) =>
        {
            return None;
        }
        Ok(Reply::NotConfigured) => "这一句没发出。所选对话服务还没准备好。",
        Ok(Reply::Unavailable) => "后台没能把这句话交给对话服务，请稍后再试。",
        Ok(Reply::ServiceChanged) => "当前对话服务已变更。要重试，请先选回原来的服务。",
        Ok(Reply::DesktopUnavailable) => "后台读不到桌面状态，这一句没发出。",
        Ok(Reply::SessionBlocked) => {
            "本机状态暂时不允许发送。请确认桌面已解锁、记录正在运行，再试一次。"
        }
        Err(Failure::CannotConnect) => "连不上 CyberSpine 后台，消息还没交给它。",
        Err(Failure::Disconnected) => {
            "和 CyberSpine 后台的连接断开了，没收到接单确认。重试前请先看对话记录。"
        }
        Err(Failure::TimedOut) => "等 CyberSpine 后台接单确认超时了。重试前请先看对话记录。",
        Err(Failure::InvalidReply) => "读不懂 CyberSpine 后台的接单回复。重试前请先看对话记录。",
        Err(Failure::Unavailable) => "CyberSpine 后台的对话功能暂时不可用。",
    })
}

fn dialogue_reply(
    action: Option<DialogueAction>,
    read_state: impl FnOnce() -> Option<DialogueState>,
    read_details: impl FnOnce(Option<u64>) -> Option<DialogueDetails>,
    send_query: impl FnOnce(
        String,
        Option<DialogueBackendPreference>,
    ) -> Result<DialogueSendReply, DialogueSendFailure>,
    reset_state: impl FnOnce() -> Option<DialogueState>,
    set_backend: impl FnOnce(DialogueBackendPreference) -> Option<DialogueState>,
) -> DialogueBridgeReply {
    match action {
        Some(DialogueAction::ShareUsage { .. }) => unreachable!("handled by bridge"),
        None => {
            let state = read_state();
            DialogueBridgeReply {
                version: 1,
                connected: state.is_some(),
                send_reply: None,
                details: None,
                usage_share: None,
                state,
                notice: None,
            }
        }
        Some(DialogueAction::Details { message_id }) => {
            let details = read_details(message_id);
            DialogueBridgeReply {
                version: 1,
                connected: details.is_some(),
                send_reply: None,
                state: None,
                notice: details.is_none().then_some("暂时看不到这次的发送详情。"),
                details,
                usage_share: None,
            }
        }
        Some(DialogueAction::Send { query, backend }) => {
            let result = send_query(query, backend);
            let state = read_state();
            let notice = send_notice(result, state.as_ref());
            let send_reply = result.ok();
            DialogueBridgeReply {
                version: 1,
                connected: send_reply.is_some() || state.is_some(),
                send_reply,
                details: None,
                usage_share: None,
                state,
                notice,
            }
        }
        Some(DialogueAction::Reset) => {
            let state = reset_state();
            DialogueBridgeReply {
                version: 1,
                connected: state.is_some(),
                send_reply: None,
                details: None,
                usage_share: None,
                notice: state
                    .is_none()
                    .then_some("暂时无法重置对话，请确认后台正在运行。"),
                state,
            }
        }
        Some(DialogueAction::SetBackend { backend }) => {
            let state = set_backend(backend);
            DialogueBridgeReply {
                version: 1,
                connected: state.is_some(),
                send_reply: None,
                details: None,
                usage_share: None,
                notice: state
                    .is_none()
                    .then_some("暂时无法切换模型，请确认后台正在运行。"),
                state,
            }
        }
    }
}

/// Read dialogue state with `(null, 0)`, or send a UTF-8 JSON command:
/// `{"action":"send","query":"..."}`, `{"action":"details","message_id":1}`, `{"action":"reset"}`, or
/// `{"action":"set_backend","backend":"auto"|"installed_codex"|"bundled_codex"|"deep_seek"}`.
///
/// # Safety
/// A non-null input must be readable for `length` bytes and remain unchanged
/// during the call. The output must be writable for `capacity` bytes and have
/// exclusive access during the call. The buffers must not overlap.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn cyberspine_dialogue_v1(
    input: *const u8,
    length: u32,
    output: *mut u8,
    capacity: u32,
) -> i32 {
    // SAFETY: the caller supplies the output buffer, validated inside settings_output.
    unsafe {
        settings_output(output, capacity, || {
            let action = match (input.is_null(), length) {
                (true, 0) => None,
                (false, 1..=MAX_REQUEST) => {
                    // SAFETY: the caller supplies the input buffer with the declared length.
                    let bytes = std::slice::from_raw_parts(input, length as usize);
                    let parsed: DialogueAction = serde_json::from_slice(bytes).map_err(|_| -1)?;
                    if let DialogueAction::Send { query, .. } = &parsed
                        && let Some(reply) = DialogueSendReply::invalid_query(query)
                    {
                        return Ok(DialogueBridgeReply {
                            version: 1,
                            connected: false,
                            send_reply: Some(reply),
                            state: None,
                            details: None,
                            usage_share: None,
                            notice: send_notice(Ok(reply), None),
                        });
                    }
                    Some(parsed)
                }
                _ => return Err(-1),
            };
            let image = resident_image().map_err(|_| -2)?;
            let client =
                ui_client(image).map(|client| client.with_frame_timeout(Duration::from_secs(2)));
            if let Some(DialogueAction::ShareUsage { request }) = action {
                let usage_share = client
                    .as_ref()
                    .and_then(|client| client.dialogue_share_usage(request));
                return Ok(DialogueBridgeReply {
                    version: 1,
                    connected: usage_share.is_some(),
                    send_reply: None,
                    state: None,
                    details: None,
                    usage_share,
                    notice: None,
                });
            }
            Ok(dialogue_reply(
                action,
                || client.as_ref()?.dialogue_state(),
                |message_id| client.as_ref()?.dialogue_details(message_id),
                |query, backend| {
                    client
                        .as_ref()
                        .ok_or(DialogueSendFailure::CannotConnect)?
                        .dialogue_send_for(&query, backend)
                },
                || client.as_ref()?.dialogue_reset(),
                |backend| client.as_ref()?.dialogue_set_backend(backend),
            ))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dialogue_bridge_accepts_winui_provider_names() {
        use cyberspine_ipc::DialogueBackendKind;
        for (wire, preference, kind, active) in [
            (
                "auto",
                DialogueBackendPreference::Auto,
                DialogueBackendKind::Codex,
                "codex",
            ),
            (
                "installed_codex",
                DialogueBackendPreference::InstalledCodex,
                DialogueBackendKind::Codex,
                "codex",
            ),
            (
                "bundled_codex",
                DialogueBackendPreference::BundledCodex,
                DialogueBackendKind::Codex,
                "codex",
            ),
            (
                "deep_seek",
                DialogueBackendPreference::DeepSeek,
                DialogueBackendKind::DeepSeek,
                "deep_seek",
            ),
        ] {
            let command = serde_json::from_value(serde_json::json!({
                "action": "set_backend", "backend": wire
            }))
            .unwrap();
            let reply = dialogue_reply(
                Some(command),
                || None,
                |_| None,
                |_, _| Err(DialogueSendFailure::Unavailable),
                || None,
                |requested| {
                    assert_eq!(requested, preference);
                    Some(DialogueState {
                        preference: requested,
                        active_backend: Some(kind),
                        ..Default::default()
                    })
                },
            );
            let reply = serde_json::to_value(reply).unwrap();
            assert_eq!(reply["state"]["preference"], wire);
            assert_eq!(reply["state"]["active_backend"], active);
        }
    }

    #[test]
    fn dialogue_bridge_defaults_fields_for_legacy_residents() {
        let state = serde_json::from_value(serde_json::json!({
            "preference": "codex",
            "active_backend": "codex",
            "deepseek_ready": true,
            "codex_ready": true,
            "busy": false,
            "status_notice": null,
            "messages": []
        }))
        .expect("an older resident can omit both Codex fields");
        let reply = dialogue_reply(
            None,
            || Some(state),
            |_| None,
            |_, _| Err(DialogueSendFailure::Unavailable),
            || None,
            |_| None,
        );
        let json = serde_json::to_value(reply).unwrap();
        assert_eq!(json["version"], 1);
        assert_eq!(json["connected"], true);
        assert_eq!(json["state"]["codex_ready"], true);
        assert_eq!(json["state"]["codex_source"], "none");
        assert!(json["state"]["codex_version"].is_null());
        assert!(json["state"].get("codex_status").is_none());
        assert!(json["state"].get("codex_quota").is_none());
    }

    #[test]
    fn dialogue_bridge_keeps_resident_events_and_transcript_order() {
        let messages = serde_json::json!([
            {"id": 3, "at_ms": 100, "role": "user", "text": "今天用了什么？",
             "backend": "codex", "context_used": false},
            {"id": 4, "at_ms": 101, "role": "system_notice", "text": "这轮查了今天的应用活动。",
             "backend": "codex", "context_used": false},
            {"id": 5, "at_ms": 102, "role": "system_notice", "kind": "codex_process",
             "text": "正在做：核对活动。", "backend": "codex", "context_used": false},
            {"id": 6, "at_ms": 103, "role": "system_notice", "kind": "codex_error",
             "text": "当前网络似乎连不上。", "backend": "codex", "context_used": false}
        ]);
        let mut wire_state = serde_json::to_value(DialogueState::default()).unwrap();
        wire_state["messages"] = messages;
        wire_state["codex_status"] = serde_json::json!("active");
        wire_state["codex_quota"] = serde_json::json!({
            "primary": {"remaining_percent": 22, "duration_minutes": 300, "resets_at_unix_seconds": 1765800000i64},
            "secondary": null
        });
        let state: DialogueState = serde_json::from_value(wire_state.clone()).unwrap();
        assert!(state.bounded());
        let reply = dialogue_reply(
            None,
            || Some(state),
            |_| None,
            |_, _| Err(DialogueSendFailure::Unavailable),
            || None,
            |_| None,
        );
        let json = serde_json::to_value(reply).unwrap();
        assert_eq!(json["version"], 1);
        assert_eq!(json["connected"], true);
        assert_eq!(json["state"], wire_state);
    }

    #[test]
    fn dialogue_bridge_maps_send_rejections_and_disconnection_honestly() {
        let disconnected = dialogue_reply(
            Some(DialogueAction::Send {
                query: "你好".into(),
                backend: None,
            }),
            || None,
            |_| None,
            |_, _| Err(DialogueSendFailure::Disconnected),
            || None,
            |_| None,
        );
        assert!(!disconnected.connected);
        assert!(disconnected.notice.unwrap().contains("没收到接单确认"));

        let not_configured = dialogue_reply(
            Some(DialogueAction::Send {
                query: "你好".into(),
                backend: None,
            }),
            || Some(DialogueState::default()),
            |_| None,
            |_, _| Ok(DialogueSendReply::NotConfigured),
            || None,
            |_| None,
        );
        assert!(not_configured.connected);
        assert!(
            not_configured
                .notice
                .unwrap()
                .contains("所选对话服务还没准备好")
        );

        let unsafe_config = dialogue_reply(
            Some(DialogueAction::Send {
                query: "你好".into(),
                backend: None,
            }),
            || {
                Some(DialogueState {
                    status_notice: Some("查记录模式没有启动。请让开发者恢复只读配置。".into()),
                    ..DialogueState::default()
                })
            },
            |_| None,
            |_, _| Ok(DialogueSendReply::NotConfigured),
            || None,
            |_| None,
        );
        assert!(unsafe_config.notice.is_none());
        assert!(unsafe_config.state.unwrap().status_notice.is_some());
    }

    #[test]
    fn dialogue_send_notices_distinguish_failures_before_and_after_handoff() {
        use DialogueSendFailure as Failure;
        use DialogueSendReply as Reply;
        for (result, reason) in [
            (Err(Failure::CannotConnect), "消息还没交给它"),
            (Err(Failure::Disconnected), "没收到接单确认"),
            (Err(Failure::TimedOut), "接单确认超时"),
            (Err(Failure::InvalidReply), "读不懂"),
            (Err(Failure::Unavailable), "对话功能暂时不可用"),
            (Ok(Reply::ServiceChanged), "选回原来的服务"),
            (Ok(Reply::Busy), "上一句还在处理"),
            (Ok(Reply::Denied), "隐私检查拦下"),
            (Ok(Reply::DesktopUnavailable), "读不到桌面状态"),
            (Ok(Reply::SessionBlocked), "请确认桌面已解锁"),
            (Ok(Reply::Unavailable), "没能把这句话交给对话服务"),
        ] {
            assert!(send_notice(result, None).unwrap().contains(reason));
        }
        assert_eq!(
            send_notice(Ok(Reply::Accepted { message_id: 1 }), None),
            None
        );
    }

    #[test]
    fn dialogue_bridge_explains_invalid_input_before_reading_config() {
        let long_query = "字".repeat(MAX_DIALOGUE_QUERY_BYTES / 3 + 1);
        for (query, tag, notice) in [
            ("   ", "empty_input", "请先输入要说的话。"),
            (
                &long_query,
                "input_too_long",
                "这条消息太长了，请精简后再发送。",
            ),
        ] {
            let mut output = [7u8; 4096];
            let input =
                serde_json::to_vec(&serde_json::json!({"action": "send", "query": query})).unwrap();
            // SAFETY: buffers are valid and disjoint for the declared sizes.
            let rc = unsafe {
                cyberspine_dialogue_v1(
                    input.as_ptr(),
                    input.len() as u32,
                    output.as_mut_ptr(),
                    output.len() as u32,
                )
            };
            assert!(rc > 0, "expected an input notice, got FFI status {rc}");
            let reply: serde_json::Value = serde_json::from_slice(&output[..rc as usize]).unwrap();
            assert_eq!(reply["notice"], notice);
            assert_eq!(reply["send_reply"], tag);
            assert_eq!(reply["connected"], false);
        }
    }
}
