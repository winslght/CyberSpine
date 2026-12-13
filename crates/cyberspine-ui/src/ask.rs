//! In-memory Ask client session. The host owns dispatch and monotonic time.

use std::fmt;
use std::num::NonZeroU128;
use std::sync::atomic::{AtomicU64, Ordering};

pub const MAX_QUERY_BYTES: usize = 1024;
pub const MAX_DEADLINE_MS: u64 = 30_000;
pub const MAX_ANSWER_BYTES: usize = 8192;

#[derive(Clone, Default, PartialEq, Eq)]
pub struct AskQuery {
    pub text: String,
    pub include_context: bool,
}

impl fmt::Debug for AskQuery {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AskQuery")
            .field("text", &"<redacted>")
            .field("include_context", &self.include_context)
            .finish()
    }
}

static LAST_CONNECTION_GENERATION: AtomicU64 = AtomicU64::new(0);

/// Local identity for one connection to a resident epoch.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct AskConnectionId {
    incarnation: NonZeroU128,
    generation: u64,
}

/// Locally correlates a dispatch with its callbacks. The transport owns any
/// mapping to its wire request IDs.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct AskRequestId {
    connection: AskConnectionId,
    sequence: u64,
}

impl AskRequestId {
    pub fn connection(self) -> AskConnectionId {
        self.connection
    }
}

/// Send intent for the current connection.
#[must_use]
#[derive(Debug, PartialEq, Eq)]
pub struct AskSubmission {
    pub request_id: AskRequestId,
    pub query: AskQuery,
    pub deadline_ms: u64,
    expires_at_ms: u64,
}

impl AskSubmission {
    /// Use the same monotonic clock as the original submission.
    pub fn remaining_ms(&self, now_ms: u64) -> u64 {
        self.expires_at_ms.saturating_sub(now_ms)
    }
}

/// Retire this dispatch on its original connection. If it has already
/// closed, the transport may discard the intent.
#[must_use]
#[derive(Debug, PartialEq, Eq)]
pub struct AskCancel {
    pub request_id: AskRequestId,
}

/// An answer supplied by the host. Display it only through `AskPhase::Answered`,
/// after the model has checked the text.
#[derive(PartialEq, Eq)]
pub struct AskAnswer {
    pub text: String,
    pub context_used: bool,
    pub fields_dropped: usize,
}

impl AskAnswer {
    fn is_displayable(&self) -> bool {
        // Newlines and tabs are ordinary formatting. Reject other controls
        // and bidi/format marks.
        self.text.len() <= MAX_ANSWER_BYTES
            && !self.text.trim().is_empty()
            && !self.text.chars().any(|c| {
                (c.is_control() && c != '\n' && c != '\t')
                    || matches!(
                        c,
                        '\u{061c}' | '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}'
                            | '\u{2066}'..='\u{2069}' | '\u{feff}'
                    )
            })
    }
}

impl fmt::Debug for AskAnswer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AskAnswer")
            .field("text", &"<redacted>")
            .field("context_used", &self.context_used)
            .field("fields_dropped", &self.fields_dropped)
            .finish()
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum AskReply {
    Answered(AskAnswer),
    Malformed,
    Denied,
    Busy,
    TimedOut,
    Unavailable,
    Stale,
}

#[derive(Debug, Default, PartialEq, Eq)]
pub enum AskPhase {
    #[default]
    Idle,
    Composing(AskQuery),
    Submitting {
        request_id: AskRequestId,
        expires_at_ms: u64,
        draft: AskQuery,
    },
    Answered(AskAnswer),
    Denied,
    Busy,
    TimedOut {
        local: bool,
    },
    Unavailable,
    Stale,
    CancelledLocally,
    /// The request is complete and its answer failed display checks. The
    /// draft remains editable, and submitting it creates a fresh request.
    InvalidAnswer {
        draft: AskQuery,
    },
}

