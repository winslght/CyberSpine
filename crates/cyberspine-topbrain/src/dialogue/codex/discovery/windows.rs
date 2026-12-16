use std::{
    env,
    ffi::OsString,
    os::windows::ffi::OsStringExt,
    path::{Path, PathBuf},
    ptr::null_mut,
};
use windows_sys::Win32::{
    Foundation::{ERROR_INSUFFICIENT_BUFFER, ERROR_SUCCESS},
    Storage::Packaging::Appx::{GetPackagePathByFullName, GetPackagesByPackageFamily},
};

pub(super) fn desktop_binaries(_home: Option<&Path>) -> Vec<PathBuf> {
    use super::windows_layout;
    let packages = [
        "OpenAI.Codex_2p2nqsd0c76g0",
        "OpenAI.ChatGPT-Desktop_2p2nqsd0c76g0",
    ]
    .into_iter()
    .flat_map(package_paths);
    windows_layout::desktop_binaries(
        packages,
        env::var_os("LOCALAPPDATA").as_deref().map(Path::new),
        env::var_os("APPDATA").as_deref().map(Path::new),
        env::consts::ARCH,
    )
}

fn package_paths(family: &str) -> Vec<PathBuf> {
    let family: Vec<u16> = family.encode_utf16().chain([0]).collect();
    let (mut count, mut length) = (0, 0);
    // SAFETY: the first call queries the required sizes with null output buffers.
    let status = unsafe {
        GetPackagesByPackageFamily(
            family.as_ptr(),
            &mut count,
            null_mut(),
            &mut length,
            null_mut(),
        )
    };
    if status != ERROR_INSUFFICIENT_BUFFER || count > 64 || length > 32768 {
        return Vec::new();
    }
    let mut names = vec![null_mut(); count as usize];
    let mut buffer = vec![0u16; length as usize];
    // SAFETY: all buffers are writable and sized for the counts passed to Win32.
    let status = unsafe {
        GetPackagesByPackageFamily(
            family.as_ptr(),
            &mut count,
            names.as_mut_ptr(),
            &mut length,
            buffer.as_mut_ptr(),
        )
    };
    if status != ERROR_SUCCESS {
        return Vec::new();
    }
    let mut paths: Vec<_> = names
        .into_iter()
        .take(count as usize)
        .filter(|name| !name.is_null())
        .filter_map(|name| {
            let mut path_len = 0;
            // SAFETY: names point at NUL-terminated strings in the live Win32 buffer.
            if unsafe { GetPackagePathByFullName(name, &mut path_len, null_mut()) }
                != ERROR_INSUFFICIENT_BUFFER
                || path_len > 32768
            {
                return None;
            }
            let mut path = vec![0; path_len as usize];
            // SAFETY: the output buffer holds path_len UTF-16 units.
            if unsafe { GetPackagePathByFullName(name, &mut path_len, path.as_mut_ptr()) }
                != ERROR_SUCCESS
            {
                return None;
            }
            let end = path.iter().position(|c| *c == 0)?;
            let path = PathBuf::from(OsString::from_wide(&path[..end]));
            let version: Vec<u32> = path
                .file_name()?
                .to_str()?
                .split('_')
                .nth(1)?
                .split('.')
                .map(str::parse)
                .collect::<Result<_, _>>()
                .ok()?;
            Some((version, path))
        })
        .collect();
    paths.sort_unstable_by(|a, b| b.cmp(a));
    paths.into_iter().map(|(_, path)| path).collect()
}
