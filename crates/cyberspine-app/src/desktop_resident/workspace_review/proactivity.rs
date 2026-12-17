//! Turn existing local workspace triggers into hints or approval requests.
use super::*;
use cyberspine_agent::resident::proactivity_settings;
use cyberspine_ipc::{PendingReviewItem, ReviewExpiryBucket};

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
        let entry = self.targets.get(target).ok_or(Error::Unavailable)?;
        if entry.hint.is_some()
            || self.pending.iter().any(|pending| pending.target == target)
            || entry
                .dismissal
                .as_ref()
                .is_some_and(|record| tick < record.until_tick)
            || self
                .receipt_audit
                .suggestions_deferred(&entry.action, now)?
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
        let entry = &self.targets[target];
        if check_workspace(&entry.workspace).is_err()
            || self
                .receipt_audit
                .suggestions_deferred(&entry.action, now)?
        {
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
        rejection: bool,
    ) -> Option<Result<bool, DismissalFailure>> {
        let (target, hint) = self.find_hint(id)?;
        if now >= hint.expires {
            return Some(Err(DismissalFailure::ExpiredProposal));
        }
        let entry = &mut self.targets[target];
        Some(
            self.receipt_audit
                .defer_suggestions(&entry.action, now, rejection)
                .map_err(|_| DismissalFailure::Unavailable)
                .map(|()| {
                    entry.hint = None;
                    true
                }),
        )
    }

    pub(super) fn expire_hints(&mut self, now: i64) -> Result<(), Error> {
        for target in &mut self.targets {
            if let Some(hint) = &target.hint
                && hint.expires <= now
            {
                // Date the feedback at expiry even if the next resident read is delayed.
                self.receipt_audit
                    .defer_suggestions(&target.action, hint.expires, false)?;
                target.hint = None;
            }
        }
        Ok(())
    }
}
