//! Internal MIT dependency cyberspine-policy is maintained in this workspace.
//! Reuse its validated snapshot and canonical encoding instead of duplicating
//! the schema or adding a configuration parser.
use super::{
    AuditSink, Clock, Command, Error, QuietHours, Resident, ResidentController, SourceId, State,
};
pub use cyberspine_policy::settings::{Consent, Settings};
use cyberspine_policy::settings::{QuietBasis, Sensor as Source};
use cyberspine_resident::SettingsWindow;
use cyberspine_resident::governor::ModelCaps;
use cyberspine_store::{REVOCATION_CAPACITY, RevocationOutcome, SettingsRevision, Store};
use cyberspine_ui::settings_confirmation::{self as ui, WitnessError};
use std::sync::Arc;
use std::time::Duration;

const SOURCES: [(SourceId, Source); 6] = [
    (SourceId::SessionLock, Source::SessionLock),
    (SourceId::IdleTime, Source::IdleTime),
    (SourceId::ForegroundApp, Source::ForegroundApp),
    (SourceId::Power, Source::Power),
    (SourceId::CpuLoad, Source::CpuLoad),
    (SourceId::MemoryLoad, Source::MemoryLoad),
];

fn widens(old: &Settings, next: &Settings) -> bool {
    let a = old.local_model();
    let b = next.local_model();
    // Import rejects a basis change without consent. Within one basis
    // comparing each minute is invariant under a common offset shift.
    old.import(&next.export(), Consent::Absent).is_err()
        || b.inferences_per_minute > a.inferences_per_minute
        || b.generated_tokens_per_call > a.generated_tokens_per_call
        || b.timeout_ms > a.timeout_ms
        || (0..1440).any(|m| old.quiet_hours().contains(m) && !next.quiet_hours().contains(m))
}

pub(super) fn configure(policy: &mut Resident, settings: &Settings, clock: Clock) {
    let hours = settings.quiet_hours();
    let window = QuietHours::new(hours.start_minute as u16, hours.end_minute as u16)
        .expect("validated hours");
    policy.set_settings_hours(match hours.basis {
        QuietBasis::Local => SettingsWindow::Local(window),
        QuietBasis::LegacyUtc => SettingsWindow::LegacyUtc(window),
    });
    let budget = settings.local_model();
    policy.set_model_caps(ModelCaps {
        calls_per_minute: budget.inferences_per_minute,
        generated_tokens: budget.generated_tokens_per_call,
        timeout: Duration::from_millis(budget.timeout_ms.into()),
    });
    let _ = policy.apply(clock, Command::Tick);
}

/// Keep the reviewed store identity inseparable from the canonical UI summary.
pub struct SettingsReview {
    review: ui::SettingsReview,
    revision: SettingsRevision,
}

impl SettingsReview {
    pub fn text(&self) -> &str {
        self.review.text()
    }

    /// Only the synthetic owner of the process-local generation can simulate consent.
    pub fn simulate(
        self,
        reviewer: &ui::SyntheticReviewer,
        issued_ms: i64,
    ) -> Option<ConfirmationWitness> {
        Some(ConfirmationWitness {
            proof: reviewer.simulate(self.review, issued_ms)?,
            revision: self.revision,
        })
    }
}

/// A UI proof alone cannot authorize a resident change.
///
/// ```compile_fail
/// use cyberspine_agent::resident::{Clock, DropAudit, ResidentController, Settings};
/// use cyberspine_ui::settings_confirmation::ConfirmationWitness;
/// fn bypass(host: &mut ResidentController<Vec<DropAudit>>, now: Clock, next: Settings, proof: ConfirmationWitness) {
///     let _ = host.apply_settings(now, next, Some(proof));
/// }
/// ```
pub struct ConfirmationWitness {
    proof: ui::ConfirmationWitness,
    revision: SettingsRevision,
}

