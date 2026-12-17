//! WinUI adapter. Transport framing, discovery and authentication stay in IPC.
#![cfg(windows)]

mod deepseek_key;
mod diagnostics;
mod dialogue;
mod judgement;
mod overview;
mod overview_reads;
mod plugins;
mod review;
mod settings;
mod workspace_registrations;

mod daily_summary;

use std::fs::File;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::time::Duration;

use cyberspine_ipc::today::{
    ActivityChangeKind, ActivitySegment, AppTotal, TodayActivity,
    history::{HistoryQuery, HistoryReply, HistorySegment},
};
use cyberspine_ipc::windows::{
    Client, read_ui_token, resident_image_verifier, ui_publication_in_use,
};
use cyberspine_ipc::{PendingReviewItem, Role};
use cyberspine_ui::situation::SituationView;
use judgement::Judgement;
use overview::{Live, OverviewCards};
use review::Receipt;
use serde::Serialize;

const MAX_OUTPUT: u32 = 64 * 1024;
const MAX_CONFIG: u64 = 32 * 1024;

#[derive(Serialize)]
struct Snapshot {
    version: u32,
    connected: bool,
    live: Option<Live>,
    #[serde(rename = "history")]
    activity_preview: Option<ActivityPreview>,
    judgements: Option<Vec<Judgement>>,
    rules: Vec<Rule>,
    rules_readable: bool,
    reviews: Option<Vec<PendingReviewItem>>,
    receipts: Option<Vec<Receipt>>,
    overview_cards: Option<OverviewCards>,
}

#[derive(Serialize)]
struct ActivityPreview {
    total_ms: Option<u64>,
    apps: Vec<AppTotal>,
    more_apps: bool,
    recent: Vec<ActivitySegment>,
    #[serde(skip_serializing_if = "Option::is_none")]
    recent_timeline: Option<Vec<HistorySegment>>,
    locked_ms: Option<u64>,
    unassigned_ms: Option<u64>,
    recent_unassigned: Vec<ActivitySegment>,
}

impl From<TodayActivity> for ActivityPreview {
    fn from(today: TodayActivity) -> Self {
        Self {
            total_ms: today.focus.map(|focus| focus.total_ms),
            apps: today.apps,
            more_apps: today.more_apps,
            recent: today.recent,
            recent_timeline: None,
            locked_ms: None,
            unassigned_ms: None,
            recent_unassigned: Vec::new(),
        }
    }
}

#[derive(Serialize)]
struct Rule {
    at_ms: i64,
    assessment: &'static str,
}

fn parse_resident_image(text: &str) -> io::Result<PathBuf> {
    let path = Path::new(text.trim_end_matches(['\r', '\n']));
    // A local drive path is required. Keep its exact spelling for the pipe verifier.
    use std::path::{Component, Prefix};
    let local = matches!(
        path.components().next(),
        Some(Component::Prefix(prefix)) if matches!(prefix.kind(), Prefix::Disk(_))
    );
    if !local
        || !path.is_absolute()
        || path.file_name().and_then(|name| name.to_str()) != Some("CyberSpineResident.exe")
    {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    Ok(path.into())
}

fn resident_image() -> io::Result<PathBuf> {
    let window = std::env::current_exe()?;
    let file = match File::open(window.with_file_name("resident-image.txt")) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return sibling_resident(window),
        Err(error) => return Err(error),
    };
    let mut path = String::new();
    file.take(MAX_CONFIG + 1).read_to_string(&mut path)?;
    if path.len() as u64 > MAX_CONFIG {
        return Err(io::ErrorKind::InvalidData.into());
    }
    parse_resident_image(&path)
}

fn sibling_resident(window: PathBuf) -> io::Result<PathBuf> {
    let image = window.with_file_name("CyberSpineResident.exe");
    parse_resident_image(image.to_str().ok_or(io::ErrorKind::InvalidInput)?)
}

fn ui_client(image: PathBuf) -> Option<Client> {
    let sibling = sibling_resident(std::env::current_exe().ok()?)
        .ok()
        .filter(|sibling| sibling != &image)
        .and_then(|sibling| resident_image_verifier(sibling).ok());
    let verify = resident_image_verifier(image).ok()?;
    // Rediscover the current UI token on each request, including after a restart.
    let token = read_ui_token().ok()?;
    Some(Client::open_pipe(Role::Ui, token, move |pipe: &File| {
        verify(pipe).or_else(|error| sibling.as_ref().map_or(Err(error), |verify| verify(pipe)))
    }))
}

