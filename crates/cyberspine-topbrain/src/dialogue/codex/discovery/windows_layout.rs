use std::path::{Path, PathBuf};

pub(super) fn desktop_binaries(
    packages: impl IntoIterator<Item = PathBuf>,
    local: Option<&Path>,
    roaming: Option<&Path>,
    arch: &str,
) -> Vec<PathBuf> {
    let mut binaries: Vec<_> = packages
        .into_iter()
        .map(|package| package.join("app/resources/codex.exe"))
        .collect();
    if let Some(local) = local.filter(|path| path.is_absolute()) {
        let relocated = local.join("OpenAI/Codex/bin");
        if relocated.try_exists().unwrap_or(true) {
            binaries.push(relocated.join("codex.exe"));
            let mut versions: Vec<_> = std::fs::read_dir(&relocated)
                .into_iter()
                .flatten()
                .flatten()
                .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
                .map(|entry| {
                    let modified = entry.metadata().and_then(|meta| meta.modified()).ok();
                    (modified, entry.path().join("codex.exe"))
                })
                .collect();
            versions.sort_unstable_by(|a, b| b.cmp(a));
            binaries.extend(versions.into_iter().map(|(_, bin)| bin));
        }
        let programs = local.join("Programs/OpenAI/Codex/bin");
        if programs.try_exists().unwrap_or(true) {
            binaries.push(programs.join("codex.exe"));
        }
    }
    if let Some(roaming) = roaming.filter(|path| path.is_absolute()) {
        binaries.extend(npm_binaries(&roaming.join("npm"), arch));
    }
    binaries
}

pub(super) fn npm_binaries(dir: &Path, arch: &str) -> Vec<PathBuf> {
    if !dir.join("codex.cmd").try_exists().unwrap_or(true) {
        return Vec::new();
    }
    let (arch, target) = match arch {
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
    .into_iter()
    .flat_map(|root| {
        let vendor = root.join("vendor").join(target);
        let old_layout = vendor.join("codex/codex.exe");
        let old_layout_present = old_layout.try_exists().unwrap_or(true);
        std::iter::once(vendor.join("bin/codex.exe"))
            .chain(old_layout_present.then_some(old_layout))
    })
    .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{env, fs};

    #[test]
    fn discovers_windows_appx_relocation_programs_and_npm_without_inherited_path() {
        use crate::dialogue::codex::session_temp::SessionTemp;

        let root = SessionTemp::create(&env::temp_dir()).unwrap();
        let package = root
            .0
            .join("WindowsApps/OpenAI.Codex_26.1212.5370.0_x64__2p2nqsd0c76g0");
        let local = root.0.join("AppData/Local");
        let roaming = root.0.join("AppData/Roaming");
        let appx = package.join("app/resources/codex.exe");
        let flat = local.join("OpenAI/Codex/bin/codex.exe");
        let relocated = local.join("OpenAI/Codex/bin/5449c1f0f26f1f98/codex.exe");
        let programs = local.join("Programs/OpenAI/Codex/bin/codex.exe");
        let nested = roaming.join("npm/node_modules/@openai/codex/node_modules/@openai/codex-win32-x64/vendor/x86_64-pc-windows-msvc/bin/codex.exe");
        let old_nested = roaming.join("npm/node_modules/@openai/codex/node_modules/@openai/codex-win32-x64/vendor/x86_64-pc-windows-msvc/codex/codex.exe");
        let hoisted = roaming.join(
            "npm/node_modules/@openai/codex-win32-x64/vendor/x86_64-pc-windows-msvc/bin/codex.exe",
        );
        let legacy = roaming
            .join("npm/node_modules/@openai/codex/vendor/x86_64-pc-windows-msvc/bin/codex.exe");
        for path in [
            &appx,
            &flat,
            &relocated,
            &programs,
            &nested,
            &old_nested,
            &hoisted,
            &legacy,
            &roaming.join("npm/codex.cmd"),
        ] {
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, b"layout fixture").unwrap();
        }
        assert_eq!(
            desktop_binaries([package], Some(&local), Some(&roaming), "x86_64"),
            [
                appx, flat, relocated, programs, nested, old_nested, hoisted, legacy
            ],
        );
    }
}
