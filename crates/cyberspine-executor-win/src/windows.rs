use cyberspine_executor::OpenError;
use std::os::windows::ffi::OsStrExt;
use std::path::Path;
use std::ptr::null;
use windows_sys::Win32::UI::{Shell::ShellExecuteW, WindowsAndMessaging::SW_SHOWNORMAL};

pub(super) fn open(directory: &Path) -> Result<(), OpenError> {
    const OPEN: [u16; 5] = [b'o' as u16, b'p' as u16, b'e' as u16, b'n' as u16, 0];
    let mut path: Vec<u16> = directory.as_os_str().encode_wide().collect();
    if path.contains(&0) {
        return Err(OpenError::IdentityUnverified);
    }
    path.push(0);

    #[allow(unsafe_code)]
    // SAFETY: The verb and path point to live NUL-terminated UTF-16 buffers.
    // The owner window, parameters and working directory are optional.
    let result = unsafe {
        ShellExecuteW(
            std::ptr::null_mut(),
            OPEN.as_ptr(),
            path.as_ptr(),
            null(),
            null(),
            SW_SHOWNORMAL,
        )
    };
    if result as isize > 32 {
        Ok(())
    } else {
        Err(OpenError::DispatchFailed)
    }
}
