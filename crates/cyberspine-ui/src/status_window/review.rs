//! Status-window review controls and resident feedback.

use std::time::Instant;

use crate::confirmation::card::feed::{
    ReviewDismissal, ReviewFeedCard, ReviewFeedView, ReviewItemId,
};
use crate::confirmation::{MIN_FOCUSED_AGE, card::CardStatus};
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
    rejection: bool,
    approval_focus: Option<(ReviewItemId, Instant)>,
    approval_in_flight: bool,
    approval_result: Option<&'static str>,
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
            && !self.approval_in_flight
            && !self.acknowledged.contains(&item)
            && self.unavailable_for != Some(item)
            && source.can_dismiss(item, now)
    }

    pub fn submitted(&mut self, item: ReviewDismissal, queued: bool) {
        self.decline_submitted(item, queued, false);
    }

    pub fn decline_submitted(&mut self, item: ReviewDismissal, queued: bool, rejection: bool) {
        self.rejection = rejection;
        self.approval_result = None;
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

    pub fn track_approval_focus(
        &mut self,
        source: &StatusWindowSource,
        focused: bool,
        now: Instant,
    ) -> Option<Instant> {
        let eligible = focused.then(|| source.approval_item(now)).flatten();
        match eligible {
            Some(id) => {
                if self.approval_focus.is_none_or(|(current, _)| current != id) {
                    self.approval_focus = Some((id, now));
                }
            }
            None => self.approval_focus = None,
        }
        self.approval_focus
            .and_then(|(_, since)| since.checked_add(MIN_FOCUSED_AGE))
            .filter(|ready| now < *ready)
    }

    pub fn can_approve(
        &self,
        id: ReviewItemId,
        source: &StatusWindowSource,
        focused: bool,
        now: Instant,
    ) -> bool {
        focused
            && !self.approval_in_flight
            && self.in_flight.is_none()
            && !self.acknowledged.iter().any(|item| item.id == id)
            && source.approval_item(now) == Some(id)
            && self.approval_focus.is_some_and(|(current, since)| {
                current == id && now.saturating_duration_since(since) >= MIN_FOCUSED_AGE
            })
    }

    pub fn approval_submitted(&mut self, queued: bool) {
        self.result = None;
        self.approval_in_flight = queued;
        self.approval_result = (!queued).then_some("批准请求未能送出。");
    }

    pub fn approval_refreshed(&mut self, result: Option<&'static str>) {
        if let Some(result) = result {
            self.approval_in_flight = false;
            self.approval_result = Some(result);
        }
    }

    pub fn feedback(&self) -> Option<&'static str> {
        if self.approval_in_flight {
            return Some("正在提交批准请求。");
        }
        if self.approval_result.is_some() {
            return self.approval_result;
        }
        if self.rejection {
            return self.result.map(|status| match status {
                DismissalStatus::Acknowledged => "已拒绝，常驻服务已记录冷却。",
                DismissalStatus::Denied => "常驻服务无法接受此次拒绝。",
                DismissalStatus::Unavailable => "常驻服务暂时无法处理拒绝。",
                DismissalStatus::NotDelivered => status.label_zh_cn(),
            });
        }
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
        if self.in_flight.is_some() || self.approval_in_flight {
            return Some("正在提交决定，请等待常驻服务回复。");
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
            CardStatus::Dismissed if self.rejection => "此请求已拒绝，等待常驻服务刷新列表。",
            CardStatus::Dismissed => "此请求已忽略，等待常驻服务刷新列表。",
            status => status.label_zh_cn(),
        }
    }
}
