use std::{io, mem::size_of, ptr::null_mut};

use windows_sys::{
    Win32::{
        Foundation::{ERROR_FILE_NOT_FOUND, ERROR_SUCCESS},
        System::Registry::{
            HKEY_CURRENT_USER, REG_DWORD, RRF_RT_REG_DWORD, RegGetValueW, RegSetKeyValueW,
        },
    },
    core::{PCWSTR, w},
};

use super::reading::{settings_event, signal_settings_changed};

const KEY: PCWSTR = w!(r"Software\CyberSpine\Tray");
const OPEN: PCWSTR = w!("OpenStatusWindow");
const CHOICE: PCWSTR = w!("StatusWindowChoice");

#[derive(Clone, Copy)]
pub struct WindowSettings {
    pub open: bool,
    // 0 uses the environment setting. Both saved choices (1 and 2) open WinUI.
    pub choice: u32,
}

impl WindowSettings {
    pub fn read() -> io::Result<Self> {
        let open = read_value(OPEN)?.unwrap_or(1);
        let choice = read_value(CHOICE)?.unwrap_or(0);
        if open > 1 || choice > 2 {
            return Err(io::ErrorKind::InvalidData.into());
        }
        Ok(Self {
            open: open == 1,
            choice,
        })
    }
}

pub fn update_window_settings(operation: u32) -> io::Result<()> {
    let value = match operation {
        1 => 1u32,
        2 => 0,
        _ => return Err(io::ErrorKind::InvalidInput.into()),
    };
    let event = settings_event().ok_or(io::ErrorKind::NotConnected)?;
    // SAFETY: the names are NUL-terminated and value is a DWORD of the stated size.
    check(unsafe {
        RegSetKeyValueW(
            HKEY_CURRENT_USER,
            KEY,
            OPEN,
            REG_DWORD,
            (&raw const value).cast(),
            size_of::<u32>() as u32,
        )
    })?;
    signal_settings_changed(&event);
    Ok(())
}

fn read_value(name: PCWSTR) -> io::Result<Option<u32>> {
    let mut value = 0u32;
    let mut len = size_of::<u32>() as u32;
    // SAFETY: the names are NUL-terminated and value has len writable bytes.
    let result = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            KEY,
            name,
            RRF_RT_REG_DWORD,
            null_mut(),
            (&raw mut value).cast(),
            &mut len,
        )
    };
    if result == ERROR_FILE_NOT_FOUND {
        return Ok(None);
    }
    check(result)?;
    if len != size_of::<u32>() as u32 {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(Some(value))
}

fn check(code: u32) -> io::Result<()> {
    if code == ERROR_SUCCESS {
        Ok(())
    } else {
        Err(io::Error::from_raw_os_error(code as i32))
    }
}
