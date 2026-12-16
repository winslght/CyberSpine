//! WinUI diagnostics and access to the log directory.

use cyberspine_ipc::ResidentBuild;
#[cfg(windows)]
use cyberspine_tray::{open_log_directory, open_resident_log};
use cyberspine_ui::runtime_log::{Filter, RuntimeLog};
use serde::Serialize;

const MAX_LOG_OUTPUT: u32 = 256 * 1024;
const MAX_ABOUT_OUTPUT: u32 = 1024;

#[derive(Serialize)]
struct LogPage {
    version: u32,
    lines: Vec<&'static str>,
    limited: bool,
    empty_message: Option<&'static str>,
}

fn present(log: &RuntimeLog, filter: Filter) -> LogPage {
    let lines: Vec<_> = log.display_lines(filter).collect();
    let empty_message = if lines.is_empty() {
        log.empty_message(filter)
            .or(Some("最近读到的这类记录没有可显示的内容。"))
    } else {
        None
    };
    LogPage {
        version: 1,
        lines,
        limited: log.limited(),
        empty_message,
    }
}

#[derive(Serialize)]
struct AboutPage {
    version: u32,
    bridge_version: &'static str,
    connected: bool,
    resident_version: Option<String>,
}

/// Reads the latest resident log summaries. IDs 0–4 select 全部、看到、判断、
/// 执行、错误. Returns the UTF-8 byte count, -1 on invalid arguments or a
/// short buffer, or -3 on encoding failure or panic. Errors leave the buffer untouched.
///
/// # Safety
/// The caller must supply at least capacity writable bytes exclusively for this call.
#[cfg(windows)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn cyberspine_read_log_v1(
    filter: u32,
    output: *mut u8,
    capacity: u32,
) -> i32 {
    let filter = match filter {
        0 => Filter::All,
        1 => Filter::Seen,
        2 => Filter::Judgement,
        3 => Filter::Execution,
        4 => Filter::Error,
        _ => return -1,
    };
    // SAFETY: forwards this export's buffer contract.
    unsafe {
        write_json(output, capacity, MAX_LOG_OUTPUT, || {
            present(&RuntimeLog::read(open_resident_log), filter)
        })
    }
}

/// Opens the fixed local log directory. Call from WinUI's STA thread.
/// Status: 0 = accepted by Windows, -1 = missing, -2 = access denied,
/// -3 = invalid location, -4 = other failure or panic.
#[cfg(windows)]
#[unsafe(no_mangle)]
pub extern "C" fn cyberspine_open_log_directory_v1() -> i32 {
    use std::io::ErrorKind;

    std::panic::catch_unwind(|| match open_log_directory() {
        Ok(()) => 0,
        Err(error) => match error.kind() {
            ErrorKind::NotFound => -1,
            ErrorKind::PermissionDenied => -2,
            ErrorKind::InvalidInput | ErrorKind::NotADirectory => -3,
            _ => -4,
        },
    })
    .unwrap_or(-4)
}

/// Reads the DLL build version and probes the running resident for its build version.
/// Uses the same return contract as the log export.
///
/// # Safety
/// The caller must supply at least capacity writable bytes exclusively for this call.
#[unsafe(no_mangle)]
#[cfg(windows)]
pub unsafe extern "C" fn cyberspine_read_about_v1(output: *mut u8, capacity: u32) -> i32 {
    let read = || {
        crate::ui_client(crate::resident_image().ok()?)?
            .with_frame_timeout(std::time::Duration::from_secs(1))
            .probe_version()
    };
    // SAFETY: forwards this export's buffer contract.
    unsafe { write_about(output, capacity, read) }
}

unsafe fn write_about(
    output: *mut u8,
    capacity: u32,
    read: impl FnOnce() -> Option<ResidentBuild> + std::panic::UnwindSafe,
) -> i32 {
    // SAFETY: forwards the caller's buffer contract.
    unsafe {
        write_json(output, capacity, MAX_ABOUT_OUTPUT, || {
            let build = read();
            AboutPage {
                version: 1,
                bridge_version: env!("CARGO_PKG_VERSION"),
                connected: build.is_some(),
                resident_version: build.and_then(|build| build.resident_version),
            }
        })
    }
}

