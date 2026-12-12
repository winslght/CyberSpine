mod anchored;
use super::*;
pub use anchored::{AnchoredWriter, FileHeadStore};
use std::{
    fs::{DirBuilder, File, OpenOptions, TryLockError},
    io::{self, Read, Write},
    os::unix::fs::{DirBuilderExt, FileExt, OpenOptionsExt},
    path::Path,
};

fn io_error(e: io::Error) -> Error {
    match e.kind() {
        io::ErrorKind::NotFound => Error::Unknown,
        io::ErrorKind::AlreadyExists => Error::Locked,
        _ => Error::Io,
    }
}

fn file(path: &Path, create: bool, append: bool) -> Result<File, Error> {
    OpenOptions::new()
        .read(true)
        .write(true)
        .append(append)
        .create_new(create)
        .mode(0o600)
        .open(path)
        .map_err(io_error)
}

trait SyncOps {
    fn before_write(&self) -> io::Result<()> {
        Ok(())
    }
    fn sync_file(&self, f: &File) -> io::Result<()> {
        f.sync_all()
    }
    fn sync_dir(&self, d: &File) -> io::Result<()> {
        d.sync_all()
    }
    fn after_sync(&self) -> io::Result<()> {
        Ok(())
    }
    fn before_ack(&self) -> io::Result<()> {
        Ok(())
    }
}
struct Disk;
impl SyncOps for Disk {}

/// A clean shutdown requires close(). Drop alone always leaves a dirty marker.
pub struct Writer {
    lock: File,
    log: File,
    dir: File,
    history: History,
    fenced: bool,
}

impl Writer {
    /// Only for a fresh trust domain. The directory itself must be new.
    pub fn provision(root: &Path, epoch: u64, nonce: [u8; 16]) -> Result<Self, Failure> {
        let genesis = Record::Genesis { epoch, nonce };
        History::empty().prepare(&genesis)?;
        DirBuilder::new()
            .mode(0o700)
            .create(root)
            .map_err(io_error)?;
        let parent = root
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        File::open(parent)
            .and_then(|d| d.sync_all())
            .map_err(io_error)?;
        let mut w = Self::acquire(root, true)?;
        w.mark(b'D')?;
        w.commit(genesis, &Disk)?;
        Ok(w)
    }

    fn acquire(root: &Path, create: bool) -> Result<Self, Error> {
        let dir = File::open(root).map_err(io_error)?;
        let lock = file(&root.join("writer.lock"), create, false)?;
        lock.try_lock().map_err(|e| match e {
            TryLockError::WouldBlock => Error::Locked,
            TryLockError::Error(_) => Error::Io,
        })?;
        let log = file(&root.join("journal"), create, true)?;
        Ok(Self {
            lock,
            log,
            dir,
            history: History::empty(),
            fenced: false,
        })
    }

    fn mark(&self, state: u8) -> Result<(), Error> {
        self.lock
            .write_all_at(&[state], 0)
            .and_then(|_| self.lock.sync_all())
            .and_then(|_| self.dir.sync_all())
            .map_err(io_error)
    }

    pub fn open(root: &Path, anchor: Option<Head>) -> Result<Self, Failure> {
        Self::resume(root, None, |bytes| replay(bytes, anchor))
    }

    /// Only for an unclean shutdown. Never bypasses a held kernel lock.
    pub fn recover(root: &Path, anchor: Option<Head>, epoch: u64) -> Result<Self, Failure> {
        Self::resume(root, Some(epoch), |bytes| replay(bytes, anchor))
    }

    fn resume(
        root: &Path,
        epoch: Option<u64>,
        validate: impl FnOnce(&[u8]) -> Result<History, Error>,
    ) -> Result<Self, Failure> {
        let mut w = Self::acquire(root, false)?;
        let mut bytes = Vec::new();
        (&w.log)
            .take(MAX_BYTES as u64 + 1)
            .read_to_end(&mut bytes)
            .map_err(io_error)?;
        w.history = validate(&bytes)?;
        let mut marker = [0; 2];
        if w.lock.read_at(&mut marker, 0).map_err(io_error)? != 1 {
            return Err(Error::Unknown.into());
        }
        match (marker[0], epoch) {
            (b'C', None) => w.mark(b'D')?,
            (b'D', Some(epoch)) => {
                w.commit(Record::Advance { epoch }, &Disk)?;
            }
            (b'D', None) => return Err(Error::RecoveryRequired.into()),
            (b'C', Some(_)) => return Err(Error::Epoch.into()),
            _ => return Err(Error::Unknown.into()),
        }
        Ok(w)
    }

    pub fn history(&self) -> Result<&History, Error> {
        if self.fenced {
            Err(Error::Closed)
        } else {
            Ok(&self.history)
        }
    }

    pub fn append(&mut self, event: Event) -> Result<Head, Failure> {
        self.commit(Record::Dispatch(event), &Disk)
    }

    fn commit(&mut self, record: Record, sync: &impl SyncOps) -> Result<Head, Failure> {
        let Pending {
            bytes,
            checkpoint,
            head,
        } = self.history()?.prepare(&record)?;
        sync.before_write().map_err(io_error)?;
        self.fenced = true;
        self.log
            .write_all(&bytes)
            .and_then(|_| sync.sync_file(&self.log))
            .and_then(|_| sync.sync_dir(&self.dir))
            .and_then(|_| sync.after_sync())
            .map_err(|_| Failure::AmbiguousNoRefund)?;
        if let Some((cp, head)) = checkpoint {
            self.history.apply(cp, head)
        }
        self.history.apply(record, head);
        self.fenced = false;
        Ok(head)
    }

    pub fn close(self) -> Result<(), Error> {
        self.history()?;
        self.mark(b'C')
    }
}

#[cfg(test)]
mod tests;
