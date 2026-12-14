//! Persistent snapshots of the quiet and escalated counts for seven calendar days.

use super::{DAILY_EPISODE_COUNT_CAP, DailyEpisodeCounts, DailyEpisodeSummary, MinuteBucket};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File, OpenOptions, TryLockError},
    io::{self, Read, Write},
    path::{Path, PathBuf},
};

const DAYS: usize = 7;
const MINUTES_PER_DAY: u64 = 24 * 60;
const SLOT_BYTES: usize = 11;
const BODY_BYTES: usize = 8 + DAYS * SLOT_BYTES;
const CHECKSUM_BYTES: usize = 32;
const DATA_FILE: &str = "daily-counts";
const TEMP_FILE: &str = "daily-counts.tmp";
const LOCK_FILE: &str = "daily-counts.lock";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DailyCountError {
    /// The supplied day is off the calendar boundary grid established by the store.
    InvalidDay,
    /// The supplied day has aged out of the retained window.
    ExpiredDay,
    StaleSnapshot,
    ConflictingSnapshot,
    /// The store could not be read or did not pass integrity checks.
    Unreadable,
    Locked,
    /// A write or flush failed. The update may already be visible. Retry the same snapshot.
    WriteFailed,
}

use DailyCountError::*;

#[derive(Clone, Copy, PartialEq, Eq)]
struct Snapshot {
    captured_at_ms: u64,
    quiet: u8,
    escalated: u8,
}

impl Snapshot {
    fn summary(self) -> DailyEpisodeSummary {
        DailyEpisodeSummary::Observed(DailyEpisodeCounts {
            quiet: self.quiet,
            escalated: self.escalated,
            // The snapshot format only records the two wake decision counts.
            ..DailyEpisodeCounts::default()
        })
    }
}

struct Window {
    newest_day: u64,
    // Index 0 is the newest day; empty slots represent calendar gaps.
    days: [Option<Snapshot>; DAYS],
}

impl Window {
    fn distance(&self, day: u64) -> Result<u64, DailyCountError> {
        let minutes = day.abs_diff(self.newest_day);
        if !minutes.is_multiple_of(MINUTES_PER_DAY) {
            return Err(InvalidDay);
        }
        Ok(minutes / MINUTES_PER_DAY)
    }

    fn encode(&self) -> [u8; BODY_BYTES] {
        let mut body = [0; BODY_BYTES];
        body[..8].copy_from_slice(&self.newest_day.to_be_bytes());
        for (slot, day) in body[8..]
            .as_chunks_mut::<SLOT_BYTES>()
            .0
            .iter_mut()
            .zip(self.days)
        {
            if let Some(snapshot) = day {
                slot[0] = 1;
                slot[1..9].copy_from_slice(&snapshot.captured_at_ms.to_be_bytes());
                slot[9] = snapshot.quiet;
                slot[10] = snapshot.escalated;
            }
        }
        body
    }

    fn decode(body: [u8; BODY_BYTES]) -> Result<Self, DailyCountError> {
        let newest_day = u64::from_be_bytes(body[..8].try_into().unwrap());
        let mut days = [None; DAYS];
        for (age, slot) in body[8..].as_chunks::<SLOT_BYTES>().0.iter().enumerate() {
            if *slot == [0; SLOT_BYTES] {
                continue;
            }
            if slot[0] != 1
                || slot[9] > DAILY_EPISODE_COUNT_CAP
                || slot[10] > DAILY_EPISODE_COUNT_CAP
                || (age as u64) * MINUTES_PER_DAY > newest_day
            {
                return Err(Unreadable);
            }
            days[age] = Some(Snapshot {
                captured_at_ms: u64::from_be_bytes(slot[1..9].try_into().unwrap()),
                quiet: slot[9],
                escalated: slot[10],
            });
        }
        if days[0].is_none() {
            return Err(Unreadable);
        }
        Ok(Self { newest_day, days })
    }
}

/// Opens the daily count files on demand in an existing, private directory.
/// Use one stable directory for all cooperating accessors of a store.
/// The latest recorded day and the six days before it are retained. Reading
/// a window leaves the retained snapshots in place.
pub struct DailyCountStore<'a> {
    root: &'a Path,
}

/// Binds the resident's single writer to the same directory as weekly reads.
/// Pass the day start and capture time in Unix milliseconds, then the
/// process-local cumulative quiet and escalated counts. Calls advance by day.
pub fn resident_daily_count_sink(
    root: PathBuf,
) -> impl FnMut(u64, u64, u8, u8) -> Result<(), DailyCountError> + Send {
    let mut baseline = None;
    move |day_start_ms, captured_at_ms, quiet, escalated| {
        let day = MinuteBucket::from_unix_ms(day_start_ms);
        let store = DailyCountStore::new(&root);
        let (prior_quiet, prior_escalated) = match baseline {
            Some((date, counts)) if date == day => counts,
            _ => {
                let counts = match store.last_seven_days(day)?[DAYS - 1] {
                    DailyEpisodeSummary::NoData => (0, 0),
                    DailyEpisodeSummary::Observed(counts) => (counts.quiet, counts.escalated),
                };
                // Freeze the restart baseline before writing. A failed write
                // may already have replaced the file.
                baseline = Some((day, counts));
                counts
            }
        };
        store.record_day(
            day,
            captured_at_ms,
            prior_quiet.saturating_add(quiet),
            prior_escalated.saturating_add(escalated),
        )
    }
}

impl<'a> DailyCountStore<'a> {
    pub fn new(root: &'a Path) -> Self {
        Self { root }
    }

