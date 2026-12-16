use std::{
    ffi::OsStr,
    io,
    os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle},
    path::Path,
    process::Child,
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
    System::{
        Environment::GetEnvironmentVariableW,
        Threading::{CreateEventW, INFINITE, SetEvent},
    },
    UI::WindowsAndMessaging::{
        DispatchMessageW, MSG, MWMO_INPUTAVAILABLE, MsgWaitForMultipleObjectsEx, PM_REMOVE,
        PeekMessageW, QS_ALLINPUT, TranslateMessage, WM_QUIT,
    },
};

use crate::{
    PendingConfirmations, ResidentStatusSnapshot,
    autostart::{MenuState as AutostartMenu, RunEntry},
    host::{HostIcon, LaunchAvailability, ResidentLaunch, StatusEvidence, StatusRead, heartbeat},
    resident_launch,
    status::{DraftBucket, ResidentBucket},
    status_window::{PublishedStatus, STATUS_WINDOW_SETTING, StatusWindow, StatusWindowReading},
};

use super::{
    create_icon, diagnostics,
    lifecycle::{self, ProcessJob},
    status_window,
};

const PAUSING_REFRESH_INTERVAL: Duration = Duration::from_millis(250);
const REFRESH_INTERVAL: Duration = Duration::from_secs(5);
const STARTUP_WAIT: Duration = Duration::from_secs(15);
type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

