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
        StatusWindow, StatusWindowReading, WindowPreference, WindowSettings, launch_command,
    },
};

use super::{diagnostics, lifecycle::ProcessJob};

pub(super) struct WindowLauncher {
    inherited_preference: WindowPreference,
    preference: WindowPreference,
    winui: PathBuf,
    gpui: PathBuf,
    child: Option<(StatusWindow, WindowPreference, Child)>,
    winui_failed: bool,
    gpui_failure: Option<&'static str>,
}

impl WindowLauncher {
    pub(super) fn new(preference: WindowPreference, tray: &Path) -> Self {
        let mut launcher = Self {
            inherited_preference: preference,
            preference,
            winui: StatusWindow::WinUi.sibling_of(tray),
            gpui: StatusWindow::Gpui.sibling_of(tray),
            child: None,
            winui_failed: false,
            gpui_failure: None,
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
            self.winui_failed = false;
            self.gpui_failure = None;
        }
    }

    pub(super) fn gpui_available(&self) -> bool {
        self.gpui.is_file()
    }

    pub(super) fn status(&self) -> (StatusWindowReading, MenuEntry) {
        use StatusWindowReading::*;

        let (winui, gpui) = (self.winui.is_file(), self.gpui_available());
        let reading =
            self.preference
                .resolve(winui, gpui, self.winui_failed, self.gpui_failure.is_some());
        // A failed launch can be retried as long as a candidate is present.
        let retryable = self
            .preference
            .resolve(winui, gpui, false, false)
            .target()
            .is_some();
        let mut entry = open_status_window_entry(retryable);
        entry.label = match reading {
            WinUiMissingUseGpui => "打开旧界面（找不到新版界面程序）",
            WinUiFailedUseGpui => "打开状态窗口（上次改用旧界面）",
            WinUiMissingNoGpui => "无法打开界面（新版程序缺失，旧界面也打不开）",
            WinUiFailedNoGpui => "重试打开状态窗口（两套界面都打不开）",
            ExplicitGpuiFailed => self.gpui_failure.unwrap_or(entry.label),
            OpeningDisabled => "已关闭从托盘打开状态窗口",
            SettingsUnreadable => "无法读取托盘窗口设置",
            _ => entry.label,
        };
        (reading, entry)
    }

    pub(super) fn child(&self) -> Option<&Child> {
        self.child.as_ref().map(|(_, _, child)| child)
    }

    pub(super) fn open_requested(&mut self, job: &ProcessJob, log: &File) -> bool {
        if self.child.is_some()
            || matches!(
                self.preference,
                WindowPreference::Disabled | WindowPreference::Unreadable
            )
        {
            return false;
        }
        self.winui_failed = false;
        self.gpui_failure = None;
        self.open_selected(job, log);
        true
    }

    pub(super) fn child_exited(&mut self, job: &ProcessJob, log: &File) -> bool {
        let (window, selected_preference, mut child) =
            self.child.take().expect("waited status window");
        let code = child.wait().ok().and_then(|status| status.code());
        if code == Some(0) {
            return false;
        }
        diagnostics::record(
            log,
            format_args!("Status window stopped: {} ({code:?})", window.executable()),
        );
        // A preference change applies to the next click. Do not start a fallback
        // when the failed child belongs to an older choice or opening is disabled.
        if selected_preference != self.preference {
            return false;
        }
        match window {
            StatusWindow::WinUi => {
                self.winui_failed = true;
                self.open_selected(job, log);
            }
            StatusWindow::Gpui => {
                self.gpui_failure = Some(match code {
                    Some(20) => "重试打开状态窗口（窗口创建失败）",
                    Some(21) => "重试打开状态窗口（状态读取线程启动失败）",
                    _ => "重试打开状态窗口（进程异常退出）",
                });
            }
        }
        true
    }

    fn open_selected(&mut self, job: &ProcessJob, log: &File) {
        if let Some(window) = self.status().0.target()
            && !self.try_open(window, job, log)
            && window == StatusWindow::WinUi
            // Reuse the same decision for the fallback and the settings reading.
            && let Some(fallback) = self.status().0.target()
        {
            self.try_open(fallback, job, log);
        }
    }

    fn try_open(&mut self, window: StatusWindow, job: &ProcessJob, log: &File) -> bool {
        let image = match window {
            StatusWindow::WinUi => &self.winui,
            StatusWindow::Gpui => &self.gpui,
        };
        diagnostics::record(
            log,
            format_args!("Opening status window: {}", window.executable()),
        );
        match open(image, job) {
            Ok(child) => {
                self.child = child.map(|child| (window, self.preference, child));
                true
            }
            Err(error) => {
                diagnostics::record(
                    log,
                    format_args!(
                        "Cannot open sibling {} ({}, OS error {:?})",
                        window.executable(),
                        error.kind(),
                        error.raw_os_error()
                    ),
                );
                match window {
                    StatusWindow::WinUi => self.winui_failed = true,
                    StatusWindow::Gpui => {
                        self.gpui_failure = Some("重试打开状态窗口（无法启动旧界面）")
                    }
                }
                false
            }
        }
    }
}

fn open(image: &Path, job: &ProcessJob) -> io::Result<Option<Child>> {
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
        job.spawn(&mut launch_command(image)).map(Some)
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
