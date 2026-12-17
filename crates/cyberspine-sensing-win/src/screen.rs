//! Event-driven capture of the foreground window caption.

use crate::screen_exclusion::is_own_screen_app;
use cyberspine_sensing::{
    desktop::{ForegroundWindow, SessionLock, poll_session_lock},
    screen::{ScreenReason, ScreenSummary, ScreenThrottle},
};
use std::{
    cell::Cell,
    ptr::null_mut,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering::Relaxed},
        mpsc::{self, TryRecvError},
    },
    thread,
    time::Instant,
};
use windows_sys::Win32::{
    Foundation::HWND,
    UI::{
        Accessibility::{HWINEVENTHOOK, SetWinEventHook, UnhookWinEvent},
        WindowsAndMessaging::{
            DispatchMessageW, EVENT_OBJECT_NAMECHANGE, EVENT_SYSTEM_FOREGROUND, GetWindowTextW,
            MSG, OBJID_WINDOW, PM_REMOVE, PeekMessageW, WINEVENT_OUTOFCONTEXT,
            WINEVENT_SKIPOWNPROCESS,
        },
    },
};

type Reading = Result<Option<ScreenSummary>, ScreenReason>;

#[derive(Default)]
pub struct ScreenSensor {
    hooks: Option<Hooks>,
    worker: Option<Worker>,
    throttle: ScreenThrottle,
}

impl ScreenSensor {
    /// Renew the current summary through the same throttled scanner.
    pub fn request_refresh(&mut self) {
        self.throttle.notify();
    }

    /// Call on the resident thread only while sensing is admitted.
    /// An empty return means no new observation has completed.
    pub fn poll(&mut self, now: Instant) -> Reading {
        if self.hooks.is_none() {
            self.hooks = Some(Hooks::install()?);
            self.throttle.notify();
        }
        let events = Hooks::pump();
        if events != Events::default() {
            self.throttle.notify();
        }
        if self.worker.is_none() {
            self.worker = Some(Worker::start()?);
        }
        let worker = self.worker.as_mut().expect("worker initialized");
        if events.foreground {
            worker.cancel();
        }
        let result = worker.take(&mut self.throttle);
        if worker.flight.is_none() && self.throttle.ready(now) {
            worker.request()?;
        }
        result
    }

    pub fn suspend(&mut self) {
        self.hooks = None;
        if let Some(worker) = &self.worker {
            worker.cancel();
        }
    }

    /// Cancel the active scan and discard its result. Return true once the
    /// worker is idle. Keep the existing throttle across plugin restarts.
    pub fn quiesce(&mut self) -> bool {
        self.suspend();
        if let Some(worker) = &mut self.worker {
            if worker.flight.is_some() {
                let _ = worker.take(&mut self.throttle);
            }
            if worker.flight.is_some() {
                return false;
            }
        }
        self.worker = None;
        true
    }
}

impl Drop for ScreenSensor {
    fn drop(&mut self) {
        self.suspend();
    }
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
struct Events {
    foreground: bool,
    content: bool,
}

thread_local! {
    static EVENTS: Cell<Events> = Cell::new(Events::default());
}

struct Hooks(Vec<HWINEVENTHOOK>);

impl Hooks {
    fn install() -> Result<Self, ScreenReason> {
        EVENTS.set(Events::default());
        let mut hooks = Self(Vec::new());
        for (first, last) in [
            (EVENT_SYSTEM_FOREGROUND, EVENT_SYSTEM_FOREGROUND),
            (EVENT_OBJECT_NAMECHANGE, EVENT_OBJECT_NAMECHANGE),
        ] {
            // SAFETY: the static callback runs on this thread. No in-process hook
            // or injected module is needed. Hooks are released on this thread.
            let handle = unsafe {
                SetWinEventHook(
                    first,
                    last,
                    null_mut(),
                    Some(win_event),
                    0,
                    0,
                    WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS,
                )
            };
            if handle.is_null() {
                return Err(ScreenReason::EventHookUnavailable);
            }
            hooks.0.push(handle);
        }
        Ok(hooks)
    }

