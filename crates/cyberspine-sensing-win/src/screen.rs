//! Event-driven UI Automation capture. The resident thread pumps metadata-only
//! WinEvents. A windowless COM MTA reads the tree without blocking resident IPC.

use cyberspine_sensing::{
    desktop::{ForegroundWindow, SessionLock, poll_session_lock},
    screen::{ControlKind, MAX_NODES, ScreenReason, ScreenSummary, ScreenThrottle},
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
    time::{Duration, Instant},
};
use windows::{
    Win32::{
        Foundation::HWND as UiaHwnd,
        System::Com::{
            CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx,
            CoUninitialize,
        },
        UI::Accessibility::*,
    },
    core::{Interface, Result as WinResult},
};
use windows_sys::Win32::{
    Foundation::HWND,
    UI::{
        Accessibility::{HWINEVENTHOOK, SetWinEventHook, UnhookWinEvent},
        WindowsAndMessaging::{
            DispatchMessageW, EVENT_OBJECT_CREATE, EVENT_OBJECT_NAMECHANGE, EVENT_OBJECT_REORDER,
            EVENT_SYSTEM_FOREGROUND, GA_ROOT, GetAncestor, GetWindowTextW, MSG, PM_REMOVE,
            PeekMessageW, WINEVENT_OUTOFCONTEXT, WINEVENT_SKIPOWNPROCESS,
        },
    },
};

