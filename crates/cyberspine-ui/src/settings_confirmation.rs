//! Portable settings confirmation boundary. A handler reports local intent only.
//! No live handler is installed. The resident must independently supply the
//! active revision, candidate and trusted clock at redemption.

use cyberspine_core::TimestampMs;
use cyberspine_policy::settings::{Settings, SettingsSummary};
use std::sync::Arc;

/// Synthetic fixtures can issue witnesses only for their own fresh identity.
/// A resident review carries an inaccessible identity and fails this check.
#[derive(Default)]
pub struct SyntheticReviewer(Arc<()>);

impl SyntheticReviewer {
    pub fn revision(&self) -> Arc<()> {
        self.0.clone()
    }

    pub fn simulate(
        &self,
        review: SettingsReview,
        issued_ms: TimestampMs,
    ) -> Option<ConfirmationWitness> {
        Arc::ptr_eq(&review.revision, &self.0).then(|| review.confirm(issued_ms))
    }
}

/// The revision must identify a unique controller state, including after
/// restarts and ABA changes. It is independent of the settings schema version.
///
/// ```compile_fail
/// use cyberspine_ui::settings_confirmation::SettingsReview;
/// fn extract(review: SettingsReview) { let _ = review.revision; }
/// ```
pub struct SettingsReview {
    revision: Arc<()>,
    summary: SettingsSummary,
}

impl SettingsReview {
    pub fn new(candidate: &Settings, revision: Arc<()>) -> Self {
        Self {
            revision,
            summary: SettingsSummary::new(candidate),
        }
    }

    pub fn text(&self) -> &str {
        self.summary.text()
    }

    // Consume the displayed review. Never accept replacement settings here.
    fn confirm(self, issued_ms: TimestampMs) -> ConfirmationWitness {
        ConfirmationWitness(Some(self.bind(issued_ms)))
    }

    fn bind(self, issued_ms: TimestampMs) -> Binding {
        Binding {
            revision: self.revision,
            digest: self.summary.digest(),
            issued_ms,
        }
    }
}

struct Binding {
    revision: Arc<()>,
    digest: [u8; 32],
    issued_ms: TimestampMs,
}

/// Opaque, process-local, neither cloneable nor serializable.
///
/// ```compile_fail
/// use cyberspine_ui::settings_confirmation::SettingsReview;
/// fn bypass(review: SettingsReview) { let _ = review.confirm(0); }
/// ```
///
/// ```compile_fail
/// use cyberspine_ui::settings_confirmation::ConfirmationWitness;
/// let forged = ConfirmationWitness(None);
/// ```
///
/// ```compile_fail
/// use cyberspine_ui::settings_confirmation::ConfirmationWitness;
/// fn duplicate(witness: ConfirmationWitness) { let _ = witness.clone(); }
/// ```
pub struct ConfirmationWitness(Option<Binding>);

#[derive(Debug, PartialEq, Eq)]
pub enum WitnessError {
    Replay,
    RevisionMismatch,
    DigestMismatch,
    Expired,
    ClockRollback,
}

impl ConfirmationWitness {
    /// Burn before checking, even on failure. Match the proof's half-open
    /// 60-second validity window without adding to a potentially extreme clock.
    pub fn consume(
        &mut self,
        candidate: &Settings,
        revision: &Arc<()>,
        now_ms: TimestampMs,
    ) -> Result<(), WitnessError> {
        let binding = self.0.take().ok_or(WitnessError::Replay)?;
        binding.check(candidate, revision, now_ms)
    }
}

impl Binding {
    fn check(
        self,
        candidate: &Settings,
        revision: &Arc<()>,
        now_ms: TimestampMs,
    ) -> Result<(), WitnessError> {
        if now_ms < self.issued_ms {
            return Err(WitnessError::ClockRollback);
        }
        if now_ms.abs_diff(self.issued_ms) >= 60_000 {
            return Err(WitnessError::Expired);
        }
        if !Arc::ptr_eq(&self.revision, revision) {
            return Err(WitnessError::RevisionMismatch);
        }
        if SettingsSummary::new(candidate).digest() != self.digest {
            return Err(WitnessError::DigestMismatch);
        }
        Ok(())
    }
}

/// Present exactly this text. Return the first terminal event, including
/// closure or session lock while open. Only an explicit local gesture on
/// the still-visible review may return Approve.
pub trait ConfirmationHandler {
    fn present(&mut self, text: &str, deadline_ms: TimestampMs) -> ConfirmationEvent;
}

pub enum ConfirmationEvent {
    Approve,
    Deny,
    Timeout,
    Close,
    Lock,
}

