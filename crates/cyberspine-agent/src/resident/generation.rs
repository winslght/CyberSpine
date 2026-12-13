//! Opaque identities survive neither a controller replacement nor an ABA
//! transition. Model and limb work depends on the whole active source set.
use super::{AuditSink, Clock, Command, Error, Fact, ResidentController, SourceId};
use std::{collections::BTreeMap, sync::Arc};

#[derive(Default)]
pub(super) struct Generations {
    pub revision: Arc<()>,
    #[cfg(test)]
    pub reviewer: cyberspine_ui::settings_confirmation::SyntheticReviewer,
    pub sources: BTreeMap<SourceId, Arc<()>>,
    stale: u64,
}

pub(super) struct Stamp {
    settings_revision: Arc<()>,
    source_epochs: BTreeMap<SourceId, Arc<()>>,
}

impl Generations {
    pub fn new() -> Self {
        let mut generations = Self::default();
        generations.rotate();
        generations
    }

    pub fn rotate(&mut self) {
        #[cfg(not(test))]
        {
            self.revision = Arc::new(());
        }
        #[cfg(test)]
        {
            self.reviewer = Default::default();
            self.revision = self.reviewer.revision();
        }
    }

    pub fn capture(&self) -> Stamp {
        Stamp {
            settings_revision: self.revision.clone(),
            source_epochs: self.sources.clone(),
        }
    }

    pub fn current(&self, stamp: &Stamp) -> bool {
        Arc::ptr_eq(&self.revision, &stamp.settings_revision)
            && self.sources.len() == stamp.source_epochs.len()
            && stamp.source_epochs.iter().all(|(id, epoch)| {
                self.sources
                    .get(id)
                    .is_some_and(|current| Arc::ptr_eq(current, epoch))
            })
    }

    pub fn check(&mut self, stamp: &Stamp) -> Result<(), Error> {
        if self.current(stamp) {
            return Ok(());
        }
        self.stale = self.stale.saturating_add(1);
        Err(Error::Rejected)
    }
}

/// One callback, bound to the trusted adapter's ID before collection.
pub struct SourceCallback {
    id: SourceId,
    stamp: Stamp,
}

impl<A: AuditSink> ResidentController<A> {
    pub fn stale_results(&self) -> u64 {
        self.generations.stale
    }

    pub fn begin_source(&mut self, clock: Clock, id: SourceId) -> Result<SourceCallback, Error> {
        self.apply(clock, Command::Tick);
        if self.is_desktop_source(id) || !self.policy.may_collect(id) {
            return Err(Error::Rejected);
        }
        Ok(SourceCallback {
            id,
            stamp: self.generations.capture(),
        })
    }

    pub fn commit_source(
        &mut self,
        clock: Clock,
        callback: SourceCallback,
        fact: &Fact,
    ) -> Result<bool, Error> {
        self.generations.check(&callback.stamp)?;
        self.apply(clock, Command::Tick);
        self.ingest(clock, Some(callback.id), fact)
    }
}
