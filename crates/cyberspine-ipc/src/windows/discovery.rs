//! Per-user Ui token discovery under the Windows Local AppData known folder.
use super::with_process_user;
use crate::{Token, provisioning};
use std::{
    ffi::{OsString, c_void},
    fs::{self, File},
    io::{self, Write},
    os::windows::{
        ffi::{OsStrExt, OsStringExt},
        io::{AsRawHandle, FromRawHandle},
    },
    path::{Path, PathBuf, Prefix},
    ptr::{null, null_mut},
};
use windows_sys::Win32::{
    Foundation::{ERROR_ALREADY_EXISTS, ERROR_SHARING_VIOLATION, INVALID_HANDLE_VALUE, LocalFree},
    Security::{
        ACCESS_ALLOWED_ACE, ACE_HEADER, ACL,
        Authorization::{
            ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW,
            GetSecurityInfo, SDDL_REVISION_1, SE_FILE_OBJECT,
        },
        DACL_SECURITY_INFORMATION, EqualSid, GetAce, GetSecurityDescriptorControl,
        GetSecurityDescriptorOwner, IsValidSid, OWNER_SECURITY_INFORMATION, PSID,
        SE_DACL_PROTECTED, SECURITY_ATTRIBUTES,
    },
    Storage::FileSystem::{
        BY_HANDLE_FILE_INFORMATION, CREATE_NEW, CreateDirectoryW, CreateFileW, FILE_ALL_ACCESS,
        FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_BACKUP_SEMANTICS,
        FILE_FLAG_OPEN_REPARSE_POINT, FILE_GENERIC_READ, FILE_GENERIC_WRITE, FILE_READ_ATTRIBUTES,
        FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE, FILE_TYPE_DISK,
        GetFileInformationByHandle, GetFileType, OPEN_ALWAYS, OPEN_EXISTING, READ_CONTROL,
    },
    System::{
        Com::CoTaskMemFree, SystemServices::ACCESS_ALLOWED_ACE_TYPE, Threading::GetCurrentProcess,
    },
    UI::Shell::{FOLDERID_LocalAppData, SHGetKnownFolderPath},
};

const DIRECTORY: &str = "CyberSpine-ipc";
const STAGING_FILE: &str = "ui.token.new";
const LOCK_FILE: &str = "ui.lock";
const PIN_DIRECTORY: u32 = FILE_SHARE_READ | FILE_SHARE_WRITE;
const READ_SNAPSHOT: u32 = FILE_SHARE_READ | FILE_SHARE_DELETE;

struct LocalAllocation(*mut c_void);

impl Drop for LocalAllocation {
    fn drop(&mut self) {
        // SAFETY: the Windows security APIs used here allocate with LocalAlloc.
        unsafe { LocalFree(self.0) };
    }
}

