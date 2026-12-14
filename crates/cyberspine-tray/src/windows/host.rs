use std::{
    io,
    os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle},
    path::Path,
    ptr::{null, null_mut},
    sync::{Arc, Mutex, mpsc},
    thread,
    time::{Duration, Instant},
};

use cyberspine_ipc::{
    DraftAbsenceReason, PendingProposalCountBucket, PerceptionFreshness, ResidentState, Role,
    windows::{Client, read_ui_token, resident_image_verifier},
};
use tray_icon::{
    Icon, TrayIconEvent,
    menu::{Menu, MenuEvent, MenuItem},
};
use windows_sys::Win32::{
    Foundation::{WAIT_FAILED, WAIT_OBJECT_0},
    System::Threading::{CreateEventW, INFINITE, SetEvent},
    UI::WindowsAndMessaging::{
        DispatchMessageW, MSG, MWMO_INPUTAVAILABLE, MsgWaitForMultipleObjectsEx, PM_REMOVE,
        PeekMessageW, QS_ALLINPUT, TranslateMessage, WM_QUIT,
    },
};

use crate::{
    PendingConfirmations, ResidentStatusSnapshot,
    host::{HostIcon, HostView, StatusEvidence, StatusRead},
    status::{DraftBucket, HeartbeatBucket, ResidentBucket},
};

use super::{create_icon, status_window};

const REFRESH_INTERVAL: Duration = Duration::from_secs(5);
type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

/// Runs the standalone host on its Windows message-loop thread until the tray quits.
pub fn run() -> Result<()> {
    // Same installation convention as the desktop status client.
    let tray_image = std::env::current_exe()?;
    let image = tray_image.with_file_name("cyberspine.exe");
    let window_image = crate::status_window::sibling_of(&tray_image);
    let latest = Arc::new(Mutex::new(StatusRead {
        evidence: StatusEvidence::Snapshot(ResidentStatusSnapshot::Unknown),
        started_at: Instant::now(),
    }));
    let initial = latest.lock().unwrap().view_at(Instant::now());
    let [status, open, quit] = initial.entries(window_image.is_file());
    let status_item = MenuItem::new(status.label, status.enabled(), None);
    let quit_item = MenuItem::new(quit.label, quit.enabled(), None);
    let open_item = MenuItem::new(open.label, open.enabled(), None);
    let menu = Menu::with_items(&[&status_item, &open_item, &quit_item])?;
    let tray = create_icon(status_icon(initial.icon)?, &tooltip(initial), menu)?;

    let refreshed = Arc::new(event()?);
    let quit = Arc::new(event()?);
    let open_window = Arc::new(event()?);
    let (stop, stopped) = mpsc::channel::<()>();
    let _worker = thread::Builder::new().name("tray-status".into()).spawn({
        let latest = Arc::clone(&latest);
        let refreshed = Arc::clone(&refreshed);
        move || loop {
            let started_at = Instant::now();
            let evidence = read_status(&image);
            *latest.lock().unwrap() = StatusRead {
                started_at,
                evidence,
            };
            signal(&refreshed);
            if stopped.recv_timeout(REFRESH_INTERVAL) != Err(mpsc::RecvTimeoutError::Timeout) {
                break;
            }
        }
    })?;

    // Ignore pointer events without letting tray-icon's default queue accumulate them.
    TrayIconEvent::set_event_handler(Some(|_: TrayIconEvent| {}));
    let quit_id = quit_item.id().clone();
    let open_id = open_item.id().clone();
    let previous = MenuEvent::set_event_handler(Some(Arc::new({
        let quit = Arc::clone(&quit);
        let open_window = Arc::clone(&open_window);
        move |event| {
            if event.id == quit_id {
                signal(&quit);
            } else if event.id == open_id {
                signal(&open_window);
            }
        }
    })));

    let handles = [
        quit.as_raw_handle(),
        refreshed.as_raw_handle(),
        open_window.as_raw_handle(),
    ];
    let run_loop = || -> Result<()> {
        let mut shown = Some(initial);
        let mut attempted = initial;
        let mut refreshed = false;
        let mut open_failed = false;
        let mut shown_open = open;
        loop {
            let read = *latest.lock().unwrap();
            let now = Instant::now();
            let desired = read.view_at(now);
            if Some(desired) != shown && (refreshed || desired != attempted) {
                attempted = desired;
                status_item.set_text(desired.label);
                // Explorer can briefly remove the shell icon. Retry on the next
                // read, while tray-icon handles re-registration on TaskbarCreated.
                shown = (tray.set_icon(Some(status_icon(desired.icon)?)).is_ok()
                    && tray.set_tooltip(Some(tooltip(desired))).is_ok())
                .then_some(desired);
            }

            let timeout = read
                .expires_at()
                .filter(|&expires| expires > now)
                .map_or(INFINITE, |expires| {
                    (expires.duration_since(now).as_millis() + 1) as u32
                });
            // SAFETY: the event handles stay open throughout the wait. All
            // window messages are processed on the thread that created the tray.
            let wake = unsafe {
                MsgWaitForMultipleObjectsEx(
                    handles.len() as u32,
                    handles.as_ptr(),
                    timeout,
                    QS_ALLINPUT,
                    MWMO_INPUTAVAILABLE,
                )
            };
            if wake == WAIT_FAILED {
                return Err(io::Error::last_os_error().into());
            }
            if wake == WAIT_OBJECT_0 {
                return Ok(());
            }
            refreshed = wake == WAIT_OBJECT_0 + 1;
            let opening = wake == WAIT_OBJECT_0 + 2;
            if opening && window_image.is_file() {
                open_failed = status_window::open(&window_image).is_err();
            }
            if refreshed || opening {
                let available = window_image.is_file();
                open_failed &= available;
                let mut entry = crate::open_status_window_entry(available);
                if open_failed {
                    entry.label = "重试打开状态窗口（启动失败）";
                }
                if entry != shown_open {
                    open_item.set_text(entry.label);
                    open_item.set_enabled(entry.enabled());
                    shown_open = entry;
                }
            }
            if wake == WAIT_OBJECT_0 + handles.len() as u32 {
                let mut message = MSG::default();
                // SAFETY: MSG is writable. PeekMessage initializes it for dispatch.
                if unsafe { PeekMessageW(&mut message, null_mut(), 0, 0, PM_REMOVE) } != 0 {
                    if message.message == WM_QUIT {
                        return Ok(());
                    }
                    // SAFETY: message was just removed from this thread's queue.
                    unsafe {
                        TranslateMessage(&message);
                        DispatchMessageW(&message);
                    }
                }
            }
        }
    };
    let result = run_loop();
    // Cancel the interval wait. A read already underway is read-only and
    // cannot delay dropping the tray or exiting the standalone process.
    drop(stop);
    drop(MenuEvent::set_event_handler(previous));
    result
}