/// Payload-free projection for the audit timeline. No review text or identifiers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConfirmationAudit {
    Approve,
    Deny(DenyReason),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DenyReason {
    Rejected,
    Timeout,
    Closed,
    Locked,
    Unavailable,
    ClockRollback,
}

/// A local decision only. Even a hostile handler cannot obtain a witness.
///
/// ```compile_fail
/// use cyberspine_ui::settings_confirmation::SettingsIntent;
/// use cyberspine_policy::settings::Settings;
/// use std::sync::Arc;
/// fn twice(intent: SettingsIntent, candidate: &Settings, revision: &Arc<()>) {
///     let _ = intent.consume(candidate, revision, 0);
///     let _ = intent.consume(candidate, revision, 0);
/// }
/// ```
#[must_use]
pub struct SettingsIntent {
    binding: Binding,
    outcome: ConfirmationAudit,
}

impl SettingsIntent {
    pub fn audit(&self) -> ConfirmationAudit {
        self.outcome
    }

    /// Check both bindings before accepting the outcome. Failure is terminal.
    pub fn consume(
        self,
        candidate: &Settings,
        revision: &Arc<()>,
        now_ms: TimestampMs,
    ) -> Result<ConfirmationAudit, WitnessError> {
        self.binding.check(candidate, revision, now_ms)?;
        Ok(self.outcome)
    }
}

impl From<ConfirmationEvent> for ConfirmationAudit {
    fn from(event: ConfirmationEvent) -> Self {
        use ConfirmationAudit::{Approve, Deny};
        match event {
            ConfirmationEvent::Approve => Approve,
            ConfirmationEvent::Deny => Deny(DenyReason::Rejected),
            ConfirmationEvent::Timeout => Deny(DenyReason::Timeout),
            ConfirmationEvent::Close => Deny(DenyReason::Closed),
            ConfirmationEvent::Lock => Deny(DenyReason::Locked),
        }
    }
}

impl SettingsReview {
    pub(crate) fn finish(
        self,
        outcome: ConfirmationAudit,
        issued_ms: TimestampMs,
    ) -> SettingsIntent {
        SettingsIntent {
            binding: self.bind(issued_ms),
            outcome,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cyberspine_policy::settings::Consent;

    #[test]
    fn only_first_use_succeeds() {
        let settings = Settings::default();
        let epoch = Arc::new(());
        let review = SettingsReview::new(&settings, epoch.clone());
        assert_eq!(review.text(), SettingsSummary::new(&settings).text());
        let mut witness = review.confirm(100);
        assert_eq!(witness.consume(&settings, &epoch, 60_099), Ok(()));
        assert_eq!(
            witness.consume(&settings, &epoch, 60_099),
            Err(WitnessError::Replay)
        );
    }

    #[test]
    fn failed_attempts_are_terminal() {
        let settings = Settings::default();
        let epoch = Arc::new(());
        let widened = settings
            .import(
                &settings.export().replace("limbs=false", "limbs=true"),
                Consent::Explicit,
            )
            .unwrap();
        for (candidate, revision, now, error) in [
            (
                &settings,
                &Arc::new(()),
                100,
                WitnessError::RevisionMismatch,
            ),
            (&widened, &epoch, 100, WitnessError::DigestMismatch),
            (&settings, &epoch, 60_100, WitnessError::Expired),
            (&settings, &epoch, 99, WitnessError::ClockRollback),
        ] {
            let mut witness = SettingsReview::new(&settings, epoch.clone()).confirm(100);
            assert_eq!(witness.consume(candidate, revision, now), Err(error));
            assert_eq!(
                witness.consume(&settings, &epoch, 100),
                Err(WitnessError::Replay)
            );
        }
    }

    #[test]
    fn tampered_digest_is_spent() {
        let settings = Settings::default();
        let epoch = Arc::new(());
        let mut witness = SettingsReview::new(&settings, epoch.clone()).confirm(100);
        witness.0.as_mut().unwrap().digest[0] ^= 1;
        assert_eq!(
            witness.consume(&settings, &epoch, 100),
            Err(WitnessError::DigestMismatch)
        );
        assert_eq!(
            witness.consume(&settings, &epoch, 100),
            Err(WitnessError::Replay)
        );
    }

    #[test]
    fn extreme_elapsed_time_cannot_wrap() {
        let settings = Settings::default();
        let epoch = Arc::new(());
        let mut witness = SettingsReview::new(&settings, epoch.clone()).confirm(i64::MIN);
        assert_eq!(
            witness.consume(&settings, &epoch, i64::MAX),
            Err(WitnessError::Expired)
        );
    }
}
