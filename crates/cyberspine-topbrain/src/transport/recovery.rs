//! Offline, single-writer crash model. One outstanding approval per journal.
//! The journal survives a simulated reboot. A ticket represents separately
//! retained request material, never journal or audit data. Only the fake sink
//! can receive bytes here. No provider or persistence adapter is installed.
use super::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Epochs {
    pub consent: u64,
    pub policy: u64,
}

/// Authoritative snapshot for this attempt, held stable through the write.
pub struct Consent {
    pub epochs: Epochs,
    pub allowed: bool,
}

/// Payload-free recovery projection. No bindings, witness IDs or route data.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Verdict {
    Empty,
    Pending,
    InFlight,
    Completed,
    AmbiguousOutcome,
    Aborted,
    Replayed,
    Corrupted,
    ConsentUnavailable,
    Busy,
    Exhausted,
}

#[derive(Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
enum Phase {
    Pending,
    InFlight,
    Completed,
    AmbiguousOutcome,
    Aborted,
}

impl Phase {
    fn verdict(self) -> Verdict {
        match self {
            Self::Pending => Verdict::Pending,
            Self::InFlight => Verdict::InFlight,
            Self::Completed => Verdict::Completed,
            Self::AmbiguousOutcome => Verdict::AmbiguousOutcome,
            Self::Aborted => Verdict::Aborted,
        }
    }
}

#[derive(Clone, Copy)]
struct Entry {
    sequence: u64,
    epochs: Epochs,
    created_ms: TimestampMs,
    binding: [u8; 32],
    phase: Phase,
}

#[derive(Clone, Copy)]
struct Image {
    retired_through: u64,
    entry: Option<Entry>,
}

impl Image {
    fn digest(self) -> [u8; 32] {
        let mut hash = Sha256::new()
            .chain_update(b"cyberspine.dispatch.model.v1")
            .chain_update(self.retired_through.to_be_bytes());
        if let Some(e) = self.entry {
            hash.update(e.sequence.to_be_bytes());
            hash.update(e.epochs.consent.to_be_bytes());
            hash.update(e.epochs.policy.to_be_bytes());
            hash.update(e.created_ms.to_be_bytes());
            hash.update(e.binding);
            hash.update([e.phase as u8]);
        }
        hash.finalize().into()
    }
}

/// Atomic replacement models a durable commit acknowledgement. The checkpoint
/// is an independent, non-rollbackable head, NOT a checksum stored alongside
/// a restorable backup. A real backend must provide that guarantee and fence
/// other writers. Losing either half or observing mixed generations blocks use.
pub struct Journal {
    image: Option<Image>,
    checkpoint: Option<[u8; 32]>,
}

pub struct Ticket {
    sequence: u64,
    approval: Approval,
    scope: PlanScope,
    cancel: Cancellation,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Stop {
    TornLock,
    AfterLock,
    AfterFirstByte,
    BeforeCompletion,
    None,
}

#[derive(Default)]
pub struct FakeSink {
    pub writes: usize,
    pub bytes: usize,
}

impl FakeSink {
    fn write(&mut self, bytes: &[u8]) {
        self.writes += 1;
        self.bytes += bytes.len();
    }
}

impl Journal {
    /// Provision once for a new trust domain. Never use for recovery.
    pub fn provision() -> Self {
        Self::committed(Image {
            retired_through: 0,
            entry: None,
        })
    }

    fn committed(image: Image) -> Self {
        Self {
            image: Some(image),
            checkpoint: Some(image.digest()),
        }
    }

    fn read(&self) -> Result<Image, Verdict> {
        let image = self.image.ok_or(Verdict::Corrupted)?;
        if Some(image.digest()) != self.checkpoint
            || image
                .entry
                .is_some_and(|e| Some(e.sequence) != image.retired_through.checked_add(1))
        {
            return Err(Verdict::Corrupted);
        }
        Ok(image)
    }

    fn transition(&mut self, image: Image, mut entry: Entry, phase: Phase) -> Verdict {
        entry.phase = phase;
        *self = Self::committed(Image {
            entry: Some(entry),
            ..image
        });
        phase.verdict()
    }