impl AskPhase {
    pub fn label(&self) -> &'static str {
        match self {
            Self::Idle | Self::Composing(_) => "Ask",
            Self::Submitting { .. } => "Waiting for an answer",
            Self::Answered(_) => "Answered",
            Self::Denied => "Ask denied",
            Self::Busy => "Ask is busy",
            Self::TimedOut { local: false } => "Ask timed out",
            Self::TimedOut { local: true } => {
                "Stopped waiting after timeout. The request may still finish."
            }
            Self::Unavailable => "Ask unavailable",
            Self::Stale => "Ask is stale",
            Self::CancelledLocally => "Stopped waiting. The request may still finish.",
            Self::InvalidAnswer { .. } => "The answer could not be displayed",
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum AskError {
    InvalidPhase,
    EmptyQuery,
    QueryTooLong,
    InvalidDeadline,
    Disconnected,
    IdentityExhausted,
    ReplyDiscarded,
    InvalidAnswer,
}

#[derive(Debug, PartialEq, Eq)]
pub struct AskState {
    phase: AskPhase,
    incarnation: NonZeroU128,
    connection: Option<AskConnectionId>,
    last_sequence: u64,
    discarded_replies: u64,
}

impl AskState {
    /// Start disconnected. The host supplies a public, never-reissued client
    /// process incarnation, shared by models in that process. It must come
    /// from a namespace that remains unique across client process restarts.
    pub fn new(incarnation: NonZeroU128) -> Self {
        Self {
            phase: AskPhase::Idle,
            incarnation,
            connection: None,
            last_sequence: 0,
            discarded_replies: 0,
        }
    }

    /// Install a ready connection, including when a new resident epoch is
    /// detected. An authoritative connection change supersedes pending work.
    /// Dispatch any returned cancellation against the old connection.
    pub fn connect(&mut self) -> Result<(AskConnectionId, Option<AskCancel>), AskError> {
        let previous = LAST_CONNECTION_GENERATION
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |value| {
                value.checked_add(1)
            })
            .map_err(|_| AskError::IdentityExhausted)?;
        let connection = AskConnectionId {
            incarnation: self.incarnation,
            generation: previous + 1,
        };
        let cancel = self.retire_pending(AskPhase::Stale);
        self.connection = Some(connection);
        self.last_sequence = 0;
        Ok((connection, cancel))
    }

    /// Report transport loss or send failure for a particular connection.
    /// Old connection callbacks leave the current connection untouched.
    pub fn disconnect(&mut self, connection: AskConnectionId) -> Option<AskCancel> {
        if self.connection != Some(connection) {
            return None;
        }
        self.connection = None;
        self.retire_pending(AskPhase::Unavailable)
    }

    pub fn phase(&self) -> &AskPhase {
        &self.phase
    }

    pub fn discarded_replies(&self) -> u64 {
        self.discarded_replies
    }

    /// Edit the draft or start a fresh one with context off.
    pub fn compose(&mut self, text: String) -> Result<(), AskError> {
        match &mut self.phase {
            AskPhase::Submitting { .. } => return Err(AskError::InvalidPhase),
            AskPhase::Composing(query) => query.text = text,
            AskPhase::InvalidAnswer { draft } => {
                self.phase = AskPhase::Composing(AskQuery {
                    text,
                    include_context: draft.include_context,
                });
            }
            _ => {
                self.phase = AskPhase::Composing(AskQuery {
                    text,
                    include_context: false,
                });
            }
        }
        Ok(())
    }

    pub fn set_include_context(&mut self, include_context: bool) -> Result<(), AskError> {
        let (AskPhase::Composing(query) | AskPhase::InvalidAnswer { draft: query }) =
            &mut self.phase
        else {
            return Err(AskError::InvalidPhase);
        };
        query.include_context = include_context;
        Ok(())
    }

    /// Submit a draft or retry a refused answer with a fresh local request ID.
    pub fn submit(&mut self, deadline_ms: u64, now_ms: u64) -> Result<AskSubmission, AskError> {
        let (AskPhase::Composing(query) | AskPhase::InvalidAnswer { draft: query }) =
            &mut self.phase
        else {
            return Err(AskError::InvalidPhase);
        };
        if query.text.len() > MAX_QUERY_BYTES {
            return Err(AskError::QueryTooLong);
        }
        if query.text.trim().is_empty() {
            return Err(AskError::EmptyQuery);
        }
        if !(1..=MAX_DEADLINE_MS).contains(&deadline_ms) {
            return Err(AskError::InvalidDeadline);
        }
        let expires_at_ms = now_ms
            .checked_add(deadline_ms)
            .ok_or(AskError::InvalidDeadline)?;
        let connection = self.connection.ok_or(AskError::Disconnected)?;
        let sequence = self
            .last_sequence
            .checked_add(1)
            .ok_or(AskError::IdentityExhausted)?;
        let request_id = AskRequestId {
            connection,
            sequence,
        };
        let submission = AskSubmission {
            request_id,
            query: query.clone(),
            deadline_ms,
            expires_at_ms,
        };
        self.phase = AskPhase::Submitting {
            request_id,
            expires_at_ms,
            draft: std::mem::take(query),
        };
        self.last_sequence = sequence;
        Ok(submission)
    }

    /// Stop waiting immediately and ask the host to retire the dispatch.
    pub fn cancel(&mut self) -> Result<AskCancel, AskError> {
        self.retire_pending(AskPhase::CancelledLocally)
            .ok_or(AskError::InvalidPhase)
    }

    fn retire_pending(&mut self, phase: AskPhase) -> Option<AskCancel> {
        let AskPhase::Submitting { request_id, .. } = self.phase else {
            return None;
        };
        self.phase = phase;
        Some(AskCancel { request_id })
    }

    /// Remaining local budget. Zero means the deadline has been reached.
    pub fn remaining_ms(&self, now_ms: u64) -> Option<u64> {
        match self.phase {
            AskPhase::Submitting { expires_at_ms, .. } => {
                Some(expires_at_ms.saturating_sub(now_ms))
            }
            _ => None,
        }
    }

    pub fn expire(&mut self, now_ms: u64) -> Option<AskCancel> {
        if self.remaining_ms(now_ms) != Some(0) {
            return None;
        }
        self.retire_pending(AskPhase::TimedOut { local: true })
    }

    /// Discard replies for inactive IDs and replies at or past the local deadline.
    /// A matching terminal reply also closes a request whose timer ran late.
    /// The host calls `expire` to resolve deadlines when no reply arrives.
    pub fn receive_reply(
        &mut self,
        request_id: AskRequestId,
        reply: AskReply,
        now_ms: u64,
    ) -> Result<(), AskError> {
        let AskPhase::Submitting {
            request_id: current_id,
            expires_at_ms,
            draft,
        } = &mut self.phase
        else {
            return self.discard_reply();
        };
        if request_id != *current_id {
            return self.discard_reply();
        }
        if now_ms >= *expires_at_ms {
            self.phase = AskPhase::TimedOut { local: true };
            return self.discard_reply();
        }

        self.phase = match reply {
            AskReply::Answered(answer) if answer.is_displayable() => AskPhase::Answered(answer),
            AskReply::Answered(_) | AskReply::Malformed => {
                self.phase = AskPhase::InvalidAnswer {
                    draft: std::mem::take(draft),
                };
                return Err(AskError::InvalidAnswer);
            }
            AskReply::Denied => AskPhase::Denied,
            AskReply::Busy => AskPhase::Busy,
            AskReply::TimedOut => AskPhase::TimedOut { local: false },
            AskReply::Unavailable => AskPhase::Unavailable,
            AskReply::Stale => AskPhase::Stale,
        };
        Ok(())
    }

    fn discard_reply(&mut self) -> Result<(), AskError> {
        self.discarded_replies = self.discarded_replies.saturating_add(1);
        Err(AskError::ReplyDiscarded)
    }
}

#[cfg(test)]
mod tests;
