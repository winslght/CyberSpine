//! Multi-turn dialogue backends for CyberSpine (DeepSeek HTTP and Codex app-server).

pub mod codex;
pub mod deepseek_chat;

pub const MAX_CHAT_REQUEST_BYTES: usize = 16 * 1024;
pub const MAX_CHAT_REPLY_BYTES: usize = 8 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChatRole {
    User,
    Assistant,
}

impl ChatRole {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::User => "user",
            Self::Assistant => "assistant",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChatTurn {
    pub role: ChatRole,
    pub content: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RefusalReason {
    ModelDeclined,
    SafetyPolicy,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChatError {
    NotConfigured,
    InvalidConfiguration,
    UnsafeHarnessConfig,
    IncompatibleHarness,
    CodexVersionTooOld,
    CodexVersionUnknown,
    CodexExecutableMissing,
    InvalidCredential,
    InvalidInput,
    TooLarge,
    Timeout,
    Offline,
    RateLimited,
    UsageLimitExceeded,
    Unavailable,
    HttpStatus,
    ProviderRefusal(RefusalReason),
    InvalidReply,
    ForbiddenAction,
    Cancelled,
}

/// Validate assistant reply text before returning it to the resident or UI.
pub fn validate_reply_text(text: &str) -> Result<String, ChatError> {
    if text.trim().is_empty() {
        return Err(ChatError::InvalidReply);
    }
    if text.len() > MAX_CHAT_REPLY_BYTES {
        return Err(ChatError::TooLarge);
    }
    if text.chars().any(|c| {
        (c.is_control() && c != '\n' && c != '\t')
            || matches!(
                c,
                '\u{061c}'
                    | '\u{200e}'
                    | '\u{200f}'
                    | '\u{202a}'..='\u{202e}'
                    | '\u{2066}'..='\u{2069}'
                    | '\u{feff}'
            )
    }) {
        return Err(ChatError::InvalidReply);
    }
    Ok(text.to_owned())
}