/// Read the user SID from this process's primary access token.
pub fn current_user_sid() -> io::Result<String> {
    let mut sid_string = null_mut();
    // SAFETY: GetCurrentProcess returns a pseudo-handle for this process.
    with_process_user(unsafe { GetCurrentProcess() }, |sid| {
        // SAFETY: the callback borrows a live SID and sid_string is writable.
        if unsafe { ConvertSidToStringSidW(sid, &mut sid_string) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    })?;
    let _sid_string = LocalAllocation(sid_string.cast());
    // SAFETY: ConvertSidToStringSidW returned a NUL-terminated SID string.
    Ok(unsafe { copy_wide(sid_string) }
        .to_string_lossy()
        .into_owned())
}

struct PrivateAcl {
    descriptor: LocalAllocation,
    owner: PSID,
}

impl PrivateAcl {
    fn current_user() -> io::Result<Self> {
        let sid = current_user_sid()?;
        let sddl: Vec<_> = format!("O:{sid}D:P(A;;FA;;;{sid})")
            .encode_utf16()
            .chain([0])
            .collect();
        let mut descriptor = null_mut();
        // SAFETY: sddl is NUL-terminated and descriptor is a writable pointer slot.
        if unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                sddl.as_ptr(),
                SDDL_REVISION_1,
                &mut descriptor,
                null_mut(),
            )
        } == 0
        {
            return Err(io::Error::last_os_error());
        }
        let descriptor = LocalAllocation(descriptor);
        let mut owner = null_mut();
        let mut defaulted = 0;
        // SAFETY: descriptor remains allocated for the lifetime of the borrowed SID.
        if unsafe { GetSecurityDescriptorOwner(descriptor.0, &mut owner, &mut defaulted) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(Self { descriptor, owner })
    }

    fn attributes(&self) -> SECURITY_ATTRIBUTES {
        SECURITY_ATTRIBUTES {
            nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: self.descriptor.0,
            bInheritHandle: 0,
        }
    }

    fn check(&self, file: &File, directory: bool) -> io::Result<()> {
        let info = file_info(file)?;
        let mut owner = null_mut();
        let mut dacl = null_mut();
        let mut descriptor = null_mut();
        // SAFETY: the output slots and the open file handle are live.
        let status = unsafe {
            GetSecurityInfo(
                file.as_raw_handle(),
                SE_FILE_OBJECT,
                OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
                &mut owner,
                null_mut(),
                &mut dacl,
                null_mut(),
                &mut descriptor,
            )
        };
        if status != 0 {
            return Err(io::Error::from_raw_os_error(status as i32));
        }
        let descriptor = LocalAllocation(descriptor);
        let mut control = 0;
        let mut revision = 0;
        // SAFETY: GetSecurityInfo returned the live descriptor and optional owner/DACL.
        if unsafe { GetSecurityDescriptorControl(descriptor.0, &mut control, &mut revision) } == 0 {
            return Err(io::Error::last_os_error());
        }
        let owned = !owner.is_null() && unsafe { EqualSid(self.owner, owner) } != 0;
        let owner_only = control & SE_DACL_PROTECTED != 0 && self.owner_only(dacl);
        provisioning::check_private_object(
            (info.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY != 0) == directory
                && (directory || info.nNumberOfLinks == 1),
            info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT != 0,
            owned,
            owner_only,
        )
    }

    fn owner_only(&self, dacl: *const ACL) -> bool {
        let mut entry = null_mut();
        // SAFETY: any non-null dacl belongs to the live descriptor from GetSecurityInfo.
        if dacl.is_null() || unsafe { (*dacl).AceCount != 1 || GetAce(dacl, 0, &mut entry) == 0 } {
            return false;
        }
        // SAFETY: GetAce returned a complete ACE in the kernel-provided ACL.
        let header = unsafe { &*entry.cast::<ACE_HEADER>() };
        if u32::from(header.AceType) != ACCESS_ALLOWED_ACE_TYPE
            || header.AceFlags != 0
            || usize::from(header.AceSize) < size_of::<ACCESS_ALLOWED_ACE>()
        {
            return false;
        }
        // SAFETY: the checked header identifies this ACE layout. The SID is
        // inline in the kernel-provided access-allowed ACE.
        let ace = unsafe { &*entry.cast::<ACCESS_ALLOWED_ACE>() };
        let sid = (&raw const ace.SidStart).cast_mut().cast();
        unsafe {
            ace.Mask == FILE_ALL_ACCESS && IsValidSid(sid) != 0 && EqualSid(self.owner, sid) != 0
        }
    }
}

struct Discovery {
    path: PathBuf,
    acl: PrivateAcl,
    pins: DirectoryPins,
}

struct DirectoryPins {
    _directory: File,
    _base: File,
}

