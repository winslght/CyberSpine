use super::{resident_image, settings::settings_output, ui_client};
use cyberspine_ipc::plugins::{Command, Failure, MAX_REPLY, Reply};
use serde::Serialize;
use std::time::Duration;

#[derive(Serialize)]
struct Response {
    version: u32,
    connected: bool,
    #[serde(flatten)]
    reply: Reply,
    notice: Option<&'static str>,
}

/// Read the local catalog and installed state.
///
/// # Safety
/// The caller must provide an exclusive writable output buffer of the stated size.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn cyberspine_plugin_list_v1(output: *mut u8, capacity: u32) -> i32 {
    unsafe { cyberspine_plugins_v1(std::ptr::null(), 0, output, capacity) }
}

/// Apply an explicit user operation with UTF-8 JSON `{id, operation}`.
///
/// # Safety
/// The caller supplies readable input and exclusive writable output buffers.
/// The buffers must remain valid and disjoint for the duration of the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn cyberspine_plugin_change_v1(
    input: *const u8,
    length: u32,
    output: *mut u8,
    capacity: u32,
) -> i32 {
    if input.is_null() || length == 0 {
        return -1;
    }
    unsafe { cyberspine_plugins_v1(input, length, output, capacity) }
}

/// List with (null, 0), or apply an operation. Positive results are byte counts.
/// See plugin-spec.md for the JSON contract.
///
/// # Safety
/// The supplied buffers must be valid for their sizes and must not overlap.
/// The caller must have exclusive access to the output.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn cyberspine_plugins_v1(
    input: *const u8,
    length: u32,
    output: *mut u8,
    capacity: u32,
) -> i32 {
    // Validate reply capacity before any mutating request.
    if capacity < MAX_REPLY as u32 {
        return -1;
    }
    unsafe {
        settings_output(output, capacity, || {
            let command: Option<Command> = match (input.is_null(), length) {
                (true, 0) => None,
                (false, 1..=512) => Some(
                    serde_json::from_slice(std::slice::from_raw_parts(input, length as usize))
                        .map_err(|_| -1)?,
                ),
                _ => return Err(-1),
            };
            let result = resident_image()
                .ok()
                .and_then(ui_client)
                .and_then(|client| {
                    client
                        .with_frame_timeout(Duration::from_secs(4))
                        .plugins(command)
                });
            let connected = result.is_some();
            let reply = result.unwrap_or_else(|| Reply::failed(Failure::Unavailable));
            Ok(Response {
                version: 1,
                connected,
                notice: reply.error.map(Failure::notice),
                reply,
            })
        })
    }
}
