use crate::write_json_bounded;
use cyberspine_agent::resident::workspace_registrations::{
    Error, MAX_BYTES, Registration, Registrations,
};
use cyberspine_ipc::windows::desktop_data_path;
use std::{fs, io, panic::catch_unwind, slice};

fn error_code(error: Error) -> i32 {
    match error {
        Error::Unreadable => -4,
        Error::InvalidFile => -5,
        Error::InvalidApp => -6,
        Error::InvalidPath => -7,
        Error::MissingDirectory => -8,
        Error::DirectoryUnavailable => -9,
        Error::WriteFailed => -10,
        Error::Busy => -11,
        Error::Full => -12,
    }
}

/// Reads the versioned registration file as UTF-8 JSON. Returns a positive byte
/// count, 0 if missing, -1 for invalid buffer arguments, -2 for unavailable
/// LocalAppData, -3 for panic/serialization failure, or a store error above.
/// # Safety
/// Output must be writable for capacity bytes and exclusively borrowed.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn cyberspine_read_workspace_registrations_v1(
    output: *mut u8,
    capacity: u32,
) -> i32 {
    // SAFETY: the caller provides the output buffer described above.
    unsafe {
        write_json_bounded(output, capacity, MAX_BYTES as u32, || {
            let root = desktop_data_path().map_err(|_| -2)?;
            Registrations::load(&root).map_err(error_code)?.ok_or(0)
        })
    }
}

/// Saves one UTF-8 JSON object with app and path fields. Returns 0 on success,
/// -1 for invalid input, -2 for unavailable LocalAppData, -3 for panic,
/// or a store error above.
/// # Safety
/// Input must be readable and unchanged for length bytes during this call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn cyberspine_save_workspace_registration_v1(
    input: *const u8,
    length: u32,
) -> i32 {
    if input.is_null() || length == 0 || length > MAX_BYTES as u32 {
        return -1;
    }
    catch_unwind(|| {
        // SAFETY: the caller supplies the immutable input for this call.
        let input = unsafe { slice::from_raw_parts(input, length as usize) };
        let entry: Registration = serde_json::from_slice(input).map_err(|_| -1)?;
        let root = desktop_data_path().map_err(|_| -2)?;
        match fs::create_dir(&root) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            Err(_) => return Err(error_code(Error::WriteFailed)),
        }
        Registrations::save(&root, entry).map_err(error_code)
    })
    .unwrap_or(Err(-3))
    .map_or_else(|code| code, |()| 0)
}
