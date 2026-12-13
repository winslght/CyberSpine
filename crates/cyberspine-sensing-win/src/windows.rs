use super::{Kind, Session, TimestampMs, normalize};
use serde_json::Value;
use windows_sys::Win32::{
    Foundation::{CloseHandle, FILETIME},
    System::{
        Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS},
        SystemInformation::{GetTickCount, GlobalMemoryStatusEx, MEMORYSTATUSEX},
        Threading::{
            GetSystemTimes, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
            QueryFullProcessImageNameW,
        },
    },
    UI::{
        Input::KeyboardAndMouse::{GetLastInputInfo, LASTINPUTINFO},
        WindowsAndMessaging::{GetForegroundWindow, GetWindowThreadProcessId},
    },
};

pub(super) fn sample(kind: Kind, session: &Session, now: TimestampMs) -> Option<Value> {
    match kind {
        #[cfg(windows)]
        Kind::Lock => cyberspine_sensing::desktop::session_locked()
            .map(|locked| serde_json::json!({"locked": locked})),
        #[cfg(not(windows))]
        Kind::Lock => None,
        Kind::Foreground => foreground(),
        Kind::Idle => {
            let mut info = LASTINPUTINFO {
                cbSize: size_of::<LASTINPUTINFO>() as u32,
                dwTime: 0,
            };
            // SAFETY: sized, writable output valid through the synchronous call.
            unsafe {
                if GetLastInputInfo(&mut info) == 0 {
                    return None;
                }
                normalize::idle(GetTickCount(), info.dwTime)
            }
        }
        Kind::Power => {
            let status = power_status()?;
            normalize::power(
                status.ACLineStatus,
                status.BatteryFlag,
                status.BatteryLifePercent,
            )
        }
        Kind::Memory => {
            let mut status = MEMORYSTATUSEX {
                dwLength: size_of::<MEMORYSTATUSEX>() as u32,
                ..Default::default()
            };
            // SAFETY: dwLength matches the writable output.
            if unsafe { GlobalMemoryStatusEx(&mut status) } == 0 {
                return None;
            }
            normalize::memory(status.dwMemoryLoad)
        }
        Kind::Cpu => normalize::cpu(session, now, times()),
    }
}

pub(super) fn power_status() -> Option<SYSTEM_POWER_STATUS> {
    let mut status = SYSTEM_POWER_STATUS::default();
    // SAFETY: status is writable through the synchronous call.
    if unsafe { GetSystemPowerStatus(&mut status) } == 0 {
        return None;
    }
    Some(status)
}

fn times() -> Option<[u64; 3]> {
    let [mut idle, mut kernel, mut user] = [FILETIME::default(); 3];
    // SAFETY: three distinct, live output slots.
    if unsafe { GetSystemTimes(&mut idle, &mut kernel, &mut user) } == 0 {
        return None;
    }
    Some(
        [idle, kernel, user]
            .map(|t| (u64::from(t.dwHighDateTime) << 32) | u64::from(t.dwLowDateTime)),
    )
}

fn foreground() -> Option<Value> {
    let mut path = vec![0u16; 32768];
    let mut len = path.len() as u32;
    let mut pid = 0;
    // SAFETY: HWND is borrowed. The process handle is closed exactly once,
    // even on query failure. len is the buffer capacity in UTF-16 code units.
    unsafe {
        let hwnd = GetForegroundWindow();
        if hwnd.is_null() || GetWindowThreadProcessId(hwnd, &mut pid) == 0 || pid == 0 {
            return None;
        }
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if process.is_null() {
            return None;
        }
        let ok = QueryFullProcessImageNameW(process, 0, path.as_mut_ptr(), &mut len);
        CloseHandle(process);
        if ok == 0 || GetForegroundWindow() != hwnd {
            return None;
        }
    }
    normalize::foreground(path.get(..len as usize)?)
}
