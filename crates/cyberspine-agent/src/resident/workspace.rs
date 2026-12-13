//! Directory identity for an explicit, locally registered workspace path.
use sha2::{Digest, Sha256};
use std::{
    fs::Metadata,
    io,
    path::{Path, PathBuf},
    time::SystemTime,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IdentityError {
    InvalidDirectory,
    Missing,
    Unavailable,
    Changed,
}

pub struct WorkspaceIdentity {
    canonical_path: PathBuf,
    digest: [u8; 32],
}

impl WorkspaceIdentity {
    pub fn read(path: &Path) -> Result<Self, IdentityError> {
        if !path.is_absolute() {
            return Err(IdentityError::InvalidDirectory);
        }
        let canonical_path = path.canonicalize().map_err(probe_error)?;
        let mut hash = Sha256::new();
        hash.update(b"cyberspine/workspace-directory/v1\0");
        hash_directory(&canonical_path, &mut hash)?;
        Ok(Self {
            canonical_path,
            digest: hash.finalize().into(),
        })
    }

    pub fn canonical_path(&self) -> &Path {
        &self.canonical_path
    }

    pub fn digest(&self) -> [u8; 32] {
        self.digest
    }

    pub fn verify(&self, configured_path: &Path) -> Result<(), IdentityError> {
        let current = Self::read(configured_path)?;
        if self.digest != current.digest || self.canonical_path != current.canonical_path {
            return Err(IdentityError::Changed);
        }
        Ok(())
    }
}

fn probe_error(error: io::Error) -> IdentityError {
    match error.kind() {
        io::ErrorKind::NotFound => IdentityError::Missing,
        io::ErrorKind::NotADirectory => IdentityError::InvalidDirectory,
        _ => IdentityError::Unavailable,
    }
}

fn hash_creation_time(metadata: &Metadata, hash: &mut Sha256) -> Result<(), IdentityError> {
    if !metadata.is_dir() {
        return Err(IdentityError::InvalidDirectory);
    }
    // Filesystems can recycle IDs after deletion. Include birth time when
    // binding an object across separate opens, and fail closed if unsupported.
    let created = metadata.created().map_err(probe_error)?;
    let (before_epoch, elapsed) = match created.duration_since(SystemTime::UNIX_EPOCH) {
        Ok(elapsed) => (false, elapsed),
        Err(error) => (true, error.duration()),
    };
    hash.update([u8::from(before_epoch)]);
    hash.update(elapsed.as_nanos().to_le_bytes());
    Ok(())
}

#[cfg(unix)]
fn hash_directory(path: &Path, hash: &mut Sha256) -> Result<(), IdentityError> {
    use std::os::unix::{ffi::OsStrExt, fs::MetadataExt};

    let metadata = path.metadata().map_err(probe_error)?;
    hash_creation_time(&metadata, hash)?;
    hash.update(b"unix\0");
    hash.update(metadata.dev().to_le_bytes());
    hash.update(metadata.ino().to_le_bytes());
    hash.update(path.as_os_str().as_bytes());
    Ok(())
}

#[cfg(windows)]
fn hash_directory(path: &Path, hash: &mut Sha256) -> Result<(), IdentityError> {
    use std::{
        ffi::c_void,
        fs::OpenOptions,
        os::windows::{ffi::OsStrExt, fs::OpenOptionsExt, io::AsRawHandle},
    };

    const FILE_READ_ATTRIBUTES: u32 = 0x80;
    const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
    const FILE_ID_INFO_CLASS: i32 = 18;

    #[repr(C)]
    struct FileIdInfo {
        volume_serial: u64,
        file_id: [u8; 16],
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetFileInformationByHandleEx(
            handle: *mut c_void,
            class: i32,
            info: *mut FileIdInfo,
            size: u32,
        ) -> i32;
    }

    let directory = OpenOptions::new()
        .access_mode(FILE_READ_ATTRIBUTES)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
        .open(path)
        .map_err(probe_error)?;
    hash_creation_time(&directory.metadata().map_err(probe_error)?, hash)?;
    let mut info = FileIdInfo {
        volume_serial: 0,
        file_id: [0; 16],
    };
    // The File owns the live handle, and the buffer has the FILE_ID_INFO
    // layout and size required by the FileIdInfo information class.
    let success = unsafe {
        GetFileInformationByHandleEx(
            directory.as_raw_handle(),
            FILE_ID_INFO_CLASS,
            &mut info,
            size_of::<FileIdInfo>() as u32,
        )
    };
    if success == 0 {
        return Err(probe_error(io::Error::last_os_error()));
    }
    if info.file_id == [0; 16] {
        return Err(IdentityError::Unavailable);
    }

    hash.update(b"windows\0");
    hash.update(info.volume_serial.to_le_bytes());
    hash.update(info.file_id);
    for unit in path.as_os_str().encode_wide() {
        hash.update(unit.to_le_bytes());
    }
    Ok(())
}