impl Discovery {
    fn open(create: bool) -> io::Result<Self> {
        let base = local_app_data()?;
        let base_handle = open_object(
            &base,
            FILE_READ_ATTRIBUTES,
            PIN_DIRECTORY,
            OPEN_EXISTING,
            None,
        )?;
        let attributes = file_info(&base_handle)?.dwFileAttributes;
        if attributes & FILE_ATTRIBUTE_DIRECTORY == 0
            || attributes & FILE_ATTRIBUTE_REPARSE_POINT != 0
        {
            return Err(io::ErrorKind::InvalidInput.into());
        }

        // The base is the OS-resolved per-user known folder. Pin both leaf
        // directories without delete sharing for all discovery operations.
        let path = base.join(DIRECTORY);
        let acl = PrivateAcl::current_user()?;
        if create {
            let wide = wide_path(&path)?;
            let attributes = acl.attributes();
            // SAFETY: a terminated path and a live descriptor are supplied.
            if unsafe { CreateDirectoryW(wide.as_ptr(), &attributes) } == 0 {
                let error = io::Error::last_os_error();
                if error.raw_os_error() != Some(ERROR_ALREADY_EXISTS as i32) {
                    return Err(error);
                }
            }
        }
        let directory = open_object(
            &path,
            READ_CONTROL | FILE_READ_ATTRIBUTES,
            PIN_DIRECTORY,
            OPEN_EXISTING,
            None,
        )?;
        acl.check(&directory, true)?;
        Ok(Self {
            path,
            acl,
            pins: DirectoryPins {
                _directory: directory,
                _base: base_handle,
            },
        })
    }

    fn open_file(
        &self,
        path: &Path,
        access: u32,
        share: u32,
        disposition: u32,
    ) -> io::Result<File> {
        let attributes = self.acl.attributes();
        let file = open_object(path, access, share, disposition, Some(&attributes))?;
        self.acl.check(&file, false)?;
        Ok(file)
    }

    fn existing(&self, path: &Path) -> io::Result<Option<File>> {
        match self.open_file(path, FILE_GENERIC_READ, READ_SNAPSHOT, OPEN_EXISTING) {
            Ok(file) => Ok(Some(file)),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error),
        }
    }
}

/// Owns publication for one resident lifetime. Drop removes the published
/// token on a best-effort basis while the single-writer lock is still held.
#[must_use = "keep the token publication alive while the resident serves"]
pub struct PublishedUiToken {
    path: PathBuf,
    _lock: File,
    _pins: DirectoryPins,
}

impl Drop for PublishedUiToken {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

/// Publish the resident's 32-byte Ui token after successfully binding its
/// pipes. Keep the returned guard until the resident stops serving.
/// A later publication replaces a crash-left token and reclaims its staging
/// file, provided both pass the owner/ACL/type checks. The empty lock file is
/// deliberately retained across launches.
pub fn publish_ui_token(token: &Token) -> io::Result<PublishedUiToken> {
    let discovery = Discovery::open(true)?;
    let lock = discovery.open_file(
        &discovery.path.join(LOCK_FILE),
        FILE_GENERIC_READ,
        0,
        OPEN_ALWAYS,
    )?;
    let path = discovery.path.join(provisioning::UI_TOKEN_FILE);
    drop(discovery.existing(&path)?);
    let staging = discovery.path.join(STAGING_FILE);
    if discovery.existing(&staging)?.is_some() {
        fs::remove_file(&staging)?;
    }

    let mut file = discovery.open_file(&staging, FILE_GENERIC_WRITE, 0, CREATE_NEW)?;
    let result = file.write_all(token).and_then(|()| file.sync_all());
    drop(file);
    if let Err(error) = result.and_then(|()| fs::rename(&staging, &path)) {
        let _ = fs::remove_file(&staging);
        return Err(error);
    }

    Ok(PublishedUiToken {
        path,
        _lock: lock,
        _pins: discovery.pins,
    })
}

/// Read the current user's Ui discovery token. A crash-left token alone is
/// insufficient to establish resident availability. Authenticate the pipe
/// with [`super::resident_image_verifier`] before sending requests.
pub fn read_ui_token() -> io::Result<Token> {
    let discovery = Discovery::open(false)?;
    let file = discovery.open_file(
        &discovery.path.join(provisioning::UI_TOKEN_FILE),
        FILE_GENERIC_READ,
        READ_SNAPSHOT,
        OPEN_EXISTING,
    )?;
    provisioning::read_token(file)
}

/// Check for an owner of the per-user publication lock without creating files.
/// An occupied lock means a launcher should wait. Only a pipe reply means ready.
pub fn ui_publication_in_use() -> io::Result<bool> {
    let discovery = match Discovery::open(false) {
        Ok(discovery) => discovery,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(error),
    };
    // This is only an occupancy hint. Release the read handle immediately so
    // the publisher can take its exclusive lock and validate the file itself.
    match open_object(
        &discovery.path.join(LOCK_FILE),
        FILE_GENERIC_READ,
        READ_SNAPSHOT | FILE_SHARE_WRITE,
        OPEN_EXISTING,
        None,
    ) {
        Ok(_) => Ok(false),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) if error.raw_os_error() == Some(ERROR_SHARING_VIOLATION as i32) => Ok(true),
        Err(error) => Err(error),
    }
}