unsafe fn write_json<T: Serialize>(
    output: *mut u8,
    capacity: u32,
    limit: u32,
    read: impl FnOnce() -> T + std::panic::UnwindSafe,
) -> i32 {
    if output.is_null() || capacity == 0 || capacity > limit {
        return -1;
    }
    std::panic::catch_unwind(|| {
        let Ok(bytes) = serde_json::to_vec(&read()) else {
            return -3;
        };
        if bytes.len() > capacity as usize {
            return -1;
        }
        // SAFETY: the caller guarantees capacity and exclusive access.
        unsafe { std::ptr::copy_nonoverlapping(bytes.as_ptr(), output, bytes.len()) };
        bytes.len() as i32
    })
    .unwrap_or(-3)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{self, Cursor};

    #[test]
    fn log_json_excludes_mixed_history_details() {
        let log = RuntimeLog::read(|| {
            Ok(Cursor::new(concat!(
                "本地判断：private.exe 先连续在前台 47 分钟，切去另一个应用 23 秒。\n",
                "未知内容 PRIVATE-TOKEN\n",
                "本地判断暂时无法核对活动记录。\n",
            )))
        });
        let page = serde_json::to_value(present(&log, Filter::All)).unwrap();
        assert_eq!(
            page["lines"],
            serde_json::json!([
                "本地判断暂时无法核对活动记录。",
                "记录了一次回到登记应用后的判断。"
            ])
        );
        assert_eq!(
            present(&log, Filter::Error).lines,
            ["本地判断暂时无法核对活动记录。"]
        );
    }

    #[test]
    fn about_reports_live_build_or_missing_version_and_preserves_short_buffer() {
        let mut short = [42];
        // SAFETY: the slices have the advertised capacities.
        assert_eq!(unsafe { write_about(short.as_mut_ptr(), 1, || None) }, -1);
        assert_eq!(short, [42]);
        for (build, connected, expected_version) in [
            (None, false, None),
            (
                Some(ResidentBuild {
                    resident_version: None,
                }),
                true,
                None,
            ),
            (
                Some(ResidentBuild {
                    resident_version: Some("0.0.1+7".into()),
                }),
                true,
                Some("0.0.1+7"),
            ),
        ] {
            let mut output = [0; MAX_ABOUT_OUTPUT as usize];
            // SAFETY: output has the advertised capacity.
            let len = unsafe { write_about(output.as_mut_ptr(), MAX_ABOUT_OUTPUT, || build) };
            let reply: serde_json::Value = serde_json::from_slice(&output[..len as usize]).unwrap();
            assert_eq!(
                reply,
                serde_json::json!({
                    "version": 1,
                    "bridge_version": env!("CARGO_PKG_VERSION"),
                    "connected": connected,
                    "resident_version": expected_version,
                })
            );
        }
    }

    #[test]
    fn log_distinguishes_missing_unreadable_and_hidden_and_fits_its_buffer() {
        let failed = |kind: io::ErrorKind| RuntimeLog::read(|| Err::<Cursor<&str>, _>(kind.into()));
        let missing = present(&failed(io::ErrorKind::NotFound), Filter::All);
        let unreadable = present(&failed(io::ErrorKind::PermissionDenied), Filter::All);
        let hidden = RuntimeLog::read(|| Ok(Cursor::new("old private data")));
        let hidden = present(&hidden, Filter::All);
        assert_eq!(missing.empty_message, Some("后台日志还未生成。"));
        assert_eq!(unreadable.empty_message, Some("读不到日志，请刷新重试。"));
        assert_eq!(
            hidden.empty_message,
            Some("最近读到的这类记录没有可显示的内容。")
        );

        let log = RuntimeLog::read(|| {
            Ok(Cursor::new(
                "已有一条待确认的打开建议，这次解锁没有再生成建议。\n".repeat(501),
            ))
        });
        let page = present(&log, Filter::Judgement);
        assert!(page.limited);
        assert_eq!(page.lines.len(), 500);
        assert!(serde_json::to_vec(&page).unwrap().len() <= MAX_LOG_OUTPUT as usize);
    }

    #[cfg(windows)]
    #[test]
    fn invalid_filter_preserves_the_output_buffer() {
        let mut output = [42];
        // SAFETY: the slice has the advertised capacity.
        assert_eq!(
            unsafe { cyberspine_read_log_v1(5, output.as_mut_ptr(), 1) },
            -1
        );
        assert_eq!(output, [42]);
    }
}
