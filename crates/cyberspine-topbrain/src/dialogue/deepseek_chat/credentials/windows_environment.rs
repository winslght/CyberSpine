use super::{KeyStatus, Secret};
use cyberspine_secrets::MAX_SECRET_BYTES;
use std::{mem::size_of_val, ptr};
use windows_sys::{
    Win32::{
        Foundation::{
            ERROR_FILE_NOT_FOUND, ERROR_MORE_DATA, ERROR_PATH_NOT_FOUND, ERROR_SUCCESS,
            ERROR_UNSUPPORTED_TYPE,
        },
        System::{
            Environment::GetEnvironmentVariableW,
            Registry::{
                HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, RRF_NOEXPAND, RRF_RT_REG_EXPAND_SZ,
                RRF_RT_REG_SZ, RRF_ZEROONFAILURE, RegGetValueW,
            },
        },
    },
    core::PCWSTR,
    w,
};

const NAME: PCWSTR = w!("DEEPSEEK_API_KEY");
const USER_PATH: PCWSTR = w!("Environment");
const SYSTEM_PATH: PCWSTR = w!("SYSTEM\\CurrentControlSet\\Control\\Session Manager\\Environment");
const FLAGS: u32 = RRF_RT_REG_SZ | RRF_RT_REG_EXPAND_SZ | RRF_NOEXPAND | RRF_ZEROONFAILURE;

pub(super) fn present() -> bool {
    // SAFETY: NAME is NUL-terminated. A zero-capacity query only requests the size.
    let process_present = unsafe { GetEnvironmentVariableW(NAME, ptr::null_mut(), 0) } > 1;
    process_present
        || value_present(HKEY_CURRENT_USER, USER_PATH)
        || value_present(HKEY_LOCAL_MACHINE, SYSTEM_PATH)
}

fn value_present(root: HKEY, path: PCWSTR) -> bool {
    let mut bytes = 0;
    // SAFETY: path and NAME are NUL-terminated. A null data pointer requests only the size.
    let status = unsafe {
        RegGetValueW(
            root,
            path,
            NAME,
            FLAGS,
            ptr::null_mut(),
            ptr::null_mut(),
            &mut bytes,
        )
    };
    status == ERROR_SUCCESS && bytes > size_of::<u16>() as u32
}

pub(super) fn read() -> Result<Option<Secret>, KeyStatus> {
    // A long-running shell or tray can launch the resident with an old environment.
    if let Some(key) = read_value(HKEY_CURRENT_USER, USER_PATH)? {
        return Ok(Some(key));
    }
    read_value(HKEY_LOCAL_MACHINE, SYSTEM_PATH)
}

fn read_value(root: HKEY, path: PCWSTR) -> Result<Option<Secret>, KeyStatus> {
    let mut buffer = [0u16; MAX_SECRET_BYTES + 1];
    let mut bytes = size_of_val(&buffer) as u32;
    // SAFETY: path and name are NUL-terminated. The buffer is writable for bytes bytes.
    let status = unsafe {
        RegGetValueW(
            root,
            path,
            NAME,
            FLAGS,
            ptr::null_mut(),
            buffer.as_mut_ptr().cast(),
            &mut bytes,
        )
    };
    let result = match status {
        ERROR_SUCCESS => decode_value(&buffer, bytes as usize),
        ERROR_FILE_NOT_FOUND | ERROR_PATH_NOT_FOUND => Ok(None),
        ERROR_MORE_DATA | ERROR_UNSUPPORTED_TYPE => Err(KeyStatus::InvalidEnvironment),
        _ => Err(KeyStatus::Unavailable),
    };
    for unit in &mut buffer {
        // SAFETY: each unit is exclusively borrowed and writable.
        unsafe { ptr::write_volatile(unit, 0) };
    }
    result
}

fn decode_value(buffer: &[u16], bytes: usize) -> Result<Option<Secret>, KeyStatus> {
    let value = buffer
        .get(..bytes / size_of::<u16>())
        .filter(|_| bytes.is_multiple_of(size_of::<u16>()))
        .and_then(|value| value.strip_suffix(&[0]))
        .ok_or(KeyStatus::InvalidEnvironment)?;
    if value.is_empty() {
        return Ok(None);
    }
    let value = String::from_utf16(value).map_err(|_| KeyStatus::InvalidEnvironment)?;
    Secret::new(value.into_bytes().into_boxed_slice())
        .map(Some)
        .map_err(|_| KeyStatus::InvalidEnvironment)
}
