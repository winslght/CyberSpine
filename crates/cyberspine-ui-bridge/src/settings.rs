use std::{
    path::{Path, PathBuf},
    sync::Mutex,
    time::Duration,
};

use cyberspine_agent::resident::proactivity_settings::{self, Level, Reading};
use cyberspine_ipc::today::{PerceptionPlugin, PluginState};
use cyberspine_ipc::{
    ControlRejectReason, ControlReply, ControlRequest, ControlRevision, ControlStatus,
    ControlTarget,
};
use cyberspine_tray::{StartupChange, StartupClick, StartupState, StartupStatus, sign_in_startup};
use serde::{Deserialize, Serialize};

use super::{MAX_OUTPUT, resident_image, ui_client};

/// Return the running tray's display state, or zero when it could not be read.
#[unsafe(no_mangle)]
pub extern "C" fn cyberspine_tray_status_window_v1() -> i32 {
    cyberspine_tray::read_status_window().map_or(0, |reading| reading as i32)
}

#[derive(Serialize)]
struct TrayWindowReply {
    version: u32,
    reading: i32,
    configurable: bool,
    gpui_available: bool, // v1 reply field for older clients.
    open: Option<bool>,
    choice: Option<u32>,
    notice: Option<&'static str>,
}

/// Read (0) or enable/disable opening (1/2). The old choice operations (3–5) are retired.
///
/// # Safety
/// The caller must provide an exclusive writable buffer of capacity bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn cyberspine_tray_window_settings_v1(
    operation: u32,
    output: *mut u8,
    capacity: u32,
) -> i32 {
    use std::io::ErrorKind;

    // SAFETY: settings_output validates the buffer before running the operation.
    unsafe {
        settings_output(output, capacity, || {
            let notice = if operation == 0 {
                None
            } else {
                cyberspine_tray::update_window_settings(operation)
                    .err()
                    .map(|error| match error.kind() {
                        ErrorKind::NotConnected => "托盘未运行或版本较旧，无法保存。",
                        ErrorKind::InvalidInput => "这项设置已取消，请打开 CyberSpine 的设置页。",
                        _ => "无法保存托盘设置，请重试。",
                    })
            };
            let settings = cyberspine_tray::WindowSettings::read().ok();
            Ok(TrayWindowReply {
                version: 1,
                reading: cyberspine_tray_status_window_v1(),
                configurable: cyberspine_tray::settings_event().is_some(),
                gpui_available: false,
                open: settings.map(|settings| settings.open),
                choice: settings.map(|settings| settings.choice.min(1)),
                notice,
            })
        })
    }
}

#[derive(Serialize)]
struct ProactivityReply {
    version: u32,
    level: Option<u32>,
    notice: Option<&'static str>,
}

/// Read (0) or save a preference (1 = quiet, 2 = active, 3 = delegate).
///
/// # Safety
/// The caller must provide an exclusive writable buffer of capacity bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn cyberspine_proactivity_settings_v1(
    operation: u32,
    output: *mut u8,
    capacity: u32,
) -> i32 {
    let selection = match operation {
        0 => None,
        1 => Some(Level::Quiet),
        2 => Some(Level::Active),
        3 => Some(Level::Delegate),
        _ => return -1,
    };

    // SAFETY: the caller provides the output buffer described above.
    unsafe {
        settings_output(output, capacity, || {
            let Ok(root) = cyberspine_ipc::windows::desktop_data_path() else {
                return Ok(ProactivityReply {
                    version: 1,
                    level: None,
                    notice: Some("找不到本机设置目录。"),
                });
            };
            let (reading, notice) = match selection {
                Some(level) => match proactivity_settings::save(&root, level) {
                    Ok(reading) => (Ok(reading), Some("已保存到本机。")),
                    Err(_) => (
                        proactivity_settings::load(&root),
                        Some("无法确认保存成功，请查看当前档位后重试。"),
                    ),
                },
                None => (proactivity_settings::load(&root), None),
            };
            Ok(ProactivityReply::from_reading(reading, notice))
        })
    }
}

impl ProactivityReply {
    fn from_reading(reading: std::io::Result<Reading>, notice: Option<&'static str>) -> Self {
        let level = reading.as_ref().ok().map(|reading| match reading.level() {
            Level::Quiet => 1,
            Level::Active => 2,
            Level::Delegate => 3,
        });
        let notice = match reading {
            Ok(Reading::Invalid) => Some("本机保存的档位无效，已回退到默认档「安静」。"),
            Err(_) => Some("无法读取本机档位，请重新打开设置页后重试。"),
            _ => notice,
        };
        Self {
            version: 1,
            level,
            notice,
        }
    }
}

