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
    let mut bins = Vec::new();
    for family in [
        "OpenAI.Codex_2p2nqsd0c76g0",
        "OpenAI.ChatGPT-Desktop_2p2nqsd0c76g0",
    ] {
        bins.extend(
            package_paths(family)
                .into_iter()
                .map(|path| path.join("app/resources/codex.exe")),
        );
    }
    if let Some(local) = env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
    {
        let bin = local.join("OpenAI/Codex/bin");
        let mut relocated: Vec<_> = std::fs::read_dir(&bin)
            .into_iter()
            .flatten()
            .flatten()
            .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
            .filter_map(|entry| {
                Some((
                    entry.metadata().ok()?.modified().ok()?,
                    entry.path().join("codex.exe"),
                ))
            })
            .collect();
        relocated.sort_unstable_by(|a, b| b.cmp(a));
        bins.push(bin.join("codex.exe"));
        bins.extend(relocated.into_iter().map(|(_, path)| path));
    }
    bins
}

pub(super) fn npm_binaries(dir: &Path) -> Vec<PathBuf> {
    if !dir.join("codex.cmd").is_file() {
        return Vec::new();
    }
    let (arch, target) = match std::env::consts::ARCH {
        "x86_64" => ("x64", "x86_64-pc-windows-msvc"),
        "aarch64" => ("arm64", "aarch64-pc-windows-msvc"),
        _ => return Vec::new(),
    };
    let npm = dir.join("node_modules");
    let package = npm.join("@openai/codex");
    let optional = format!("@openai/codex-win32-{arch}");
    [
        package.join("node_modules").join(&optional),
        npm.join(optional),
        package,
    ]
    .map(|root| root.join("vendor").join(target).join("bin/codex.exe"))
    .into()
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
