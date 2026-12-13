use super::{PollSource, PollUnavailable};
use windows_sys::Win32::{
    Foundation::CloseHandle,
    System::{
        SystemInformation::GetTickCount,
        Threading::{OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW},
    },
    UI::{
        Input::KeyboardAndMouse::{GetLastInputInfo, LASTINPUTINFO},
        WindowsAndMessaging::{GetForegroundWindow, GetWindowThreadProcessId},
    },
};

/// Poll from the consenting user's interactive session under resident gating.
/// Run this source in place of the legacy spike's foreground and idle samplers.
pub struct WindowsPollSource;

impl PollSource for WindowsPollSource {
    fn foreground_app(&mut self) -> Result<String, PollUnavailable> {
        foreground_basename().ok_or(PollUnavailable::TemporarilyUnavailable)
    }

    fn idle_seconds(&mut self) -> Result<u32, PollUnavailable> {
        let mut info = LASTINPUTINFO {
            cbSize: size_of::<LASTINPUTINFO>() as u32,
            dwTime: 0,
        };
        // SAFETY: The call receives a sized, writable LASTINPUTINFO.
        let elapsed_ms = unsafe {
            if GetLastInputInfo(&mut info) == 0 {
                return Err(PollUnavailable::TemporarilyUnavailable);
            }
            GetTickCount().wrapping_sub(info.dwTime)
        };
        // Reject a backwards input tick and ambiguous intervals over half a cycle.
        if elapsed_ms > i32::MAX as u32 {
            return Err(PollUnavailable::TemporarilyUnavailable);
        }
        Ok(elapsed_ms / 1_000)
    }
}

fn foreground_basename() -> Option<String> {
    let mut pid = 0;
    // SAFETY: HWND is borrowed. Win32 writes a PID only through the live slot.
    let hwnd = unsafe {
        let hwnd = GetForegroundWindow();
        if hwnd.is_null() || GetWindowThreadProcessId(hwnd, &mut pid) == 0 || pid == 0 {
            return None;
        }
        hwnd
    };
    let mut path = vec![0u16; 32_768];
    let mut len = path.len() as u32;
    // SAFETY: The process handle is closed once on every path after opening.
    // The query writes at most len UTF-16 units to the live buffer.
    unsafe {
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if process.is_null() {
            return None;
        }
        let queried = QueryFullProcessImageNameW(process, 0, path.as_mut_ptr(), &mut len);
        let mut current_pid = 0;
        let still_foreground = queried != 0
            && GetForegroundWindow() == hwnd
            && GetWindowThreadProcessId(hwnd, &mut current_pid) != 0
            && current_pid == pid;
        let closed = CloseHandle(process);
        if !still_foreground || closed == 0 {
            return None;
        }
    }
    let basename = path
        .get(..len as usize)?
        .rsplit(|&unit| unit == u16::from(b'\\') || unit == u16::from(b'/'))
        .next()?;
    String::from_utf16(basename).ok()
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
