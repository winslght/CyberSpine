//! Presentation of requests and acknowledgments from the existing dismissal path.

use std::time::Instant;

use crate::confirmation::card::CardStatus;
use crate::confirmation::card::feed::{ReviewDismissal, ReviewFeedCard, ReviewFeedView};
use crate::resident_status::ConnectionStatus;
use crate::shell::DismissalStatus;
use crate::situation::{SituationStatus, SituationView};

use super::StatusWindowSource;

const RESIDENT_UNAVAILABLE: &str = "常驻不可用，无法忽略待确认动作。";

#[derive(Default)]
pub struct ReviewInteraction {
    in_flight: Option<ReviewDismissal>,
    acknowledged: Vec<ReviewDismissal>,
    unavailable_for: Option<ReviewDismissal>,
    result: Option<DismissalStatus>,
}

impl ReviewInteraction {
    pub fn feed(&self, source: &StatusWindowSource, now: Instant) -> ReviewFeedView {
        let mut feed = source.reviews(now);
        feed.remove_acknowledged(&self.acknowledged);
        feed
    }

    pub fn can_submit(
        &self,
        item: ReviewDismissal,
        source: &StatusWindowSource,
        now: Instant,
    ) -> bool {
        self.in_flight.is_none()
            && !self.acknowledged.contains(&item)
            && self.unavailable_for != Some(item)
            && source.can_dismiss(item, now)
    }

    pub fn submitted(&mut self, item: ReviewDismissal, queued: bool) {
        self.in_flight = queued.then_some(item);
        self.result = (!queued).then_some(DismissalStatus::NotDelivered);
    }

    pub fn refreshed(&mut self, result: Option<DismissalStatus>) {
        self.unavailable_for = None;
        let Some(result) = result else {
            return;
        };
        let Some(item) = self.in_flight.take() else {
            return;
        };
        if result == DismissalStatus::Acknowledged {
            self.acknowledged.push(item);
        }
        self.unavailable_for = (result == DismissalStatus::Unavailable).then_some(item);
        self.result = Some(result);
    }

    pub fn feedback(&self) -> Option<&'static str> {
        self.result.map(|status| match status {
            DismissalStatus::Acknowledged => "上次忽略已确认，常驻服务已记录冷却。",
            DismissalStatus::Unavailable => "上次忽略未生效，常驻服务当时无法处理。",
            status => status.label_zh_cn(),
        })
    }

    pub fn card_disabled_reason(
        &self,
        card: &ReviewFeedCard,
        source: &StatusWindowSource,
        now: Instant,
    ) -> Option<&'static str> {
        if source.connection(now) != ConnectionStatus::Connected {
            return Some(RESIDENT_UNAVAILABLE);
        }
        if self.in_flight.is_some() {
            return Some("正在提交忽略请求，请等待常驻服务回复。");
        }
        if source.is_paused(now) {
            return Some("常驻服务已暂停，暂时无法忽略。");
        }
        match card.dismissal() {
            Some(item) if self.can_submit(item, source, now) => None,
            Some(item) if self.acknowledged.contains(&item) => Some("此请求已忽略。"),
            Some(item) if self.unavailable_for == Some(item) => {
                Some("常驻服务暂无法处理忽略，请等待刷新。")
            }
            Some(_) => Some("待确认列表已失效，请等待刷新。"),
            None => Some("无法识别此动作的类型，暂时无法忽略。"),
        }
    }

    pub fn empty_feed_reason(
        &self,
        status: CardStatus,
        source: &StatusWindowSource,
        now: Instant,
    ) -> &'static str {
        if source.connection(now) != ConnectionStatus::Connected {
            return if status == CardStatus::Stale {
                "常驻不可用，待确认列表已过期，暂时无法忽略。"
            } else {
                RESIDENT_UNAVAILABLE
            };
        }
        match status {
            CardStatus::Unavailable if source.is_paused(now) => {
                "常驻服务已暂停，暂时无法读取待确认列表。"
            }
            CardStatus::Unavailable => "已连接，暂时无法读取待确认列表。",
            CardStatus::NoPending
                if source.situation(now)
                    == SituationView::Current(SituationStatus::WatchDismissalCooldown) =>
            {
                "暂无待确认动作。常驻服务报告提醒仍在冷却中。"
            }
            CardStatus::Dismissed => "此请求已忽略，等待常驻服务刷新列表。",
            status => status.label_zh_cn(),
        }
    }
}
