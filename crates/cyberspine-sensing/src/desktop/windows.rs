use super::{PollSource, PollUnavailable, elapsed_idle_seconds};
use std::ptr::null_mut;
use windows_sys::Win32::{
    Foundation::{CloseHandle, HWND},
    System::{
        RemoteDesktop::*,
        SystemInformation::GetTickCount,
        Threading::{OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW},
    },
    UI::{
        Input::KeyboardAndMouse::{GetLastInputInfo, LASTINPUTINFO},
        WindowsAndMessaging::{GetForegroundWindow, GetWindowThreadProcessId},
    },
};

/// Poll from the consenting user's interactive session under resident gating.
pub struct WindowsPollSource;

impl PollSource for WindowsPollSource {
    fn foreground_app(&mut self) -> Result<String, PollUnavailable> {
        ForegroundWindow::current()
            .and_then(|window| window.process_basename())
            .ok_or(PollUnavailable::TemporarilyUnavailable)
    }

    fn idle_seconds(&mut self) -> Result<u32, PollUnavailable> {
        idle_seconds()
    }
}

pub(super) fn idle_seconds() -> Result<u32, PollUnavailable> {
    let mut info = LASTINPUTINFO {
        cbSize: size_of::<LASTINPUTINFO>() as u32,
        dwTime: 0,
    };
    // SAFETY: The call receives a sized, writable LASTINPUTINFO.
    unsafe {
        if GetLastInputInfo(&mut info) == 0 {
            return Err(PollUnavailable::TemporarilyUnavailable);
        }
        elapsed_idle_seconds(GetTickCount(), info.dwTime)
    }
}

/// One foreground identity, shared by the desktop poll and screen extraction.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct ForegroundWindow {
    hwnd: HWND,
    pid: u32,
}

impl ForegroundWindow {
    pub fn current() -> Option<Self> {
        let mut pid = 0;
        // SAFETY: HWND is borrowed and the PID slot is writable.
        let hwnd = unsafe {
            let hwnd = GetForegroundWindow();
            if hwnd.is_null() || GetWindowThreadProcessId(hwnd, &mut pid) == 0 || pid == 0 {
                return None;
            }
            hwnd
        };
        Some(Self { hwnd, pid })
    }

    pub fn handle(self) -> HWND {
        self.hwnd
    }

    pub fn process_id(self) -> u32 {
        self.pid
    }

    pub fn is_current(self) -> bool {
        Self::current() == Some(self)
    }

    pub fn process_basename(self) -> Option<String> {
        let mut path = vec![0u16; 32_768];
        let mut len = path.len() as u32;
        // SAFETY: the process handle is closed once. The output slice is sized by len.
        unsafe {
            let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, self.pid);
            if process.is_null() {
                return None;
            }
            let queried = QueryFullProcessImageNameW(process, 0, path.as_mut_ptr(), &mut len);
            let closed = CloseHandle(process);
            if queried == 0 || closed == 0 || !self.is_current() {
                return None;
            }
        }
        let basename = path
            .get(..len as usize)?
            .rsplit(|&unit| unit == u16::from(b'\\') || unit == u16::from(b'/'))
            .next()?;
        String::from_utf16(basename).ok()
    }
}

/// Return lock state for the calling session only when it is active.
pub fn session_locked() -> Option<bool> {
    let mut buffer = null_mut();
    let mut bytes = 0;
    // SAFETY: WTS allocates the current session's WTSSessionInfoEx buffer.
    // Validate size and union level before reading, then release on every path.
    unsafe {
        if WTSQuerySessionInformationW(
            WTS_CURRENT_SERVER_HANDLE,
            WTS_CURRENT_SESSION,
            WTSSessionInfoEx,
            &mut buffer,
            &mut bytes,
        ) == 0
            || buffer.is_null()
        {
            return None;
        }
        let info = buffer.cast::<WTSINFOEXW>();
        let result = if bytes as usize >= size_of::<WTSINFOEXW>() && (*info).Level == 1 {
            let data = &(*info).Data.WTSInfoExLevel1;
            let interactive = data.SessionId != 0 && data.SessionState == WTSActive;
            match (interactive, data.SessionFlags as u32) {
                (true, WTS_SESSIONSTATE_LOCK) => Some(true),
                (true, WTS_SESSIONSTATE_UNLOCK) => Some(false),
                _ => None,
            }
        } else {
            None
        };
        WTSFreeMemory(buffer.cast());
        result
    }
}

#[cfg(test)]
#[test]
#[ignore = "requires a consenting user in an interactive Windows session"]
fn interactive_desktop_smoke() {
    use super::{DesktopAdapter, PollSelection};
    use std::thread::sleep;
    use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

    let mut adapter = DesktopAdapter::new(WindowsPollSource, 750, 5, 15).unwrap();
    let enabled = PollSelection {
        foreground: true,
        idle: true,
    };
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(45) {
        let monotonic_ms = start.elapsed().as_millis() as i64;
        let observed_at_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_millis() as i64;
        for fact in adapter.poll(monotonic_ms, observed_at_ms, enabled).unwrap() {
            println!(
                "+{monotonic_ms} ms {} {:?} {}",
                fact.kind, fact.availability, fact.payload
            );
        }
        sleep(Duration::from_millis(250));
    }
}