impl ConfirmationWitness {
    pub(crate) fn consume(
        &mut self,
        candidate: &Settings,
        generation: &Arc<()>,
        now_ms: i64,
    ) -> Result<SettingsRevision, WitnessError> {
        self.proof.consume(candidate, generation, now_ms)?;
        Ok(self.revision)
    }
}

/// Single-use review for the fixed, non-collecting desktop suggestion grant.
pub struct SuggestionReview {
    generation: Arc<()>,
    revision: SettingsRevision,
    issued_ms: i64,
}

impl<A: AuditSink> ResidentController<A> {
    pub fn settings(&self) -> &Settings {
        &self.settings
    }

    pub fn review_workspace_suggestions(&self, now: Clock) -> Result<SuggestionReview, Error> {
        self.suggestion_grant_allowed(now)?;
        Ok(SuggestionReview {
            generation: self.generations.revision.clone(),
            revision: self.agent.state()?.store.settings_revision()?,
            issued_ms: now.unix_ms,
        })
    }

    pub fn confirm_workspace_suggestions(
        &mut self,
        now: Clock,
        review: SuggestionReview,
    ) -> Result<(), Error> {
        self.suggestion_grant_allowed(now)?;
        if now.unix_ms < review.issued_ms
            || now.unix_ms.abs_diff(review.issued_ms) >= 60_000
            || !Arc::ptr_eq(&review.generation, &self.generations.revision)
        {
            return Err(Error::Rejected);
        }
        let next = self
            .settings
            .with_unlock_suggestion(true)
            .ok_or(Error::Rejected)?;
        self.commit_widening(now, next, review.revision)
    }

    fn suggestion_grant_allowed(&self, now: Clock) -> Result<(), Error> {
        if !matches!(self.policy.state(), State::Running | State::Paused(_))
            || self.policy.recovery().is_some()
            || self
                .policy
                .high_water_ms()
                .is_some_and(|time| now.unix_ms < time)
            || !now.valid_offset()
        {
            return Err(Error::Rejected);
        }
        Ok(())
    }

    pub fn disable_workspace_suggestions(&mut self, now: Clock) {
        if self.settings.unlock_suggestion_enabled() {
            let next = self
                .settings
                .with_unlock_suggestion(false)
                .expect("revocation is valid");
            self.narrow(now, next, RevocationOutcome::NonWidening);
        }
    }

    /// Capture both identities before presenting the candidate. An unavailable
    /// revision prevents issuing a review, but narrowing needs no review.
    pub fn review_settings(&self, next: &Settings) -> Result<SettingsReview, Error> {
        let revision = self.agent.state()?.store.settings_revision()?;
        Ok(SettingsReview {
            review: ui::SettingsReview::new(next, self.generations.revision.clone()),
            revision,
        })
    }

    #[cfg(test)]
    pub(crate) fn simulate_review(
        &self,
        clock: Clock,
        next: &Settings,
    ) -> Option<ConfirmationWitness> {
        self.review_settings(next)
            .ok()?
            .simulate(&self.generations.reviewer, clock.unix_ms)
    }

