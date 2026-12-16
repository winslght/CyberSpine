//! Scratch space owned by one isolated app-server session.

use std::{
    fs, io,
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
};

pub(super) struct SessionTemp(pub(super) PathBuf);

impl SessionTemp {
    pub(super) fn create(parent: &Path) -> io::Result<Self> {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        for _ in 0..64 {
            let id = NEXT.fetch_add(1, Ordering::Relaxed);
            let path = parent.join(format!("session-tmp-{}-{id}", std::process::id()));
            match create_private(&path) {
                Ok(()) => return Ok(Self(path)),
                Err(err) if err.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(err) => return Err(err),
            }
        }
        Err(io::ErrorKind::AlreadyExists.into())
    }
}

impl Drop for SessionTemp {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[cfg(unix)]
fn create_private(path: &Path) -> io::Result<()> {
    use std::os::unix::fs::DirBuilderExt;

    fs::DirBuilder::new().mode(0o700).create(path)
}

#[cfg(windows)]
use windows::create_private;

#[cfg(windows)]
mod windows {
    use super::*;
    use std::{
        ffi::c_void,
        os::windows::{
            ffi::OsStrExt,
            fs::OpenOptionsExt,
            io::{AsRawHandle, FromRawHandle, OwnedHandle},
        },
        ptr::null_mut,
    };
    use windows_sys::Win32::{
        Foundation::LocalFree,
        Security::{
            Authorization::{
                ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW,
                SDDL_REVISION_1,
            },
            GetTokenInformation, SECURITY_ATTRIBUTES, SECURITY_MAX_SID_SIZE, TOKEN_QUERY,
            TOKEN_USER, TokenUser,
        },
        Storage::FileSystem::{
            CreateDirectoryW, FILE_FLAG_BACKUP_SEMANTICS, FILE_READ_ATTRIBUTES,
            GetVolumeInformationByHandleW,
        },
        System::{
            SystemServices::FILE_PERSISTENT_ACLS,
            Threading::{GetCurrentProcess, OpenProcessToken},
        },
    };

    struct LocalAllocation(*mut c_void);

    impl Drop for LocalAllocation {
        fn drop(&mut self) {
            // SAFETY: both Windows conversion APIs allocate these buffers with LocalAlloc.
            unsafe { LocalFree(self.0) };
        }
    }

    fn process_user_sid() -> io::Result<Vec<u16>> {
        let mut token = null_mut();
        // SAFETY: GetCurrentProcess returns this process's pseudo-handle.
        if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) } == 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: the successful call returned an owned token handle.
        let token = unsafe { OwnedHandle::from_raw_handle(token) };
        const WORDS: usize =
            (size_of::<TOKEN_USER>() + SECURITY_MAX_SID_SIZE as usize).div_ceil(size_of::<usize>());
        let mut user = [0usize; WORDS];
        let mut len = 0;
        // SAFETY: the buffer is aligned for TOKEN_USER and can also hold the SID.
        if unsafe {
            GetTokenInformation(
                token.as_raw_handle(),
                TokenUser,
                user.as_mut_ptr().cast(),
                size_of_val(&user) as u32,
                &mut len,
            )
        } == 0
        {
            return Err(io::Error::last_os_error());
        }

        let mut sid = null_mut();
        // SAFETY: successful TokenUser query populates the live SID in the buffer.
        if unsafe {
            ConvertSidToStringSidW((*user.as_ptr().cast::<TOKEN_USER>()).User.Sid, &mut sid)
        } == 0
        {
            return Err(io::Error::last_os_error());
        }
        let _allocation = LocalAllocation(sid.cast());
        // SAFETY: the conversion returns a NUL-terminated Windows string.
        Ok(unsafe { std::slice::from_raw_parts(sid, wide_len(sid)) }.to_vec())
    }

    // SAFETY: sid must remain a readable, NUL-terminated wide string.
    unsafe fn wide_len(sid: *const u16) -> usize {
        let mut len = 0;
        // SAFETY: the caller supplies a live NUL-terminated string.
        while unsafe { *sid.add(len) } != 0 {
            len += 1;
        }
        len
    }

    pub(super) fn create_private(path: &Path) -> io::Result<()> {
        let parent = fs::OpenOptions::new()
            .access_mode(FILE_READ_ATTRIBUTES)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
            .open(path.parent().expect("staged harness directory"))?;
        let mut flags = 0;
        // SAFETY: parent is a live directory handle and only the flags output is requested.
        if unsafe {
            GetVolumeInformationByHandleW(
                parent.as_raw_handle(),
                null_mut(),
                0,
                null_mut(),
                null_mut(),
                &mut flags,
                null_mut(),
                0,
            )
        } == 0
        {
            return Err(io::Error::last_os_error());
        }
        if flags & FILE_PERSISTENT_ACLS == 0 {
            return Err(io::ErrorKind::Unsupported.into());
        }

        let sid = process_user_sid()?;
        let mut sddl = Vec::new();
        sddl.extend("O:".encode_utf16());
        sddl.extend(&sid);
        sddl.extend("D:P(A;OICI;FA;;;".encode_utf16());
        sddl.extend(sid);
        sddl.extend(")\0".encode_utf16());

        let mut descriptor = null_mut();
        // SAFETY: SDDL is NUL-terminated and descriptor is a writable pointer slot.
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
        let attributes = SECURITY_ATTRIBUTES {
            nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: descriptor.0,
            bInheritHandle: 0,
        };
        let wide: Vec<_> = path.as_os_str().encode_wide().chain([0]).collect();
        // SAFETY: path is NUL-terminated and attributes borrows the live descriptor.
        if unsafe { CreateDirectoryW(wide.as_ptr(), &attributes) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }
}
