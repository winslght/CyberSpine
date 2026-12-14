// Keep the current-user Run value compatible with the app binary's --autostart CLI.

use std::{fs, io, path::Path, ptr};

use windows_sys::{
    Win32::{
        Foundation::{ERROR_FILE_NOT_FOUND, ERROR_MORE_DATA, ERROR_SUCCESS, WIN32_ERROR},
        System::Registry::{
            HKEY, HKEY_CURRENT_USER, KEY_QUERY_VALUE, KEY_SET_VALUE, REG_OPTION_NON_VOLATILE,
            REG_SZ, RegCloseKey, RegCreateKeyExW, RegDeleteValueW, RegOpenKeyExW, RegQueryValueExW,
            RegSetValueExW,
        },
    },
    w,
};

use super::{Entry, RUN_LIMIT, Registration, startup_command};

const RUN_KEY: *const u16 = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Run");
const VALUE: *const u16 = w!("CyberSpine");

pub(crate) struct RunEntry<'a> {
    pub(crate) tray: &'a Path,
    pub(crate) launcher: &'a Path,
}

impl Registration for RunEntry<'_> {
    fn read(&self) -> Result<Entry, &'static str> {
        read_entry().map_err(|error| match error.kind() {
            io::ErrorKind::PermissionDenied => "无法读取注册表（访问被拒绝）",
            _ => "注册表读取失败",
        })
    }

    fn expected_command(&self) -> Result<String, &'static str> {
        if !self
            .tray
            .file_name()
            .and_then(|name| name.to_str())
            .is_some_and(|name| name.eq_ignore_ascii_case("cyberspine-tray.exe"))
        {
            return Err("托盘程序文件名应为 cyberspine-tray.exe");
        }
        self.tray
            .with_file_name("cyberspine-tray.exe")
            .to_str()
            .zip(self.launcher.to_str())
            .and_then(|(tray, launcher)| startup_command(tray, launcher))
            .ok_or("程序路径无法用于自启命令或命令超过 260 个 UTF-16 单元")
    }

    fn write(&mut self, command: &str) -> Result<(), &'static str> {
        let tray = self.tray.with_file_name("cyberspine-tray.exe");
        for path in [tray.as_path(), self.launcher] {
            match fs::metadata(path) {
                Ok(metadata) if metadata.is_file() => {}
                Ok(_) => return Err("托盘或常驻启动器路径不是文件"),
                Err(error) if error.kind() == io::ErrorKind::NotFound => {
                    return Err("托盘或同目录 cyberspine.exe 缺失");
                }
                Err(_) => return Err("无法访问托盘或同目录 cyberspine.exe"),
            }
        }
        write_entry(command).map_err(|error| match error.kind() {
            io::ErrorKind::PermissionDenied => "无法写入注册表（访问被拒绝）",
            _ => "注册表写入失败",
        })
    }

    fn remove(&mut self) -> Result<(), &'static str> {
        remove_entry().map_err(|error| match error.kind() {
            io::ErrorKind::PermissionDenied => "无法删除登记（访问被拒绝）",
            _ => "注册表登记删除失败",
        })
    }
}

struct RunKey(HKEY);

impl Drop for RunKey {
    fn drop(&mut self) {
        // SAFETY: each RunKey owns one successfully opened handle.
        unsafe { RegCloseKey(self.0) };
    }
}

fn check(code: WIN32_ERROR) -> io::Result<()> {
    if code == ERROR_SUCCESS {
        Ok(())
    } else {
        Err(io::Error::from_raw_os_error(code as i32))
    }
}

fn read_entry() -> io::Result<Entry> {
    let mut key = ptr::null_mut();
    // SAFETY: the subkey is NUL terminated and key is writable.
    let result = unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, RUN_KEY, 0, KEY_QUERY_VALUE, &mut key) };
    if result == ERROR_FILE_NOT_FOUND {
        return Ok(Entry::Missing);
    }
    check(result)?;
    let key = RunKey(key);
    let mut data = [0u16; RUN_LIMIT + 1];
    let mut byte_len = size_of_val(&data) as u32;
    let mut value_type = 0;
    // SAFETY: key is live, VALUE is NUL terminated, and byte_len bounds data.
    let result = unsafe {
        RegQueryValueExW(
            key.0,
            VALUE,
            ptr::null(),
            &mut value_type,
            data.as_mut_ptr().cast(),
            &mut byte_len,
        )
    };
    match result {
        ERROR_FILE_NOT_FOUND => return Ok(Entry::Missing),
        ERROR_MORE_DATA => return Ok(Entry::Invalid),
        _ => check(result)?,
    }
    if value_type != REG_SZ || !byte_len.is_multiple_of(2) {
        return Ok(Entry::Invalid);
    }
    let command = data[..byte_len as usize / 2]
        .strip_suffix(&[0])
        .and_then(|data| String::from_utf16(data).ok());
    Ok(command.map_or(Entry::Invalid, Entry::Command))
}

fn write_entry(command: &str) -> io::Result<()> {
    let mut key = ptr::null_mut();
    // SAFETY: the subkey is NUL terminated, key is writable, and all optional pointers are null.
    let result = unsafe {
        RegCreateKeyExW(
            HKEY_CURRENT_USER,
            RUN_KEY,
            0,
            ptr::null(),
            REG_OPTION_NON_VOLATILE,
            KEY_SET_VALUE,
            ptr::null(),
            &mut key,
            ptr::null_mut(),
        )
    };
    check(result)?;
    let key = RunKey(key);
    let data: Vec<u16> = command.encode_utf16().chain([0]).collect();
    // SAFETY: key is live and the length includes the UTF-16 terminator.
    check(unsafe {
        RegSetValueExW(
            key.0,
            VALUE,
            0,
            REG_SZ,
            data.as_ptr().cast(),
            size_of_val(data.as_slice()) as u32,
        )
    })
}

fn remove_entry() -> io::Result<()> {
    // A missing key and a missing value are both already disabled.
    let mut key = ptr::null_mut();
    // SAFETY: the subkey is NUL terminated and key is writable.
    let result = unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, RUN_KEY, 0, KEY_SET_VALUE, &mut key) };
    if result == ERROR_FILE_NOT_FOUND {
        return Ok(());
    }
    check(result)?;
    let key = RunKey(key);
    // SAFETY: key is live and VALUE is NUL terminated.
    match unsafe { RegDeleteValueW(key.0, VALUE) } {
        ERROR_FILE_NOT_FOUND => Ok(()),
        result => check(result),
    }
}
