use crate::{Connector, DismissalActionKind, ReadClient, Role, View, dismissal::parse_proposal_id};
use serde::{Deserialize, Serialize};

pub const MAX_PENDING_REVIEW_ITEMS: usize = 16;
// A full feed with 39-digit IDs takes just over 2 KiB in compact JSON.
pub(super) const MAX_REVIEW_FEED_RESPONSE: usize = 3 * 1024;
pub(super) const NAMED_REVIEW_FEED_METHOD: &str = "named_pending_reviews";
pub(super) const MAX_NAMED_REVIEW_FEED_RESPONSE: usize = 16 * 1024;
pub const MAX_REVIEW_LABEL_BYTES: usize = 128;
pub(super) const REVIEW_FEED_METHOD: &str = "pending_reviews";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReviewExpiryBucket {
    /// The review is pending with at most 60 seconds remaining.
    OneMinuteOrLess,
    /// The review is pending with more than 60 seconds remaining.
    OverOneMinute,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PendingReviewItem {
    /// Opaque identity to pass back to the resident when dismissing this item.
    #[serde(with = "proposal_id")]
    pub proposal_id: u128,
    pub action_kind: DismissalActionKind,
    pub expiry_bucket: ReviewExpiryBucket,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub approve_enabled: bool,
    /// User-registered display label. Paths and model-generated text stay in the resident.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_label: Option<String>,
}

/// Supplies the resident's current, safe-to-display pending reviews. The
/// resident selects up to `MAX_PENDING_REVIEW_ITEMS` eligible items and
/// buckets their remaining time. Use `None` when the feed is unavailable and
/// an empty vector when the feed is available and has no items.
pub trait ReviewFeedProvider: Send + Sync {
    fn pending_reviews(&self) -> Option<Vec<PendingReviewItem>>;
}

impl<C: Connector> ReadClient<C> {
    /// Ui-role read. `Some(vec![])` is an available, empty feed. `None` means
    /// the feed is unavailable or no valid feed reply was received.
    pub fn pending_reviews(&self) -> Option<Vec<PendingReviewItem>> {
        if self.role != Role::Ui {
            return None;
        }
        match self.request_bounded(REVIEW_FEED_METHOD, MAX_REVIEW_FEED_RESPONSE)? {
            View::PendingReviews(items)
                if items.len() <= MAX_PENDING_REVIEW_ITEMS
                    && items.iter().all(|item| item.target_label.is_none()) =>
            {
                Some(items)
            }
            _ => None,
        }
    }

    pub fn named_pending_reviews(&self) -> Option<Vec<PendingReviewItem>> {
        if self.role != Role::Ui {
            return None;
        }
        match self.request_bounded(NAMED_REVIEW_FEED_METHOD, MAX_NAMED_REVIEW_FEED_RESPONSE)? {
            View::PendingReviews(items) if named_feed_bounded(&items) => Some(items),
            _ => None,
        }
    }
}

pub(super) fn named_feed_bounded(items: &[PendingReviewItem]) -> bool {
    items.len() <= MAX_PENDING_REVIEW_ITEMS && items.iter().all(|item| {
        item.target_label.as_ref().is_none_or(|label| {
            !label.is_empty()
                && label.len() <= MAX_REVIEW_LABEL_BYTES
                && !label.chars().any(|ch| ch.is_control()
                    || matches!(ch, '/' | '\\' | ':' | '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}'))
        })
    })
}

pub(super) mod proposal_id {
    use super::*;
    use serde::{Deserializer, Serializer, de::Error};

    pub(crate) fn serialize<S: Serializer>(id: &u128, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(id)
    }

    pub(crate) fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<u128, D::Error> {
        let id = String::deserialize(deserializer)?;
        parse_proposal_id(&id).ok_or_else(|| D::Error::custom("invalid proposal ID"))
    }
}

#[cfg(all(test, unix))]
mod tests;
