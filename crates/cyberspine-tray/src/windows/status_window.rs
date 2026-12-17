use std::{
    ffi::OsString,
    fs::File,
    io,
    mem::size_of,
    os::windows::{
        ffi::OsStringExt,
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
    },
    path::{Path, PathBuf},
    process::Child,
    ptr::null,
};

use windows_sys::{
    Win32::{
        Foundation::{
            ERROR_INVALID_PARAMETER, ERROR_NO_MORE_FILES, INVALID_HANDLE_VALUE, WAIT_ABANDONED,
            WAIT_OBJECT_0, WAIT_TIMEOUT,
        },
        System::{
            Diagnostics::ToolHelp::{
                CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW,
                TH32CS_SNAPPROCESS,
            },
            RemoteDesktop::ProcessIdToSessionId,
            Threading::{
                CreateMutexW, GetCurrentProcessId, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
                PROCESS_SYNCHRONIZE, QueryFullProcessImageNameW, ReleaseMutex, WaitForSingleObject,
            },
        },
    },
    core::w,
};

use crate::{
    MenuEntry, open_status_window_entry,
    status_window::{
        StatusWindowReading, WINDOW_EXECUTABLE, WindowFailure, WindowPreference, WindowSettings,
        launch_command, window_image,
    },
};

use super::diagnostics;

pub(super) struct WindowLauncher {
    inherited_preference: WindowPreference,
    preference: WindowPreference,
    winui: PathBuf,
    child: Option<Child>,
    failure: Option<WindowFailure>,
}

impl WindowLauncher {
    pub(super) fn new(preference: WindowPreference, tray: &Path) -> Self {
        let mut launcher = Self {
            inherited_preference: preference,
            preference,
            winui: window_image(tray),
            child: None,
            failure: None,
        };
        launcher.refresh_settings();
        launcher
    }

    pub(super) fn refresh_settings(&mut self) {
        let settings = WindowSettings::read()
            .ok()
            .map(|settings| (settings.open, settings.choice));
        let preference = self.inherited_preference.with_settings(settings);
        if self.preference != preference {
            self.preference = preference;
            self.failure = None;
        }
    }

    pub(super) fn status(&self) -> (StatusWindowReading, MenuEntry, Option<WindowFailure>) {
        use StatusWindowReading::*;

        let allowed = self.preference.allows_opening();
        let failure = if allowed {
            self.failure.or_else(|| {
                check_window_image(&self.winui)
                    .err()
                    .map(|error| image_failure(&error))
            })
        } else {
            None
        };
        let reading = self.preference.reading(failure);
        let mut entry = open_status_window_entry(allowed);
        entry.label = match reading {
            OpeningDisabled => "已关闭从托盘打开窗口",
            SettingsUnreadable => "读不到托盘设置，请重启 CyberSpine",
            _ => failure.map_or(entry.label, WindowFailure::menu_label),
        };
        (reading, entry, failure)
    }

    pub(super) fn child(&self) -> Option<&Child> {
        self.child.as_ref()
    }

    pub(super) fn open_requested(&mut self, log: &File) -> bool {
        if !self.preference.allows_opening() {
            return false;
        }
        if let Some(child) = &mut self.child {
            // The open event can win the wait against an already exited child.
            if !matches!(child.try_wait(), Ok(Some(_))) {
                return false;
            }
            self.child_exited(log);
        }
        self.failure = None;
        let result = check_window_image(&self.winui)
            .map_err(|error| (image_failure(&error), error))
            .and_then(|()| {
                diagnostics::record(
                    log,
                    format_args!("Opening status window: {WINDOW_EXECUTABLE}"),
                );
                open(&self.winui).map_err(|error| (WindowFailure::Start, error))
            });
        match result {
            Ok(child) => self.child = child,
            Err((failure, error)) => {
                diagnostics::record(
                    log,
                    format_args!(
                        "Cannot open sibling {WINDOW_EXECUTABLE} ({}, OS error {:?})",
                        error.kind(),
                        error.raw_os_error()
                    ),
                );
                self.failure = Some(failure);
            }
        }
        true
    }

    pub(super) fn child_exited(&mut self, log: &File) -> bool {
        let mut child = self.child.take().expect("waited status window");
        let code = child.wait().ok().and_then(|status| status.code());
        if code == Some(0) {
            return false;
        }
        diagnostics::record(
            log,
            format_args!("Status window stopped: {WINDOW_EXECUTABLE} ({code:?})"),
        );
        if self.preference.allows_opening() {
            self.failure = Some(WindowFailure::Exited);
        }
        true
    }
}

fn check_window_image(image: &Path) -> io::Result<()> {
    if !image.metadata()?.is_file() {
        return Err(io::ErrorKind::NotFound.into());
    }
    Ok(())
}

