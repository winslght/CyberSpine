use crate::{Connector, DismissalActionKind, ReadClient, Role, View, dismissal::parse_proposal_id};
use serde::{Deserialize, Serialize};

pub const MAX_PENDING_REVIEW_ITEMS: usize = 16;
// A full feed with 39-digit IDs takes just over 2 KiB in compact JSON.
pub(super) const MAX_REVIEW_FEED_RESPONSE: usize = 3 * 1024;
pub(super) const REVIEW_FEED_METHOD: &str = "pending_reviews";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReviewExpiryBucket {
    /// The review is pending with at most 60 seconds remaining.
    OneMinuteOrLess,
    /// The review is pending with more than 60 seconds remaining.
    OverOneMinute,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PendingReviewItem {
    /// Opaque identity to pass back to the resident when dismissing this item.
    #[serde(with = "proposal_id")]
    pub proposal_id: u128,
    pub action_kind: DismissalActionKind,
    pub expiry_bucket: ReviewExpiryBucket,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub approve_enabled: bool,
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
            View::PendingReviews(items) if items.len() <= MAX_PENDING_REVIEW_ITEMS => Some(items),
            _ => None,
        }
    }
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
