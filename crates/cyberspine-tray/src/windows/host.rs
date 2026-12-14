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
    ControlRejectReason, ControlReply, ControlRequest, ControlState, ControlStatus,
    DraftAbsenceReason, PendingProposalCountBucket, ResidentState, Role,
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
    autostart::{MenuState as AutostartMenu, RunEntry},
    host::{HostIcon, HostView, ResidentLaunch, StatusEvidence, StatusRead, heartbeat},
    resident_launch,
    status::{DraftBucket, ResidentBucket},
};

use super::{create_icon, status_window};

const PAUSING_REFRESH_INTERVAL: Duration = Duration::from_millis(250);
const REFRESH_INTERVAL: Duration = Duration::from_secs(5);
type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

/// Runs the standalone host on its Windows message-loop thread until the tray quits.
pub fn run() -> Result<()> {
    // Same installation convention as the desktop status client.
    let tray_image = std::env::current_exe()?;
    let image = resident_launch::sibling_launcher(&tray_image);
    let window_image = crate::status_window::sibling_of(&tray_image);
    let latest = Arc::new(Mutex::new((
        StatusRead {
            evidence: StatusEvidence::Snapshot(ResidentStatusSnapshot::Unknown),
            started_at: Instant::now(),
            control: None,
        },
        None,
    )));
    let now = Instant::now();
    let initial_read = latest.lock().unwrap().0;
    let initial = initial_read.view_at(now);
    let (control_label, request) = initial_read.control_entry(now);
    let displayed_request = Arc::new(Mutex::new(request));
    let [status, open, quit] = initial.entries(window_image.is_file());
    let status_item = MenuItem::new(status.label, status.enabled(), None);
    let quit_item = MenuItem::new(quit.label, quit.enabled(), None);
    let open_item = MenuItem::new(open.label, open.enabled(), None);
    let control_item = MenuItem::new(control_label, false, None);
    let mut launch = ResidentLaunch::Idle;
    let initial_launch = launch.entry(initial_read.launch_availability(now));
    let launch_item = MenuItem::new(initial_launch.0, initial_launch.1, None);
    let mut registration = RunEntry {
        tray: &tray_image,
        launcher: &image,
    };
    let mut autostart = AutostartMenu::read(&registration, None);
    let (autostart_label, click) = autostart.row();
    let autostart_item = MenuItem::new(autostart_label, true, None);
    let displayed_autostart_click = Arc::new(Mutex::new(click));
    let menu = Menu::with_items(&[
        &status_item,
        &control_item,
        &launch_item,
        &autostart_item,
        &open_item,
        &quit_item,
    ])?;
    let tray = create_icon(status_icon(initial.icon)?, &tooltip(initial), menu)?;

    let refreshed = Arc::new(event()?);
    let quit = Arc::new(event()?);
    let open_window = Arc::new(event()?);
    let start_resident = Arc::new(event()?);
    let update_autostart = Arc::new(event()?);
    let (autostart_clicks, pending_autostart_clicks) = mpsc::sync_channel(1);
    let (commands, requests) = mpsc::sync_channel::<ControlRequest>(1);
    let _worker = thread::Builder::new().name("tray-status".into()).spawn({
        let latest = Arc::clone(&latest);
        let refreshed = Arc::clone(&refreshed);
        let image = image.clone();
        move || {
            let mut request = None;
            let mut notice = None;
            loop {
                if let Some(request) = request.take() {
                    let reply = connect(&image)
                        .ok()
                        .and_then(|client| client.set_control_target(request));
                    notice = command_notice(request, reply);
                }
                let started_at = Instant::now();
                let (evidence, control) = read_status(&image);
                if matches!(
                    evidence,
                    StatusEvidence::Snapshot(ResidentStatusSnapshot::Disconnected)
                ) || (control.is_some() && notice == Some(WAITING))
                {
                    notice = None;
                }
                *latest.lock().unwrap() = (
                    StatusRead {
                        started_at,
                        evidence,
                        control,
                    },
                    notice,
                );
                signal(&refreshed);
                let interval =
                    if control.is_some_and(|status| status.state == ControlState::Pausing) {
                        PAUSING_REFRESH_INTERVAL
                    } else {
                        REFRESH_INTERVAL
                    };
                match requests.recv_timeout(interval) {
                    Ok(command) => request = Some(command),
                    Err(mpsc::RecvTimeoutError::Timeout) => {}
                    Err(mpsc::RecvTimeoutError::Disconnected) => break,
                }
            }
        }
    })?;

    // Ignore pointer events without letting tray-icon's default queue accumulate them.
    TrayIconEvent::set_event_handler(Some(|_: TrayIconEvent| {}));
    let quit_id = quit_item.id().clone();
    let open_id = open_item.id().clone();
    let control_id = control_item.id().clone();
    let launch_id = launch_item.id().clone();
    let autostart_id = autostart_item.id().clone();
    let previous = MenuEvent::set_event_handler(Some(Arc::new({
        let quit = Arc::clone(&quit);
        let open_window = Arc::clone(&open_window);
        let start_resident = Arc::clone(&start_resident);
        let update_autostart = Arc::clone(&update_autostart);
        let displayed_autostart_click = Arc::clone(&displayed_autostart_click);
        let displayed_request = displayed_request.clone();
        move |event| {
            if event.id == quit_id {
                signal(&quit);
            } else if event.id == open_id {
                signal(&open_window);
            } else if event.id == launch_id {
                signal(&start_resident);
            } else if event.id == autostart_id {
                // Capture the action the user saw even if a refresh wakes first.
                let click = *displayed_autostart_click.lock().unwrap();
                if autostart_clicks.try_send(click).is_ok() {
                    signal(&update_autostart);
                }
            } else if event.id == control_id
                && let Some(request) = *displayed_request.lock().unwrap()
            {
                let _ = commands.try_send(request);
            }
        }
    })));

    let mut run_loop = || -> Result<()> {
        let mut shown = Some(initial);
        let mut attempted = initial;
        let mut status_refreshed = false;
        let mut open_failed = false;
        let mut shown_open = open;
        let mut shown_control = (control_label, request);
        let mut shown_launch = initial_launch;
        let mut shown_label = String::from(initial.label);
        loop {
            let (read, notice) = *latest.lock().unwrap();
            let now = Instant::now();
            let desired = read.view_at(now);
            let availability = read.launch_availability(now);
            launch.observe(availability);
            let launch_entry = launch.entry(availability);
            if shown_launch != launch_entry {
                launch_item.set_text(launch_entry.0);
                launch_item.set_enabled(launch_entry.1);
                shown_launch = launch_entry;
            }
            let entry = read.control_entry(now);
            if shown_control != entry {
                control_item.set_text(entry.0);
                control_item.set_enabled(entry.1.is_some());
                *displayed_request.lock().unwrap() = entry.1;
                shown_control = entry;
            }
            let label = notice
                .filter(|_| desired.icon != HostIcon::Unavailable)
                .map_or_else(
                    || desired.label.to_owned(),
                    |notice| format!("{} · {notice}", desired.label),
                );
            if shown_label != label {
                status_item.set_text(&label);
                shown_label = label;
            }
            if Some(desired) != shown && (status_refreshed || desired != attempted) {
                attempted = desired;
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
            // The formal launcher stays alive while its resident child runs.
            // Watch for early exit until an authenticated read confirms connection.
            let child_handle = launch.child().map(AsRawHandle::as_raw_handle);
            let handles = [
                quit.as_raw_handle(),
                refreshed.as_raw_handle(),
                open_window.as_raw_handle(),
                start_resident.as_raw_handle(),
                update_autostart.as_raw_handle(),
                child_handle.unwrap_or(null_mut()),
            ];
            let handle_count = if child_handle.is_some() { 6 } else { 5 };
            // SAFETY: the event handles stay open throughout the wait. All
            // window messages are processed on the thread that created the tray.
            let wake = unsafe {
                MsgWaitForMultipleObjectsEx(
                    handle_count,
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
            status_refreshed = wake == WAIT_OBJECT_0 + 1;
            let opening = wake == WAIT_OBJECT_0 + 2;
            if wake == WAIT_OBJECT_0 + 3 {
                let availability = latest.lock().unwrap().0.launch_availability(Instant::now());
                launch.begin(availability, || resident_launch::start(&image));
            }
            if child_handle.is_some() && wake == WAIT_OBJECT_0 + 5 {
                launch.launcher_exited();
            }
            let next_autostart = if status_refreshed {
                AutostartMenu::read(&registration, Some(autostart))
            } else if wake == WAIT_OBJECT_0 + 4
                && let Ok(click) = pending_autostart_clicks.try_recv()
            {
                AutostartMenu::click(click, &mut registration)
            } else {
                autostart
            };
            if next_autostart != autostart {
                let (label, click) = next_autostart.row();
                autostart_item.set_text(label);
                *displayed_autostart_click.lock().unwrap() = click;
                autostart = next_autostart;
            }
            if opening && window_image.is_file() {
                open_failed = status_window::open(&window_image).is_err();
            }
            if status_refreshed || opening {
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
            if wake == WAIT_OBJECT_0 + handle_count {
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
    drop(MenuEvent::set_event_handler(previous));
    result
}

const WAITING: &str = "正在等待暂停完成";

fn command_notice(request: ControlRequest, reply: Option<ControlReply>) -> Option<&'static str> {
    use cyberspine_ipc::ControlTarget;
    match reply {
        Some(ControlReply::Completed) => None,
        Some(ControlReply::Waiting) if request.target == ControlTarget::PauseFull => Some(WAITING),
        Some(ControlReply::Waiting) => Some("恢复需等待暂停完成，请稍后重试"),
        Some(ControlReply::Rejected(ControlRejectReason::Stale)) => Some("常驻状态已变化，请重试"),
        Some(ControlReply::Rejected(ControlRejectReason::Policy)) => Some("常驻策略拒绝请求"),
        Some(ControlReply::Rejected(ControlRejectReason::Unavailable)) => Some("常驻控制不可用"),
        None => Some("未收到控制结果"),
    }
}

fn connect(image: &Path) -> io::Result<Client> {
    // Resolve the protected discovery file on every exchange, including after a restart.
    let token = read_ui_token()?;
    let verify = resident_image_verifier(image.to_owned())?;
    Ok(Client::open_pipe(Role::Ui, token, verify).with_frame_timeout(Duration::from_secs(1)))
}

fn read_status(image: &Path) -> (StatusEvidence, Option<ControlStatus>) {
    use ResidentStatusSnapshot as Snapshot;
    use StatusEvidence as Evidence;

    let Ok(client) = connect(image) else {
        return (Evidence::Snapshot(Snapshot::Disconnected), None);
    };
    if let Some(status) = client.ui_resident_status_with_control() {
        return status_evidence(status);
    }
    if let Some(control) = client.control_status() {
        return (Evidence::Ready, Some(control));
    }
    if let Some(status) = client.ui_resident_status() {
        return status_evidence(status);
    }
    let evidence = if client.probe() {
        Evidence::Ready
    } else {
        Evidence::Snapshot(Snapshot::Disconnected)
    };
    (evidence, None)
}

fn status_evidence(
    status: cyberspine_ipc::UiResidentStatus,
) -> (StatusEvidence, Option<ControlStatus>) {
    use ResidentStatusSnapshot as Snapshot;
    use StatusEvidence as Evidence;
    (
        Evidence::Snapshot(Snapshot::Current {
            resident: match status.state {
                ResidentState::Running => ResidentBucket::Running,
                ResidentState::Paused => ResidentBucket::Paused,
            },
            heartbeat: heartbeat(status.perception_freshness),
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
        }),
        status.control,
    )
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
