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
            epoch: self.generations.revision.clone(),
            digest: digest(next),
            issued: clock.unix_ms,
        })
    }

    fn rejection(
        &self,
        clock: Clock,
        next: &Settings,
        proof: Option<&SettingsConsent>,
        widening: bool,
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
            if !Arc::ptr_eq(&self.generations.revision, &proof.epoch)
                || clock.unix_ms < proof.issued
                || clock.unix_ms.abs_diff(proof.issued) >= 60_000
            {
                return Some("stale_consent");
            }
            if digest(next) != proof.digest {
                return Some("snapshot_mismatch");
            }
        }
        if widening {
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

    pub fn audit_degraded(&self) -> bool {
        !self.pending.records.is_empty() || !self.pending.purges.is_empty()
    }

    /// May also be called after shutdown. Only committed entries leave the FIFO.
    pub fn flush_revocations(&mut self) -> Result<(), Error> {
        let mut state = self.agent.state()?;
        self.pending.flush(&mut state.store)
    }

    pub fn apply_settings(
        &mut self,
        clock: Clock,
        next: Settings,
        proof: Option<SettingsConsent>,
    ) -> Result<(), Error> {
        let widening = widens(&self.settings, &next);
        if let Some(reason) = self.rejection(clock, &next, proof.as_ref(), widening) {
            self.agent.state()?.store.append_audit(
                clock.unix_ms,
                "agent",
                "settings_rejected",
                reason,
                serde_json::Value::Null,
            )?;
            return Err(Error::Rejected);
        }
        let record = Record {
            time: clock.unix_ms,
            action: "settings_applied",
            subject: if proof.is_some() {
                "confirmed"
            } else {
                "non_widening"
            },
        };
        if widening {
            // Mixed snapshots are atomic and require the widening gate.
            let shared = self.agent.state.clone();
            let mut state = shared.lock().map_err(|_| Error::Unavailable)?;
            self.pending.flush(&mut state.store)?;
            if let Err(error) = record.write(&mut state.store) {
                let _ = state.store.append_audit(
                    clock.unix_ms,
                    "agent",
                    "settings_rejected",
                    "audit_failure",
                    serde_json::Value::Null,
                );
                return Err(error);
            }
            self.publish(&mut state, clock, next);
            // A mixed snapshot can also revoke sources.
            let _ = self.pending.flush(&mut state.store);
        } else {
            self.narrow(clock, next, record);
        }
        Ok(())
    }

    pub(super) fn revoke_all(&mut self, clock: Clock) {
        let record = Record {
            time: clock.unix_ms,
            action: "emergency_stop",
            subject: "resident",
        };
        self.narrow(clock, self.settings.revoked(), record);
    }

    fn narrow(&mut self, clock: Clock, next: Settings, record: Record) {
        // Even a poisoned read lock must not prevent closing access. Leave
        // the poison set so subsequent reads and widening still fail closed.
        let shared = self.agent.state.clone();
        let mut state = shared.lock().unwrap_or_else(|e| e.into_inner());
        self.publish(&mut state, clock, next);
        self.pending.push(record);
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
            assert!(self.agent.registry.set_enabled(name, enabled));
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
        if disabled {
            // Neither episodes nor cognition summaries carry reliable provenance.
            state.memory = Default::default();
            self.agent.cognition =
                cyberspine_cognition::CognitionLoop::new(Default::default(), self.agent.cooldown);
        }
        self.settings = next;
        self.generations.revision = Arc::new(());
    }
}

const CAPACITY: usize = 64;

struct Record {
    time: i64,
    action: &'static str,
    subject: &'static str,
}

impl Record {
    fn write(&self, store: &mut super::Store) -> Result<(), Error> {
        store.append_audit(
            self.time,
            "agent",
            self.action,
            self.subject,
            serde_json::Value::Null,
        )?;
        Ok(())
    }
}

#[derive(Default)]
pub(super) struct Pending {
    records: std::collections::VecDeque<Record>,
    overflow: Option<i64>,
    purges: std::collections::BTreeSet<String>,
}

impl Pending {
    fn push(&mut self, record: Record) {
        if self.records.len() == CAPACITY {
            let lost = self.records.pop_front().unwrap();
            self.overflow.get_or_insert(lost.time);
        }
        self.records.push_back(record);
    }

    fn flush(&mut self, store: &mut super::Store) -> Result<(), Error> {
        // A fault on one source must not defer erasure of the others.
        let mut failure = None;
        self.purges
            .retain(|name| match store.purge_cached_source(name) {
                Ok(()) => false,
                Err(error) => {
                    failure = Some(error);
                    true
                }
            });
        if let Some(error) = failure {
            return Err(error.into());
        }
        if let Some(time) = self.overflow {
            Record {
                time,
                action: "revocation_overflow",
                subject: "resident",
            }
            .write(store)?;
            self.overflow = None;
        }
        while let Some(record) = self.records.front() {
            record.write(store)?;
            self.records.pop_front();
        }
        Ok(())
    }
}
