use std::{
    io,
    os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle},
};
use windows_sys::{
    Win32::{
        Foundation::{ERROR_FILE_NOT_FOUND, WAIT_OBJECT_0, WAIT_TIMEOUT},
        System::Threading::{
            EVENT_MODIFY_STATE, OpenEventW, SYNCHRONIZATION_SYNCHRONIZE, SetEvent,
            WaitForSingleObject,
        },
    },
    core::{PCWSTR, w},
};

#[cfg(any(feature = "native-tray", test))]
use windows_sys::Win32::{
    Foundation::{ERROR_ALREADY_EXISTS, GetLastError},
    System::Threading::{CreateEventW, ResetEvent},
};

use super::StatusWindowReading;

const SETTINGS_CHANGED: PCWSTR = w!(r"Local\CyberSpine.TrayWindow.SettingsChanged");

const RESIDENT_LAUNCH_FAILED: PCWSTR = w!(r"Local\CyberSpine.ResidentLaunch.v1.Failed");

pub fn resident_launch_failed() -> bool {
    is_published(RESIDENT_LAUNCH_FAILED).unwrap_or(false)
}

const EVENTS: [(StatusWindowReading, PCWSTR); 17] = {
    use StatusWindowReading::*;
    [
        (
            DefaultGpui,
            w!(r"Local\CyberSpine.TrayWindow.v1.DefaultGpui"),
        ),
        (
            ExplicitWinUi,
            w!(r"Local\CyberSpine.TrayWindow.v1.ExplicitWinUi"),
        ),
        (
            InvalidSettingGpui,
            w!(r"Local\CyberSpine.TrayWindow.v1.InvalidSettingGpui"),
        ),
        (
            DefaultGpuiMissing,
            w!(r"Local\CyberSpine.TrayWindow.v1.DefaultGpuiMissing"),
        ),
        (
            ExplicitWinUiMissing,
            w!(r"Local\CyberSpine.TrayWindow.v1.ExplicitWinUiMissing"),
        ),
        (
            InvalidSettingGpuiMissing,
            w!(r"Local\CyberSpine.TrayWindow.v1.InvalidSettingGpuiMissing"),
        ),
        (
            DefaultWinUi,
            w!(r"Local\CyberSpine.TrayWindow.v1.DefaultWinUi"),
        ),
        (
            InvalidSettingWinUi,
            w!(r"Local\CyberSpine.TrayWindow.v1.InvalidSettingWinUi"),
        ),
        (
            ExplicitGpui,
            w!(r"Local\CyberSpine.TrayWindow.v1.ExplicitGpui"),
        ),
        (
            ExplicitGpuiMissing,
            w!(r"Local\CyberSpine.TrayWindow.v1.ExplicitGpuiMissing"),
        ),
        (
            WinUiMissingUseGpui,
            w!(r"Local\CyberSpine.TrayWindow.v1.WinUiMissingUseGpui"),
        ),
        (
            WinUiFailedUseGpui,
            w!(r"Local\CyberSpine.TrayWindow.v1.WinUiFailedUseGpui"),
        ),
        (
            WinUiUnavailable,
            w!(r"Local\CyberSpine.TrayWindow.v1.WinUiMissingNoGpui"),
        ),
        (
            WinUiFailed,
            w!(r"Local\CyberSpine.TrayWindow.v1.WinUiFailedNoGpui"),
        ),
        (
            ExplicitGpuiFailed,
            w!(r"Local\CyberSpine.TrayWindow.v1.ExplicitGpuiFailed"),
        ),
        (
            OpeningDisabled,
            w!(r"Local\CyberSpine.TrayWindow.v1.OpeningDisabled"),
        ),
        (
            SettingsUnreadable,
            w!(r"Local\CyberSpine.TrayWindow.v1.SettingsUnreadable"),
        ),
    ]
};

pub fn settings_event() -> Option<OwnedHandle> {
    // SAFETY: the name is NUL-terminated; the handle is not inheritable.
    let handle = unsafe { OpenEventW(EVENT_MODIFY_STATE, 0, SETTINGS_CHANGED) };
    // SAFETY: transfer ownership of a successful open exactly once.
    (!handle.is_null()).then(|| unsafe { OwnedHandle::from_raw_handle(handle) })
}