/// Startup status: 0 = no ready reply/owner, 1 = ready, 2 = owner seen,
/// -1 = discovery error, -2 = invalid install path or image configuration,
/// -4 = tray confirmed a resident launch failure.
/// Pass check_owner=0 to wait for readiness without opening the ownership lock.
#[unsafe(no_mangle)]
pub extern "C" fn cyberspine_startup_status_v1(check_owner: u32) -> i32 {
    std::panic::catch_unwind(|| {
        let Ok(image) = resident_image() else {
            return -2;
        };
        if ui_client(image)
            .is_some_and(|client| client.with_frame_timeout(Duration::from_secs(1)).probe())
        {
            return 1;
        }
        if cyberspine_tray::resident_launch_failed() {
            return -4;
        }
        if check_owner == 0 {
            return 0;
        }
        match ui_publication_in_use() {
            Ok(false) => 0,
            Ok(true) => 2,
            Err(_) => -1,
        }
    })
    .unwrap_or(-1)
}

impl Snapshot {
    fn disconnected(version: u32) -> Self {
        Self {
            version,
            connected: false,
            live: None,
            activity_preview: None,
            judgements: None,
            rules: Vec::new(),
            rules_readable: false,
            reviews: None,
            receipts: None,
            overview_cards: None,
        }
    }
}

fn read_snapshot(image: PathBuf, version: u32) -> Snapshot {
    let mut snapshot = Snapshot::disconnected(version);
    let Some(client) = ui_client(image) else {
        return snapshot;
    };
    let client = client.with_frame_timeout(Duration::from_secs(1));
    if let Some(overview) = client.overview_activity() {
        snapshot.connected = true;
        snapshot.rules_readable = true;
        snapshot.live = Some(Live::from_activity(
            &overview,
            version == overview_reads::SENSOR_SNAPSHOT_VERSION,
        ));
        snapshot.activity_preview = overview.distribution.map(|distribution| ActivityPreview {
            locked_ms: Some(distribution.locked_ms),
            unassigned_ms: Some(distribution.unassigned_ms),
            recent_unassigned: distribution.recent_unassigned,
            ..ActivityPreview::from(distribution.activity)
        });
        snapshot.rules = overview
            .changes
            .into_iter()
            .filter_map(|change| {
                let ActivityChangeKind::RuleJudgement { status } = change.kind else {
                    return None;
                };
                Some(Rule {
                    at_ms: change.at_ms,
                    assessment: SituationView::Current(status).sentence(),
                })
            })
            .collect();
    } else {
        // An unavailable distribution is not an empty day.
        snapshot.activity_preview = client.today_activity().map(ActivityPreview::from);
    }
    if let Some(preview) = &mut snapshot.activity_preview
        && let Some(HistoryReply::Page { mut segments, .. }) =
            client.activity_history(HistoryQuery::Recent)
    {
        segments.reverse();
        preview.recent_timeline = Some(segments);
    }
    snapshot.judgements = client.recent_judgements().map(|rounds| {
        rounds
            .into_iter()
            .map(|round| Judgement::from_round(round, version))
            .collect()
    });
    snapshot.reviews = client.detailed_pending_reviews();
    snapshot.receipts = client
        .recent_action_receipts()
        .map(|items| items.into_iter().map(Receipt::from).collect());
    snapshot.overview_cards = client.ui_resident_status().map(OverviewCards::from);
    if version == overview_reads::SENSOR_SNAPSHOT_VERSION
        && let Some(live) = client.overview_live()
    {
        snapshot.connected = true;
        snapshot.live = Some(Live::from_activity(&live, true));
    }
    snapshot.connected = snapshot.connected
        || snapshot.activity_preview.is_some()
        || snapshot.judgements.is_some()
        || snapshot.reviews.is_some()
        || snapshot.receipts.is_some()
        || snapshot.overview_cards.is_some()
        || client.probe();
    snapshot
}

/// Reads the retained application-switch judgements. Return codes match cyberspine_read_v1.
///
/// # Safety
/// Supply a writable, exclusive output buffer of at least capacity bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn cyberspine_judgement_history_v1(output: *mut u8, capacity: u32) -> i32 {
    unsafe {
        write_json(output, capacity, |image| {
            let Some(client) = ui_client(image) else {
                return judgement::History::Disconnected;
            };
            let client = client.with_frame_timeout(Duration::from_secs(1));
            match client.judgement_history() {
                Some(rounds) => judgement::History::available(rounds),
                None if client.probe() => judgement::History::Unavailable,
                None => judgement::History::Disconnected,
            }
        })
    }
}

/// Writes one versioned UTF-8 JSON document to a caller-owned buffer.
/// Positive return values are the exact byte count, without a NUL terminator.
/// -1: invalid argument or insufficient space; -2: local configuration unavailable;
/// -3: serialization failure or caught Rust panic. The buffer is untouched on failure.
///
/// # Safety
/// The caller must supply a writable buffer of at least capacity bytes, with
/// exclusive access until this call returns.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn cyberspine_read_v1(output: *mut u8, capacity: u32) -> i32 {
    // SAFETY: same output buffer contract as write_json.
    unsafe { write_json(output, capacity, |image| read_snapshot(image, 1)) }
}