const MAX_REQUEST: u32 = 512;
// The bounded settings replies fit within this capacity. Require it up front so
// an undersized buffer is rejected before a write can reach the resident or registry.
const MIN_OUTPUT: u32 = 2048;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RecordingCommand {
    target: ControlTarget,
    revision: ControlRevision,
}

#[derive(Serialize)]
struct SensorSettings {
    foreground: Option<bool>,
    idle: Option<bool>,
    wifi: Option<bool>,
    power: Option<bool>,
    screen: Option<bool>,
    plugins: Option<Vec<PerceptionPlugin>>,
}

impl SensorSettings {
    fn read(client: &cyberspine_ipc::windows::Client) -> Option<Self> {
        let live = client.overview_live()?;
        let plugins = live.plugins;
        let enabled = |id| {
            let state = plugins
                .as_ref()?
                .iter()
                .find(|plugin| plugin.id == id)?
                .state;
            match state {
                PluginState::InstalledEnabled => Some(true),
                PluginState::InstalledDisabled | PluginState::NotInstalled => Some(false),
                PluginState::UpgradeAvailable => None,
            }
        };
        let switches = live.sensor_switches;
        Some(Self {
            foreground: enabled("foreground-perception"),
            idle: switches.and_then(|switches| switches.idle),
            wifi: switches.and_then(|switches| switches.wifi),
            power: switches.and_then(|switches| switches.power),
            screen: enabled("window-perception"),
            plugins,
        })
    }
}

#[derive(Serialize)]
struct RecordingReply {
    version: u32,
    control: Option<ControlStatus>,
    sensors: Option<SensorSettings>,
    reply: Option<ControlReply>,
    notice: Option<&'static str>,
}

fn recording_reply(
    request: Option<RecordingCommand>,
    send: impl FnOnce(ControlRequest) -> Option<ControlReply>,
    read: impl FnOnce() -> Option<ControlStatus>,
) -> RecordingReply {
    let reply = request.map(|command| {
        send(ControlRequest {
            target: command.target,
            revision: command.revision,
        })
        .unwrap_or(ControlReply::Rejected(ControlRejectReason::Unavailable))
    });
    let control = read();
    RecordingReply {
        version: 1,
        control,
        sensors: None,
        reply,
        notice: match reply {
            Some(ControlReply::Rejected(ControlRejectReason::Stale)) => {
                Some("记录状态已变化，请查看后重试。")
            }
            Some(ControlReply::Rejected(ControlRejectReason::Policy)) => {
                Some("后台程序没有允许这项操作。")
            }
            Some(ControlReply::Rejected(ControlRejectReason::Unavailable)) => {
                Some("没有收到操作确认，请查看当前记录状态。")
            }
            _ => None,
        },
    }
}

/// Read recording control with `(null, 0)`, or send a UTF-8 JSON `{target, revision}`.
/// A write returns both the reply and a new status read, even on rejection.
/// See `settings_output` for the return values and output buffer requirements.
///
/// # Safety
/// A non-null input must be readable for `length` bytes and remain unchanged
/// during the call. The output must be writable for `capacity` bytes and have
/// exclusive access during the call. The buffers must not overlap.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn cyberspine_control_v1(
    input: *const u8,
    length: u32,
    output: *mut u8,
    capacity: u32,
) -> i32 {
    // SAFETY: the caller supplies the output buffer, validated before the closure runs.
    unsafe {
        settings_output(output, capacity, || {
            let request = match (input.is_null(), length) {
                (true, 0) => None,
                (false, 1..=MAX_REQUEST) => {
                    // SAFETY: the caller supplies the input buffer with the declared length.
                    let bytes = std::slice::from_raw_parts(input, length as usize);
                    Some(serde_json::from_slice(bytes).map_err(|_| -1)?)
                }
                _ => return Err(-1),
            };
            let image = resident_image().map_err(|_| -2)?;
            let client =
                ui_client(image).map(|client| client.with_frame_timeout(Duration::from_secs(1)));
            let mut reply = recording_reply(
                request,
                |request| client.as_ref()?.set_control_target(request),
                || client.as_ref()?.control_status(),
            );
            if reply.control.is_some() {
                reply.sensors = client.as_ref().and_then(SensorSettings::read);
            }
            Ok(reply)
        })
    }
}

#[derive(Serialize)]
struct AutostartReply {
    version: u32,
    state: &'static str,
    notice: Option<&'static str>,
    retry: Option<u32>,
    retry_notice: Option<&'static str>,
}