pub(super) fn signal_settings_changed(event: &OwnedHandle) {
    // SAFETY: the handle is live and was opened with EVENT_MODIFY_STATE.
    unsafe { SetEvent(event.as_raw_handle()) };
}

#[cfg(feature = "native-tray")]
pub(crate) fn create_settings_event() -> io::Result<OwnedHandle> {
    // SAFETY: the name is NUL-terminated; the auto-reset event starts unsignaled.
    let handle = unsafe { CreateEventW(std::ptr::null(), 0, 0, SETTINGS_CHANGED) };
    if handle.is_null() {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: transfer ownership of a successful create exactly once.
    Ok(unsafe { OwnedHandle::from_raw_handle(handle) })
}

/// Read the single tray's published choice in this Windows session.
pub fn read_status_window() -> Option<StatusWindowReading> {
    let mut reading = None;
    for (state, name) in EVENTS {
        if is_published(name).ok()? && reading.replace(state).is_some() {
            // A refresh can race our scan. Wait for the next read if it saw two states.
            return None;
        }
    }
    reading
}

fn is_published(name: PCWSTR) -> io::Result<bool> {
    // SAFETY: name is NUL-terminated, and the handle is not inheritable.
    let handle = unsafe { OpenEventW(SYNCHRONIZATION_SYNCHRONIZE, 0, name) };
    if handle.is_null() {
        let error = io::Error::last_os_error();
        return if error.raw_os_error() == Some(ERROR_FILE_NOT_FOUND as i32) {
            Ok(false)
        } else {
            Err(error)
        };
    }
    // SAFETY: take ownership once. The zero timeout reads without blocking.
    let handle = unsafe { OwnedHandle::from_raw_handle(handle) };
    match unsafe { WaitForSingleObject(handle.as_raw_handle(), 0) } {
        WAIT_OBJECT_0 => Ok(true),
        WAIT_TIMEOUT => Ok(false),
        _ => Err(io::Error::last_os_error()),
    }
}

#[cfg(any(feature = "native-tray", test))]
pub(crate) struct PublishedStatus(OwnedHandle);

#[cfg(any(feature = "native-tray", test))]
impl PublishedStatus {
    #[cfg(feature = "native-tray")]
    pub(crate) fn new(state: StatusWindowReading) -> io::Result<Self> {
        let name = EVENTS.iter().find(|(value, _)| *value == state).unwrap().1;
        Self::create(name)
    }

    #[cfg(feature = "native-tray")]
    pub(crate) fn resident_launch_failed() -> io::Result<Self> {
        Self::create(RESIDENT_LAUNCH_FAILED)
    }

    fn create(name: PCWSTR) -> io::Result<Self> {
        // SAFETY: name is NUL-terminated. Use default security and a non-inheritable,
        // initially signaled manual-reset event.
        let handle = unsafe { CreateEventW(std::ptr::null(), 1, 1, name) };
        let result = unsafe { GetLastError() };
        if handle.is_null() {
            return Err(io::Error::from_raw_os_error(result as i32));
        }
        // SAFETY: take ownership once, even if the name was already in use.
        let handle = unsafe { OwnedHandle::from_raw_handle(handle) };
        if result == ERROR_ALREADY_EXISTS {
            return Err(io::ErrorKind::AlreadyExists.into());
        }
        Ok(Self(handle))
    }
}

#[cfg(any(feature = "native-tray", test))]
impl Drop for PublishedStatus {
    fn drop(&mut self) {
        // A concurrent reader may still hold a handle when we close ours.
        // SAFETY: this handle is live and has EVENT_MODIFY_STATE.
        unsafe { ResetEvent(self.0.as_raw_handle()) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn read_tells_missing_publisher_from_live_publisher() {
        let name: Vec<u16> = format!(r"Local\CyberSpine.TrayWindow.Test.{}", std::process::id())
            .encode_utf16()
            .chain([0])
            .collect();
        let name = name.as_ptr();
        assert!(!is_published(name).unwrap());
        let publisher = PublishedStatus::create(name).unwrap();
        assert!(is_published(name).unwrap());
        assert!(PublishedStatus::create(name).is_err());
        assert!(is_published(name).unwrap());
        drop(publisher);
        assert!(!is_published(name).unwrap());
    }
}
