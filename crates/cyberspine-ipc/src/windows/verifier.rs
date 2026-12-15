use super::with_process_user;
use crate::provisioning::check_server_image;
use std::{
    ffi::OsString,
    fs::File,
    io,
    os::windows::{
        ffi::OsStringExt,
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
    },
    path::PathBuf,
};
use windows_sys::Win32::{
    Foundation::WAIT_TIMEOUT,
    Security::EqualSid,
    Storage::FileSystem::SYNCHRONIZE,
    System::{
        Pipes::GetNamedPipeServerProcessId,
        Threading::{
            GetCurrentProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
            QueryFullProcessImageNameW, WaitForSingleObject,
        },
    },
};

/// Build a verifier for [`super::Client::open_pipe`]. Supply a trusted,
/// absolute Win32 executable path with the exact spelling reported by
/// QueryFullProcessImageNameW. The server must run as the client user.
/// The verifier runs on every new connection.
pub fn resident_image_verifier(
    expected: PathBuf,
) -> io::Result<impl Fn(&File) -> io::Result<()> + Send + Sync + 'static> {
    if !expected.is_absolute() {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    Ok(move |pipe: &File| check_server_image(&expected, server_image(pipe)))
}

fn server_pid(pipe: &File) -> io::Result<u32> {
    let mut pid = 0;
    // SAFETY: pipe owns a live handle and pid is a writable DWORD.
    if unsafe { GetNamedPipeServerProcessId(pipe.as_raw_handle(), &mut pid) } == 0 {
        return Err(io::Error::last_os_error());
    }
    if pid == 0 {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    Ok(pid)
}

fn server_image(pipe: &File) -> io::Result<PathBuf> {
    let pid = server_pid(pipe)?;
    // SAFETY: no borrowed pointers. OpenProcess returns NULL on failure.
    let process = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION | SYNCHRONIZE, 0, pid) };
    if process.is_null() {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: transfer ownership of the live process handle exactly once.
    let process = unsafe { OwnedHandle::from_raw_handle(process) };
    // A different local user could run the same installed executable. Check
    // that the pipe server's primary token belongs to the discovery owner.
    // SAFETY: GetCurrentProcess returns a pseudo-handle for this process.
    with_process_user(unsafe { GetCurrentProcess() }, |current_user| {
        with_process_user(process.as_raw_handle(), |server_user| {
            // SAFETY: both callbacks borrow live SIDs.
            if unsafe { EqualSid(current_user, server_user) } == 0 {
                return Err(io::ErrorKind::PermissionDenied.into());
            }
            Ok(())
        })
    })?;
    let image = process_image(&process)?;
    // Keep the process handle live through both checks.
    if server_pid(pipe)? != pid
        // SAFETY: a live process handle with SYNCHRONIZE access.
        || unsafe { WaitForSingleObject(process.as_raw_handle(), 0) } != WAIT_TIMEOUT
    {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    Ok(image)
}

pub(super) fn process_image(process: &OwnedHandle) -> io::Result<PathBuf> {
    let mut image = vec![0u16; 32_768];
    let mut len = image.len() as u32;
    // SAFETY: the output buffer has len writable UTF-16 code units.
    if unsafe {
        QueryFullProcessImageNameW(process.as_raw_handle(), 0, image.as_mut_ptr(), &mut len)
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    Ok(PathBuf::from(OsString::from_wide(&image[..len as usize])))
}
