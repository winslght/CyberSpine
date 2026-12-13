//! Volatile, owner-local companion to a context snapshot. No fact payload,
//! identifier, model input, or global audit chain position crosses this boundary.
use cyberspine_core::PrivacyLevel;
use cyberspine_memory::{Authority, Content, DigestRef, Kind, Label, Ledger};
use cyberspine_sensing::activity::WorkSessionEvent;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, VecDeque};

const WINDOW: u64 = 128;
const TTL_MS: u64 = 300_000;
const BATCH: usize = 8;
const AGE_MS: u64 = 30_000;
const LIMIT: usize = 16;

#[derive(Debug, Clone, Eq, PartialEq)]
pub struct MemoryView {
    pub records: Vec<Observation>,
    /// Sticky, payload-free health bit for visible partitions only.
    pub degraded: bool,
}

#[derive(Debug, Clone, Eq, PartialEq)]
pub struct Observation {
    pub privacy: PrivacyLevel,
    pub at_ms: u64,
    pub expires_ms: u64,
    pub evidence: Evidence,
}

#[derive(Debug, Clone, Eq, PartialEq)]
pub enum Evidence {
    WorkSession(WorkSessionEvent),
    Episode {
        kind: Kind,
        source: Authority,
        digest: DigestRef,
    },
    Summary {
        counts: BTreeMap<Kind, usize>,
    },
}

// A ledger per label bounds even permanent tombstones. IDs are local to
// a window and never exported. Hidden activity cannot rotate a visible window.
#[derive(Default)]
struct Window {
    ledger: Ledger,
    sequence: u64,
    last_admission: u64,
    last_pass: Option<u64>,
    degraded: bool,
}

#[derive(Default)]
pub(super) struct Memory {
    windows: BTreeMap<PrivacyLevel, Window>,
    work_sessions: VecDeque<Observation>,
}

fn label(privacy: PrivacyLevel) -> Label {
    match privacy {
        PrivacyLevel::Public => Label::Public,
        PrivacyLevel::Internal => Label::Internal,
        PrivacyLevel::Sensitive => Label::Sensitive,
        PrivacyLevel::Restricted => Label::Restricted,
    }
}

impl Memory {
    pub(super) fn record_work_session(&mut self, at: i64, event: WorkSessionEvent) {
        let Ok(at_ms) = u64::try_from(at) else {
            return;
        };
        if self.work_sessions.len() == LIMIT {
            self.work_sessions.pop_front();
        }
        self.work_sessions.push_back(Observation {
            privacy: PrivacyLevel::Internal,
            at_ms,
            expires_ms: at_ms + TTL_MS,
            evidence: Evidence::WorkSession(event),
        });
    }

    /// Use the latest admission in each visible window, even if recall folded it.
    pub(super) fn latest_episode_kind(
        &self,
        now: u64,
        clearance: PrivacyLevel,
    ) -> Result<Option<Kind>, super::Error> {
        let mut has_episode = false;
        if clearance >= PrivacyLevel::Internal
            && let Some(record) = self.work_sessions.back()
        {
            if now < record.at_ms {
                return Err(super::Error::Unavailable);
            }
            has_episode = now < record.expires_ms;
        }
        for (_, w) in self.windows.range(..=clearance) {
            if w.degraded || now < w.last_admission || w.last_pass.is_some_and(|last| now < last) {
                return Err(super::Error::Unavailable);
            }
            has_episode |= w.sequence != 0 && now - w.last_admission < TTL_MS;
        }
        Ok(has_episode.then_some(Kind::Fact))
    }

    // Called only after a fresh fact_admitted transaction commits. A chain
    // hash or global row ID would let hidden admissions perturb public output.
    pub(super) fn admitted(&mut self, at: i64, privacy: PrivacyLevel) {
        let w = self.windows.entry(privacy).or_default();
        let Ok(now) = u64::try_from(at) else {
            w.degraded = true;
            return;
        };
        // Do not let rotation bypass the ledger's monotonic clock check.
        if now < w.last_admission || w.last_pass.is_some_and(|last| now < last) {
            w.degraded = true;
            return;
        }
        if w.sequence.is_multiple_of(WINDOW) && w.sequence != 0 {
            w.ledger = Ledger::default();
        }
        let digest = Sha256::new()
            .chain_update(b"cyberspine/v1/agent/fact_admitted/sensor/null")
            .chain_update([label(privacy) as u8])
            .chain_update(now.to_be_bytes())
            .chain_update(w.sequence.to_be_bytes())
            .finalize();
        if w.ledger
            .append(
                now,
                now + TTL_MS,
                label(privacy),
                Authority::Sensor,
                Kind::Fact,
                DigestRef(digest.into()),
            )
            .is_ok()
        {
            w.sequence += 1;
            w.last_admission = now;
        } else {
            w.degraded = true;
        }
    }

