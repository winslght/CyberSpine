//! Bounded dispatch and episode metadata. Treat records and heads as sensitive.
//! No dispatch authority, request material, or automatic tail repair.
#![forbid(unsafe_code)]

use sha2::{Digest, Sha256};

pub mod episode;

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
pub use linux::{AnchoredWriter, FileHeadStore, Writer};

mod heads;
pub use heads::*;

pub const MAX_RECORDS: usize = 4096;
pub const MAX_BODY: usize = 256;
const PERIOD: u64 = 8;
const MAX_BYTES: usize = MAX_RECORDS * (4 + MAX_BODY + 32);

#[derive(Debug, PartialEq, Eq, Clone, Copy)]
pub enum Error {
    Unknown,
    Locked,
    RecoveryRequired,
    Epoch,
    TruncatedPrefix,
    TornRecord,
    Sequence,
    Integrity,
    Invalid,
    Rollback,
    MissingHead,
    CorruptHead,
    StaleHead,
    HeadConflict,
    Oversized,
    Full,
    Io,
    Closed,
}

/// Witness sequence references are local to this genesis. Validation of
/// dispatch eligibility and revocation scope belongs to the consumer.
#[derive(Clone, PartialEq, Eq)]
pub enum Event {
    Witness {
        binding: [u8; 32],
        consent: u64,
        policy: u64,
        created_ms: u64,
    },
    InFlight {
        witness: u64,
    },
    Revocation {
        consent: u64,
        policy: u64,
        witnesses: Vec<u64>,
    },
}

#[derive(Clone, PartialEq, Eq)]
pub enum Record {
    Genesis { epoch: u64, nonce: [u8; 16] },
    Advance { epoch: u64 },
    Dispatch(Event),
    Checkpoint(Head),
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Head {
    pub sequence: u64,
    pub hash: [u8; 32],
}

pub struct History {
    records: Vec<Record>,
    head: Head,
    epoch: u64,
    checkpoint: Option<Head>,
}

impl History {
    fn empty() -> Self {
        Self {
            records: Vec::new(),
            head: Head {
                sequence: 0,
                hash: [0; 32],
            },
            epoch: 0,
            checkpoint: None,
        }
    }
    pub fn records(&self) -> &[Record] {
        &self.records
    }
    pub fn head(&self) -> Head {
        self.head
    }
    pub fn epoch(&self) -> u64 {
        self.epoch
    }
    /// Head of the last checkpoint frame, suitable for independent retention.
    pub fn checkpoint(&self) -> Option<Head> {
        self.checkpoint
    }

    fn due(prev: Head) -> bool {
        (prev.sequence + 1).is_multiple_of(PERIOD)
    }