impl AutostartReply {
    fn new(observed: StartupState, retry: StartupState) -> Self {
        let (state, notice) = match observed {
            StartupState::Observed(StartupStatus::Enabled) => ("enabled", None),
            StartupState::Observed(StartupStatus::Disabled) => ("disabled", None),
            StartupState::Observed(StartupStatus::Mismatch) => ("mismatch", None),
            StartupState::Unavailable(reason) => ("unavailable", Some(reason)),
            StartupState::Retry(..) => {
                unreachable!("a read without prior state cannot return retry")
            }
        };
        let (retry, retry_notice) = match retry {
            StartupState::Retry(change, reason) => {
                let operation = match change {
                    StartupChange::Enable => 1,
                    StartupChange::Disable => 2,
                    StartupChange::Repair => 3,
                };
                (Some(operation), Some(reason))
            }
            _ => (None, None),
        };
        Self {
            version: 1,
            state,
            notice,
            retry,
            retry_notice,
        }
    }
}

// Keep failures within the UI process and scope them to the selected installation.
static AUTOSTART_RETRY: Mutex<Option<(PathBuf, StartupState)>> = Mutex::new(None);

fn autostart_reply(launcher: &Path, change: Option<StartupChange>) -> Result<AutostartReply, i32> {
    let mut retry = AUTOSTART_RETRY.lock().map_err(|_| -3)?;
    let (observed, previous) = match change {
        Some(change) => match sign_in_startup(launcher, None, Some(StartupClick::Change(change))) {
            failure @ StartupState::Retry(..) => {
                (sign_in_startup(launcher, None, None), Some(failure))
            }
            verified => (verified, None),
        },
        None => {
            let previous = retry.as_ref().filter(|(path, _)| path == launcher);
            (
                sign_in_startup(launcher, None, None),
                previous.map(|(_, state)| *state),
            )
        }
    };
    let next = observed.with_retry(previous);
    *retry = matches!(next, StartupState::Retry(..)).then(|| (launcher.to_owned(), next));
    Ok(AutostartReply::new(observed, next))
}

/// Read (0), enable (1), disable (2), or repair (3) login startup. Write
/// operations are for explicit user clicks. Reads never retry a write.
/// See `settings_output` for the return values and output buffer requirements.
///
/// # Safety
/// The output must be writable for `capacity` bytes and have exclusive access
/// during the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn cyberspine_autostart_v1(
    operation: u32,
    output: *mut u8,
    capacity: u32,
) -> i32 {
    // SAFETY: the caller supplies the output buffer.
    unsafe {
        settings_output(output, capacity, || {
            let change = match operation {
                0 => None,
                1 => Some(StartupChange::Enable),
                2 => Some(StartupChange::Disable),
                3 => Some(StartupChange::Repair),
                _ => return Err(-1),
            };
            let launcher = resident_image().map_err(|_| -2)?;
            autostart_reply(&launcher, change)
        })
    }
}

/// Return a UTF-8 byte count without a NUL terminator. Errors leave the output
/// untouched: -1 invalid input or capacity, -2 missing/invalid local configuration,
/// -3 internal failure. Capacity must be between MIN_OUTPUT and MAX_OUTPUT.
pub(super) unsafe fn settings_output<T: Serialize>(
    output: *mut u8,
    capacity: u32,
    reply: impl FnOnce() -> Result<T, i32> + std::panic::UnwindSafe,
) -> i32 {
    if output.is_null() || !(MIN_OUTPUT..=MAX_OUTPUT).contains(&capacity) {
        return -1;
    }
    std::panic::catch_unwind(|| {
        let reply = match reply() {
            Ok(reply) => reply,
            Err(code) => return code,
        };
        let Ok(bytes) = serde_json::to_vec(&reply) else {
            return -3;
        };
        if bytes.len() > capacity as usize {
            return -3;
        }
        // SAFETY: the caller guarantees capacity and exclusive access.
        unsafe { std::ptr::copy_nonoverlapping(bytes.as_ptr(), output, bytes.len()) };
        bytes.len() as i32
    })
    .unwrap_or(-3)
}

#[derive(Serialize)]
struct SuggestionReply {
    version: u32,
    status: Option<cyberspine_ipc::SuggestionStatus>,
}

