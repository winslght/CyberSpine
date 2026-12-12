use super::*;

/// Sensitive. The epoch is the one in effect at this exact frame.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct StoredHead {
    pub epoch: u64,
    pub head: Head,
}

impl StoredHead {
    pub(crate) fn check_expected(self, expected: Option<Self>) -> Result<(), Error> {
        match expected {
            Some(e) if e.head.sequence < self.head.sequence => Err(Error::StaleHead),
            Some(e) if e.head.sequence > self.head.sequence => Err(Error::Rollback),
            Some(e) if e != self => Err(Error::HeadConflict),
            _ => Ok(()),
        }
    }
}

/// Only the journal writer constructs these, after sync. A backend must
/// call check under its update lock and retain that lock through durability.
pub struct Publication {
    pub(crate) previous: Option<StoredHead>,
    pub(crate) next: StoredHead,
}

impl Publication {
    pub fn head(&self) -> StoredHead {
        self.next
    }

    /// None represents actual absence. Only initial provisioning can create.
    /// Ok(false) acknowledges an identical, already durable publication.
    pub fn check(&self, current: Option<StoredHead>) -> Result<bool, Error> {
        let Some(old) = current else {
            return match self.previous {
                None if self.next.head.sequence == 1 => Ok(true),
                _ => Err(Error::MissingHead),
            };
        };
        if old == self.next {
            return Ok(false);
        }
        if self.next.head.sequence < old.head.sequence || self.next.epoch < old.epoch {
            return Err(Error::StaleHead);
        }
        if self.next.head.sequence == old.head.sequence || self.previous.is_none() {
            return Err(Error::HeadConflict);
        }
        old.check_expected(self.previous)?;
        Ok(true)
    }
}

/// One slot per journal. Missing, unreadable and corrupt must remain distinct.
/// Publish must serialize comparison and replacement and sync before success.
pub trait HeadStore {
    fn load(&self) -> Result<StoredHead, Error>;
    fn publish(&mut self, request: &Publication) -> Result<(), Error>;
}

/// Volatile test double, initially missing.
#[derive(Default)]
pub struct MemoryHeadStore(Option<StoredHead>);

impl HeadStore for MemoryHeadStore {
    fn load(&self) -> Result<StoredHead, Error> {
        self.0.ok_or(Error::MissingHead)
    }
    fn publish(&mut self, request: &Publication) -> Result<(), Error> {
        if request.check(self.0)? {
            self.0 = Some(request.head());
        }
        Ok(())
    }
}

/// Always requires a stored anchor, even if the caller has no cached head.
pub fn replay_with_store(
    bytes: &[u8],
    store: &impl HeadStore,
    expected: Option<StoredHead>,
) -> Result<History, Error> {
    let stored = store.load()?;
    stored.check_expected(expected)?;
    replay_stored(bytes, stored)
}

pub(crate) fn replay_stored(bytes: &[u8], stored: StoredHead) -> Result<History, Error> {
    if bytes.is_empty() {
        return Err(Error::Rollback);
    }
    let history = replay(bytes, Some(stored.head))?;
    // replay proved this sequence exists. Later advances may change the tip epoch.
    let epoch = history.records()[..stored.head.sequence as usize]
        .iter()
        .rev()
        .find_map(|r| match r {
            Record::Genesis { epoch, .. } | Record::Advance { epoch } => Some(*epoch),
            _ => None,
        });
    if epoch != Some(stored.epoch) {
        return Err(Error::Rollback);
    }
    Ok(history)
}