    /// Consume a fresh gate capability. The trusted host binds the epochs
    /// from the same human review. A ticket cannot mint another approval.
    pub fn queue(
        &mut self,
        dispatch: ApprovedDispatch<'_>,
        epochs: Epochs,
    ) -> Result<Ticket, Verdict> {
        let image = self.read()?;
        if image.entry.is_some() {
            return Err(Verdict::Busy);
        }
        let a = &dispatch.approval;
        dispatch
            .validate(Route::Direct(a.provider, &a.origin))
            .map_err(|_| Verdict::Aborted)?;
        let sequence = image
            .retired_through
            .checked_add(1)
            .ok_or(Verdict::Exhausted)?;
        let entry = Entry {
            sequence,
            epochs,
            created_ms: dispatch.created_ms,
            binding: a.binding,
            phase: Phase::Pending,
        };
        *self = Self::committed(Image {
            entry: Some(entry),
            ..image
        });
        Ok(Ticket {
            sequence,
            approval: dispatch.approval,
            scope: PlanScope::current(),
            cancel: dispatch.cancel.clone(),
        })
    }

    /// Boot without any payload. Even unavailable consent cannot refund a lock.
    /// Pending is inert until attempt loads the current consent snapshot.
    pub fn recover(&mut self) -> Verdict {
        let image = match self.read() {
            Ok(image) => image,
            Err(error) => return error,
        };
        match image.entry {
            Some(e) if e.phase == Phase::InFlight => {
                self.transition(image, e, Phase::AmbiguousOutcome)
            }
            Some(e) => e.phase.verdict(),
            None => Verdict::Empty,
        }
    }

    /// Same barrier on initial dispatch and after restart. The loader must
    /// materialize all revocations before returning. None permits no send.
    pub fn attempt(
        &mut self,
        ticket: &Ticket,
        load: impl FnOnce() -> Option<Consent>,
        route: Route<'_>,
        now_ms: TimestampMs,
        sink: &mut FakeSink,
        stop: Stop,
    ) -> Verdict {
        let consent = load();
        let image = match self.read() {
            Ok(image) => image,
            Err(error) => return error,
        };
        let Some(entry) = image.entry else {
            return Verdict::Replayed;
        };
        if entry.phase == Phase::InFlight {
            return self.transition(image, entry, Phase::AmbiguousOutcome);
        }
        if ticket.sequence <= image.retired_through
            || entry.sequence != ticket.sequence
            || entry.phase != Phase::Pending
        {
            return Verdict::Replayed;
        }
        let Some(consent) = consent else {
            return Verdict::ConsentUnavailable;
        };
        let approval = &ticket.approval;
        if !consent.allowed
            || consent.epochs != entry.epochs
            || approval.binding != entry.binding
            || approval.verify(route).is_err()
            || ticket.cancel.is_cancelled()
            || !ticket.scope.is_current()
            || now_ms < entry.created_ms
            || now_ms >= approval.expires_at_ms
        {
            return self.transition(image, entry, Phase::Aborted);
        }

        // This single commit consumes the witness AND locks the dispatch.
        self.transition(image, entry, Phase::InFlight);
        if stop == Stop::TornLock {
            // Old image, new head. No successful durable acknowledgement.
            self.image = Some(image);
        }
        let Ok(locked) = self.read() else {
            return Verdict::Corrupted;
        };
        let Some(lock) = locked
            .entry
            .filter(|e| e.phase == Phase::InFlight && e.sequence == ticket.sequence)
        else {
            return Verdict::Corrupted;
        };
        if stop == Stop::AfterLock {
            return Verdict::InFlight;
        }
        let bytes = &approval.payload;
        if stop == Stop::AfterFirstByte {
            sink.write(&bytes[..1]);
            return Verdict::InFlight;
        }
        sink.write(bytes);
        if stop == Stop::BeforeCompletion {
            return Verdict::InFlight;
        }
        self.transition(locked, lock, Phase::Completed)
    }

    /// Retire a terminal record and advance the sequence floor in one commit.
    pub fn compact(&mut self) -> Result<(), Verdict> {
        let image = self.read()?;
        if let Some(entry) = image.entry {
            if matches!(entry.phase, Phase::Pending | Phase::InFlight) {
                return Err(Verdict::Busy);
            }
            *self = Self::committed(Image {
                retired_through: entry.sequence,
                entry: None,
            });
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests;
