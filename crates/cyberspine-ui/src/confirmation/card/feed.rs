//! UI-side projection of coarse review feed items.

use super::{ActionKind, CardStatus};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReviewItemId(pub u128);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReviewRemainingBucket {
    OneMinuteOrLess,
    OverOneMinute,
}

impl ReviewRemainingBucket {
    pub fn label_zh_cn(self) -> &'static str {
        match self {
            Self::OneMinuteOrLess => "剩余时间 · 1 分钟以内",
            Self::OverOneMinute => "剩余时间 · 超过 1 分钟",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReviewFeedItem {
    pub id: ReviewItemId,
    /// `None` represents an unrecognized kind.
    pub kind: Option<ActionKind>,
    pub remaining: ReviewRemainingBucket,
    pub approve_enabled: bool,
}

pub enum ReviewFeed<'a> {
    Current(&'a [ReviewFeedItem]),
    Unavailable,
    Stale,
}

pub struct ReviewFeedView {
    status: CardStatus,
    cards: Vec<ReviewFeedCard>,
}

impl ReviewFeedView {
    pub fn project(feed: ReviewFeed<'_>) -> Self {
        let status = match feed {
            ReviewFeed::Current([]) => CardStatus::NoPending,
            ReviewFeed::Current(items) => {
                return Self {
                    status: CardStatus::Pending,
                    cards: items.iter().copied().map(ReviewFeedCard).collect(),
                };
            }
            ReviewFeed::Unavailable => CardStatus::Unavailable,
            ReviewFeed::Stale => CardStatus::Stale,
        };
        Self {
            status,
            cards: Vec::new(),
        }
    }

    #[allow(dead_code)]
    pub(crate) fn remove_acknowledged(&mut self, acknowledged: &[ReviewDismissal]) {
        self.cards.retain(|card| {
            !card
                .dismissal()
                .is_some_and(|item| acknowledged.contains(&item))
        });
        if self.status == CardStatus::Pending && self.cards.is_empty() {
            self.status = CardStatus::Dismissed;
        }
    }

    pub fn status(&self) -> CardStatus {
        self.status
    }

    pub fn cards(&self) -> &[ReviewFeedCard] {
        &self.cards
    }
}

pub struct ReviewFeedCard(ReviewFeedItem);

impl ReviewFeedCard {
    pub fn id(&self) -> ReviewItemId {
        self.0.id
    }

    pub fn approve_enabled(&self) -> bool {
        self.0.approve_enabled
    }

    pub fn description_zh_cn(&self) -> &'static str {
        self.0
            .kind
            .map_or("未知类型的待确认动作", ActionKind::description_zh_cn)
    }

    pub fn remaining(&self) -> ReviewRemainingBucket {
        self.0.remaining
    }

    pub fn dismissal(&self) -> Option<ReviewDismissal> {
        Some(ReviewDismissal {
            id: self.0.id,
            kind: self.0.kind?,
        })
    }
}

/// Exact identity and coarse action kind from the displayed item.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReviewDismissal {
    pub id: ReviewItemId,
    pub kind: ActionKind,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renders_known_and_unknown_kinds_from_their_coarse_items() {
        let items = [
            ReviewFeedItem {
                id: ReviewItemId(21),
                kind: Some(ActionKind::OpenWorkspace),
                remaining: ReviewRemainingBucket::OneMinuteOrLess,
                approve_enabled: false,
            },
            ReviewFeedItem {
                id: ReviewItemId(34),
                kind: None,
                remaining: ReviewRemainingBucket::OverOneMinute,
                approve_enabled: false,
            },
        ];
        let view = ReviewFeedView::project(ReviewFeed::Current(&items));
        assert_eq!(view.status(), CardStatus::Pending);
        let [known, unknown] = view.cards() else {
            panic!("expected a card for each item");
        };
        assert_eq!(known.description_zh_cn(), "打开已登记的工作区");
        assert_eq!(unknown.description_zh_cn(), "未知类型的待确认动作");
        assert_eq!(known.remaining().label_zh_cn(), "剩余时间 · 1 分钟以内");
        assert_eq!(
            known.dismissal(),
            Some(ReviewDismissal {
                id: items[0].id,
                kind: ActionKind::OpenWorkspace,
            })
        );
        assert_eq!(unknown.dismissal(), None);
        assert_eq!(unknown.remaining().label_zh_cn(), "剩余时间 · 超过 1 分钟");
    }

    #[test]
    fn only_a_current_empty_feed_reports_no_pending_actions() {
        for (feed, label) in [
            (ReviewFeed::Current(&[]), "暂无待确认动作"),
            (ReviewFeed::Unavailable, "待确认动作状态不可用"),
            (ReviewFeed::Stale, "暂未读到待确认的操作"),
        ] {
            let view = ReviewFeedView::project(feed);
            assert_eq!(view.status().label_zh_cn(), label);
            assert!(view.cards().is_empty());
        }
    }
}
