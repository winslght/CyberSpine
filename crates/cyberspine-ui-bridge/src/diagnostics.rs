//! WinUI diagnostics and access to the log directory.

use cyberspine_ipc::ResidentBuild;
#[cfg(windows)]
use cyberspine_tray::{open_log_directory, open_resident_log};
use cyberspine_ui::runtime_log::{Filter, RuntimeLog};
use serde::Serialize;

const MAX_LOG_OUTPUT: u32 = 256 * 1024;
const MAX_RAW_LINE_JSON: usize = 16 * 1024;
// Leave space for the JSON envelope and the longest empty-state message.
const MAX_RAW_LINES_JSON: usize = MAX_LOG_OUTPUT as usize - 1024;
const MAX_ABOUT_OUTPUT: u32 = 1024;

#[derive(Serialize)]
struct LogPage<'a> {
    version: u32,
    lines: Vec<&'a str>,
    limited: bool,
    empty_message: Option<&'static str>,
}

fn present(log: &RuntimeLog, filter: Filter) -> LogPage<'static> {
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

fn present_raw(log: &RuntimeLog, filter: Filter) -> LogPage<'_> {
    let mut lines = Vec::new();
    let mut remaining = MAX_RAW_LINES_JSON;
    let mut limited = log.limited();
    for line in log.lines(filter).filter(|line| !line.trim().is_empty()) {
        if line.len() > MAX_RAW_LINE_JSON {
            limited = true;
            continue;
        }
        // Count escaped bytes, plus space for a separator, before adding a whole line.
        let encoded = serde_json::to_vec(line).expect("strings always serialize to JSON");
        if encoded.len() > MAX_RAW_LINE_JSON {
            limited = true;
            continue;
        }
        if encoded.len() + 1 > remaining {
            limited = true;
            break;
        }
        remaining -= encoded.len() + 1;
        lines.push(line);
    }

    let empty_message = if lines.is_empty() {
        match log {
            RuntimeLog::Missing => Some("找不到后台日志文件，可能还没生成或已被移走。"),
            RuntimeLog::Unavailable => Some("后台日志打不开或读不完整，请刷新重试。"),
            _ => log.empty_message(filter).or(Some(if limited {
                "这次没有能显示的日志行。"
            } else {
                "后台日志还没有可显示的内容。"
            })),
        }
    } else {
        None
    };
    LogPage {
        version: 1,
        lines,
        limited,
        empty_message,
    }
}

fn log_filter(id: u32) -> Option<Filter> {
    Some(match id {
        0 => Filter::All,
        1 => Filter::Seen,
        2 => Filter::Judgement,
        3 => Filter::Execution,
        4 => Filter::Error,
        _ => return None,
    })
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
    let Some(filter) = log_filter(filter) else {
        return -1;
    };
    // SAFETY: forwards this export's buffer contract.
    unsafe {
        write_json(output, capacity, MAX_LOG_OUTPUT, || {
            serde_json::to_vec(&present(&RuntimeLog::read(open_resident_log), filter))
        })
    }
}

/// Reads the latest unredacted lines of the fixed local resident log for on-device display.
/// Uses the same filter IDs and return contract as the summary export.
///
/// # Safety
/// The caller must supply at least capacity writable bytes exclusively for this call.
#[cfg(windows)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn cyberspine_read_raw_log_v1(
    filter: u32,
    output: *mut u8,
    capacity: u32,
) -> i32 {
    // SAFETY: forwards this export's buffer contract.
    unsafe {
        write_raw_log(filter, output, capacity, || {
            RuntimeLog::read(open_resident_log)
        })
    }
}

unsafe fn write_raw_log(
    filter: u32,
    output: *mut u8,
    capacity: u32,
    read: impl FnOnce() -> RuntimeLog + std::panic::UnwindSafe,
) -> i32 {
    let Some(filter) = log_filter(filter) else {
        return -1;
    };
    // SAFETY: forwards the caller's buffer contract.
    unsafe {
        write_json(output, capacity, MAX_LOG_OUTPUT, || {
            serde_json::to_vec(&present_raw(&read(), filter))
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
            serde_json::to_vec(&AboutPage {
                version: 1,
                bridge_version: env!("CARGO_PKG_VERSION"),
                connected: build.is_some(),
                resident_version: build.and_then(|build| build.resident_version),
            })
        })
    }
}