/// Read or change workspace suggestions using a bounded UTF-8 JSON command.
/// The output follows the contract of `settings_output`.
///
/// # Safety
/// The caller supplies readable input and writable output buffers of the
/// declared lengths. The buffers must remain valid and must not overlap.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn cyberspine_workspace_suggestions_v1(
    input: *const u8,
    length: u32,
    output: *mut u8,
    capacity: u32,
) -> i32 {
    unsafe {
        settings_output(output, capacity, || {
            if input.is_null() || !(1..=MAX_REQUEST).contains(&length) {
                return Err(-1);
            }
            let bytes = std::slice::from_raw_parts(input, length as usize);
            let command = serde_json::from_slice(bytes).map_err(|_| -1)?;
            let image = resident_image().map_err(|_| -2)?;
            let status = ui_client(image).and_then(|client| {
                client
                    .with_frame_timeout(Duration::from_secs(1))
                    .workspace_suggestions(command)
            });
            Ok(SuggestionReply { version: 1, status })
        })
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use cyberspine_ipc::ControlState;

    use super::*;

    #[test]
    fn control_sends_the_displayed_revision_and_reads_after_every_result() {
        let revision = ControlRevision::new_instance().unwrap();
        let request_json = serde_json::json!({ "target": "pause_full", "revision": revision });
        let status = ControlStatus {
            revision: revision.next(),
            state: ControlState::Running,
            heartbeat: Default::default(),
        };
        for (response, message) in [
            (Some(ControlReply::Waiting), None),
            (Some(ControlReply::Completed), None),
            (
                Some(ControlReply::Rejected(ControlRejectReason::Stale)),
                Some("记录状态已变化，请查看后重试。"),
            ),
            (
                Some(ControlReply::Rejected(ControlRejectReason::Policy)),
                Some("后台程序没有允许这项操作。"),
            ),
            (
                Some(ControlReply::Rejected(ControlRejectReason::Unavailable)),
                Some("没有收到操作确认，请查看当前记录状态。"),
            ),
            (None, Some("没有收到操作确认，请查看当前记录状态。")),
        ] {
            let sent = Cell::new(false);
            let reply = recording_reply(
                Some(serde_json::from_value(request_json.clone()).unwrap()),
                |request| {
                    assert_eq!(request.revision, revision);
                    assert_eq!(request.target, ControlTarget::PauseFull);
                    sent.set(true);
                    response
                },
                || {
                    assert!(sent.get());
                    Some(status)
                },
            );
            assert_eq!(reply.control, Some(status));
            assert_eq!(reply.notice, message);
        }
        let reply = recording_reply(None, |_| panic!("read sent a write"), || None);
        assert!(reply.control.is_none() && reply.reply.is_none() && reply.notice.is_none());
    }

    #[test]
    fn settings_reject_invalid_input_and_short_output_before_running_an_operation() {
        let mut output = [42; MIN_OUTPUT as usize];
        let invalid = br#"{"target":"pause_full"}"#;
        // SAFETY: the test passes valid, disjoint buffers for all declared sizes.
        unsafe {
            assert_eq!(
                cyberspine_control_v1(
                    invalid.as_ptr(),
                    invalid.len() as u32,
                    output.as_mut_ptr(),
                    MIN_OUTPUT
                ),
                -1
            );
            assert_eq!(
                cyberspine_control_v1(std::ptr::null(), 1, output.as_mut_ptr(), MIN_OUTPUT),
                -1
            );
            let invalid_suggestion = br#"{"enable":{"generation":0}}"#;
            assert_eq!(
                cyberspine_workspace_suggestions_v1(
                    invalid_suggestion.as_ptr(),
                    invalid_suggestion.len() as u32,
                    output.as_mut_ptr(),
                    MIN_OUTPUT,
                ),
                -1
            );
            assert_eq!(
                cyberspine_autostart_v1(4, output.as_mut_ptr(), MIN_OUTPUT),
                -1
            );
            assert_eq!(
                settings_output::<AutostartReply>(output.as_mut_ptr(), MIN_OUTPUT - 1, || panic!(
                    "operation ran"
                )),
                -1
            );
        }
        assert_eq!(output, [42; MIN_OUTPUT as usize]);
    }

    #[test]
    fn autostart_reply_reports_actual_state_alongside_retry_until_verified() {
        let failure = StartupState::Retry(StartupChange::Enable, "注册表写入失败");
        let disabled = StartupState::Observed(StartupStatus::Disabled);
        let failed = AutostartReply::new(disabled, disabled.with_retry(Some(failure)));
        assert_eq!(failed.state, "disabled");
        assert_eq!(failed.retry, Some(1));
        assert_eq!(failed.retry_notice, Some("注册表写入失败"));

        let enabled = StartupState::Observed(StartupStatus::Enabled);
        let verified = AutostartReply::new(enabled, enabled.with_retry(Some(failure)));
        assert_eq!(verified.state, "enabled");
        assert_eq!(verified.retry, None);
        assert_eq!(verified.retry_notice, None);
    }
}
