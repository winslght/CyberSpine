#![allow(unsafe_code)]

use super::{OpenError, shell_dispatch_result, verified_directory};
use std::ffi::{OsString, c_void};
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::path::{Component, Path, PathBuf, Prefix};
use std::ptr::{null, null_mut};

#[link(name = "shell32")]
unsafe extern "system" {
    fn ShellExecuteW(
        hwnd: *mut c_void,
        operation: *const u16,
        file: *const u16,
        parameters: *const u16,
        directory: *const u16,
        show: i32,
    ) -> *mut c_void;
}

#[link(name = "ole32")]
unsafe extern "system" {
    fn CoInitializeEx(reserved: *mut c_void, flags: u32) -> i32;
    fn CoUninitialize();
}

pub(super) fn open(target: &Path, canonical: &Path) -> Result<(), OpenError> {
    const SW_SHOWNOACTIVATE: i32 = 4;
    const COINIT_APARTMENTTHREADED: u32 = 0x2;
    const COINIT_DISABLE_OLE1DDE: u32 = 0x4;
    let explore: Vec<u16> = "explore\0".encode_utf16().collect();
    let mut shell_path = shell_path(canonical)?;
    let shell_target = PathBuf::from(OsString::from_wide(&shell_path));
    // A canonical target may have been redirected since the executor checked it.
    // Require its original spelling or the equivalent ordinary shell spelling.
    if (target.as_os_str() != canonical.as_os_str() && target != shell_target)
        || verified_directory(&shell_target)? != canonical
    {
        return Err(OpenError::IdentityUnverified);
    }
    shell_path.push(0);

    // SAFETY: COM initialization is local to this thread and the reserved pointer is null.
    let com = unsafe {
        CoInitializeEx(
            null_mut(),
            COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE,
        )
    };
    if com < 0 {
        return Err(OpenError::DispatchFailed);
    }
    // SAFETY: Both strings are live and NUL-terminated. The optional window, command
    // parameters and working directory are null. Balance successful COM initialization.
    let result = unsafe {
        let result = ShellExecuteW(
            null_mut(),
            explore.as_ptr(),
            shell_path.as_ptr(),
            null(),
            null(),
            SW_SHOWNOACTIVATE,
        );
        CoUninitialize();
        result
    };
    shell_dispatch_result(result as isize)
}

fn shell_path(canonical: &Path) -> Result<Vec<u16>, OpenError> {
    // Windows canonicalization uses verbatim paths. Give the shell a drive or UNC
    // path, preserving UTF-16 code units and rejecting spellings it can reinterpret.
    let wide: Vec<u16> = canonical.as_os_str().encode_wide().collect();
    let path = match canonical.components().next() {
        Some(Component::Prefix(prefix)) => match prefix.kind() {
            Prefix::VerbatimDisk(_) => wide[r"\\?\".len()..].to_vec(),
            Prefix::VerbatimUNC(..) => {
                let mut unc = vec![b'\\' as u16; 2];
                unc.extend_from_slice(&wide[r"\\?\UNC\".len()..]);
                unc
            }
            Prefix::Disk(_) | Prefix::UNC(..) => wide,
            _ => return Err(OpenError::IdentityUnverified),
        },
        _ => return Err(OpenError::IdentityUnverified),
    };
    if path.iter().any(|unit| matches!(*unit, 0 | 0x2f))
        || path
            .split(|&unit| unit == b'\\' as u16)
            .any(|part| matches!(part.last(), Some(0x20 | 0x2e)))
    {
        return Err(OpenError::IdentityUnverified);
    }
    Ok(path)
}
