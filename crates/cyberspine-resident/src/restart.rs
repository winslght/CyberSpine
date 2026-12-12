use super::{Clock, Command, Pause, QuietHours, RecoveryEvent, Resident, Startup, State};

const VERSION: u16 = 1;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LifecycleSnapshot {
    pub version: u16,
    pub state: State,
    pub high_water_ms: i64,
    pub recovery: Option<RecoveryEvent>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum RestartPolicy {
    #[default]
    Pause,
    ResumeRunning,
}

impl Resident {
    pub fn lifecycle_snapshot(&self) -> Option<LifecycleSnapshot> {
        Some(LifecycleSnapshot {
            version: VERSION,
            state: self.state,
            high_water_ms: self.high_water_ms?,
            recovery: self.recovery,
        })
    }

    /// The host verifies the record and supplies policy independently.
    pub fn restart(
        hours: Option<QuietHours>,
        clock: Clock,
        saved: LifecycleSnapshot,
        policy: RestartPolicy,
    ) -> Self {
        let mut resident = Self::new(hours);
        let startup = if saved.version != VERSION {
            Startup::Corrupt
        } else {
            resident.recovery = saved.recovery;
            let pause = match (saved.recovery, saved.state, policy) {
                (None, State::Running, RestartPolicy::ResumeRunning) => None,
                (None, State::Paused(mode), _) => Some(mode),
                _ => Some(Pause::Full),
            };
            Startup::Verified {
                pause,
                last_unix_ms: saved.high_water_ms,
            }
        };
        // apply latches any new clock or format fault in recovery.
        let _ = resident.apply(clock, Command::Start(startup));
        resident
    }
}