    fn validate(&self, prev: Head, record: &Record) -> Result<(), Error> {
        if prev.sequence as usize >= MAX_RECORDS {
            return Err(Error::Full);
        }
        if prev.sequence == 0 {
            return match record {
                Record::Genesis { nonce, .. } if *nonce != [0; 16] => Ok(()),
                _ => Err(Error::Unknown),
            };
        }
        if Self::due(prev) != matches!(record, Record::Checkpoint(_)) {
            return Err(Error::Invalid);
        }
        match record {
            Record::Genesis { .. } => Err(Error::Invalid),
            Record::Advance { epoch } if *epoch <= self.epoch => Err(Error::Epoch),
            Record::Checkpoint(h) if *h != prev => Err(Error::Integrity),
            _ => Ok(()),
        }
    }
    fn apply(&mut self, record: Record, head: Head) {
        match record {
            Record::Genesis { epoch, .. } | Record::Advance { epoch } => self.epoch = epoch,
            Record::Checkpoint(_) => self.checkpoint = Some(head),
            Record::Dispatch(_) => {}
        }
        self.records.push(record);
        self.head = head;
    }
}

fn digest(frame: &[u8]) -> [u8; 32] {
    Sha256::new()
        .chain_update(b"cyberspine.journal.v1")
        .chain_update(frame)
        .finalize()
        .into()
}

#[cfg(target_os = "linux")]
fn encode(prev: Head, r: &Record) -> Result<(Vec<u8>, Head), Error> {
    let sequence = prev.sequence + 1;
    let mut v = vec![0; 4];
    v.extend(sequence.to_be_bytes());
    v.extend(prev.hash);
    match r {
        Record::Genesis { epoch, nonce } => {
            v.push(1);
            v.extend(epoch.to_be_bytes());
            v.extend(nonce)
        }
        Record::Advance { epoch } => {
            v.push(2);
            v.extend(epoch.to_be_bytes())
        }
        Record::Dispatch(Event::Witness {
            binding,
            consent,
            policy,
            created_ms,
        }) => {
            v.push(3);
            v.extend(binding);
            for n in [consent, policy, created_ms] {
                v.extend(n.to_be_bytes())
            }
        }
        Record::Dispatch(Event::InFlight { witness }) => {
            v.push(4);
            v.extend(witness.to_be_bytes())
        }
        Record::Dispatch(Event::Revocation {
            consent,
            policy,
            witnesses,
        }) => {
            v.push(5);
            v.extend(consent.to_be_bytes());
            v.extend(policy.to_be_bytes());
            if witnesses.len() > (MAX_BODY - (v.len() - 4)) / 8 {
                return Err(Error::Oversized);
            }
            for n in witnesses {
                v.extend(n.to_be_bytes())
            }
        }
        Record::Checkpoint(h) => {
            v.push(6);
            v.extend(h.sequence.to_be_bytes());
            v.extend(h.hash)
        }
    }
    let len = v.len() - 4;
    if len > MAX_BODY {
        return Err(Error::Oversized);
    }
    v[..4].copy_from_slice(&(len as u32).to_be_bytes());
    let hash = digest(&v);
    v.extend(hash);
    Ok((v, Head { sequence, hash }))
}

fn take<const N: usize>(src: &mut &[u8]) -> Result<[u8; N], Error> {
    let (a, b) = src.split_first_chunk::<N>().ok_or(Error::Invalid)?;
    *src = b;
    Ok(*a)
}
fn number(src: &mut &[u8]) -> Result<u64, Error> {
    Ok(u64::from_be_bytes(take(src)?))
}

fn decode(mut b: &[u8]) -> Result<Record, Error> {
    let record = match take(&mut b)? {
        [1] => Record::Genesis {
            epoch: number(&mut b)?,
            nonce: take(&mut b)?,
        },
        [2] => Record::Advance {
            epoch: number(&mut b)?,
        },
        [3] => Record::Dispatch(Event::Witness {
            binding: take(&mut b)?,
            consent: number(&mut b)?,
            policy: number(&mut b)?,
            created_ms: number(&mut b)?,
        }),
        [4] => Record::Dispatch(Event::InFlight {
            witness: number(&mut b)?,
        }),
        [5] => {
            let consent = number(&mut b)?;
            let policy = number(&mut b)?;
            let mut witnesses = Vec::new();
            while !b.is_empty() {
                witnesses.push(number(&mut b)?)
            }
            Record::Dispatch(Event::Revocation {
                consent,
                policy,
                witnesses,
            })
        }
        [6] => Record::Checkpoint(Head {
            sequence: number(&mut b)?,
            hash: take(&mut b)?,
        }),
        _ => return Err(Error::Invalid),
    };
    if !b.is_empty() {
        return Err(Error::Invalid);
    }
    Ok(record)
}

/// Validate the entire snapshot before exposing any records. The anchor
/// may be any previously protected frame head, including a checkpoint.
pub fn replay(mut bytes: &[u8], anchor: Option<Head>) -> Result<History, Error> {
    if bytes.is_empty() {
        return Err(Error::Unknown);
    }
    if bytes.len() > MAX_BYTES {
        return Err(Error::Full);
    }
    let mut h = History::empty();
    let mut found = anchor.is_none();
    while !bytes.is_empty() {
        let frame = bytes;
        let len =
            u32::from_be_bytes(take(&mut bytes).map_err(|_| Error::TruncatedPrefix)?) as usize;
        if len > MAX_BODY {
            return Err(Error::Oversized);
        }
        if len < 41 {
            return Err(Error::Invalid);
        }
        let (mut body, rest) = bytes.split_at_checked(len).ok_or(Error::TornRecord)?;
        bytes = rest;
        let hash = take(&mut bytes).map_err(|_| Error::TornRecord)?;
        let sequence = number(&mut body)?;
        if sequence != h.head.sequence + 1 {
            return Err(Error::Sequence);
        }
        if take::<32>(&mut body)? != h.head.hash || digest(&frame[..4 + len]) != hash {
            return Err(Error::Integrity);
        }
        let record = decode(body)?;
        h.validate(h.head, &record)?;
        h.apply(record, Head { sequence, hash });
        found |= anchor == Some(h.head);
    }
    if !found {
        return Err(Error::Rollback);
    }
    Ok(h)
}

/// Only Refused proves that the requested record was never submitted.
/// AmbiguousNoRefund permanently fences this handle. Never retry or refund
/// an attempt on the strength of this result or an absent tail.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Failure {
    Refused(Error),
    AmbiguousNoRefund,
}

impl From<Error> for Failure {
    fn from(value: Error) -> Self {
        Self::Refused(value)
    }
}

#[cfg(target_os = "linux")]
struct Pending {
    bytes: Vec<u8>,
    checkpoint: Option<(Record, Head)>,
    head: Head,
}

#[cfg(target_os = "linux")]
impl History {
    // Preflight both frames before writing even the optional checkpoint.
    fn prepare(&self, record: &Record) -> Result<Pending, Error> {
        let mut bytes = Vec::new();
        let mut prev = self.head;
        let mut checkpoint = None;
        if Self::due(prev) {
            let cp = Record::Checkpoint(prev);
            self.validate(prev, &cp)?;
            let (frame, head) = encode(prev, &cp)?;
            bytes = frame;
            checkpoint = Some((cp, head));
            prev = head;
        }
        self.validate(prev, record)?;
        let (frame, head) = encode(prev, record)?;
        bytes.extend(frame);
        Ok(Pending {
            bytes,
            checkpoint,
            head,
        })
    }
}