    fn pump() -> Events {
        let mut message = MSG::default();
        // PeekMessage also delivers sent WinEvents. Bound dispatch of queued messages.
        for _ in 0..32 {
            // SAFETY: no window filter. The message slot stays live for dispatch.
            unsafe {
                if PeekMessageW(&mut message, null_mut(), 0, 0, PM_REMOVE) == 0 {
                    break;
                }
                DispatchMessageW(&message);
            }
        }
        EVENTS.take()
    }
}

impl Drop for Hooks {
    fn drop(&mut self) {
        for handle in self.0.drain(..) {
            // SAFETY: removed once on the installing thread.
            unsafe { UnhookWinEvent(handle) };
        }
    }
}

unsafe extern "system" fn win_event(
    _: HWINEVENTHOOK,
    event: u32,
    hwnd: HWND,
    object_id: i32,
    child_id: i32,
    _: u32,
    _: u32,
) {
    if event == EVENT_SYSTEM_FOREGROUND {
        EVENTS.set(Events {
            foreground: true,
            ..EVENTS.get()
        });
    } else if object_id == OBJID_WINDOW
        && child_id == 0
        && !EVENTS.get().content
        && ForegroundWindow::current().is_some_and(|window| window.handle() == hwnd)
    {
        EVENTS.set(Events {
            content: true,
            ..EVENTS.get()
        });
    }
}

struct Worker {
    requests: mpsc::Sender<Arc<AtomicBool>>,
    readings: mpsc::Receiver<(Instant, Reading)>,
    flight: Option<Arc<AtomicBool>>,
}

impl Worker {
    fn start() -> Result<Self, ScreenReason> {
        let (requests, incoming) = mpsc::channel::<Arc<AtomicBool>>();
        let (replies, readings) = mpsc::channel();
        thread::Builder::new()
            .name("window-caption".into())
            .spawn(move || {
                while let Ok(cancelled) = incoming.recv() {
                    let started = Instant::now();
                    let result = read_caption(&cancelled);
                    if replies.send((started, result)).is_err() {
                        break;
                    }
                }
            })
            .map_err(|_| ScreenReason::WorkerUnavailable)?;
        Ok(Self {
            requests,
            readings,
            flight: None,
        })
    }

    fn request(&mut self) -> Result<(), ScreenReason> {
        let cancelled = Arc::new(AtomicBool::new(false));
        self.requests
            .send(cancelled.clone())
            .map_err(|_| ScreenReason::WorkerUnavailable)?;
        self.flight = Some(cancelled);
        Ok(())
    }

    fn cancel(&self) {
        if let Some(flight) = &self.flight {
            flight.store(true, Relaxed);
        }
    }

    fn take(&mut self, throttle: &mut ScreenThrottle) -> Reading {
        match self.readings.try_recv() {
            Ok((started, result)) => {
                throttle.record_start(started);
                if self
                    .flight
                    .take()
                    .is_some_and(|flight| flight.load(Relaxed))
                {
                    Ok(None)
                } else {
                    result
                }
            }
            Err(TryRecvError::Empty) => Ok(None),
            Err(TryRecvError::Disconnected) => {
                self.flight = None;
                Err(ScreenReason::WorkerUnavailable)
            }
        }
    }
}

fn read_caption(cancelled: &AtomicBool) -> Reading {
    if cancelled.load(Relaxed) {
        return Ok(None);
    }
    check_session()?;
    let window = ForegroundWindow::current().ok_or(ScreenReason::NoForeground)?;
    let app = window.process_basename();
    if window.process_id() == std::process::id()
        || app.as_deref().is_some_and(is_own_screen_app)
        || cancelled.load(Relaxed)
        || !window.is_current()
    {
        return Ok(None);
    }

    let mut title = [0; 256];
    // SAFETY: the borrowed foreground HWND receives a bounded top-level caption
    // read. This worker never walks the accessibility tree or reads control text.
    let title_len =
        unsafe { GetWindowTextW(window.handle(), title.as_mut_ptr(), title.len() as i32) };
    if cancelled.load(Relaxed) || !window.is_current() {
        return Ok(None);
    }
    check_session()?;
    Ok(Some(ScreenSummary::start(
        app.as_deref(),
        chars(&title[..title_len.max(0) as usize]),
    )))
}

fn check_session() -> Result<(), ScreenReason> {
    match poll_session_lock() {
        SessionLock::Unlocked => Ok(()),
        SessionLock::Locked => Err(ScreenReason::SessionLocked),
        SessionLock::Unknown => Err(ScreenReason::SessionUnknown),
    }
}

fn chars(utf16: &[u16]) -> impl Iterator<Item = char> {
    char::decode_utf16(utf16.iter().copied())
        .map(|unit| unit.unwrap_or(char::REPLACEMENT_CHARACTER))
}