    /// Saves one cumulative snapshot. Supply the Beijing day start as a Unix
    /// minute bucket, just as for [super::EpisodeJournal::daily_summary], and
    /// the snapshot's capture time in Unix milliseconds. Counts cap at 99+.
    ///
    /// A newer timestamp replaces the previous snapshot. An exact retry at the
    /// same timestamp is idempotent; a different snapshot at that timestamp
    /// conflicts. Older timestamps are rejected under the store lock.
    pub fn record_day(
        &self,
        day_start: MinuteBucket,
        captured_at_ms: u64,
        quiet: u8,
        escalated: u8,
    ) -> Result<(), DailyCountError> {
        let _lock = self.lock()?;
        let day = day_start.unix_minute();
        let snapshot = Snapshot {
            captured_at_ms,
            quiet: quiet.min(DAILY_EPISODE_COUNT_CAP),
            escalated: escalated.min(DAILY_EPISODE_COUNT_CAP),
        };
        let mut window = self.load()?.unwrap_or(Window {
            newest_day: day,
            days: [None; DAYS],
        });

        let distance = window.distance(day)?;
        let index = if day > window.newest_day {
            let shift = distance.min(DAYS as u64) as usize;
            window.days.rotate_right(shift);
            window.days[..shift].fill(None);
            window.newest_day = day;
            0
        } else if distance < DAYS as u64 {
            distance as usize
        } else {
            return Err(ExpiredDay);
        };

        if let Some(previous) = window.days[index] {
            if snapshot.captured_at_ms < previous.captured_at_ms {
                return Err(StaleSnapshot);
            }
            if snapshot.captured_at_ms == previous.captured_at_ms {
                return if snapshot == previous {
                    // A previous attempt may have replaced the file before its directory flush failed.
                    self.sync_directory()
                } else {
                    Err(ConflictingSnapshot)
                };
            }
        }

        window.days[index] = Some(snapshot);
        self.save(&window)
    }

    /// Returns seven inputs for [super::weekly_summary], oldest first, ending
    /// at the supplied Beijing day start. A missing day is `NoData`; a written
    /// zero is `Observed`. Only `quiet` and `escalated` have measured values
    /// here. An unreadable store fails the whole read.
    pub fn last_seven_days(
        &self,
        today: MinuteBucket,
    ) -> Result<[DailyEpisodeSummary; DAYS], DailyCountError> {
        let _lock = self.lock()?;
        let mut days = [DailyEpisodeSummary::NoData; DAYS];
        let Some(window) = self.load()? else {
            return Ok(days);
        };

        let distance = window.distance(today.unix_minute())?;
        if distance >= DAYS as u64 {
            return Ok(days);
        }
        let distance = distance as usize;
        // Align the overlapping calendar days without changing either window.
        let (source, target) = if today.unix_minute() >= window.newest_day {
            (
                &window.days[..DAYS - distance],
                &mut days[..DAYS - distance],
            )
        } else {
            (&window.days[distance..], &mut days[distance..])
        };
        for (slot, snapshot) in target.iter_mut().rev().zip(source) {
            if let Some(snapshot) = snapshot {
                *slot = snapshot.summary();
            }
        }
        Ok(days)
    }

    fn lock(&self) -> Result<File, DailyCountError> {
        let file = open_for_write(&self.root.join(LOCK_FILE), false).map_err(|_| Unreadable)?;
        file.try_lock().map_err(|err| match err {
            TryLockError::WouldBlock => Locked,
            TryLockError::Error(_) => Unreadable,
        })?;
        Ok(file)
    }

    fn load(&self) -> Result<Option<Window>, DailyCountError> {
        let path = self.root.join(DATA_FILE);
        match fs::symlink_metadata(&path) {
            Ok(meta) if meta.is_file() => {}
            Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(None),
            _ => return Err(Unreadable),
        }
        let file = File::open(path).map_err(|_| Unreadable)?;
        let mut reader = file.take((BODY_BYTES + CHECKSUM_BYTES + 1) as u64);
        let mut body = [0; BODY_BYTES];
        let mut digest = [0; CHECKSUM_BYTES];
        reader.read_exact(&mut body).map_err(|_| Unreadable)?;
        reader.read_exact(&mut digest).map_err(|_| Unreadable)?;
        if reader.read(&mut [0]).map_err(|_| Unreadable)? != 0 || digest != checksum(&body) {
            return Err(Unreadable);
        }
        Window::decode(body).map(Some)
    }

    fn save(&self, window: &Window) -> Result<(), DailyCountError> {
        let body = window.encode();
        let temp = self.root.join(TEMP_FILE);
        let mut file = open_for_write(&temp, true).map_err(|_| WriteFailed)?;
        file.write_all(&body)
            .and_then(|()| file.write_all(&checksum(&body)))
            .and_then(|()| file.sync_all())
            .map_err(|_| WriteFailed)?;
        drop(file);
        fs::rename(temp, self.root.join(DATA_FILE)).map_err(|_| WriteFailed)?;
        self.sync_directory()
    }

    fn sync_directory(&self) -> Result<(), DailyCountError> {
        #[cfg(unix)]
        File::open(self.root)
            .and_then(|dir| dir.sync_all())
            .map_err(|_| WriteFailed)?;
        Ok(())
    }
}

fn open_for_write(path: &Path, truncate: bool) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options
        .read(true)
        .write(true)
        .create(true)
        .truncate(truncate);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options.open(path)
}

fn checksum(body: &[u8; BODY_BYTES]) -> [u8; CHECKSUM_BYTES] {
    Sha256::new()
        .chain_update(b"cyberspine.journal.daily-counts.v1")
        .chain_update(body)
        .finalize()
        .into()
}

#[cfg(test)]
mod tests;