unsafe fn write_json(
    output: *mut u8,
    capacity: u32,
    limit: u32,
    encode: impl FnOnce() -> serde_json::Result<Vec<u8>> + std::panic::UnwindSafe,
) -> i32 {
    if output.is_null() || capacity == 0 || capacity > limit {
        return -1;
    }
    std::panic::catch_unwind(|| {
        let Ok(bytes) = encode() else {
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
    fn raw_log_wire_preserves_details_and_reuses_all_five_filters() {
        let lines = [
            "Desktop facts admitted: 2",
            "本地判断：example.exe 先连续在前台 47 分钟。",
            "action=action_failed path=C:\\test\\example",
            "unknown diagnostic with \"quotes\"\tand spaces  ",
        ];
        let input = lines.join("\r\n");
        for (filter, expected) in [
            (0, vec![lines[3], lines[2], lines[1], lines[0]]),
            (1, vec![lines[0]]),
            (2, vec![lines[1]]),
            (3, vec![lines[2]]),
            (4, vec![lines[2]]),
        ] {
            let mut output = vec![0; MAX_LOG_OUTPUT as usize];
            // SAFETY: output has the advertised capacity.
            let len = unsafe {
                write_raw_log(filter, output.as_mut_ptr(), MAX_LOG_OUTPUT, || {
                    RuntimeLog::read(|| Ok(Cursor::new(&input)))
                })
            };
            assert!(len > 0);
            let result: serde_json::Value =
                serde_json::from_slice(&output[..len as usize]).unwrap();
            assert_eq!(
                result,
                serde_json::json!({
                    "version": 1, "lines": expected, "limited": false, "empty_message": null
                })
            );
        }
    }

    #[test]
    fn raw_log_distinguishes_empty_missing_unreadable_and_no_match() {
        let failed = |kind: io::ErrorKind| RuntimeLog::read(|| Err::<Cursor<&str>, _>(kind.into()));
        for (log, filter, message) in [
            (
                failed(io::ErrorKind::NotFound),
                Filter::All,
                "找不到后台日志文件，可能还没生成或已被移走。",
            ),
            (
                failed(io::ErrorKind::PermissionDenied),
                Filter::All,
                "后台日志打不开或读不完整，请刷新重试。",
            ),
            (
                RuntimeLog::read(|| Ok(Cursor::new([0xff]))),
                Filter::All,
                "后台日志打不开或读不完整，请刷新重试。",
            ),
            (
                RuntimeLog::read(|| Ok(Cursor::new(""))),
                Filter::All,
                "后台日志还没有记录。",
            ),
            (
                RuntimeLog::read(|| Ok(Cursor::new(" \r\n\t\n"))),
                Filter::All,
                "后台日志还没有可显示的内容。",
            ),
            (
                RuntimeLog::read(|| Ok(Cursor::new("unknown"))),
                Filter::Error,
                "最近读到的日志里没有这类记录。",
            ),
        ] {
            let page = present_raw(&log, filter);
            assert!(page.lines.is_empty());
            assert!(!page.limited);
            assert_eq!(page.empty_message, Some(message));
        }
    }

    #[test]
    fn raw_log_reports_tail_and_wire_limits_and_keeps_whole_lines() {
        let tail = (0..501).map(|n| format!("line {n}\n")).collect::<String>();
        let log = RuntimeLog::read(|| Ok(Cursor::new(tail)));
        let page = present_raw(&log, Filter::All);
        assert!(page.limited);
        assert_eq!(page.lines.len(), 500);
        assert_eq!(page.lines[0], "line 500");
        assert_eq!(page.lines[499], "line 1");

        let long = "\u{0001}".repeat(3000);
        let input = format!("older\n{long}\nnewer\n");
        let log = RuntimeLog::read(|| Ok(Cursor::new(input)));
        let page = present_raw(&log, Filter::All);
        assert!(page.limited);
        assert_eq!(page.lines, ["newer", "older"]);
        let log = RuntimeLog::read(|| Ok(Cursor::new(long)));
        let page = present_raw(&log, Filter::All);
        assert!(page.limited && page.lines.is_empty() && page.empty_message.is_some());

        let lines: Vec<_> = (0..40)
            .map(|n| format!("{n} {}", "\u{0001}".repeat(2000)))
            .collect();
        let log = RuntimeLog::read(|| Ok(Cursor::new(lines.join("\n"))));
        assert!(!log.limited());
        let page = present_raw(&log, Filter::All);
        assert!(page.limited);
        assert!(!page.lines.is_empty() && page.lines.len() < lines.len());
        assert!(
            page.lines.iter().copied().eq(lines
                .iter()
                .rev()
                .take(page.lines.len())
                .map(String::as_str))
        );
        assert!(serde_json::to_vec(&page).unwrap().len() <= MAX_LOG_OUTPUT as usize);
    }

    #[test]
    fn raw_log_preserves_output_on_invalid_filter_and_short_buffer() {
        let mut output = [42];
        // SAFETY: output has the advertised capacity.
        unsafe {
            assert_eq!(
                write_raw_log(5, output.as_mut_ptr(), 1, || panic!(
                    "invalid filter read the file"
                )),
                -1
            );
            assert_eq!(
                write_raw_log(0, output.as_mut_ptr(), 1, || RuntimeLog::Missing),
                -1
            );
        }
        assert_eq!(output, [42]);
    }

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
