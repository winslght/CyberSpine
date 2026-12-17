//! Authenticated UI-role dialogue transport for CyberSpine's resident session.

use super::{ClientFailure, Connector, ReadClient, Role, Token, VERSION, View, next_request_id};
use serde::{Deserialize, Serialize};

pub const MAX_DIALOGUE_QUERY_BYTES: usize = 1024;
pub const MAX_DIALOGUE_MESSAGES: usize = 32;
pub const MAX_DIALOGUE_TEXT_BYTES: usize = 8 * 1024;
pub const MAX_DIALOGUE_NOTICE_BYTES: usize = 512;
pub(super) const MAX_DIALOGUE_REPLY: usize = 64 * 1024;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DialogueBackendPreference {
    #[default]
    Auto,
    #[serde(alias = "deepseek")]
    DeepSeek,
    Codex,
    InstalledCodex,
    BundledCodex,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DialogueBackendKind {
    DeepSeek,
    Codex,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DialogueRole {
    User,
    Assistant,
    SystemNotice,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DialogueMessage {
    pub id: u64,
    pub at_ms: i64,
    pub role: DialogueRole,
    /// Optional kind for resident-authored messages. Readers may ignore unknown kinds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    pub text: String,
    pub backend: Option<DialogueBackendKind>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub codex_source: Option<CodexSource>,
    pub context_used: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DeepSeekKeyStatus {
    Stored,
    Environment,
    Missing,
    InvalidStored,
    InvalidEnvironment,
    Unavailable,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CodexSource {
    Installed,
    Bundled,
    Checking,
    Unavailable,
    #[default]
    None,
}

/// Outcome of the local readiness probe for one Codex option.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CodexProbeStatus {
    Checking,
    Ready,
    ProgramNotFound,
    StartupFailed,
    TimedOut,
    VersionTooOld,
    VersionUnknown,
    Incompatible,
    AuthenticationRequired,
    ConfigurationBlocked,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CodexThreadStatus {
    #[default]
    Unknown,
    Idle,
    Active,
    WaitingOnApproval,
    WaitingOnUserInput,
    Unavailable,
    Disconnected,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CodexQuotaWindow {
    pub remaining_percent: u8,
    pub duration_minutes: Option<i64>,
    pub resets_at_unix_seconds: Option<i64>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CodexQuota {
    pub primary: Option<CodexQuotaWindow>,
    pub secondary: Option<CodexQuotaWindow>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DialogueState {
    pub preference: DialogueBackendPreference,
    pub active_backend: Option<DialogueBackendKind>,
    pub deepseek_ready: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deepseek_key_status: Option<DeepSeekKeyStatus>,
    pub codex_ready: bool,
    /// Source of the usable Codex, or its discovery state if none was selected.
    #[serde(default)]
    pub codex_source: CodexSource,
    #[serde(default)]
    pub codex_version: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub codex_bundled_needs_login: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub codex_checking: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub codex_installed_probe: Option<CodexProbeStatus>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub codex_bundled_probe: Option<CodexProbeStatus>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub codex_installed_notice: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub codex_bundled_notice: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub initial_selection_notice: Option<String>,
    /// Send gate for an outstanding local request or active server thread.
    pub busy: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub codex_status: Option<CodexThreadStatus>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub codex_quota: Option<CodexQuota>,
    pub status_notice: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn_outcome: Option<DialogueTurnOutcome>,
    pub messages: Vec<DialogueMessage>,
}

/// Completion of the most recent ordinary send, correlated with its acceptance.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DialogueTurnOutcome {
    pub message_id: u64,
    pub failure: Option<String>,
}

impl DialogueState {
    pub fn bounded(&self) -> bool {
        self.codex_version.as_deref().is_none_or(|version| {
            !version.is_empty()
                && version.len() <= 64
                && version
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || b".+-".contains(&byte))
        }) && self.codex_quota.is_none_or(|quota| {
            [quota.primary, quota.secondary]
                .into_iter()
                .flatten()
                .all(|window| window.remaining_percent <= 100)
        }) && self.messages.len() <= MAX_DIALOGUE_MESSAGES
            && self
                .messages
                .iter()
                .all(|msg| msg.text.len() <= MAX_DIALOGUE_TEXT_BYTES)
            && self.turn_outcome.as_ref().is_none_or(|outcome| {
                outcome
                    .failure
                    .as_ref()
                    .is_none_or(|notice| notice.len() <= MAX_DIALOGUE_NOTICE_BYTES)
            })
            && [
                &self.status_notice,
                &self.codex_installed_notice,
                &self.codex_bundled_notice,
                &self.initial_selection_notice,
            ]
            .into_iter()
            .flatten()
            .all(|notice| notice.len() <= MAX_DIALOGUE_NOTICE_BYTES)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DialogueSendReply {
    Accepted { message_id: u64 },
    Busy,
    EmptyInput,
    InputTooLong,
    Denied,
    NotConfigured,
    Unavailable,
    ServiceChanged,
    DesktopUnavailable,
    SessionBlocked,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DialogueSendFailure {
    CannotConnect,
    Disconnected,
    TimedOut,
    InvalidReply,
    Unavailable,
}

impl DialogueSendReply {
    pub fn invalid_query(query: &str) -> Option<Self> {
        if query.trim().is_empty() {
            Some(Self::EmptyInput)
        } else if query.len() > MAX_DIALOGUE_QUERY_BYTES {
            Some(Self::InputTooLong)
        } else {
            None
        }
    }
}

pub const MAX_DIALOGUE_CONTEXT_BYTES: usize = 6 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DialogueDelivery {
    Preview,
    Pending,
    NotConfigured,
    Unavailable,
    Denied,
    NotSent,
    Unconfirmed,
    Answered,
    Withheld,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DialogueDetails {
    pub backend: Option<DialogueBackendKind>,
    pub delivery: DialogueDelivery,
    pub activity: Option<String>,
    /// Resident-authored explanation of the send attempt or local query.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_notice: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub usage_share_payload: Option<String>,
    pub filtered_lines: usize,
    pub limited: bool,
    pub history_messages: usize,
    pub omitted_history_messages: usize,
}

impl DialogueDetails {
    pub(super) fn bounded(&self) -> bool {
        self.activity
            .as_ref()
            .is_none_or(|text| text.len() <= MAX_DIALOGUE_CONTEXT_BYTES)
            && self
                .usage_share_payload
                .as_ref()
                .is_none_or(|payload| payload.len() <= MAX_DIALOGUE_CONTEXT_BYTES)
            && self
                .source_notice
                .as_ref()
                .is_none_or(|text| text.len() <= MAX_DIALOGUE_NOTICE_BYTES)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum UsageShareRequest {
    Prepare { message_id: u64 },
    Confirm { token: String, remember: bool },
    Cancel { token: String },
    Grant,
    Revoke,
}

impl UsageShareRequest {
    fn bounded(&self) -> bool {
        match self {
            Self::Confirm { token, .. } | Self::Cancel { token } => {
                token.len() == 32 && token.bytes().all(|byte| byte.is_ascii_hexdigit())
            }
            _ => true,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case", deny_unknown_fields)]
pub enum UsageShareReply {
    Confirmation {
        token: String,
        recipient: String,
        account: String,
        payload: String,
    },
    Grant {
        description: Option<String>,
    },
    Accepted,
    Closed,
    Rejected {
        notice: String,
    },
}

pub trait DialogueHandler: Send + Sync {
    fn state(&self) -> Option<DialogueState>;
    fn details(&self, message_id: Option<u64>) -> Option<DialogueDetails>;
    fn send(&self, query: String) -> DialogueSendReply;
    fn send_for(
        &self,
        query: String,
        expected: Option<DialogueBackendPreference>,
    ) -> DialogueSendReply {
        if expected.is_some() {
            DialogueSendReply::ServiceChanged
        } else {
            self.send(query)
        }
    }
    fn share_usage(&self, _request: UsageShareRequest) -> Option<UsageShareReply> {
        None
    }
    fn reset(&self) -> Option<DialogueState>;
    fn set_backend(&self, backend: DialogueBackendPreference) -> Option<DialogueState>;
}

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub(super) enum DialogueMethod {
    #[serde(rename = "dialogue_state")]
    State,
    #[serde(rename = "dialogue_details")]
    Details,
    #[serde(rename = "dialogue_send")]
    Send,
    #[serde(rename = "dialogue_reset")]
    Reset,
    #[serde(rename = "dialogue_set_backend")]
    SetBackend,
    #[serde(rename = "dialogue_share_usage")]
    ShareUsage,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct DialogueFrame {
    pub(super) version: u8,
    pub(super) token: Token,
    pub(super) method: DialogueMethod,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) query: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) request_id: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) backend: Option<DialogueBackendPreference>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) message_id: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) usage_share: Option<UsageShareRequest>,
}

pub(super) enum DialogueCommand {
    State,
    Details {
        message_id: Option<u64>,
    },
    Send {
        query: String,
        request_id: u64,
        expected: Option<DialogueBackendPreference>,
    },
    Reset,
    SetBackend {
        backend: DialogueBackendPreference,
    },
    ShareUsage(UsageShareRequest),
}

impl DialogueFrame {
    pub(super) fn into_command(self) -> Option<DialogueCommand> {
        if self.method != DialogueMethod::Details && self.message_id.is_some() {
            return None;
        }
        if self.method != DialogueMethod::ShareUsage && self.usage_share.is_some() {
            return None;
        }
        match self.method {
            DialogueMethod::ShareUsage => {
                let request = self.usage_share?;
                (self.query.is_none()
                    && self.request_id.is_none()
                    && self.backend.is_none()
                    && request.bounded())
                .then_some(DialogueCommand::ShareUsage(request))
            }
            DialogueMethod::State => {
                (self.query.is_none() && self.request_id.is_none() && self.backend.is_none())
                    .then_some(DialogueCommand::State)
            }
            DialogueMethod::Details => {
                (self.query.is_none() && self.request_id.is_none() && self.backend.is_none())
                    .then_some(DialogueCommand::Details {
                        message_id: self.message_id,
                    })
            }
            DialogueMethod::Send => {
                let query = self.query?;
                let request_id = self.request_id?;
                Some(DialogueCommand::Send {
                    query,
                    request_id,
                    expected: self.backend,
                })
            }
            DialogueMethod::Reset => {
                (self.query.is_none() && self.request_id.is_none() && self.backend.is_none())
                    .then_some(DialogueCommand::Reset)
            }
            DialogueMethod::SetBackend => {
                let backend = self.backend?;
                (self.query.is_none() && self.request_id.is_none())
                    .then_some(DialogueCommand::SetBackend { backend })
            }
        }
    }
}

impl<C: Connector> ReadClient<C> {
    pub fn dialogue_state(&self) -> Option<DialogueState> {
        if self.role != Role::Ui {
            return None;
        }
        let frame = DialogueFrame {
            version: VERSION,
            token: self.token,
            method: DialogueMethod::State,
            query: None,
            request_id: None,
            backend: None,
            message_id: None,
            usage_share: None,
        };
        match self
            .exchange(frame, self.timeout, MAX_DIALOGUE_REPLY)
            .ok()?
        {
            View::DialogueState(state) if state.bounded() => Some(state),
            _ => None,
        }
    }

    pub fn dialogue_details(&self, message_id: Option<u64>) -> Option<DialogueDetails> {
        if self.role != Role::Ui {
            return None;
        }
        let frame = DialogueFrame {
            version: VERSION,
            token: self.token,
            method: DialogueMethod::Details,
            query: None,
            request_id: None,
            backend: None,
            message_id,
            usage_share: None,
        };
        match self
            .exchange(frame, self.timeout, MAX_DIALOGUE_REPLY)
            .ok()?
        {
            View::DialogueDetails(details) if details.bounded() => Some(details),
            _ => None,
        }
    }

    pub fn dialogue_send(&self, query: &str) -> Option<DialogueSendReply> {
        self.dialogue_send_for(query, None).ok()
    }

    pub fn dialogue_send_for(
        &self,
        query: &str,
        expected: Option<DialogueBackendPreference>,
    ) -> Result<DialogueSendReply, DialogueSendFailure> {
        use DialogueSendFailure as Failure;

        if self.role != Role::Ui {
            return Err(Failure::Unavailable);
        }
        if let Some(reply) = DialogueSendReply::invalid_query(query) {
            return Ok(reply);
        }
        let frame = DialogueFrame {
            version: VERSION,
            token: self.token,
            method: DialogueMethod::Send,
            query: Some(query.to_owned()),
            request_id: Some(next_request_id()),
            backend: expected,
            message_id: None,
            usage_share: None,
        };
        match self.exchange(frame, self.timeout, MAX_DIALOGUE_REPLY) {
            Ok(View::DialogueSendReply(reply)) => Ok(reply),
            Ok(View::Unavailable) => Err(Failure::Unavailable),
            Ok(_) | Err(ClientFailure::Malformed) => Err(Failure::InvalidReply),
            Err(ClientFailure::CannotConnect) => Err(Failure::CannotConnect),
            Err(ClientFailure::TimedOut) => Err(Failure::TimedOut),
            Err(ClientFailure::Unavailable) => Err(Failure::Disconnected),
        }
    }

    pub fn dialogue_share_usage(&self, request: UsageShareRequest) -> Option<UsageShareReply> {
        if self.role != Role::Ui || !request.bounded() {
            return None;
        }
        let frame = DialogueFrame {
            version: VERSION,
            token: self.token,
            method: DialogueMethod::ShareUsage,
            query: None,
            request_id: None,
            backend: None,
            message_id: None,
            usage_share: Some(request),
        };
        match self
            .exchange(frame, self.timeout, MAX_DIALOGUE_REPLY)
            .ok()?
        {
            View::DialogueUsageShare(reply) => Some(reply),
            _ => None,
        }
    }

    pub fn dialogue_reset(&self) -> Option<DialogueState> {
        if self.role != Role::Ui {
            return None;
        }
        let frame = DialogueFrame {
            version: VERSION,
            token: self.token,
            method: DialogueMethod::Reset,
            query: None,
            request_id: None,
            backend: None,
            message_id: None,
            usage_share: None,
        };
        match self
            .exchange(frame, self.timeout, MAX_DIALOGUE_REPLY)
            .ok()?
        {
            View::DialogueState(state) if state.bounded() => Some(state),
            _ => None,
        }
    }

    pub fn dialogue_set_backend(
        &self,
        backend: DialogueBackendPreference,
    ) -> Option<DialogueState> {
        if self.role != Role::Ui {
            return None;
        }
        let frame = DialogueFrame {
            version: VERSION,
            token: self.token,
            method: DialogueMethod::SetBackend,
            query: None,
            request_id: None,
            backend: Some(backend),
            message_id: None,
            usage_share: None,
        };
        match self
            .exchange(frame, self.timeout, MAX_DIALOGUE_REPLY)
            .ok()?
        {
            View::DialogueState(state) if state.bounded() => Some(state),
            _ => None,
        }
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use crate::unix::test_support::pair;
    use cyberspine_agent::Agent;
    use cyberspine_store::Store;
    use std::{
        sync::{Arc, Mutex},
        thread,
        time::Duration,
    };

    struct MockDialogue(Mutex<DialogueState>);

    impl DialogueHandler for MockDialogue {
        fn state(&self) -> Option<DialogueState> {
            Some(self.0.lock().unwrap().clone())
        }

        fn details(&self, message_id: Option<u64>) -> Option<DialogueDetails> {
            let sent = message_id == Some(1);
            Some(DialogueDetails {
                backend: Some(DialogueBackendKind::DeepSeek),
                delivery: if sent {
                    DialogueDelivery::Answered
                } else {
                    DialogueDelivery::Preview
                },
                activity: Some("今天还没有记录".into()),
                usage_share_payload: None,
                source_notice: sent.then(|| "这轮附带了当日活动小结。".into()),
                filtered_lines: 0,
                limited: false,
                history_messages: 0,
                omitted_history_messages: 0,
            })
        }

        fn send(&self, query: String) -> DialogueSendReply {
            let mut state = self.0.lock().unwrap();
            let id = state.messages.len() as u64 + 1;
            state.messages.push(DialogueMessage {
                id,
                at_ms: 1000,
                role: DialogueRole::User,
                kind: None,
                text: query,
                backend: None,
                codex_source: None,
                context_used: true,
            });
            DialogueSendReply::Accepted { message_id: id }
        }

        fn share_usage(&self, request: UsageShareRequest) -> Option<UsageShareReply> {
            matches!(request, UsageShareRequest::Revoke)
                .then_some(UsageShareReply::Grant { description: None })
        }

        fn reset(&self) -> Option<DialogueState> {
            let mut state = self.0.lock().unwrap();
            state.messages.clear();
            Some(state.clone())
        }

        fn set_backend(&self, backend: DialogueBackendPreference) -> Option<DialogueState> {
            let mut state = self.0.lock().unwrap();
            state.preference = backend;
            Some(state.clone())
        }
    }

    #[test]
    fn dialogue_send_classifies_connection_and_acknowledgement_failures() {
        use crate::Listener;

        let send = |client: ReadClient<_>| {
            client
                .with_frame_timeout(Duration::from_millis(250))
                .dialogue_send_for("你好", None)
        };

        let (_server, client) = pair(Role::Ui).unwrap();
        drop(client.endpoint.connect().unwrap());
        assert_eq!(send(client), Err(DialogueSendFailure::CannotConnect));

        let (server, client) = pair(Role::Ui).unwrap();
        let (_, mut pipe) = server.listener.accept().unwrap();
        crate::write_frame(&mut pipe, &serde_json::json!({}), 128).unwrap();
        assert_eq!(send(client), Err(DialogueSendFailure::InvalidReply));

        let (server, client) = pair(Role::Ui).unwrap();
        assert_eq!(send(client), Err(DialogueSendFailure::TimedOut));
        drop(server);

        let (server, client) = pair(Role::Ui).unwrap();
        let (_, mut pipe) = server.listener.accept().unwrap();
        thread::scope(|scope| {
            scope.spawn(move || {
                crate::read_frame(
                    &mut pipe,
                    4096,
                    Duration::from_secs(1),
                    std::time::Instant::now,
                )
                .unwrap();
            });
            assert_eq!(send(client), Err(DialogueSendFailure::Disconnected));
        });
    }

    #[test]
    fn dialogue_message_kind_is_optional_and_accepts_unknown_values() {
        let mut wire = serde_json::json!({
            "id": 1, "at_ms": 1000, "role": "system_notice", "text": "状态",
            "backend": "codex", "context_used": false
        });
        let old: DialogueMessage = serde_json::from_value(wire.clone()).unwrap();
        assert_eq!(old.kind, None);
        assert_eq!(serde_json::to_value(old).unwrap(), wire);
        wire["kind"] = "future_tool_event".into();
        let future: DialogueMessage = serde_json::from_value(wire.clone()).unwrap();
        assert_eq!(future.kind.as_deref(), Some("future_tool_event"));
        assert_eq!(serde_json::to_value(future).unwrap(), wire);
    }

    #[test]
    fn dialogue_provider_names_match_winui_requests_and_replies() {
        for (wire, preference, kind, backend) in [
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
            assert_eq!(
                serde_json::from_value::<DialogueBackendPreference>(serde_json::json!(wire))
                    .unwrap(),
                preference
            );
            let state = DialogueState {
                preference,
                active_backend: Some(kind),
                ..Default::default()
            };
            let wire_state = serde_json::to_value(state).unwrap();
            assert_eq!(wire_state["preference"], wire);
            assert_eq!(wire_state["active_backend"], backend);
        }
        assert_eq!(
            serde_json::from_str::<DialogueBackendPreference>(r#""deepseek""#).unwrap(),
            DialogueBackendPreference::DeepSeek,
        );
    }

    #[test]
    fn codex_state_wire_fields_default_for_older_replies() {
        let mut state = serde_json::to_value(DialogueState::default()).unwrap();
        assert_eq!(state["codex_source"], "none");
        assert!(state["codex_version"].is_null());
        assert!(state.get("codex_installed_probe").is_none());
        assert!(state.get("codex_bundled_probe").is_none());
        let fields = state.as_object_mut().unwrap();
        fields.remove("codex_source");
        fields.remove("codex_version");
        assert_eq!(
            serde_json::from_value::<DialogueState>(state).unwrap(),
            DialogueState::default()
        );

        for (source, wire) in [
            (CodexSource::Installed, "installed"),
            (CodexSource::Bundled, "bundled"),
        ] {
            let state = DialogueState {
                codex_ready: true,
                codex_source: source,
                codex_version: Some("0.180.0-alpha.2".into()),
                ..DialogueState::default()
            };
            let value = serde_json::to_value(&state).unwrap();
            assert_eq!(value["codex_source"], wire);
            assert_eq!(value["codex_version"], "0.180.0-alpha.2");
            assert!(state.bounded());
            assert_eq!(
                serde_json::from_value::<DialogueState>(value).unwrap(),
                state
            );
        }
    }

    #[test]
    fn codex_probe_statuses_round_trip_independently() {
        let state = DialogueState {
            codex_installed_probe: Some(CodexProbeStatus::TimedOut),
            codex_bundled_probe: Some(CodexProbeStatus::AuthenticationRequired),
            ..DialogueState::default()
        };
        let json = serde_json::to_value(&state).unwrap();
        assert_eq!(json["codex_installed_probe"], "timed_out");
        assert_eq!(json["codex_bundled_probe"], "authentication_required");
        assert_eq!(
            serde_json::from_value::<DialogueState>(json).unwrap(),
            state
        );
    }

    #[test]
    fn ui_role_can_drive_dialogue_and_mcp_role_is_rejected() {
        let reads = Agent::new(Store::open_in_memory().unwrap(), Duration::ZERO).unwrap();
        let provider = reads.provider();
        let handler = Arc::new(MockDialogue(Mutex::new(DialogueState {
            deepseek_ready: true,
            deepseek_key_status: Some(DeepSeekKeyStatus::Environment),
            active_backend: Some(DialogueBackendKind::DeepSeek),
            ..Default::default()
        })));

        macro_rules! exchange {
            ($call:ident $(, $arg:expr)*) => {{
                let (server, client) = pair(Role::Ui).unwrap();
                let server = server.with_dialogue_handler(handler.clone());
                thread::scope(|scope| {
                    scope.spawn(|| server.serve_one(&provider).unwrap());
                    client.$call($($arg),*)
                })
            }};
        }

        assert_eq!(
            exchange!(dialogue_send, "今天用了什么？"),
            Some(DialogueSendReply::Accepted { message_id: 1 })
        );
        assert_eq!(
            exchange!(dialogue_details, None).unwrap().delivery,
            DialogueDelivery::Preview
        );
        let sent = exchange!(dialogue_details, Some(1)).unwrap();
        assert_eq!(sent.delivery, DialogueDelivery::Answered);
        assert_eq!(
            sent.source_notice.as_deref(),
            Some("这轮附带了当日活动小结。")
        );
        assert_eq!(
            exchange!(
                dialogue_send_for,
                "守住选定服务",
                Some(DialogueBackendPreference::BundledCodex)
            ),
            Ok(DialogueSendReply::ServiceChanged)
        );
        let st = exchange!(dialogue_state).unwrap();
        assert_eq!(st.deepseek_key_status, Some(DeepSeekKeyStatus::Environment));
        assert_eq!(st.messages.len(), 1);
        assert_eq!(st.messages[0].text, "今天用了什么？");
        for preference in [
            DialogueBackendPreference::Codex,
            DialogueBackendPreference::InstalledCodex,
            DialogueBackendPreference::BundledCodex,
            DialogueBackendPreference::DeepSeek,
            DialogueBackendPreference::Auto,
        ] {
            let st = exchange!(dialogue_set_backend, preference).unwrap();
            assert_eq!(st.preference, preference);
        }
        assert!(matches!(
            exchange!(dialogue_share_usage, UsageShareRequest::Revoke),
            Some(UsageShareReply::Grant { description: None })
        ));
        let (_, mcp_client) = pair(Role::Mcp).unwrap();
        assert!(
            mcp_client
                .dialogue_share_usage(UsageShareRequest::Revoke)
                .is_none()
        );
        let st = exchange!(dialogue_reset).unwrap();
        assert!(st.messages.is_empty());

        for details in [false, true] {
            let (server, mcp_client) = pair(Role::Mcp).unwrap();
            let server = server.with_dialogue_handler(handler.clone());
            thread::scope(|scope| {
                scope.spawn(|| server.serve_one(&provider).unwrap());
                let bad = ReadClient {
                    endpoint: mcp_client.endpoint,
                    role: Role::Ui,
                    timeout: Duration::from_secs(1),
                    token: mcp_client.token,
                };
                if details {
                    assert!(bad.dialogue_details(Some(1)).is_none());
                } else {
                    assert!(bad.dialogue_state().is_none());
                }
            });
        }
    }
}