fn read_status(image: &Path) -> StatusEvidence {
    use ResidentStatusSnapshot as Snapshot;
    use StatusEvidence as Evidence;
    // Resolve the owner's protected discovery file each time so token rotation
    // across restarts never leaves the tray pinned to an obsolete endpoint.
    let token = match read_ui_token() {
        Ok(token) => token,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            return Evidence::Snapshot(Snapshot::Disconnected);
        }
        Err(_) => return Evidence::Snapshot(Snapshot::Unknown),
    };
    let Ok(verify) = resident_image_verifier(image.to_owned()) else {
        return Evidence::Snapshot(Snapshot::Unknown);
    };
    let client =
        Client::open_pipe(Role::Ui, token, verify).with_frame_timeout(Duration::from_secs(1));
    let Some(status) = client.ui_resident_status() else {
        // The resident can withhold status, for example without an
        // approvals ledger. The existing authenticated probe establishes
        // only that the endpoint is responding.
        return if client.probe() {
            Evidence::Ready
        } else {
            Evidence::Snapshot(Snapshot::Unknown)
        };
    };

    Evidence::Snapshot(Snapshot::Current {
        resident: match status.state {
            ResidentState::Running => ResidentBucket::Running,
            ResidentState::Paused => ResidentBucket::Paused,
        },
        heartbeat: match status.perception_freshness {
            PerceptionFreshness::Recent => HeartbeatBucket::Fresh,
            PerceptionFreshness::Stale => HeartbeatBucket::Stale,
            PerceptionFreshness::Unknown => HeartbeatBucket::Unknown,
        },
        draft: match status.draft_absence_reason {
            DraftAbsenceReason::Present => DraftBucket::Present,
            DraftAbsenceReason::NoDraft => DraftBucket::None,
            DraftAbsenceReason::Expired => DraftBucket::Expired,
            DraftAbsenceReason::Unreadable => DraftBucket::Unreadable,
            DraftAbsenceReason::Unknown => DraftBucket::Unknown,
        },
        pending_reviews: Some(match status.pending_proposal_count_bucket {
            PendingProposalCountBucket::Zero => PendingConfirmations::None,
            PendingProposalCountBucket::One => PendingConfirmations::One,
            PendingProposalCountBucket::TwoOrMore => PendingConfirmations::TwoOrMore,
        }),
    })
}

fn event() -> io::Result<OwnedHandle> {
    // SAFETY: unnamed, auto-reset event with default security, initially clear.
    let event = unsafe { CreateEventW(null(), 0, 0, null()) };
    if event.is_null() {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: ownership of the new event handle is transferred exactly once.
    Ok(unsafe { OwnedHandle::from_raw_handle(event) })
}

fn signal(event: &OwnedHandle) {
    // SAFETY: the event handle is owned for the duration of the call.
    unsafe { SetEvent(event.as_raw_handle()) };
}

fn tooltip(view: HostView) -> String {
    format!("CyberSpine · {}", view.label)
}

fn status_icon(state: HostIcon) -> Result<Icon> {
    // Use a different white glyph as well as color at the native 16px size.
    let (color, glyph) = match state {
        HostIcon::Running => ([0, 107, 67, 255], [16, 24, 28, 30, 28, 24, 16]), // play
        HostIcon::Connected => ([37, 79, 142, 255], [0, 0, 14, 14, 14, 0, 0]),  // dot
        HostIcon::Paused => ([126, 77, 8, 255], [27; 7]),                       // pause bars
        HostIcon::Unavailable => ([72, 76, 85, 255], [0, 17, 10, 4, 10, 17, 0]), // cross
        HostIcon::Stale => ([154, 56, 24, 255], [4, 4, 4, 7, 0, 0, 0]),         // clock hands
    };
    let mut rgba = Vec::with_capacity(16 * 16 * 4);
    for y in 0i32..16 {
        for x in 0i32..16 {
            let distance = (2 * x - 15).pow(2) + (2 * y - 15).pow(2);
            let pixel = if distance > 225 {
                [0; 4]
            } else if distance > 169 {
                [247, 247, 247, 255]
            } else if (5..12).contains(&y)
                && (6..11).contains(&x)
                && glyph[(y - 5) as usize] & (1 << (10 - x)) != 0
            {
                [255; 4]
            } else {
                color
            };
            rgba.extend_from_slice(&pixel);
        }
    }
    Ok(Icon::from_rgba(rgba, 16, 16)?)
}
