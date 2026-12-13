//! Model-free episodic memory. The trusted caller injects monotonic millisecond
//! readings and assigns authority and classification outside the content path.
//! Recall is a local read, never authorization to disclose or execute.
//!
//! Each label has independent IDs, maintenance and scan budgets. Folding across
//! labels would let a hidden arrival remove an otherwise visible episode.
//! Consequently every summary has exactly the maximum label of its inputs.
#![forbid(unsafe_code)]

use std::{
    cmp::Reverse,
    collections::{BTreeMap, BTreeSet},
};

pub const MAX_SCAN: usize = 128;
pub const MAX_FOLD: usize = 32;
pub const MAX_RECALL: usize = 64;

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub enum Label {
    Public,
    Internal,
    Sensitive,
    Restricted,
}

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub struct Id {
    label: Label,
    index: usize,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Authority {
    Sensor,
    User,
    TopBrain,
    Limb,
}

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub enum Kind {
    Fact,
    Hypothesis,
    Proposal,
    Approval,
    ActionResult,
}

/// Caller-supplied digest only. No payload, free-form tags or text identifiers.
#[derive(Clone, Copy, Eq, PartialEq)]
pub struct DigestRef(pub [u8; 32]);

impl std::fmt::Debug for DigestRef {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("DigestRef(..)")
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Content {
    Episode {
        kind: Kind,
        source: Authority,
        digest: DigestRef,
    },
    /// Derived data has no speaker and cannot inherit an input's authority.
    Summary {
        inputs: Vec<Id>,
        counts: BTreeMap<Kind, usize>,
    },
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Record {
    pub id: Id,
    pub at_ms: u64,
    pub expires_ms: u64,
    pub content: Content,
}

impl Record {
    pub fn label(&self) -> Label {
        self.id.label
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Tombstone {
    Expired,
    FoldedInto(Id),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Error {
    AlreadyExpired,
    InvalidBatch,
    ClockRegression,
}

/// A pass is tied to a single label's state. Retry the same pass safely even
/// with a backlog. Request a fresh pass to advance to the next batch.
#[derive(Clone, Copy, Debug)]
pub struct Pass {
    label: Label,
    revision: (usize, usize),
    now_ms: u64,
    min_age_ms: u64,
    batch: usize,
}

#[derive(Default, Debug, Eq, PartialEq)]
pub struct Report {
    pub scanned: usize,
    pub expired: usize,
    pub folded: usize,
    pub summary: Option<Id>,
    pub stale: bool,
}

#[derive(Default)]
struct Partition {
    // IDs never move or get reused. Retirement removes the digest or summary
    // from the live index and leaves only a permanent marker at that ID.
    live: BTreeMap<Id, Record>,
    retired: BTreeMap<Id, Tombstone>,
    episodes: BTreeSet<Id>,
    deadlines: BTreeSet<(u64, Id)>,
    clock_ms: u64,
}

impl Partition {
    fn revision(&self) -> (usize, usize) {
        (self.live.len() + self.retired.len(), self.retired.len())
    }

    fn advance(&mut self, now_ms: u64) -> Result<(), Error> {
        if now_ms < self.clock_ms {
            return Err(Error::ClockRegression);
        }
        self.clock_ms = now_ms;
        Ok(())
    }

    fn next_id(&self, label: Label) -> Id {
        Id {
            label,
            index: self.revision().0,
        }
    }

    fn insert(&mut self, label: Label, expires_ms: u64, content: Content) -> Id {
        let id = self.next_id(label);
        if matches!(content, Content::Episode { .. }) {
            self.episodes.insert(id);
        }
        self.deadlines.insert((expires_ms, id));
        self.live.insert(
            id,
            Record {
                id,
                at_ms: self.clock_ms,
                expires_ms,
                content,
            },
        );
        id
    }

    fn retire(&mut self, id: Id, reason: Tombstone) {
        let record = self.live.remove(&id).expect("indexed live record");
        self.deadlines.remove(&(record.expires_ms, id));
        self.episodes.remove(&id);
        self.retired.insert(id, reason);
    }
}

#[derive(Default)]
pub struct Ledger {
    partitions: BTreeMap<Label, Partition>,
}

impl Ledger {
    pub fn append(
        &mut self,
        now_ms: u64,
        expires_ms: u64,
        label: Label,
        source: Authority,
        kind: Kind,
        digest: DigestRef,
    ) -> Result<Id, Error> {
        if expires_ms <= now_ms {
            return Err(Error::AlreadyExpired);
        }
        let partition = self.partitions.entry(label).or_default();
        partition.advance(now_ms)?;
        Ok(partition.insert(
            label,
            expires_ms,
            Content::Episode {
                kind,
                source,
                digest,
            },
        ))
    }

    pub fn pass(
        &self,
        label: Label,
        now_ms: u64,
        min_age_ms: u64,
        batch: usize,
    ) -> Result<Pass, Error> {
        if !(2..=MAX_FOLD).contains(&batch) {
            return Err(Error::InvalidBatch);
        }
        let revision = self
            .partitions
            .get(&label)
            .map_or((0, 0), Partition::revision);
        Ok(Pass {
            label,
            revision,
            now_ms,
            min_age_ms,
            batch,
        })
    }

    /// Read-only scheduling hint for a fresh pass. Admission timestamps
    /// follow ID order, so only the last member of the first batch needs
    /// an age check. At most MAX_FOLD indexed IDs and one deadline are read.
    pub fn due(&self, pass: Pass) -> Result<bool, Error> {
        let Some(p) = self.partitions.get(&pass.label) else {
            return Ok(false);
        };
        if pass.now_ms < p.clock_ms {
            return Err(Error::ClockRegression);
        }
        Ok(p.deadlines
            .first()
            .is_some_and(|&(at, _)| at <= pass.now_ms)
            || p.episodes
                .iter()
                .nth(pass.batch - 1)
                .is_some_and(|id| pass.now_ms - p.live[id].at_ms >= pass.min_age_ms))
    }

    /// First retire due records, then fold exactly one full batch of oldest
    /// eligible originals. Summaries expire at the earliest input deadline.
    pub fn compact(&mut self, pass: Pass) -> Result<Report, Error> {
        let p = self.partitions.entry(pass.label).or_default();
        if pass.revision != p.revision() {
            return Ok(Report {
                stale: true,
                ..Report::default()
            });
        }
        p.advance(pass.now_ms)?;
        let mut report = Report::default();
        while report.scanned < MAX_SCAN {
            let Some(&(deadline, id)) = p.deadlines.first() else {
                break;
            };
            report.scanned += 1;
            if deadline > pass.now_ms {
                break;
            }
            p.retire(id, Tombstone::Expired);
            report.expired += 1;
        }
        if MAX_SCAN - report.scanned < pass.batch {
            return Ok(report);
        }
        let mut inputs = Vec::with_capacity(pass.batch);
        let mut counts = BTreeMap::new();
        let mut deadline = u64::MAX;
        for &id in p.episodes.iter().take(pass.batch) {
            report.scanned += 1;
            let record = &p.live[&id];
            if pass.now_ms - record.at_ms < pass.min_age_ms {
                break;
            }
            let Content::Episode { kind, .. } = record.content else {
                unreachable!()
            };
            *counts.entry(kind).or_default() += 1;
            deadline = deadline.min(record.expires_ms);
            inputs.push(id);
        }
        if inputs.len() == pass.batch {
            let summary = p.next_id(pass.label);
            for &id in &inputs {
                p.retire(id, Tombstone::FoldedInto(summary));
            }
            report.folded = inputs.len();
            report.summary =
                Some(p.insert(pass.label, deadline, Content::Summary { inputs, counts }));
        }
        Ok(report)
    }

    /// Marker lookup only. Hidden, unknown and live IDs are indistinguishable.
    pub fn tombstone(&self, clearance: Label, id: Id) -> Option<Tombstone> {
        if id.label > clearance {
            return None;
        }
        self.partitions.get(&id.label)?.retired.get(&id).copied()
    }

    /// Rank by recency with a 24-hour half-life, then by descending stable ID.
    /// Compare the exact log-score numerator `-age_ms` for a score of
    /// `2^(-age_ms / 86_400_000)`. Future timestamps have age zero.
    ///
    /// Merge at most four permitted live streams in O(n) time for at most
    /// MAX_SCAN consumed entries, with O(limit) output and one lookahead per
    /// stream. Expired backlogs can shorten the prefix until maintenance.
    pub fn recall(&self, now_ms: u64, clearance: Label, limit: usize) -> Vec<&Record> {
        let limit = limit.min(MAX_RECALL);
        if limit == 0 {
            return Vec::new();
        }
        let mut records = Vec::with_capacity(limit);
        let mut streams: Vec<_> = self
            .partitions
            .range(..=clearance)
            .map(|(_, p)| (p.clock_ms, p.live.values().rev().peekable()))
            .collect();
        for _ in 0..MAX_SCAN {
            if records.len() == limit {
                break;
            }
            let newest = streams
                .iter_mut()
                .enumerate()
                // Within a label, descending IDs already order records by
                // age, even when several timestamps clamp to the same age.
                .filter_map(|(i, (_, stream))| {
                    stream
                        .peek()
                        .map(|r| (Reverse(now_ms.saturating_sub(r.at_ms)), r.id, i))
                })
                .max();
            let Some((_, _, i)) = newest else { break };
            let (clock, stream) = &mut streams[i];
            let record = stream.next().expect("peeked record");
            if record.expires_ms > now_ms.max(*clock) {
                records.push(record);
            }
        }
        records
    }

    /// Project bounded recall in recall order into one line per record.
    /// Each line contains only the kind, age bucket, and recorded stage.
    /// A summary's age is measured from compaction, and an action result's
    /// presence says nothing about success or failure.
    ///
    /// A zero limit returns no lines. With a positive limit, an empty recall
    /// returns one status line. Like recall, this is not disclosure approval.
    pub fn recall_brief(&self, now_ms: u64, clearance: Label, limit: usize) -> Vec<String> {
        if limit == 0 {
            return Vec::new();
        }
        let records = self.recall(now_ms, clearance, limit);
        if records.is_empty() {
            return vec!["No records recalled.".to_owned()];
        }

        records
            .into_iter()
            .map(|record| {
                let (kind, stage) = match record.content {
                    Content::Episode { kind, .. } => {
                        let kind = match kind {
                            Kind::Fact => "fact",
                            Kind::Hypothesis => "hypothesis",
                            Kind::Proposal => "proposal",
                            Kind::Approval => "approval",
                            Kind::ActionResult => "action result",
                        };
                        (kind, "recorded")
                    }
                    Content::Summary { .. } => ("summary", "compacted"),
                };
                let age = match now_ms.saturating_sub(record.at_ms) {
                    0..=59_999 => "under 1 min",
                    60_000..=3_599_999 => "1–59 min",
                    3_600_000..=86_399_999 => "1–23 h",
                    _ => "1 day or older",
                };
                format!("{kind} | {age} | {stage}")
            })
            .collect()
    }
}
