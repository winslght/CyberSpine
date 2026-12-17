//! Turn existing local workspace triggers into hints or approval requests.
use super::*;
use cyberspine_agent::resident::proactivity_settings;
use cyberspine_ipc::{PendingReviewItem, ReviewExpiryBucket};
use std::io::{Write, stderr};

const IGNORE_MS: i64 = 5 * 60_000;
const REJECT_MS: i64 = 30 * 60_000;

#[derive(Clone, Copy)]
pub(super) struct Feedback {
    pub until_ms: i64,
    pub rejected: Option<bool>,
}

#[derive(Clone, Copy)]
pub(super) struct SuggestionCooldown {
    until_tick: i64,
    rejected: Option<bool>,
}

pub(super) fn is_workspace_suggestion(reason: ReviewReason) -> bool {
    matches!(
        reason,
        ReviewReason::ForegroundActivity
            | ReviewReason::Unlock
            | ReviewReason::AppReturn
            | ReviewReason::ModelAdvice
    )
}

pub(super) struct Hint {
    id: u128,
    reason: ReviewReason,
    expires: i64,
}

impl WorkspaceReviews {
    pub fn with_proactivity_root(mut self, root: PathBuf) -> Self {
        self.proactivity_root = Some(root);
        self
    }

    pub fn refresh_proactivity(&mut self, now: i64) {
        let Some(root) = &self.proactivity_root else {
            return;
        };
        let level = proactivity_settings::load(root)
            .map_or(Level::Quiet, proactivity_settings::Reading::level);
        if self.proactivity_level != level {
            for target in &mut self.targets {
                // Keep expired hints until their cooldown is recorded.
                if target.hint.as_ref().is_some_and(|hint| hint.expires > now) {
                    target.hint = None;
                }
            }
            self.withdraw_automatic_reviews(now);
            self.proactivity_level = level;
        }
    }

    pub fn offer_suggestion(
        &mut self,
        now: i64,
        tick: i64,
        target: usize,
        reason: ReviewReason,
    ) -> Result<Offer, Error> {
        self.refresh_proactivity(now);
        self.expire_hints(now)?;
        self.expire(now)?;
        if self.suggestion_feedback_blocks(target, now, tick)? {
            return Ok(Offer::Skipped);
        }
        let entry = &self.targets[target];
        if self.suggestion_alias_busy(target)
            || entry.hint.is_some()
            || self.pending.iter().any(|pending| pending.target == target)
            || entry
                .dismissal
                .as_ref()
                .is_some_and(|record| tick < record.until_tick)
        {
            return Ok(Offer::Skipped);
        }
        if self.proactivity_root.is_some()
            && (check_workspace(&entry.workspace).is_err()
                || entry
                    .label
                    .as_ref()
                    .is_none_or(|label| label.len() > MAX_REVIEW_LABEL_BYTES))
        {
            return Ok(Offer::WorkspaceUnavailable);
        }
        if self.proactivity_level == Level::Delegate {
            let presentation = self
                .proactivity_root
                .as_ref()
                .map(|_| SuggestionPresentation::Delegate);
            return self.prepare_suggestion(now, tick, target, reason, presentation);
        }
        if self
            .targets
            .iter()
            .filter(|entry| entry.hint.is_some())
            .count()
            >= MAX_PENDING_REVIEW_ITEMS
        {
            return Ok(Offer::Skipped);
        }
        let expires = now.checked_add(REVIEW_MS).ok_or(Error::Unavailable)?;
        self.targets[target].hint = Some(Hint {
            id: random_id()?.get(),
            reason,
            expires,
        });
        Ok(Offer::Suggested)
    }

    fn prepare_suggestion(
        &mut self,
        now: i64,
        tick: i64,
        target: usize,
        reason: ReviewReason,
        presentation: Option<SuggestionPresentation>,
    ) -> Result<Offer, Error> {
        let result = self.offer_resume(now, tick, target, reason)?;
        if matches!(result, Offer::Pending) {
            let pending = self.pending.last_mut().expect("new suggestion");
            pending.automatic_suggestion = true;
            pending.presentation = presentation;
        }
        Ok(result)
    }

    pub fn prepare_hint(&mut self, id: u128, now: i64, tick: i64) -> Result<bool, Error> {
        self.refresh_proactivity(now);
        self.expire_hints(now)?;
        self.expire(now)?;
        let Some((target, hint)) = self.find_hint(id) else {
            return Ok(false);
        };
        if check_workspace(&self.targets[target].workspace).is_err() {
            return Ok(false);
        }
        self.prepare_suggestion(
            now,
            tick,
            target,
            hint.reason,
            Some(SuggestionPresentation::Prepared),
        )
        .map(|offer| matches!(offer, Offer::Pending))
    }

    fn find_hint(&self, id: u128) -> Option<(usize, &Hint)> {
        self.targets.iter().enumerate().find_map(|(index, target)| {
            target
                .hint
                .as_ref()
                .filter(|hint| hint.id == id)
                .map(|hint| (index, hint))
        })
    }

