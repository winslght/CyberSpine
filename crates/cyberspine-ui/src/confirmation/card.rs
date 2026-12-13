//! Read-only confirmation cards, including cards from the coarse review feed.
#[path = "card/feed.rs"]
pub mod feed;

use super::ActionKind;
use super::review::{ReviewState, ReviewView};
use cyberspine_core::review::Outcome;

pub enum CardInput<'review, 'name> {
    Unavailable,
    NoPending,
    /// The resident reports pending reviews without providing a specific review.
    PendingSummary,
    Review {
        review: &'review ReviewView,
        /// Registered display name for this exact review, when available.
        workspace_display_name: Option<&'name str>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CardStatus {
    NoPending,
    Unavailable,
    Stale,
    Pending,
    Dismissed,
    Expired,
    AlreadyDecided(Outcome),
}

impl CardStatus {
    pub fn label(self) -> &'static str {
        match self {
            Self::NoPending => "No pending reviews",
            Self::Unavailable => "Pending reviews unavailable",
            Self::Stale => "Pending review feed is stale",
            Self::Pending => "Awaiting review",
            Self::Dismissed => "Review dismissed",
            Self::Expired => "Review expired",
            Self::AlreadyDecided(_) => "Review already decided",
        }
    }

    pub fn label_zh_cn(self) -> &'static str {
        match self {
            Self::NoPending => "暂无待确认动作",
            Self::Unavailable => "待确认动作状态不可用",
            Self::Stale => "待确认动作列表已过期",
            Self::Pending => "等待确认",
            Self::Dismissed => "已忽略",
            Self::Expired => "确认已过期",
            Self::AlreadyDecided(_) => "确认已处理",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExpiryBucket {
    UnderTenSeconds,
    UnderOneMinute,
    OneMinuteOrMore,
    Expired,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Affordances {
    pub approve_enabled: bool,
    pub deny_enabled: bool,
    pub dismiss_enabled: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ConfirmationCard<'a> {
    pub status: CardStatus,
    pub kind: Option<ActionKind>,
    target_label: Option<&'a str>,
    pub expiry: Option<ExpiryBucket>,
    pub affordances: Affordances,
}

impl<'a> ConfirmationCard<'a> {
    pub fn project(input: CardInput<'_, 'a>) -> Self {
        let (review, name) = match input {
            CardInput::Unavailable => return Self::without_review(CardStatus::Unavailable),
            CardInput::NoPending => return Self::without_review(CardStatus::NoPending),
            CardInput::PendingSummary => return Self::without_review(CardStatus::Pending),
            CardInput::Review {
                review,
                workspace_display_name,
            } => (review, workspace_display_name),
        };
        let target_label = name.and_then(display_label);
        let (status, expiry, affordances) = match &review.state {
            ReviewState::Pending(view) if !view.remaining.is_zero() => {
                let bucket = match view.remaining.as_secs() {
                    0..=9 => ExpiryBucket::UnderTenSeconds,
                    10..=59 => ExpiryBucket::UnderOneMinute,
                    _ => ExpiryBucket::OneMinuteOrMore,
                };
                (
                    CardStatus::Pending,
                    Some(bucket),
                    Affordances {
                        approve_enabled: view.approve_enabled && target_label.is_some(),
                        deny_enabled: true,
                        dismiss_enabled: true,
                    },
                )
            }
            ReviewState::Pending(_) | ReviewState::Closed(Outcome::Expired) => (
                CardStatus::Expired,
                Some(ExpiryBucket::Expired),
                Affordances::default(),
            ),
            ReviewState::Closed(Outcome::Dismissed) => {
                (CardStatus::Dismissed, None, Affordances::default())
            }
            ReviewState::Closed(outcome) => (
                CardStatus::AlreadyDecided(*outcome),
                None,
                Affordances::default(),
            ),
        };
        Self {
            status,
            kind: Some(ActionKind::OpenWorkspace),
            target_label,
            expiry,
            affordances,
        }
    }

    pub fn target_label(&self) -> Option<&'a str> {
        self.target_label
    }

    fn without_review(status: CardStatus) -> Self {
        Self {
            status,
            kind: None,
            target_label: None,
            expiry: None,
            affordances: Affordances::default(),
        }
    }
}

fn display_label(name: &str) -> Option<&str> {
    // Reject path syntax outright. A basename would invent a display name.
    if name.chars().any(|c| {
        c.is_control()
            || matches!(c, '/' | '\\' | ':' | '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
    }) {
        return None;
    }
    let name = name.trim();
    (!matches!(name, "" | "." | "..")).then_some(name)
}

#[cfg(test)]
#[path = "card/tests.rs"]
mod tests;