    // Exclusive owner, one bounded pass per label per injected instant.
    // The core checks expiry and requires BATCH originals aged at least AGE_MS.
    pub(super) fn maintain(&mut self, now: u64) {
        self.work_sessions.retain(|record| now < record.expires_ms);
        for (&privacy, w) in &mut self.windows {
            if w.last_pass == Some(now) {
                continue;
            }
            let result = w
                .ledger
                .pass(label(privacy), now, AGE_MS, BATCH)
                .and_then(|pass| {
                    if w.ledger.due(pass)? {
                        w.ledger.compact(pass)?;
                        w.last_pass = Some(now);
                    }
                    Ok(())
                });
            w.degraded |= result.is_err();
        }
    }

    pub(super) fn view(&self, now: u64, clearance: PrivacyLevel, limit: usize) -> MemoryView {
        let limit = limit.min(LIMIT);
        let mut records = Vec::new();
        if clearance >= PrivacyLevel::Internal {
            records.extend(
                self.work_sessions
                    .iter()
                    .rev()
                    .filter(|record| record.at_ms <= now && now < record.expires_ms)
                    .cloned(),
            );
        }
        let mut degraded = false;
        // At most three admitted labels, each with <= WINDOW live entries
        // and a core MAX_SCAN ceiling. Merge only permitted prefixes.
        for (&privacy, w) in self.windows.range(..=clearance) {
            degraded |= w.degraded;
            for r in w.ledger.recall(now, label(privacy), limit) {
                let evidence = match &r.content {
                    Content::Episode {
                        kind,
                        source,
                        digest,
                    } => Evidence::Episode {
                        kind: *kind,
                        source: *source,
                        digest: *digest,
                    },
                    Content::Summary { counts, .. } => Evidence::Summary {
                        counts: counts.clone(),
                    },
                };
                records.push(Observation {
                    privacy,
                    at_ms: r.at_ms,
                    expires_ms: r.expires_ms,
                    evidence,
                });
            }
        }
        records.sort_by_key(|r| std::cmp::Reverse((r.at_ms, r.privacy)));
        records.truncate(limit);
        MemoryView { records, degraded }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn full_windows_bound_expired_scans_and_share_one_output_limit() {
        let mut memory = Memory::default();
        for privacy in [
            PrivacyLevel::Public,
            PrivacyLevel::Internal,
            PrivacyLevel::Sensitive,
        ] {
            for at in 0..WINDOW {
                memory.admitted(at as i64, privacy);
            }
        }
        for (privacy, w) in &memory.windows {
            // A full expiry sweep fits in one core scan, even with no folds.
            let pass = w
                .ledger
                .pass(label(*privacy), TTL_MS + WINDOW, AGE_MS, BATCH)
                .unwrap();
            assert!(w.ledger.due(pass).unwrap());
        }
        let view = memory.view(WINDOW, PrivacyLevel::Sensitive, usize::MAX);
        assert_eq!(view.records.len(), LIMIT);
        assert_eq!(view.records[0].privacy, PrivacyLevel::Sensitive);
        assert_eq!(view.records[2].privacy, PrivacyLevel::Public);
        assert!(
            memory
                .view(TTL_MS + WINDOW, PrivacyLevel::Sensitive, LIMIT)
                .records
                .is_empty()
        );
        for (privacy, w) in &mut memory.windows {
            let pass = w
                .ledger
                .pass(label(*privacy), TTL_MS + WINDOW, AGE_MS, BATCH)
                .unwrap();
            let report = w.ledger.compact(pass).unwrap();
            assert_eq!(report.expired, WINDOW as usize);
            assert_eq!(report.scanned, cyberspine_memory::MAX_SCAN);
        }
    }
}
