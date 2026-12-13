//! Resident status and review feed displayed by the GPUI host.

use std::time::{Duration, Instant};

use crate::confirmation::card::feed::{
    ReviewDismissal, ReviewFeed, ReviewFeedItem, ReviewFeedView,
};
use crate::fluent_tokens::FluentTheme;
use crate::resident_status::{ResidentStatusCard, ResidentStatusInput};

/// Allow brief gaps between updates while bounding how long a snapshot is current.
pub(crate) const STATUS_FRESHNESS_WINDOW: Duration = Duration::from_secs(30);

#[derive(Debug, Default, PartialEq, Eq)]
pub struct StatusWindowInput {
    pub status: Option<ResidentStatusInput>,
    /// `None` includes transport and authentication failures. An empty list is a successful read.
    pub reviews: Option<Vec<ReviewFeedItem>>,
}

#[derive(Debug, Default)]
pub struct StatusWindowSource {
    input: StatusWindowInput,
    received_at: Option<Instant>,
}

impl StatusWindowSource {
    pub fn received(input: StatusWindowInput, received_at: Instant) -> Self {
        Self {
            input,
            received_at: Some(received_at),
        }
    }

    /// When a currently displayed snapshot will expire, for scheduling a redraw.
    pub fn fresh_until(&self, now: Instant) -> Option<Instant> {
        if self.input.status.is_none() && self.input.reviews.is_none() {
            return None;
        }
        let received_at = self.received_at?;
        let expires_at = received_at.checked_add(STATUS_FRESHNESS_WINDOW)?;
        (received_at <= now && now < expires_at).then_some(expires_at)
    }

    pub fn resident(&self, now: Instant, theme: FluentTheme) -> ResidentStatusCard {
        let status = self.fresh_until(now).and(self.input.status);
        ResidentStatusCard::project(status, theme)
    }

    pub fn reviews(&self, now: Instant) -> ReviewFeedView {
        ReviewFeedView::project(match self.input.reviews.as_deref() {
            None => ReviewFeed::Unavailable,
            Some(items) if self.fresh_until(now).is_some() => ReviewFeed::Current(items),
            Some(_) => ReviewFeed::Stale,
        })
    }

    /// Recheck the card shown by the click handler against the latest fresh feed.
    pub fn can_dismiss(&self, dismissal: ReviewDismissal, now: Instant) -> bool {
        self.fresh_until(now).is_some()
            && self.input.reviews.as_deref().is_some_and(|items| {
                items
                    .iter()
                    .any(|item| item.id == dismissal.id && item.kind == Some(dismissal.kind))
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::confirmation::ActionKind;
    use crate::confirmation::card::CardStatus;
    use crate::confirmation::card::feed::{ReviewItemId, ReviewRemainingBucket};
    use crate::resident_status::{LastEpisodeKind, PendingProposalBucket, ResidentState};

    const STATUS: ResidentStatusInput = ResidentStatusInput {
        state: ResidentState::Running,
        pending_proposals: PendingProposalBucket::Zero,
        last_episode: LastEpisodeKind::Fact,
    };

    #[test]
    fn feed_distinguishes_empty_unavailable_and_stale_independently_of_status() {
        let received_at = Instant::now();
        let empty = StatusWindowSource::received(
            StatusWindowInput {
                status: None,
                reviews: Some(Vec::new()),
            },
            received_at,
        );
        let unavailable = StatusWindowSource::received(
            StatusWindowInput {
                status: Some(STATUS),
                reviews: None,
            },
            received_at,
        );
        let deadline = received_at + STATUS_FRESHNESS_WINDOW;

        assert_eq!(empty.fresh_until(received_at), Some(deadline));
        assert_eq!(empty.fresh_until(deadline), None);
        assert_eq!(
            empty.resident(received_at, FluentTheme::Light).lines[0],
            "连接状态 · 未连接"
        );
        assert_eq!(
            unavailable.resident(received_at, FluentTheme::Light).lines[0],
            "运行状态 · 运行中"
        );
        assert_eq!(
            unavailable.resident(deadline, FluentTheme::Light).lines[0],
            "连接状态 · 未连接"
        );
        for (source, now, status) in [
            (&empty, received_at, CardStatus::NoPending),
            (&unavailable, received_at, CardStatus::Unavailable),
            (&unavailable, deadline, CardStatus::Unavailable),
            (&empty, deadline, CardStatus::Stale),
        ] {
            let reviews = source.reviews(now);
            assert_eq!(reviews.status(), status);
            assert!(reviews.cards().is_empty());
        }
    }

    #[test]
    fn dismissal_requires_the_selected_item_in_a_fresh_feed() {
        let received_at = Instant::now();
        let item = ReviewFeedItem {
            id: ReviewItemId(8),
            kind: Some(ActionKind::OpenWorkspace),
            remaining: ReviewRemainingBucket::OneMinuteOrLess,
        };
        let source = StatusWindowSource::received(
            StatusWindowInput {
                status: Some(STATUS),
                reviews: Some(vec![item]),
            },
            received_at,
        );
        let dismissal = source.reviews(received_at).cards()[0].dismissal().unwrap();
        assert!(source.can_dismiss(dismissal, received_at));
        assert!(!source.can_dismiss(
            ReviewDismissal {
                id: ReviewItemId(9),
                ..dismissal
            },
            received_at,
        ));
        let deadline = received_at + STATUS_FRESHNESS_WINDOW;
        assert!(!source.can_dismiss(dismissal, deadline));
        assert!(source.reviews(deadline).cards().is_empty());
    }
}