    fn validate_settings(
        &self,
        clock: Clock,
        next: &Settings,
        witness: Option<ConfirmationWitness>,
    ) -> Result<Option<SettingsRevision>, &'static str> {
        if !matches!(self.policy.state(), State::Running | State::Paused(_))
            || self
                .policy
                .high_water_ms()
                .is_some_and(|t| clock.unix_ms < t)
            || !clock.valid_offset()
        {
            return Err("invalid_state");
        }
        let reviewed = if widens(&self.settings, next) {
            let Some(mut witness) = witness else {
                return Err("consent_required");
            };
            let revision = witness
                .consume(next, &self.generations.revision, clock.unix_ms)
                .map_err(|error| match error {
                    WitnessError::Replay => "witness_replay",
                    WitnessError::RevisionMismatch => "witness_revision",
                    WitnessError::DigestMismatch => "witness_digest",
                    WitnessError::Expired => "witness_expired",
                    WitnessError::ClockRollback => "witness_rollback",
                })?;
            if self.policy.recovery().is_some() {
                return Err("recovery");
            }
            Some(revision)
        } else {
            None
        };
        if SOURCES
            .iter()
            .any(|(id, source)| next.collects(*source) && !self.bindings.contains_key(id))
        {
            return Err("unbound_source");
        }
        Ok(reviewed)
    }

    pub fn audit_degraded(&self) -> bool {
        self.pending.degraded
    }

    /// May also be called after shutdown. Only committed entries leave the FIFO.
    pub fn flush_revocations(&mut self) -> Result<(), Error> {
        let mut state = self.agent.state()?;
        self.pending.flush(&mut state.store)
    }

    /// The resident supplies its authoritative clock sample here. A widening
    /// consumes the witness in this call, with no transferable runtime grant.
    /// A non-widening drops any supplied witness without inspecting it.
    ///
    /// ```compile_fail
    /// use cyberspine_agent::resident::{Clock, Consent, DropAudit, ResidentController, Settings};
    /// fn bypass(host: &mut ResidentController<Vec<DropAudit>>, now: Clock, next: Settings) {
    ///     let _ = host.confirm_settings(now, &next, Consent::Explicit);
    /// }
    /// ```
    /// ```compile_fail
    /// use cyberspine_agent::resident::{Clock, Consent, DropAudit, ResidentController, Settings};
    /// fn bypass(host: &mut ResidentController<Vec<DropAudit>>, now: Clock, next: Settings) {
    ///     let _ = host.apply_settings(now, next, Some(Consent::Explicit));
    /// }
    /// ```
    pub fn apply_settings(
        &mut self,
        clock: Clock,
        next: Settings,
        witness: Option<ConfirmationWitness>,
    ) -> Result<(), Error> {
        let reviewed = match self.validate_settings(clock, &next, witness) {
            Ok(reviewed) => reviewed,
            Err(reason) => {
                self.agent.state()?.store.append_audit(
                    clock.unix_ms,
                    "agent",
                    "settings_rejected",
                    reason,
                    serde_json::Value::Null,
                )?;
                return Err(Error::Rejected);
            }
        };
        if let Some(revision) = reviewed {
            self.commit_widening(clock, next, revision)?;
        } else {
            self.narrow(clock, next, RevocationOutcome::NonWidening);
        }
        Ok(())
    }

    pub(super) fn commit_widening(
        &mut self,
        clock: Clock,
        next: Settings,
        revision: SettingsRevision,
    ) -> Result<(), Error> {
        let shared = self.agent.state.clone();
        let mut state = shared.lock().map_err(|_| Error::Unavailable)?;
        self.pending.flush(&mut state.store)?;
        // Watch enabled caches before a grant can publish. A crash in
        // a mixed change must also cover the previously enabled set.
        let sources: Vec<_> = SOURCES
            .iter()
            .filter(|(_, source)| next.collects(*source))
            .map(|(id, _)| self.bindings[id].as_str())
            .collect();
        self.pending.degraded = true;
        state.store.arm_revocation_guard(clock.unix_ms, &sources)?;
        self.pending.degraded = false;
        if let Err(error) = state
            .store
            .commit_settings_widening(clock.unix_ms, revision)
        {
            let _ = state.store.append_audit(
                clock.unix_ms,
                "agent",
                "settings_rejected",
                "commit_failure",
                serde_json::Value::Null,
            );
            return Err(error.into());
        }
        self.publish(&mut state, clock, next);
        // A mixed snapshot can also revoke sources.
        let _ = self.pending.flush(&mut state.store);
        Ok(())
    }

    pub(super) fn revoke_all(&mut self, clock: Clock) {
        self.narrow(
            clock,
            self.settings.revoked(),
            RevocationOutcome::EmergencyStop,
        );
    }

    fn narrow(&mut self, clock: Clock, next: Settings, outcome: RevocationOutcome) {
        // Even a poisoned read lock must not prevent closing access. Leave
        // the poison set so subsequent reads and widening still fail closed.
        let shared = self.agent.state.clone();
        let mut state = shared.lock().unwrap_or_else(|e| e.into_inner());
        self.publish(&mut state, clock, next);
        self.pending
            .enqueue(&mut state.store, clock.unix_ms, outcome);
        let _ = self.pending.flush(&mut state.store);
    }

    fn publish(&mut self, state: &mut crate::State, clock: Clock, next: Settings) {
        configure(&mut self.policy, &next, clock);
        let mut disabled = false;
        for (id, source) in SOURCES {
            let enabled = next.collects(source);
            if enabled == self.settings.collects(source) {
                continue;
            }
            let name = &self.bindings[&id];
            let _ = self.policy.apply(clock, Command::SetEnabled(id, enabled));
            if !self.is_desktop_source(id) {
                assert!(self.agent.registry.set_enabled(name, enabled));
            }
            state
                .registrations
                .get_mut(name)
                .expect("bound sensor")
                .enabled = enabled;
            self.generations.sources.insert(id, Arc::new(()));
            if !enabled {
                disabled = true;
                self.pending.purges.insert(name.clone());
            }
        }
        self.clear_disabled_desktop(clock, &mut state.memory);
        if disabled {
            // Neither episodes nor cognition summaries carry reliable provenance.
            state.memory = Default::default();
            self.agent.cognition =
                cyberspine_cognition::CognitionLoop::new(Default::default(), self.agent.cooldown);
        }
        self.settings = next;
        self.generations.rotate();
    }
}

