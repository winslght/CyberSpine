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
use sha2::{Digest, Sha256};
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

/// Process-local, single-transition proof. A new controller or successful
/// apply allocates a fresh identity, including for an ABA transition.
pub struct SettingsConsent {
    epoch: Arc<()>,
    digest: [u8; 32],
    issued: i64,
}

fn digest(settings: &Settings) -> [u8; 32] {
    Sha256::digest(settings.export().as_bytes()).into()
}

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

impl<A: AuditSink> ResidentController<A> {
    pub fn settings(&self) -> &Settings {
        &self.settings
    }

    /// Trusted host only, immediately after explicit confirmation of next.
    /// Import consent alone never grants runtime access. Confirmation is
    /// valid for 60 seconds from the trusted host's confirmation clock.
    pub fn confirm_settings(
        &self,
        clock: Clock,
        next: &Settings,
        consent: Consent,
    ) -> Option<SettingsConsent> {
        if consent != Consent::Explicit
            || clock.unix_ms < self.policy.high_water_ms()?
            || !clock.valid_offset()
        {
            return None;
        }
        Some(SettingsConsent {
            epoch: self.epoch.clone(),
            digest: digest(next),
            issued: clock.unix_ms,
        })
    }

    fn rejection(
        &self,
        clock: Clock,
        next: &Settings,
        proof: Option<&SettingsConsent>,
    ) -> Option<&'static str> {
        if !matches!(self.policy.state(), State::Running | State::Paused(_))
            || self
                .policy
                .high_water_ms()
                .is_some_and(|t| clock.unix_ms < t)
            || !clock.valid_offset()
        {
            return Some("invalid_state");
        }
        if let Some(proof) = proof {
            if !Arc::ptr_eq(&self.epoch, &proof.epoch)
                || clock.unix_ms < proof.issued
                || clock.unix_ms.abs_diff(proof.issued) >= 60_000
            {
                return Some("stale_consent");
            }
            if digest(next) != proof.digest {
                return Some("snapshot_mismatch");
            }
        }
        if widens(&self.settings, next) {
            if proof.is_none() {
                return Some("consent_required");
            }
            if self.policy.recovery().is_some() {
                return Some("recovery");
            }
        }
        if SOURCES
            .iter()
            .any(|(id, source)| next.collects(*source) && !self.bindings.contains_key(id))
        {
            return Some("unbound_source");
        }
        None
    }

    pub fn apply_settings(
        &mut self,
        clock: Clock,
        next: Settings,
        proof: Option<SettingsConsent>,
    ) -> Result<(), Error> {
        let mut state = self.agent.state.lock().map_err(|_| Error::Unavailable)?;
        if let Some(reason) = self.rejection(clock, &next, proof.as_ref()) {
            state.store.append_audit(
                clock.unix_ms,
                "agent",
                "settings_rejected",
                reason,
                serde_json::Value::Null,
            )?;
            return Err(Error::Rejected);
        }
        let mut changes = Vec::new();
        for (id, source) in SOURCES {
            let enabled = next.collects(source);
            if enabled == self.settings.collects(source) {
                continue;
            }
            let name = &self.bindings[&id];
            // Disabled rows are invisible to every live read. Purge them
            // before reactivation so failed preparation never changes a live view.
            if enabled && let Err(error) = state.store.clear_current_source(name) {
                state.store.append_audit(
                    clock.unix_ms,
                    "agent",
                    "settings_rejected",
                    "storage",
                    serde_json::Value::Null,
                )?;
                return Err(error.into());
            }
            changes.push((id, name, enabled));
        }
        if let Err(error) = state.store.append_audit(
            clock.unix_ms,
            "agent",
            "settings_applied",
            if proof.is_some() {
                "confirmed"
            } else {
                "non_widening"
            },
            serde_json::Value::Null,
        ) {
            // A failing ledger may refuse both writes. Never publish access.
            state.store.append_audit(
                clock.unix_ms,
                "agent",
                "settings_rejected",
                "audit_failure",
                serde_json::Value::Null,
            )?;
            return Err(error.into());
        }

        // No fallible operation, callback or observer after the ledger commit.
        // register() owns the one-to-one binding and never removes a sensor.
        configure(&mut self.policy, &next, clock);
        for (id, name, enabled) in changes {
            let _ = self.policy.apply(clock, Command::SetEnabled(id, enabled));
            assert!(self.agent.registry.set_enabled(name, enabled));
            state
                .registrations
                .get_mut(name)
                .expect("bound sensor")
                .enabled = enabled;
            if !enabled {
                state.memory = Default::default();
                self.agent.cognition = cyberspine_cognition::CognitionLoop::new(
                    Default::default(),
                    self.agent.cooldown,
                );
            }
        }
        self.settings = next;
        self.epoch = Arc::new(());
        Ok(())
    }
}
