use std::time::Duration;

use cyberspine_ipc::{
    DialogueBackendPreference, DialogueSendReply, DialogueState, dialogue::MAX_DIALOGUE_QUERY_BYTES,
};
use serde::{Deserialize, Serialize};

use super::{resident_image, settings::settings_output, ui_client};

const MAX_REQUEST: u32 = (MAX_DIALOGUE_QUERY_BYTES as u32) + 256;

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
enum DialogueAction {
    Send { query: String },
    Reset,
    SetBackend { backend: DialogueBackendPreference },
}

#[derive(Serialize)]
struct DialogueBridgeReply {
    version: u32,
    connected: bool,
    send_reply: Option<DialogueSendReply>,
    state: Option<DialogueState>,
    notice: Option<&'static str>,
}

fn dialogue_reply(
    action: Option<DialogueAction>,
    read_state: impl FnOnce() -> Option<DialogueState>,
    send_query: impl FnOnce(String) -> Option<DialogueSendReply>,
    reset_state: impl FnOnce() -> Option<DialogueState>,
    set_backend: impl FnOnce(DialogueBackendPreference) -> Option<DialogueState>,
) -> DialogueBridgeReply {
    match action {
        None => {
            let state = read_state();
            DialogueBridgeReply {
                version: 1,
                connected: state.is_some(),
                send_reply: None,
                state,
                notice: None,
            }
        }
        Some(DialogueAction::Send { query }) => {
            let send_reply = send_query(query);
            let state = read_state();
            let notice = match send_reply {
                Some(DialogueSendReply::Busy) => Some("CyberSpine 正在回答上一句，请稍候。"),
                Some(DialogueSendReply::Denied) => Some("这条消息为空或包含不能发送的内容。"),
                Some(DialogueSendReply::NotConfigured) => {
                    Some("当前没有可用的对话模型，请先配置 DEEPSEEK_API_KEY 或安装本地 Codex。")
                }
                Some(DialogueSendReply::Unavailable) => {
                    Some("暂时无法发送消息，请确认后台正在运行且桌面已解锁。")
                }
                None => Some("暂时无法连接后台程序。"),
                Some(DialogueSendReply::Accepted { .. }) => None,
            };
            DialogueBridgeReply {
                version: 1,
                connected: send_reply.is_some() || state.is_some(),
                send_reply,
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
                notice: state
                    .is_none()
                    .then_some("暂时无法切换模型，请确认后台正在运行。"),
                state,
            }
        }
    }
}

/// Read dialogue state with `(null, 0)`, or send a UTF-8 JSON command:
/// `{"action":"send","query":"..."}`, `{"action":"reset"}`, or
/// `{"action":"set_backend","backend":"auto"|"deepseek"|"codex"}`.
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
                    if let DialogueAction::Send { query } = &parsed
                        && (query.trim().is_empty() || query.len() > MAX_DIALOGUE_QUERY_BYTES)
                    {
                        return Err(-1);
                    }
                    Some(parsed)
                }
                _ => return Err(-1),
            };
            let image = resident_image().map_err(|_| -2)?;
            let client =
                ui_client(image).map(|client| client.with_frame_timeout(Duration::from_secs(2)));
            Ok(dialogue_reply(
                action,
                || client.as_ref()?.dialogue_state(),
                |query| client.as_ref()?.dialogue_send(&query),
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
    fn dialogue_bridge_maps_send_rejections_and_disconnection_honestly() {
        let disconnected = dialogue_reply(
            Some(DialogueAction::Send {
                query: "你好".into(),
            }),
            || None,
            |_| None,
            || None,
            |_| None,
        );
        assert!(!disconnected.connected);
        assert_eq!(disconnected.notice, Some("暂时无法连接后台程序。"));

        let not_configured = dialogue_reply(
            Some(DialogueAction::Send {
                query: "你好".into(),
            }),
            || Some(DialogueState::default()),
            |_| Some(DialogueSendReply::NotConfigured),
            || None,
            |_| None,
        );
        assert!(not_configured.connected);
        assert!(not_configured.notice.unwrap().contains("DEEPSEEK_API_KEY"));
    }

    #[test]
    fn dialogue_bridge_rejects_empty_query_before_reading_config() {
        let mut output = [7u8; 4096];
        let empty_query = br#"{"action":"send","query":"   "}"#;
        // SAFETY: buffers are valid and disjoint for the declared sizes.
        let rc = unsafe {
            cyberspine_dialogue_v1(
                empty_query.as_ptr(),
                empty_query.len() as u32,
                output.as_mut_ptr(),
                output.len() as u32,
            )
        };
        assert_eq!(rc, -1);
        assert_eq!(output, [7u8; 4096]);
    }
}