#[derive(Default)]
pub(super) struct Pending {
    fallback: std::collections::VecDeque<(i64, RevocationOutcome)>,
    gap: Option<i64>,
    purges: std::collections::BTreeSet<String>,
    degraded: bool,
    pub(super) started: i64,
}

impl Pending {
    fn enqueue(&mut self, store: &mut Store, time: i64, outcome: RevocationOutcome) {
        self.degraded = true;
        if self.fallback.is_empty() {
            if store
                .enqueue_with_purges(time, outcome, &self.purges)
                .is_ok()
            {
                self.purges.clear();
                return;
            }
            self.gap = Some(time);
        } else if self.fallback.len() == REVOCATION_CAPACITY {
            let (lost, _) = self.fallback.pop_front().unwrap();
            self.gap.get_or_insert(lost);
        }
        self.fallback.push_back((time, outcome));
    }

    fn persist(&mut self, store: &mut Store) -> Result<(), Error> {
        // Only total write failure leaves a volatile tail. Retry before
        // erasure or replay, including while the primary remains offline.
        while let Some(&(time, outcome)) = self.fallback.front() {
            store.enqueue_fallback(time, outcome, self.gap, &self.purges)?;
            self.gap = None;
            self.purges.clear();
            self.fallback.pop_front();
        }
        if !self.purges.is_empty() {
            // Mixed changes already have a confirmed audit entry.
            store.queue_source_purges(&self.purges)?;
            self.purges.clear();
        }
        Ok(())
    }

    fn flush(&mut self, store: &mut Store) -> Result<(), Error> {
        self.degraded = true;
        if let Err(error) = self.persist(store) {
            // Keep the pre-armed guard and retry metadata. Even a broken
            // queue must not prevent best-effort erasure of every source.
            for name in &self.purges {
                let _ = store.purge_cached_source(name);
            }
            return Err(error);
        }
        // Guard renewal failure blocks grants but must not defer erasure
        // or replay of already durable work.
        let guard = store.arm_revocation_guard(self.started, &[]);
        store.flush_revocations()?;
        guard?;
        self.degraded = false;
        Ok(())
    }

    pub(super) fn close(&self, store: &mut Store) {
        if !std::thread::panicking() && self.fallback.is_empty() && self.purges.is_empty() {
            let _ = store.disarm_revocation_guard();
        }
    }
}

impl<A: AuditSink> Drop for ResidentController<A> {
    fn drop(&mut self) {
        if let Ok(mut state) = self.agent.state() {
            self.pending.close(&mut state.store);
        }
    }
}
