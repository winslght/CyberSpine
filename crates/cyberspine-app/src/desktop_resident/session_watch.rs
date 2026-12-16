//! Keeps the resident's dialogue lock generation current even between IPC requests.

use super::{Clock, Session, clock, session};
use std::{
    cell::Cell,
    ptr::{null, null_mut},
    sync::mpsc::{self, Receiver, SyncSender},
    thread,
    time::{Duration, Instant},
};
use windows_sys::Win32::{
    Foundation::{HWND, LPARAM, LRESULT, WPARAM},
    System::{
        LibraryLoader::GetModuleHandleW,
        RemoteDesktop::{
            NOTIFY_FOR_THIS_SESSION, WTSRegisterSessionNotification,
            WTSUnRegisterSessionNotification,
        },
    },
    UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, MSG,
        MsgWaitForMultipleObjects, PM_REMOVE, PeekMessageW, PostMessageW, QS_ALLINPUT,
        RegisterClassW, UnregisterClassW, WM_APP, WM_WTSSESSION_CHANGE, WNDCLASSW,
        WTS_SESSION_LOCK, WTS_SESSION_UNLOCK,
    },
};

const WM_SAMPLE: u32 = WM_APP + 1;
const SAMPLE_TIMEOUT: Duration = Duration::from_secs(2);
type Sample = (Clock, Session, u64);

thread_local! {
    static GENERATION: Cell<u64> = const { Cell::new(0) };
}

pub(super) struct SessionWatch {
    hwnd: HWND,
    class_atom: u16,
    requests: Receiver<SyncSender<Option<Sample>>>,
    sender: SyncSender<SyncSender<Option<Sample>>>,
}

impl SessionWatch {
    pub(super) fn start() -> Option<Self> {
        // SAFETY: this thread owns the hidden window, its class and its message pump.
        unsafe {
            let instance = GetModuleHandleW(null());
            if instance.is_null() {
                return None;
            }
            let name: Vec<u16> = "CyberSpineSession".encode_utf16().chain(Some(0)).collect();
            let class = WNDCLASSW {
                lpfnWndProc: Some(window_proc),
                hInstance: instance,
                lpszClassName: name.as_ptr(),
                ..std::mem::zeroed()
            };
            let class_atom = RegisterClassW(&class);
            if class_atom == 0 {
                return None;
            }
            // A hidden top-level window receives notifications without affecting focus.
            let hwnd = CreateWindowExW(
                0,
                name.as_ptr(),
                null(),
                0,
                0,
                0,
                0,
                0,
                null_mut(),
                null_mut(),
                instance,
                null(),
            );
            if hwnd.is_null() || WTSRegisterSessionNotification(hwnd, NOTIFY_FOR_THIS_SESSION) == 0
            {
                if !hwnd.is_null() {
                    DestroyWindow(hwnd);
                }
                UnregisterClassW(name.as_ptr(), instance);
                return None;
            }
            let (sender, requests) = mpsc::sync_channel(8);
            Some(Self {
                hwnd,
                class_atom,
                requests,
                sender,
            })
        }
    }

    pub(super) fn observer(&self) -> impl Fn() -> Option<Sample> + Send + Sync + use<> {
        let window = self.hwnd as usize;
        let requests = self.sender.clone();
        move || {
            let (reply, sample) = mpsc::sync_channel(1);
            requests.try_send(reply).ok()?;
            // SAFETY: the message contains no pointers. A closed window fails the post.
            if unsafe { PostMessageW(window as HWND, WM_SAMPLE, 0, 0) } == 0 {
                return None;
            }
            sample.recv_timeout(SAMPLE_TIMEOUT).ok().flatten()
        }
    }

    pub(super) fn pump(&self) {
        // Take requests before pumping Windows messages, so any queued lock notification
        // preceding these requests is processed before the desktop sample is returned.
        let requests: Vec<_> = self.requests.try_iter().take(8).collect();
        self.drain_notifications();
        if !requests.is_empty() {
            let generation = GENERATION.get();
            let value = clock().map(|now| (now, session(), generation));
            self.drain_notifications();
            // If the query raced a transition, require a new sample on the next attempt.
            let value = value.filter(|_| generation == GENERATION.get());
            for reply in requests {
                let _ = reply.send(value);
            }
        }
    }

    pub(super) fn generation(&self) -> u64 {
        GENERATION.get()
    }

    fn drain_notifications(&self) {
        // SAFETY: pump only this thread's hidden window, including sent messages.
        unsafe {
            let mut message: MSG = std::mem::zeroed();
            while PeekMessageW(&mut message, self.hwnd, 0, 0, PM_REMOVE) != 0 {
                DispatchMessageW(&message);
            }
        }
    }

    pub(super) fn wait(&self, interval: Duration) {
        let deadline = Instant::now() + interval;
        loop {
            self.pump();
            let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
                break;
            };
            let millis = remaining.as_millis().max(1) as u32;
            // SAFETY: zero handles. Wake for a session notification or a sample request
            // while retaining the resident's existing desktop sensing interval.
            if unsafe { MsgWaitForMultipleObjects(0, null(), 0, millis, QS_ALLINPUT) } != 0 {
                thread::sleep(deadline.saturating_duration_since(Instant::now()));
                break;
            }
        }
    }
}

impl Drop for SessionWatch {
    fn drop(&mut self) {
        // SAFETY: destruction runs on the same thread that registered the window.
        unsafe {
            WTSUnRegisterSessionNotification(self.hwnd);
            DestroyWindow(self.hwnd);
            UnregisterClassW(
                self.class_atom as usize as *const u16,
                GetModuleHandleW(null()),
            );
        }
    }
}

unsafe extern "system" fn window_proc(
    window: HWND,
    message: u32,
    event: WPARAM,
    param: LPARAM,
) -> LRESULT {
    if message == WM_WTSSESSION_CHANGE
        && matches!(event as u32, WTS_SESSION_LOCK | WTS_SESSION_UNLOCK)
    {
        GENERATION.set(GENERATION.get().wrapping_add(1));
        return 0;
    }
    // SAFETY: forward unhandled messages with their original arguments.
    unsafe { DefWindowProcW(window, message, event, param) }
}
