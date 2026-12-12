//! Portable settings confirmation boundary. Only a future trusted GPUI
//! confirmation handler in this module should call `confirm`, on an explicit
//! gesture for the still-visible review. There is no live handler today.
//! A witness records local intent only. The resident must independently
//! supply the active revision, candidate and trusted clock at redemption.

use cyberspine_core::TimestampMs;
use cyberspine_policy::settings::{Settings, SettingsSummary};

/// The revision must identify a unique controller state, including after
/// restarts and ABA changes. It is independent of the settings schema version.
pub struct SettingsReview {
    revision: u64,
    summary: SettingsSummary,
}

impl SettingsReview {
    pub fn new(candidate: &Settings, revision: u64) -> Self {
        Self {
            revision,
            summary: SettingsSummary::new(candidate),
        }
    }

    pub fn text(&self) -> &str {
        self.summary.text()
    }

    // Consume the displayed review. Never accept replacement settings here.
    #[cfg_attr(
        not(test),
        expect(dead_code, reason = "reserved for the GPUI confirmation handler")
    )]
    fn confirm(self, issued_ms: TimestampMs) -> ConfirmationWitness {
        ConfirmationWitness(Some(Binding {
            revision: self.revision,
            digest: self.summary.digest(),
            issued_ms,
        }))
    }
}

struct Binding {
    revision: u64,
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
        revision: u64,
        now_ms: TimestampMs,
    ) -> Result<(), WitnessError> {
        let binding = self.0.take().ok_or(WitnessError::Replay)?;
        if now_ms < binding.issued_ms {
            return Err(WitnessError::ClockRollback);
        }
        if now_ms.abs_diff(binding.issued_ms) >= 60_000 {
            return Err(WitnessError::Expired);
        }
        if binding.revision != revision {
            return Err(WitnessError::RevisionMismatch);
        }
        if SettingsSummary::new(candidate).digest() != binding.digest {
            return Err(WitnessError::DigestMismatch);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cyberspine_policy::settings::Consent;

    #[test]
    fn only_first_use_succeeds() {
        let settings = Settings::default();
        let review = SettingsReview::new(&settings, 7);
        assert_eq!(review.text(), SettingsSummary::new(&settings).text());
        let mut witness = review.confirm(100);
        assert_eq!(witness.consume(&settings, 7, 60_099), Ok(()));
        assert_eq!(
            witness.consume(&settings, 7, 60_099),
            Err(WitnessError::Replay)
        );
    }

    #[test]
    fn failed_attempts_are_terminal() {
        let settings = Settings::default();
        let widened = settings
            .import(
                &settings.export().replace("limbs=false", "limbs=true"),
                Consent::Explicit,
            )
            .unwrap();
        for (candidate, revision, now, error) in [
            (&settings, 8, 100, WitnessError::RevisionMismatch),
            (&widened, 7, 100, WitnessError::DigestMismatch),
            (&settings, 7, 60_100, WitnessError::Expired),
            (&settings, 7, 99, WitnessError::ClockRollback),
        ] {
            let mut witness = SettingsReview::new(&settings, 7).confirm(100);
            assert_eq!(witness.consume(candidate, revision, now), Err(error));
            assert_eq!(
                witness.consume(&settings, 7, 100),
                Err(WitnessError::Replay)
            );
        }
    }

    #[test]
    fn tampered_digest_is_spent() {
        let settings = Settings::default();
        let mut witness = SettingsReview::new(&settings, 7).confirm(100);
        witness.0.as_mut().unwrap().digest[0] ^= 1;
        assert_eq!(
            witness.consume(&settings, 7, 100),
            Err(WitnessError::DigestMismatch)
        );
        assert_eq!(
            witness.consume(&settings, 7, 100),
            Err(WitnessError::Replay)
        );
    }

    #[test]
    fn extreme_elapsed_time_cannot_wrap() {
        let settings = Settings::default();
        let mut witness = SettingsReview::new(&settings, 7).confirm(i64::MIN);
        assert_eq!(
            witness.consume(&settings, 7, i64::MAX),
            Err(WitnessError::Expired)
        );
    }
}