    pub fn suggestion_hints(&self, now: i64) -> Vec<PendingReviewItem> {
        let presentation = match self.proactivity_level {
            Level::Quiet => SuggestionPresentation::Quiet,
            Level::Active => SuggestionPresentation::Active,
            Level::Delegate => return Vec::new(),
        };
        self.targets
            .iter()
            .filter_map(|target| {
                let hint = target.hint.as_ref().filter(|hint| now < hint.expires)?;
                Some(PendingReviewItem {
                    proposal_id: hint.id,
                    details: Some(ReviewDetails {
                        reason: hint.reason,
                        expires_at_ms: hint.expires,
                        proactivity: Some(presentation),
                    }),
                    action_kind: DismissalActionKind::OpenWorkspace,
                    expiry_bucket: ReviewExpiryBucket::OneMinuteOrLess,
                    approve_enabled: false,
                    target_label: target.label.clone(),
                    trial: None,
                })
            })
            .collect()
    }

    pub(super) fn decline_hint(
        &mut self,
        id: u128,
        now: i64,
        tick: i64,
        rejection: bool,
    ) -> Option<Result<bool, DismissalFailure>> {
        let (target, hint) = self.find_hint(id)?;
        if now >= hint.expires {
            return Some(Err(DismissalFailure::ExpiredProposal));
        }
        Some(
            self.record_suggestion_feedback(target, now, Some(tick), rejection)
                .map_err(|_| DismissalFailure::Unavailable)
                .map(|()| {
                    self.targets[target].hint = None;
                    true
                }),
        )
    }

    pub(super) fn expire_hints(&mut self, now: i64) -> Result<(), Error> {
        for target in 0..self.targets.len() {
            if let Some(hint) = &self.targets[target].hint
                && hint.expires <= now
            {
                // Date the feedback at expiry even if the next resident read is delayed.
                self.record_suggestion_feedback(target, hint.expires, None, false)?;
                self.targets[target].hint = None;
            }
        }
        Ok(())
    }

    fn suggestion_cooldown(
        &mut self,
        target: usize,
        now: i64,
        tick: i64,
    ) -> Result<Option<SuggestionCooldown>, Error> {
        let entry = self.targets.get(target).ok_or(Error::Unavailable)?;
        let scope = &entry.suggestion_scope;
        if let Some(cached) = self.suggestion_cooldowns.get(scope) {
            return Ok(cached.filter(|record| tick < record.until_tick));
        }
        // Load the old app-keyed feedback from any current alias, too. Once
        // loaded, the decision only depends on the resident's elapsed clock.
        let mut latest = None;
        for alias in self
            .targets
            .iter()
            .filter(|entry| entry.suggestion_scope == *scope)
        {
            let saved = self
                .receipt_audit
                .suggestion_feedback(scope, alias.action.workspace_id.as_str())?;
            if let Some(saved) = saved
                && latest.is_none_or(|record: Feedback| record.until_ms < saved.until_ms)
            {
                latest = Some(saved);
            }
        }
        let cooldown = latest.and_then(|record| {
            let max_duration = if record.rejected == Some(false) {
                IGNORE_MS
            } else {
                REJECT_MS
            };
            let remaining = record.until_ms.saturating_sub(now).clamp(0, max_duration);
            (remaining != 0).then(|| SuggestionCooldown {
                until_tick: tick.saturating_add(remaining),
                rejected: record.rejected,
            })
        });
        self.suggestion_cooldowns.insert(scope.clone(), cooldown);
        Ok(cooldown)
    }

    pub(super) fn suggestion_feedback_blocks(
        &mut self,
        target: usize,
        now: i64,
        tick: i64,
    ) -> Result<bool, Error> {
        let Some(record) = self.suggestion_cooldown(target, now, tick)? else {
            return Ok(false);
        };
        let reason = match record.rejected {
            Some(true) => "你上次拒绝了这类帮忙",
            Some(false) => "上次忽略了这类帮忙，或建议已到期",
            None => "上次已跳过这类帮忙",
        };
        let seconds = (record.until_tick - tick + 999) / 1_000;
        let _ = writeln!(
            stderr().lock(),
            "工作区建议暂缓：{reason}，约 {seconds} 秒内不会再提示打开同一个工作目录。"
        );
        Ok(true)
    }

    pub(super) fn record_suggestion_feedback(
        &mut self,
        target: usize,
        now: i64,
        tick: Option<i64>,
        rejected: bool,
    ) -> Result<(), Error> {
        if let Some(tick) = tick
            && self.suggestion_cooldown(target, now, tick)?.is_some()
        {
            return Ok(());
        }
        let duration = if rejected { REJECT_MS } else { IGNORE_MS };
        let scope = &self.targets[target].suggestion_scope;
        let feedback = Feedback {
            until_ms: now.checked_add(duration).ok_or(Error::Unavailable)?,
            rejected: Some(rejected),
        };
        if !self
            .receipt_audit
            .write_suggestion_feedback(scope, now, feedback, tick.is_none())?
        {
            return Ok(());
        }
        if let Some(tick) = tick {
            self.suggestion_cooldowns.insert(
                scope.clone(),
                Some(SuggestionCooldown {
                    until_tick: tick.saturating_add(duration),
                    rejected: feedback.rejected,
                }),
            );
        } else {
            self.suggestion_cooldowns.remove(scope);
        }
        Ok(())
    }

    pub(super) fn suggestion_alias_busy(&self, target: usize) -> bool {
        let scope = &self.targets[target].suggestion_scope;
        self.targets.iter().enumerate().any(|(index, entry)| {
            index != target
                && entry.suggestion_scope == *scope
                && (entry.hint.is_some()
                    || self.pending.iter().any(|pending| {
                        pending.target == index && is_workspace_suggestion(pending.reason)
                    }))
        })
    }
}