fn file_info(file: &File) -> io::Result<BY_HANDLE_FILE_INFORMATION> {
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    // SAFETY: the file handle and the writable output struct are live.
    if unsafe { GetFileType(file.as_raw_handle()) != FILE_TYPE_DISK } {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    // SAFETY: the file handle and the writable output struct are live.
    if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(info)
}

fn open_object(
    path: &Path,
    access: u32,
    share: u32,
    disposition: u32,
    attributes: Option<&SECURITY_ATTRIBUTES>,
) -> io::Result<File> {
    let wide = wide_path(path)?;
    // SAFETY: the path is terminated and any supplied descriptor is live.
    let handle = unsafe {
        CreateFileW(
            wide.as_ptr(),
            access,
            share,
            attributes.map_or(null(), std::ptr::from_ref),
            disposition,
            FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS,
            null_mut(),
        )
    };
    if handle == INVALID_HANDLE_VALUE {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: CreateFileW returned a new owned handle.
    Ok(unsafe { File::from_raw_handle(handle) })
}

fn wide_path(path: &Path) -> io::Result<Vec<u16>> {
    let mut wide: Vec<_> = path.as_os_str().encode_wide().collect();
    if wide.contains(&0) {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    wide.push(0);
    Ok(wide)
}

pub fn desktop_data_path() -> io::Result<PathBuf> {
    Ok(local_app_data()?.join("CyberSpine"))
}

fn local_app_data() -> io::Result<PathBuf> {
    let mut path = null_mut();
    // SAFETY: a known-folder GUID and a writable PWSTR slot. A null token
    // selects the current user.
    let status = unsafe { SHGetKnownFolderPath(&FOLDERID_LocalAppData, 0, null_mut(), &mut path) };
    // SAFETY: a non-null result is a NUL-terminated COM allocation. The
    // resulting OsString owns a copy before the allocation is freed.
    let base = unsafe {
        let base = (status >= 0 && !path.is_null()).then(|| PathBuf::from(copy_wide(path)));
        CoTaskMemFree(path.cast());
        base.ok_or(io::ErrorKind::NotFound)?
    };
    if !base.is_absolute()
        || !base.components().next().is_some_and(|part| {
            matches!(part, std::path::Component::Prefix(prefix) if matches!(prefix.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_)))
        })
    {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    Ok(base)
}

// SAFETY: caller supplies a live NUL-terminated UTF-16 string.
unsafe fn copy_wide(ptr: *const u16) -> OsString {
    let mut len = 0;
    // SAFETY: read only through the terminator of the supplied string.
    while unsafe { *ptr.add(len) } != 0 {
        len += 1;
    }
    // SAFETY: the first len code units belong to the supplied allocation.
    OsString::from_wide(unsafe { std::slice::from_raw_parts(ptr, len) })
}
