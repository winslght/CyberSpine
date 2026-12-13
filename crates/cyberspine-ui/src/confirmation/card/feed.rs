//! UI-side projection of coarse review feed items.

use super::{ActionKind, CardStatus};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReviewItemId(pub u128);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReviewAgeBucket {
    UnderOneMinute,
    UnderOneHour,
    OneHourOrMore,
}

impl ReviewAgeBucket {
    pub fn label_zh_cn(self) -> &'static str {
        match self {
            Self::UnderOneMinute => "不到 1 分钟前",
            Self::UnderOneHour => "1 分钟至不到 1 小时前",
            Self::OneHourOrMore => "至少 1 小时前",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReviewFeedItem {
    pub id: ReviewItemId,
    /// `None` represents an unrecognized kind.
    pub kind: Option<ActionKind>,
    pub age: ReviewAgeBucket,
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

    pub fn status(&self) -> CardStatus {
        self.status
    }

    pub fn cards(&self) -> &[ReviewFeedCard] {
        &self.cards
    }
}

pub struct ReviewFeedCard(ReviewFeedItem);

impl ReviewFeedCard {
    pub fn description_zh_cn(&self) -> &'static str {
        self.0
            .kind
            .map_or("未知类型的待确认动作", ActionKind::description_zh_cn)
    }

    pub fn age(&self) -> ReviewAgeBucket {
        self.0.age
    }

    pub fn actions(&self) -> [ReviewFeedAction; 2] {
        [
            ReviewFeedAction::Ignore(self.0.id),
            ReviewFeedAction::Later(self.0.id),
        ]
    }
}

/// A window gesture for one item. The resident owns the outcome.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReviewFeedAction {
    Ignore(ReviewItemId),
    Later(ReviewItemId),
}

impl ReviewFeedAction {
    pub fn label_zh_cn(self) -> &'static str {
        match self {
            Self::Ignore(_) => "忽略",
            Self::Later(_) => "稍后",
        }
    }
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
                age: ReviewAgeBucket::UnderOneMinute,
            },
            ReviewFeedItem {
                id: ReviewItemId(34),
                kind: None,
                age: ReviewAgeBucket::OneHourOrMore,
            },
        ];
        let view = ReviewFeedView::project(ReviewFeed::Current(&items));
        assert_eq!(view.status(), CardStatus::Pending);
        let [known, unknown] = view.cards() else {
            panic!("expected a card for each item");
        };
        assert_eq!(known.description_zh_cn(), "打开已登记的工作区");
        assert_eq!(unknown.description_zh_cn(), "未知类型的待确认动作");
        assert_eq!(known.age().label_zh_cn(), "不到 1 分钟前");
        assert_eq!(unknown.age().label_zh_cn(), "至少 1 小时前");
    }

    #[test]
    fn only_a_current_empty_feed_reports_no_pending_actions() {
        for (feed, label) in [
            (ReviewFeed::Current(&[]), "暂无待确认动作"),
            (ReviewFeed::Unavailable, "待确认动作状态不可用"),
            (ReviewFeed::Stale, "待确认动作列表已过期"),
        ] {
            let view = ReviewFeedView::project(feed);
            assert_eq!(view.status().label_zh_cn(), label);
            assert!(view.cards().is_empty());
        }
    }

    #[test]
    fn card_shape_is_coarse_and_each_action_carries_only_its_opaque_id() {
        let item = ReviewFeedItem {
            id: ReviewItemId(42),
            kind: None,
            age: ReviewAgeBucket::UnderOneHour,
        };
        let view = ReviewFeedView::project(ReviewFeed::Current(&[item]));
        let card = &view.cards()[0];
        let ReviewFeedCard(ReviewFeedItem { id, kind, age }) = card;
        assert_eq!((*id, *kind, *age), (item.id, item.kind, item.age));
        let [ignore, later] = card.actions();
        assert_eq!(ignore, ReviewFeedAction::Ignore(item.id));
        assert_eq!(later, ReviewFeedAction::Later(item.id));
        assert_eq!(
            [ignore.label_zh_cn(), later.label_zh_cn()],
            ["忽略", "稍后"]
        );
    }
}