type Reading = Result<Option<ScreenSummary>, ScreenReason>;
const SCAN_BUDGET: Duration = Duration::from_millis(850);
const TRANSACTION_TIMEOUT_MS: u32 = 250;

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
            (EVENT_OBJECT_CREATE, EVENT_OBJECT_REORDER),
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
    _: i32,
    _: i32,
    _: u32,
    _: u32,
) {
    if event == EVENT_SYSTEM_FOREGROUND {
        EVENTS.set(Events {
            foreground: true,
            ..EVENTS.get()
        });
    } else if !EVENTS.get().content && !hwnd.is_null() {
        // SAFETY: Win32 validates the borrowed HWND. Only foreground-window
        // events are hints. No names, values or other event payload are read.
        let root = unsafe { GetAncestor(hwnd, GA_ROOT) };
        if ForegroundWindow::current().is_some_and(|window| window.handle() == root) {
            EVENTS.set(Events {
                content: true,
                ..EVENTS.get()
            });
        }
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
            .name("screen-uia".into())
            .spawn(move || {
                let apartment = Apartment::init();
                let uia = apartment.as_ref().and_then(|_| Uia::new().ok());
                while let Ok(cancelled) = incoming.recv() {
                    let started = Instant::now();
                    let result = match uia.as_ref() {
                        Some(uia) if !cancelled.load(Relaxed) => uia.read(&cancelled),
                        Some(_) => Ok(None),
                        None => Err(ScreenReason::UiaUnavailable),
                    };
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

struct Apartment;

impl Apartment {
    fn init() -> Option<Self> {
        // SAFETY: dedicated thread with no windows or prior COM initialization.
        unsafe { CoInitializeEx(None, COINIT_MULTITHREADED).ok().ok()? };
        Some(Self)
    }
}

impl Drop for Apartment {
    fn drop(&mut self) {
        // SAFETY: only constructed after successful initialization on this thread.
        unsafe { CoUninitialize() };
    }
}

struct Uia {
    client: IUIAutomation,
    walker: IUIAutomationTreeWalker,
    cache: IUIAutomationCacheRequest,
}

impl Uia {
    fn new() -> WinResult<Self> {
        // SAFETY: all interfaces are created, used and released on the COM MTA.
        unsafe {
            let client: IUIAutomation =
                CoCreateInstance(&CUIAutomation8, None, CLSCTX_INPROC_SERVER)?;
            let timeouts = client.cast::<IUIAutomation2>()?;
            timeouts.SetConnectionTimeout(TRANSACTION_TIMEOUT_MS)?;
            timeouts.SetTransactionTimeout(TRANSACTION_TIMEOUT_MS)?;
            let walker = client.ControlViewWalker()?;
            let cache = client.CreateCacheRequest()?;
            cache.SetTreeScope(TreeScope_Element)?;
            for property in [
                UIA_ControlTypePropertyId,
                UIA_IsOffscreenPropertyId,
                UIA_IsPasswordPropertyId,
            ] {
                cache.AddProperty(property)?;
            }
            Ok(Self {
                client,
                walker,
                cache,
            })
        }
    }

    fn read(&self, cancelled: &AtomicBool) -> Reading {
        check_session()?;
        let window = ForegroundWindow::current().ok_or(ScreenReason::NoForeground)?;
        let app = window.process_basename();
        // The viewing surface keeps the preceding observation when opened.
        if app.as_ref().is_some_and(|app| {
            [
                "CyberSpineResident.exe",
                "cyberspine-ui-preview.exe",
                "cyberspine-ui-win.exe",
            ]
            .iter()
            .any(|own| app.eq_ignore_ascii_case(own))
        }) || cancelled.load(Relaxed)
        {
            return Ok(None);
        }
        let deadline = Instant::now() + SCAN_BUDGET;
        let mut title = [0; 256];
        // SAFETY: top-level caption read into a sized buffer. No control values.
        let title_len =
            unsafe { GetWindowTextW(window.handle(), title.as_mut_ptr(), title.len() as i32) };
        let mut summary =
            ScreenSummary::start(app.as_deref(), chars(&title[..title_len.max(0) as usize]));
        // SAFETY: COM runs on the calling MTA. The handle is borrowed and
        // checked again before releasing an observation.
        if cancelled.load(Relaxed) {
            return Ok(None);
        }
        let root = unsafe { self.client.ElementFromHandle(UiaHwnd(window.handle())) }
            .map_err(|_| ScreenReason::WindowUnreadable)?;
        let mut parents = vec![root];
        let mut visited = 0;
        let mut child_of_parent = true;
        loop {
            if cancelled.load(Relaxed) || !window.is_current() {
                return Ok(None);
            }
            if visited == MAX_NODES || Instant::now() >= deadline {
                summary.partial = true;
                break;
            }
            let Some(parent) = parents.last() else { break };
            // SAFETY: interfaces belong to the calling MTA. Cache scope is one node.
            let next = unsafe {
                if child_of_parent {
                    self.walker
                        .GetFirstChildElementBuildCache(parent, &self.cache)
                } else {
                    self.walker
                        .GetNextSiblingElementBuildCache(parent, &self.cache)
                }
            };
            match next {
                Ok(node) => {
                    if cancelled.load(Relaxed) {
                        return Ok(None);
                    }
                    if !child_of_parent {
                        parents.pop();
                    }
                    visited += 1;
                    Self::fold_node(&node, &mut summary, deadline);
                    parents.push(node);
                    child_of_parent = true;
                }
                // The bindings turn COM's successful null result into an
                // empty error with S_OK, distinct from a provider failure.
                Err(error) if error.code().is_ok() => {
                    if !child_of_parent {
                        parents.pop();
                    }
                    // Reaching the root again completes the traversal. Its siblings
                    // belong to the desktop, outside the selected foreground window.
                    if parents.len() <= 1 {
                        break;
                    }
                    child_of_parent = false;
                }
                Err(_) if visited == 0 => return Err(ScreenReason::WindowUnreadable),
                Err(_) => {
                    summary.partial = true;
                    break;
                }
            }
        }
        if cancelled.load(Relaxed) {
            return Ok(None);
        }
        check_session()?;
        Ok((!cancelled.load(Relaxed) && window.is_current()).then_some(summary))
    }

    fn fold_node(node: &IUIAutomationElement, summary: &mut ScreenSummary, deadline: Instant) {
        // SAFETY: cached fields belong to the element from this MTA. Names are
        // fetched only for visible, non-password controls with label-like roles.
        unsafe {
            let (Ok(offscreen), Ok(kind)) = (node.CachedIsOffscreen(), node.CachedControlType())
            else {
                summary.partial = true;
                return;
            };
            if offscreen.as_bool() {
                return;
            }
            let kind = control_kind(kind);
            summary.add_control(kind);
            if summary.wants_fragment(kind)
                && Instant::now() < deadline
                && node
                    .CachedIsPassword()
                    .is_ok_and(|password| !password.as_bool())
                && let Ok(name) = node.CurrentName()
            {
                summary.add_fragment(kind, chars(&name));
            }
        }
    }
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

#[allow(non_upper_case_globals)] // Keep the Windows SDK spellings in patterns.
fn control_kind(id: UIA_CONTROLTYPE_ID) -> ControlKind {
    // UIA IDs, rather than provider-localized control type names.
    match id {
        UIA_TextControlTypeId => ControlKind::Text,
        UIA_ButtonControlTypeId => ControlKind::Button,
        UIA_HyperlinkControlTypeId => ControlKind::Link,
        UIA_EditControlTypeId => ControlKind::Edit,
        UIA_ListControlTypeId => ControlKind::List,
        UIA_ListItemControlTypeId => ControlKind::ListItem,
        UIA_TreeControlTypeId => ControlKind::Tree,
        UIA_TreeItemControlTypeId => ControlKind::TreeItem,
        UIA_MenuItemControlTypeId => ControlKind::MenuItem,
        UIA_TabItemControlTypeId => ControlKind::Tab,
        UIA_CheckBoxControlTypeId => ControlKind::CheckBox,
        UIA_RadioButtonControlTypeId => ControlKind::RadioButton,
        UIA_ImageControlTypeId => ControlKind::Image,
        _ => ControlKind::Other,
    }
}
