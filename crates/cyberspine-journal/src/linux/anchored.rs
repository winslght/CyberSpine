use super::*;
use std::path::PathBuf;

/// Linux test double. Requires a stable private path and cooperating writers.
/// A torn in-place update can destroy the slot and requires external recovery.
pub struct FileHeadStore(PathBuf);

impl FileHeadStore {
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self(path.into())
    }

    fn locked(&self) -> Result<File, Error> {
        let f = OpenOptions::new()
            .read(true)
            .write(true)
            .mode(0o600)
            .open(&self.0)
            .map_err(|e| {
                if e.kind() == io::ErrorKind::NotFound {
                    Error::MissingHead
                } else {
                    Error::Io
                }
            })?;
        f.try_lock().map_err(|e| match e {
            TryLockError::WouldBlock => Error::Locked,
            TryLockError::Error(_) => Error::Io,
        })?;
        Ok(f)
    }

    fn checksum(data: &[u8]) -> [u8; 32] {
        Sha256::new()
            .chain_update(b"cyberspine.journal.head.v1")
            .chain_update(data)
            .finalize()
            .into()
    }

    fn read(f: &File) -> Result<StoredHead, Error> {
        let mut buf = [0; 80];
        if f.metadata().map_err(io_error)?.len() != 80 {
            return Err(Error::CorruptHead);
        }
        f.read_exact_at(&mut buf, 0).map_err(io_error)?;
        if Self::checksum(&buf[..48]) != buf[48..] {
            return Err(Error::CorruptHead);
        }
        let mut data = &buf[..48];
        let epoch = number(&mut data)?;
        let sequence = number(&mut data)?;
        if !(1..=MAX_RECORDS as u64).contains(&sequence) {
            return Err(Error::CorruptHead);
        }
        Ok(StoredHead {
            epoch,
            head: Head {
                sequence,
                hash: take(&mut data)?,
            },
        })
    }
}

impl HeadStore for FileHeadStore {
    fn load(&self) -> Result<StoredHead, Error> {
        Self::read(&self.locked()?)
    }

    fn publish(&mut self, request: &Publication) -> Result<(), Error> {
        let (f, current) = match self.locked() {
            Ok(f) => {
                let old = Self::read(&f)?;
                (f, Some(old))
            }
            Err(Error::MissingHead) => {
                request.check(None)?;
                let f = file(&self.0, true, false)?;
                f.try_lock().map_err(|_| Error::Locked)?;
                (f, None)
            }
            Err(e) => return Err(e),
        };
        if request.check(current)? {
            let StoredHead { epoch, head } = request.head();
            let mut buf = [0; 80];
            buf[..8].copy_from_slice(&epoch.to_be_bytes());
            buf[8..16].copy_from_slice(&head.sequence.to_be_bytes());
            buf[16..48].copy_from_slice(&head.hash);
            let sum = Self::checksum(&buf[..48]);
            buf[48..].copy_from_slice(&sum);
            f.write_all_at(&buf, 0).map_err(io_error)?;
        }
        f.sync_all().map_err(io_error)?;
        let parent = self
            .0
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        File::open(parent)
            .and_then(|d| d.sync_all())
            .map_err(io_error)
    }
}

/// Holds the journal lock across anchor validation, sync and publication.
pub struct AnchoredWriter<'a, S: HeadStore> {
    writer: Writer,
    store: &'a mut S,
    published: StoredHead,
}

impl<'a, S: HeadStore> AnchoredWriter<'a, S> {
    pub fn provision(
        root: &Path,
        epoch: u64,
        nonce: [u8; 16],
        store: &'a mut S,
    ) -> Result<Self, Failure> {
        match store.load() {
            Err(Error::MissingHead) => (),
            Ok(_) => return Err(Error::HeadConflict.into()),
            Err(e) => return Err(e.into()),
        }
        let writer = Writer::provision(root, epoch, nonce)?;
        Self::attach(writer, store, None)
    }

    pub fn open(
        root: &Path,
        store: &'a mut S,
        expected: Option<StoredHead>,
    ) -> Result<Self, Failure> {
        Self::resume(root, store, expected, None)
    }

    pub fn recover(
        root: &Path,
        store: &'a mut S,
        expected: Option<StoredHead>,
        epoch: u64,
    ) -> Result<Self, Failure> {
        Self::resume(root, store, expected, Some(epoch))
    }

    fn resume(
        root: &Path,
        store: &'a mut S,
        expected: Option<StoredHead>,
        epoch: Option<u64>,
    ) -> Result<Self, Failure> {
        let mut previous = None;
        let writer = Writer::resume(root, epoch, |bytes| {
            let stored = store.load()?;
            stored.check_expected(expected)?;
            previous = Some(stored);
            replay_stored(bytes, stored)
        })?;
        // A readable tail alone is no proof of durability.
        if epoch.is_none() {
            writer
                .log
                .sync_all()
                .and_then(|_| writer.dir.sync_all())
                .map_err(|_| Failure::AmbiguousNoRefund)?;
        }
        Self::attach(writer, store, previous)
    }

    fn attach(
        writer: Writer,
        store: &'a mut S,
        previous: Option<StoredHead>,
    ) -> Result<Self, Failure> {
        let published = StoredHead {
            epoch: writer.history.epoch(),
            head: writer.history.head(),
        };
        store
            .publish(&Publication {
                previous,
                next: published,
            })
            .map_err(|_| Failure::AmbiguousNoRefund)?;
        Ok(Self {
            writer,
            store,
            published,
        })
    }

    pub fn history(&self) -> Result<&History, Error> {
        self.writer.history()
    }
    pub fn close(self) -> Result<(), Error> {
        self.writer.close()
    }

    pub fn append(&mut self, event: Event) -> Result<StoredHead, Failure> {
        self.append_with(event, &Disk)
    }

    pub(super) fn append_with(
        &mut self,
        event: Event,
        hooks: &impl SyncOps,
    ) -> Result<StoredHead, Failure> {
        self.history()?;
        self.store.load()?.check_expected(Some(self.published))?;
        let head = self.writer.commit(Record::Dispatch(event), hooks)?;
        self.writer.fenced = true;
        let next = StoredHead {
            epoch: self.writer.history.epoch(),
            head,
        };
        self.store
            .publish(&Publication {
                previous: Some(self.published),
                next,
            })
            .map_err(|_| Failure::AmbiguousNoRefund)?;
        hooks.before_ack().map_err(|_| Failure::AmbiguousNoRefund)?;
        self.published = next;
        self.writer.fenced = false;
        Ok(next)
    }
}