fn image_failure(error: &io::Error) -> WindowFailure {
    if error.kind() == io::ErrorKind::NotFound {
        WindowFailure::Missing
    } else {
        WindowFailure::Unreadable
    }
}

fn open(image: &Path) -> io::Result<Option<Child>> {
    // Serialize the check and spawn across tray hosts in this Windows session.
    // SAFETY: the UTF-16 name is NUL-terminated; attributes may be NULL.
    let lock = unsafe { CreateMutexW(null(), 0, w!(r"Local\CyberSpine.StatusWindowLaunch")) };
    if lock.is_null() {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: transfer ownership of the returned handle once.
    let lock = unsafe { OwnedHandle::from_raw_handle(lock) };
    // SAFETY: the mutex handle is live. A zero timeout keeps the tray responsive.
    match unsafe { WaitForSingleObject(lock.as_raw_handle(), 0) } {
        WAIT_OBJECT_0 | WAIT_ABANDONED => {}
        WAIT_TIMEOUT => return Ok(None),
        _ => return Err(io::Error::last_os_error()),
    }
    let result = already_running(image).and_then(|running| {
        if running {
            return Ok(None);
        }
        // The frontend owns its lifetime and can report a stopped resident.
        launch_command(image).spawn().map(Some)
    });
    // SAFETY: this thread acquired the mutex and releases it before closing.
    unsafe { ReleaseMutex(lock.as_raw_handle()) };
    result
}

fn already_running(image: &Path) -> io::Result<bool> {
    let name = image
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or(io::ErrorKind::InvalidInput)?;
    let image = image.canonicalize()?;
    // SAFETY: GetCurrentProcessId takes no inputs.
    let session = session_of(unsafe { GetCurrentProcessId() })?;
    // SAFETY: the process-only snapshot takes no borrowed pointers.
    let snapshot = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
    if snapshot == INVALID_HANDLE_VALUE {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: transfer ownership of the returned handle once.
    let snapshot = unsafe { OwnedHandle::from_raw_handle(snapshot) };
    let mut entry = PROCESSENTRY32W {
        dwSize: size_of::<PROCESSENTRY32W>() as u32,
        ..Default::default()
    };
    // SAFETY: entry is writable, with the required dwSize, and the snapshot is live.
    let mut found = unsafe { Process32FirstW(snapshot.as_raw_handle(), &mut entry) };
    while found != 0 {
        let len = entry
            .szExeFile
            .iter()
            .position(|&unit| unit == 0)
            .unwrap_or(entry.szExeFile.len());
        if String::from_utf16_lossy(&entry.szExeFile[..len]).eq_ignore_ascii_case(name) {
            match image_in_session(entry.th32ProcessID, session) {
                Ok(Some(process_image)) if process_image.canonicalize()? == image => {
                    return Ok(true);
                }
                Ok(_) => {}
                // This process exited between the snapshot and the query.
                Err(error) if error.raw_os_error() == Some(ERROR_INVALID_PARAMETER as i32) => {}
                Err(error) => return Err(error),
            }
        }
        // SAFETY: entry and snapshot remain valid for the next record.
        found = unsafe { Process32NextW(snapshot.as_raw_handle(), &mut entry) };
    }
    let error = io::Error::last_os_error();
    if error.raw_os_error() == Some(ERROR_NO_MORE_FILES as i32) {
        Ok(false)
    } else {
        Err(error)
    }
}

fn session_of(pid: u32) -> io::Result<u32> {
    let mut session = 0;
    // SAFETY: session is writable for the duration of the call.
    if unsafe { ProcessIdToSessionId(pid, &mut session) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(session)
}

fn image_in_session(pid: u32, session: u32) -> io::Result<Option<PathBuf>> {
    if session_of(pid)? != session {
        return Ok(None);
    }
    // SAFETY: OpenProcess takes no borrowed pointers and returns NULL on failure.
    let process = unsafe {
        OpenProcess(
            PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE,
            0,
            pid,
        )
    };
    if process.is_null() {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: transfer ownership of the returned handle once.
    let process = unsafe { OwnedHandle::from_raw_handle(process) };
    let mut image = vec![0u16; 32_768];
    let mut len = image.len() as u32;
    // SAFETY: len is writable and specifies the writable capacity of image.
    if unsafe {
        QueryFullProcessImageNameW(process.as_raw_handle(), 0, image.as_mut_ptr(), &mut len)
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: the process handle is live and has synchronize access.
    match unsafe { WaitForSingleObject(process.as_raw_handle(), 0) } {
        WAIT_TIMEOUT => Ok(Some(PathBuf::from(OsString::from_wide(
            &image[..len as usize],
        )))),
        WAIT_OBJECT_0 => Ok(None),
        _ => Err(io::Error::last_os_error()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_a_live_image_started_outside_the_tray() {
        let image = std::env::current_exe().unwrap();
        assert!(already_running(&image).unwrap());
    }
}