/// Runs the standalone host on its Windows message-loop thread until the tray quits.
pub(super) fn run(
    tray_image: &Path,
    duplicate: &OwnedHandle,
    resident_args: &[&OsStr],
) -> Result<()> {
    let log = diagnostics::open("tray.log")
        .map_err(|error| format!("Cannot open tray.log ({})", error.kind()))?;
    let job = ProcessJob::new()
        .map_err(|error| format!("Cannot create desktop process job ({})", error.kind()))?;
    let image = resident_launch::sibling_launcher(tray_image);
    let setting = std::env::var_os(STATUS_WINDOW_SETTING);
    let selection = StatusWindow::from_setting(setting.as_deref());
    let status_window = selection.as_ref().copied().unwrap_or_else(|_| {
        diagnostics::record(
            &log,
            format_args!("Invalid {STATUS_WINDOW_SETTING}; using the GPUI status window"),
        );
        StatusWindow::default()
    });
    let window_image = status_window.sibling_of(tray_image);
    let window_name = status_window.executable();
    let status_entry = |available, failure| {
        let mut entry = crate::open_status_window_entry(available);
        if !available && status_window == StatusWindow::WinUi {
            entry.label = "打开状态窗口（缺少 WinUI 程序或无法访问）";
        } else if available && let Some(reason) = failure {
            entry.label = reason;
        }
        entry
    };
    let log_missing_window = || {
        diagnostics::record(
            &log,
            format_args!(
                "Status window unavailable: missing or inaccessible sibling {window_name}"
            ),
        );
    };
    // SAFETY: the name is NUL-terminated. A zero-size query copies no key data.
    let key_configured =
        unsafe { GetEnvironmentVariableW(windows_sys::w!("DEEPSEEK_API_KEY"), null_mut(), 0) > 1 };
    let deepseek = if key_configured {
        "DeepSeek · 已配置，连接未验证"
    } else {
        "DeepSeek · 未连接（未配置密钥）"
    };
    diagnostics::record(&log, format_args!("Tray starting. {deepseek}"));
    diagnostics::record(&log, format_args!("Status window selected: {window_name}"));
    let mut window_available = window_image.is_file();
    if !window_available {
        log_missing_window();
    }
    let start = || {
        let resident_log = diagnostics::open(diagnostics::RESIDENT_LOG).map_err(|error| {
            diagnostics::record(
                &log,
                format_args!("Cannot open resident.log ({})", error.kind()),
            );
            "重试启动后台（无法打开 resident.log）"
        })?;
        job.resident(&image, &resident_log, resident_args)
            .map_err(|error| {
                diagnostics::record(
                    &log,
                    format_args!(
                        "Cannot start sibling CyberSpineResident.exe ({})",
                        error.kind()
                    ),
                );
                match error.kind() {
                    io::ErrorKind::NotFound => "重试启动后台（缺少同目录 CyberSpineResident.exe）",
                    io::ErrorKind::PermissionDenied => "重试启动后台（启动或进程管理被拒绝）",
                    _ => "重试启动后台（无法启动程序，请查看日志）",
                }
            })
    };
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
    let [_, _, quit] = initial.entries(window_available);
    let open = status_entry(window_available, None);
    let quit_item = MenuItem::new(quit.label, quit.enabled(), None);
    let open_item = MenuItem::new(open.label, open.enabled(), None);
    let control_item = MenuItem::new(control_label, false, None);
    let mut launch = ResidentLaunch::Idle;
    let initial_launch = launch.entry(initial_read.launch_availability(now));
    let launch_item = MenuItem::new(initial_launch.0, initial_launch.1, None);
    let mut registration = RunEntry {
        tray: tray_image,
        launcher: &image,
    };
    let mut autostart = AutostartMenu::read(&registration, None);
    let (autostart_label, click) = autostart.row();
    let autostart_item = MenuItem::new(autostart_label, true, None);
    let displayed_autostart_click = Arc::new(Mutex::new(click));
    let menu = Menu::with_items(&[
        &control_item,
        &launch_item,
        &autostart_item,
        &open_item,
        &quit_item,
    ])?;
    let tray = create_icon(
        status_icon(initial.icon)?,
        session_tooltip(false),
        menu.clone(),
    )?;
    let publish_window = |available, report_error| {
        let reading = StatusWindowReading::from_check(&selection, available);
        PublishedStatus::new(reading)
            .inspect_err(|error| {
                if report_error {
                    diagnostics::record(
                        &log,
                        format_args!(
                            "Cannot publish tray status window choice ({})",
                            error.kind()
                        ),
                    );
                }
            })
            .ok()
    };
    let mut published_window = publish_window(window_available, true);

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
        let log = log.try_clone()?;
        move || {
            let mut request = None;
            let mut notice = None;
            let mut last_control = None;
            loop {
                if let Some(request) = request.take() {
                    let reply = connect(&image)
                        .ok()
                        .and_then(|client| client.set_control_target(request));
                    diagnostics::record(
                        &log,
                        format_args!("Resident control {:?}: {reply:?}", request.target),
                    );
                    notice = command_notice(request, reply);
                }
                let started_at = Instant::now();
                let (evidence, control) = read_status(&image);
                let control_state = control.map(|status| status.state);
                if last_control != control_state {
                    diagnostics::record(
                        &log,
                        format_args!("Resident control state: {control_state:?}"),
                    );
                    last_control = control_state;
                }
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

    // Log clicks (never coordinates) so a menu that fails to appear can be
    // told apart from a click that never reached the tray window. Hover
    // events are dropped instead of accumulating in tray-icon's queue.
    let click_log = log.try_clone()?;
    TrayIconEvent::set_event_handler(Some(move |event: TrayIconEvent| match event {
        TrayIconEvent::Click {
            button,
            button_state,
            ..
        } => diagnostics::record(
            &click_log,
            format_args!("Tray click: {button:?} {button_state:?}"),
        ),
        TrayIconEvent::DoubleClick { button, .. } => {
            diagnostics::record(&click_log, format_args!("Tray double click: {button:?}"))
        }
        _ => {}
    }));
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
        let menu_log = log.try_clone().ok();
        move |event| {
            let selected = if event.id == quit_id {
                "quit"
            } else if event.id == open_id {
                "open-window"
            } else if event.id == launch_id {
                "launch-resident"
            } else if event.id == autostart_id {
                "autostart"
            } else if event.id == control_id {
                "pause-resume"
            } else {
                "unknown"
            };
            if let Some(menu_log) = &menu_log {
                diagnostics::record(menu_log, format_args!("Tray menu selected: {selected}"));
            }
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

    // A failed tray setup must not start background collection.
    launch.start(start);
    let mut startup_at = Instant::now();
    let mut timeout_reported = false;
    let mut run_loop = || -> Result<()> {
        let mut shown = Some(initial);
        let mut attempted = initial;
        let mut status_refreshed = false;
        let mut open_failure = None;
        let mut shown_open = open;
        let mut shown_control = ((control_label, request), None);
        let mut shown_launch = initial_launch;
        let mut launch_visible = true;
        let mut duplicate_notice = false;
        let mut ui_child: Option<Child> = None;
        loop {
            let (read, notice) = *latest.lock().unwrap();
            let now = Instant::now();
            let desired = read.view_at(now);
            let availability = read.launch_availability(now);
            launch.observe(availability);
            let launch_entry = if launch.awaiting_connection()
                && now.duration_since(startup_at) >= STARTUP_WAIT
            {
                if !timeout_reported {
                    diagnostics::record(
                        &log,
                        format_args!("Startup timed out waiting for authenticated resident IPC"),
                    );
                    timeout_reported = true;
                }
                ("后台程序连接超时（请查看日志）", false)
            } else {
                launch.entry(availability)
            };
            let show_launch = availability != LaunchAvailability::Connected;
            if launch_visible != show_launch {
                if show_launch {
                    menu.insert(&launch_item, 1)?;
                } else {
                    menu.remove(&launch_item)?;
                }
                launch_visible = show_launch;
            }
            if shown_launch != launch_entry {
                launch_item.set_text(launch_entry.0);
                launch_item.set_enabled(launch_entry.1);
                shown_launch = launch_entry;
            }
            let entry = read.control_entry(now);
            if shown_control != (entry, notice) {
                let label = notice.map_or_else(
                    || entry.0.to_owned(),
                    |notice| format!("{}（{notice}）", entry.0),
                );
                control_item.set_text(label);
                control_item.set_enabled(entry.1.is_some());
                *displayed_request.lock().unwrap() = entry.1;
                shown_control = (entry, notice);
            }
            if Some(desired) != shown && (status_refreshed || desired != attempted) {
                attempted = desired;
                // Explorer can briefly remove the shell icon. Retry on the next
                // read, while tray-icon handles re-registration on TaskbarCreated.
                shown = (tray.set_icon(Some(status_icon(desired.icon)?)).is_ok()
                    && tray
                        .set_tooltip(Some(session_tooltip(duplicate_notice)))
                        .is_ok())
                .then_some(desired);
            }

            let timeout = read
                .expires_at()
                .filter(|&expires| expires > now)
                .map_or(INFINITE, |expires| {
                    (expires.duration_since(now).as_millis() + 1) as u32
                });
            let mut handles = vec![
                quit.as_raw_handle(),
                refreshed.as_raw_handle(),
                open_window.as_raw_handle(),
                start_resident.as_raw_handle(),
                update_autostart.as_raw_handle(),
                duplicate.as_raw_handle(),
            ];
            let resident_index = launch.child().map(|child| {
                handles.push(child.as_raw_handle());
                WAIT_OBJECT_0 + handles.len() as u32 - 1
            });
            let ui_index = ui_child.as_ref().map(|child| {
                handles.push(child.as_raw_handle());
                WAIT_OBJECT_0 + handles.len() as u32 - 1
            });
            let handle_count = handles.len() as u32;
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
                if launch.begin(availability, start) {
                    startup_at = Instant::now();
                    timeout_reported = false;
                }
            }
            if wake == WAIT_OBJECT_0 + 5 {
                duplicate_notice = true;
                let _ = tray.set_tooltip(Some(session_tooltip(true)));
                diagnostics::record(&log, format_args!("Duplicate launch; existing tray kept"));
            }
            if resident_index == Some(wake) {
                let mut child = launch.take_child().expect("waited resident");
                let code = child.wait().ok().and_then(|status| status.code());
                let reason = lifecycle::failure_label(code);
                diagnostics::record(&log, format_args!("Resident stopped: {reason} ({code:?})"));
                launch.launcher_exited(reason);
            }
            if ui_index == Some(wake) {
                let mut child = ui_child.take().expect("waited status window");
                let code = child.wait().ok().and_then(|status| status.code());
                open_failure = match (status_window, code) {
                    (_, Some(0)) => None,
                    (StatusWindow::Gpui, Some(20)) => Some("重试打开状态窗口（窗口创建失败）"),
                    (StatusWindow::Gpui, Some(21)) => {
                        Some("重试打开状态窗口（状态读取线程启动失败）")
                    }
                    _ => Some("重试打开状态窗口（进程异常退出）"),
                };
                if let Some(reason) = open_failure {
                    diagnostics::record(
                        &log,
                        format_args!("Status window stopped: {window_name} {reason} ({code:?})"),
                    );
                }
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
            if opening {
                duplicate_notice = false;
                let _ = tray.set_tooltip(Some(session_tooltip(false)));
            }
            if status_refreshed || opening || ui_index == Some(wake) {
                let available = window_image.is_file();
                let availability_changed = window_available != available;
                if window_available && !available {
                    log_missing_window();
                }
                window_available = available;
                if opening && ui_child.is_none() && available {
                    match status_window::open(&window_image, &job) {
                        Ok(child) => {
                            ui_child = child;
                            open_failure = None;
                        }
                        Err(error) => {
                            open_failure = Some("重试打开状态窗口（无法启动程序）");
                            diagnostics::record(
                                &log,
                                format_args!(
                                    "Cannot open sibling {window_name} ({})",
                                    error.kind()
                                ),
                            );
                        }
                    }
                }
                let entry = status_entry(available, open_failure);
                if entry != shown_open {
                    open_item.set_text(entry.label);
                    open_item.set_enabled(entry.enabled());
                    shown_open = entry;
                }
                if availability_changed {
                    drop(published_window.take());
                }
                if published_window.is_none() {
                    published_window = publish_window(available, availability_changed);
                }
            }
            if wake == WAIT_OBJECT_0 + handle_count {
                // Drain the whole queue: one message per wake can leave a
                // tray click queued behind hover/timer traffic while the
                // wait goes back to sleep on the event handles.
                loop {
                    let mut message = MSG::default();
                    // SAFETY: MSG is writable. PeekMessage initializes it for dispatch.
                    if unsafe { PeekMessageW(&mut message, null_mut(), 0, 0, PM_REMOVE) } == 0 {
                        break;
                    }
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
    drop(MenuEvent::set_event_handler(previous));
    if let Some(child) = launch.take_child() {
        match lifecycle::stop_resident(child) {
            Ok(true) => {
                diagnostics::record(&log, format_args!("Resident exited after tray shutdown"))
            }
            Ok(false) => diagnostics::record(
                &log,
                format_args!("Resident shutdown timed out; closing process job"),
            ),
            Err(error) => diagnostics::record(
                &log,
                format_args!(
                    "Cannot wait for resident shutdown ({}); closing process job",
                    error.kind()
                ),
            ),
        }
    }
    drop(job);
    diagnostics::record(&log, format_args!("Tray exiting"));
    result
}

const WAITING: &str = "正在等待暂停完成";

fn command_notice(request: ControlRequest, reply: Option<ControlReply>) -> Option<&'static str> {
    use cyberspine_ipc::ControlTarget;
    match reply {
        Some(ControlReply::Completed) => None,
        Some(ControlReply::Waiting) if request.target == ControlTarget::PauseFull => Some(WAITING),
        Some(ControlReply::Waiting) => Some("恢复需等待暂停完成，请稍后重试"),
        Some(ControlReply::Rejected(ControlRejectReason::Stale)) => {
            Some("后台程序状态已变化，请重试")
        }
        Some(ControlReply::Rejected(ControlRejectReason::Policy)) => {
            Some("后台程序没有允许这项操作")
        }
        Some(ControlReply::Rejected(ControlRejectReason::Unavailable)) => Some("后台控制不可用"),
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

pub(super) fn duplicate_event() -> io::Result<OwnedHandle> {
    // SAFETY: this named auto-reset event carries only a UI notice.
    let handle = unsafe {
        CreateEventW(
            null(),
            0,
            0,
            windows_sys::w!(r"Local\CyberSpine.Tray.Duplicate"),
        )
    };
    if handle.is_null() {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: transfer the fresh handle once.
    Ok(unsafe { OwnedHandle::from_raw_handle(handle) })
}

fn session_tooltip(duplicate: bool) -> &'static str {
    if duplicate {
        "CyberSpine 已运行 · 在托盘菜单打开状态窗口"
    } else {
        "CyberSpine · 右键打开菜单"
    }
}

pub(super) fn signal(event: &OwnedHandle) {
    // SAFETY: the event handle is owned for the duration of the call.
    unsafe { SetEvent(event.as_raw_handle()) };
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
