//! The GPUI host's startup cards in display order.

use crate::confirmation::card::{CardInput, ConfirmationCard};
use crate::fluent_tokens::FluentTheme;
use crate::resident_status::ResidentStatusCard;

pub enum StatusWindowCard {
    Resident(ResidentStatusCard),
    Confirmation(ConfirmationCard<'static>),
}

impl StatusWindowCard {
    pub fn startup(theme: FluentTheme) -> [Self; 2] {
        // The disconnected host starts with no review presented.
        [
            Self::Resident(ResidentStatusCard::project(None, theme)),
            Self::Confirmation(ConfirmationCard::project(CardInput::NoPending)),
        ]
    }

    pub fn title(&self) -> &'static str {
        match self {
            Self::Resident(card) => card.title,
            Self::Confirmation(_) => "待确认动作",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::confirmation::card::{Affordances, CardStatus};

    #[test]
    fn startup_shows_disconnected_resident_then_empty_confirmation() {
        for theme in [FluentTheme::Light, FluentTheme::Dark] {
            let cards = StatusWindowCard::startup(theme);
            assert_eq!(
                cards.each_ref().map(StatusWindowCard::title),
                ["常驻服务状态", "待确认动作"]
            );

            let [
                StatusWindowCard::Resident(resident),
                StatusWindowCard::Confirmation(confirmation),
            ] = cards
            else {
                panic!("expected resident and confirmation cards in display order");
            };
            assert_eq!(
                resident.lines,
                [
                    "连接状态 · 未连接",
                    "待审核请求 · 暂无数据",
                    "最近活动 · 暂无数据"
                ]
            );
            assert_eq!(confirmation.status, CardStatus::NoPending);
            assert_eq!(confirmation.status.label_zh_cn(), "暂无待确认动作");
            assert_eq!(confirmation.kind, None);
            assert_eq!(confirmation.target_label(), None);
            assert_eq!(confirmation.expiry, None);
            assert_eq!(confirmation.affordances, Affordances::default());
        }
    }
}
