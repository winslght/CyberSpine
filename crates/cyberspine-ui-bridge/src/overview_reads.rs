//! Read-only WinUI projections of the resident's activity and overview.

use super::{read_snapshot, resident_image, ui_client, write_json, write_json_bounded};
use cyberspine_ipc::today::history::{HistoryQuery, HistoryReply};
use cyberspine_ipc::windows::Client;
use serde::Serialize;
use std::time::Duration;

const MAX_QUERY: u32 = 1024;
pub(super) const SENSOR_SNAPSHOT_VERSION: u32 = 3;

fn client() -> Result<Option<Client>, i32> {
    let image = resident_image().map_err(|_| -2)?;
    Ok(ui_client(image).map(|client| client.with_frame_timeout(Duration::from_secs(1))))
}

#[derive(Serialize)]
#[serde(untagged)]
enum HistoryRead {
    Available(HistoryReply),
    Disconnected { status: &'static str },
}

/// Overview snapshot with judgement IDs. Return codes match cyberspine_read_v1.
///
/// # Safety
/// Supply a writable, exclusive output buffer of at least capacity bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn cyberspine_read_v2(output: *mut u8, capacity: u32) -> i32 {
    unsafe { write_json(output, capacity, |image| read_snapshot(image, 2)) }
}

/// Overview snapshot with fresh sensor status. Return codes match cyberspine_read_v1.
///
/// # Safety
/// Supply a writable, exclusive output buffer of at least capacity bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn cyberspine_read_v3(output: *mut u8, capacity: u32) -> i32 {
    unsafe {
        write_json(output, capacity, |image| {
            read_snapshot(image, SENSOR_SNAPSHOT_VERSION)
        })
    }
}

/// Reads a history summary or page from a UTF-8 HistoryQuery document.
/// Return codes match cyberspine_read_v1. Malformed input returns -1.
///
/// # Safety
/// Supply a readable request buffer of request_len bytes and a separate
/// writable output buffer of capacity bytes, with no concurrent access.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn cyberspine_history_v1(
    request: *const u8,
    request_len: u32,
    output: *mut u8,
    capacity: u32,
) -> i32 {
    if request.is_null() || request_len == 0 || request_len > MAX_QUERY {
        return -1;
    }
    unsafe {
        write_json_bounded(
            output,
            capacity,
            cyberspine_ipc::today::history::MAX_PAGE_REPLY as u32,
            || {
                let input = std::slice::from_raw_parts(request, request_len as usize);
                let query: HistoryQuery = serde_json::from_slice(input).map_err(|_| -1)?;
                if !query.valid() {
                    return Err(-1);
                }
                let disconnected = HistoryRead::Disconnected {
                    status: "disconnected",
                };
                let Some(client) = client()? else {
                    return Ok(disconnected);
                };
                Ok(match client.activity_history(query) {
                    Some(reply) => HistoryRead::Available(reply),
                    None if client.probe() => HistoryRead::Available(HistoryReply::Unavailable {}),
                    None => disconnected,
                })
            },
        )
    }
}

#[cfg(test)]
mod tests;