/// Reads one on-demand daily summary into a caller-owned buffer.
/// See `cyberspine_read_v1` for return codes and the buffer contract.
///
/// # Safety
/// The caller must supply a writable buffer of at least capacity bytes, with
/// exclusive access until this call returns.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn cyberspine_daily_summary_v1(output: *mut u8, capacity: u32) -> i32 {
    // SAFETY: same output buffer contract as write_json.
    unsafe {
        write_json(output, capacity, |image| {
            let summary = ui_client(image).and_then(|client| {
                client
                    .with_frame_timeout(Duration::from_secs(1))
                    .daily_activity_summary()
            });
            daily_summary::Reply::new(summary, capacity as usize)
        })
    }
}

/// Reads one complete daily summary with the resident's daily-summary size bound.
/// See `cyberspine_read_v1` for return codes and the buffer contract.
///
/// # Safety
/// The caller must supply a writable buffer of at least capacity bytes, with
/// exclusive access until this call returns.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn cyberspine_daily_summary_v2(output: *mut u8, capacity: u32) -> i32 {
    // SAFETY: same output buffer contract as write_json_bounded.
    unsafe {
        write_json_bounded(
            output,
            capacity,
            cyberspine_ipc::today::summary::MAX_REPLY as u32,
            || {
                let image = resident_image().map_err(|_| -2)?;
                let summary = ui_client(image).and_then(|client| {
                    client
                        .with_frame_timeout(Duration::from_secs(1))
                        .daily_activity_summary()
                });
                Ok(daily_summary::CompleteReply::new(summary))
            },
        )
    }
}

unsafe fn write_json<T: Serialize>(
    output: *mut u8,
    capacity: u32,
    build: impl FnOnce(PathBuf) -> T + std::panic::UnwindSafe,
) -> i32 {
    // SAFETY: the caller supplies the same exclusive output buffer.
    unsafe {
        write_json_bounded(output, capacity, MAX_OUTPUT, || {
            Ok(build(resident_image().map_err(|_| -2)?))
        })
    }
}

unsafe fn write_json_bounded<T: Serialize>(
    output: *mut u8,
    capacity: u32,
    max_capacity: u32,
    build: impl FnOnce() -> Result<T, i32> + std::panic::UnwindSafe,
) -> i32 {
    if output.is_null() || capacity == 0 || capacity > max_capacity {
        return -1;
    }
    std::panic::catch_unwind(|| {
        let value = match build() {
            Ok(value) => value,
            Err(code) => return code,
        };
        let Ok(bytes) = serde_json::to_vec(&value) else {
            return -3;
        };
        if bytes.len() > capacity as usize {
            return -1;
        }
        // SAFETY: the caller guarantees capacity and exclusive access, the source is owned here.
        unsafe { std::ptr::copy_nonoverlapping(bytes.as_ptr(), output, bytes.len()) };
        bytes.len() as i32
    })
    .unwrap_or(-3)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn packaged_resident_uses_the_windows_executable_directory() {
        assert_eq!(
            sibling_resident(PathBuf::from(r"C:\Test App\CyberSpine.exe")).unwrap(),
            PathBuf::from(r"C:\Test App\CyberSpineResident.exe")
        );
        assert!(sibling_resident(PathBuf::from(r"\\host\share\CyberSpine.exe")).is_err());
    }

    #[test]
    fn local_configuration_requires_an_absolute_drive_path_and_resident_name() {
        assert_eq!(
            parse_resident_image("C:\\Test App\\CyberSpineResident.exe\r\n").unwrap(),
            PathBuf::from("C:\\Test App\\CyberSpineResident.exe")
        );
        for path in [
            "CyberSpineResident.exe",
            "C:CyberSpineResident.exe",
            "C:\\test\\other.exe",
            "C:\\test\\CyberSpine.exe",
            "\\\\host\\share\\CyberSpineResident.exe",
            "C:\\test\\CyberSpineResident.exe\nextra",
        ] {
            assert!(parse_resident_image(path).is_err(), "{path}");
        }
    }

    #[test]
    fn invalid_ffi_arguments_leave_the_buffer_untouched() {
        let mut byte = 42;
        unsafe {
            assert_eq!(cyberspine_read_v1(&mut byte, MAX_OUTPUT + 1), -1);
            assert_eq!(cyberspine_read_v1(&mut byte, 0), -1);
            assert_eq!(cyberspine_read_v1(std::ptr::null_mut(), 1), -1);
        }
        assert_eq!(byte, 42);
    }
}
