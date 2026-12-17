//! Locate native executables without running shell wrappers or searching the current directory.

use super::{ChatError, HARNESS_DIR_ENV, SessionTemp};
use crate::Cancellation;
use std::{
    collections::HashSet,
    env,
    ffi::OsString,
    io::{self, Read},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::mpsc,
    thread,
    time::Instant,
};

#[cfg(windows)]
mod windows;
#[cfg(any(windows, test))]
mod windows_layout;

const CODEX_FILE: &str = if cfg!(windows) { "codex.exe" } else { "codex" };
pub(super) const MINIMUM_VERSION: (u32, u32, u32) = (0, 178, 0);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source {
    Installed,
    Bundled,
}

pub(super) struct Candidate {
    pub(super) bin: PathBuf,
    pub(super) source: Source,
}

pub(super) fn candidates() -> Vec<Candidate> {
    let bundled = bundled_dirs(
        env::var_os(HARNESS_DIR_ENV),
        env::current_exe().ok().as_deref(),
    );
    ordered_candidates(
        desktop_binaries(profile_home().as_deref()),
        env::var_os("PATH"),
        bundled,
    )
}

pub(super) fn source_candidates(source: Source) -> Vec<Candidate> {
    let executable = env::current_exe().ok();
    // The Windows UI's integrated login and the resident use the same shipped directory.
    let override_dir = if cfg!(windows) {
        None
    } else {
        env::var_os(HARNESS_DIR_ENV)
    };
    let bundled = bundled_dirs(override_dir, executable.as_deref());
    match source {
        Source::Bundled => ordered_candidates(Vec::new(), None, bundled),
        Source::Installed => {
            let bundled_bins: HashSet<_> = bundled
                .into_iter()
                .filter_map(|dir| dir.join(super::HARNESS_FILE).canonicalize().ok())
                .collect();
            ordered_candidates(
                desktop_binaries(profile_home().as_deref()),
                env::var_os("PATH"),
                Vec::new(),
            )
            .into_iter()
            .filter(|candidate| {
                candidate
                    .bin
                    .canonicalize()
                    .map_or(true, |path| !bundled_bins.contains(&path))
            })
            .collect()
        }
    }
}

fn bundled_dirs(configured: Option<OsString>, executable: Option<&Path>) -> Vec<PathBuf> {
    let mut dirs: Vec<_> = configured.into_iter().map(PathBuf::from).collect();
    if let Some(parent) = executable.and_then(Path::parent) {
        // The Windows package puts both the resident and the codex directory in runtime/.
        let sibling = parent.join("codex");
        if !dirs.contains(&sibling) {
            dirs.push(sibling);
        }
    }
    dirs
}

fn ordered_candidates(
    apps: Vec<PathBuf>,
    path: Option<OsString>,
    bundled: Vec<PathBuf>,
) -> Vec<Candidate> {
    let path_binaries = path
        .as_ref()
        .into_iter()
        .flat_map(env::split_paths)
        .filter(|dir| dir.is_absolute())
        .flat_map(|dir| path_binaries(&dir));
    let mut seen = HashSet::new();
    let mut candidates = Vec::new();
    for bin in apps.into_iter().chain(path_binaries) {
        if bin.is_absolute() {
            let identity = bin.canonicalize().unwrap_or_else(|_| bin.clone());
            if seen.insert(identity) {
                candidates.push(Candidate {
                    bin,
                    source: Source::Installed,
                });
            }
        }
    }
    candidates.extend(bundled.into_iter().map(|dir| Candidate {
        bin: dir.join(super::HARNESS_FILE),
        source: Source::Bundled,
    }));
    candidates
}

fn path_binaries(dir: &Path) -> impl Iterator<Item = PathBuf> + use<> {
    #[cfg(windows)]
    let npm = windows_layout::npm_binaries(dir, env::consts::ARCH).into_iter();
    #[cfg(not(windows))]
    let npm = std::iter::empty();
    let native = dir.join(CODEX_FILE);
    // Ordinary PATH directories with no Codex are not evidence of an installation.
    let present = native.try_exists().unwrap_or(true);
    present.then_some(native).into_iter().chain(npm)
}

pub(super) fn profile_home() -> Option<PathBuf> {
    let var = if cfg!(windows) { "USERPROFILE" } else { "HOME" };
    env::var_os(var)
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
}

pub(super) fn installed_home(scratch: &SessionTemp) -> io::Result<PathBuf> {
    let home = env::var_os("CODEX_HOME")
        .filter(|path| !path.is_empty())
        .map(PathBuf::from)
        .or_else(|| profile_home().map(|home| home.join(".codex")));
    if let Some(home) = home.filter(|home| home.is_absolute() && home.is_dir()) {
        return home.canonicalize();
    }
    let home = scratch.0.join("home");
    std::fs::create_dir(&home)?;
    home.canonicalize()
}

#[cfg(target_os = "macos")]
fn desktop_binaries(home: Option<&Path>) -> Vec<PathBuf> {
    home.into_iter()
        .map(|home| home.join("Applications"))
        .chain([PathBuf::from("/Applications")])
        .flat_map(|root| {
            ["Codex.app", "ChatGPT.app"]
                .into_iter()
                .map(move |app| root.join(app))
                .filter(|app| app.try_exists().unwrap_or(true))
                .flat_map(|app| {
                    let resources = app.join("Contents/Resources");
                    [
                        resources.join("codex-cli/CodexCLI.app/Contents/MacOS/codex"),
                        resources.join("codex"),
                    ]
                })
        })
        .collect()
}

#[cfg(not(any(windows, target_os = "macos")))]
fn desktop_binaries(_home: Option<&Path>) -> Vec<PathBuf> {
    Vec::new()
}

#[cfg(windows)]
use windows::desktop_binaries;

pub(super) fn child_command(bin: &Path) -> Command {
    let mut cmd = Command::new(bin);
    cmd.env_clear();
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
        if let Some(root) = env::var_os("SystemRoot") {
            cmd.env("SystemRoot", &root);
        }
    }
    cmd
}

pub(super) struct ProbedVersion {
    pub(super) text: String,
    pub(super) numbers: (u32, u32, u32),
}

pub(super) fn version(
    bin: &Path,
    scratch: &SessionTemp,
    deadline: Instant,
    cancel: &Cancellation,
) -> Result<ProbedVersion, ChatError> {
    if cancel.is_cancelled() {
        return Err(ChatError::Cancelled);
    }
    if Instant::now() >= deadline {
        return Err(ChatError::Timeout);
    }
    let mut child = child_command(bin)
        .arg("--version")
        .current_dir(&scratch.0)
        .env("CODEX_HOME", &scratch.0)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|_| ChatError::Unavailable)?;
    let stdout = child.stdout.take().expect("piped version output");
    let (tx, rx) = mpsc::sync_channel(1);
    thread::spawn(move || {
        let mut bytes = Vec::new();
        let _ = tx.send(stdout.take(1025).read_to_end(&mut bytes).map(|_| bytes));
    });
    let result = (|| {
        let mut output = None;
        loop {
            if cancel.is_cancelled() {
                return Err(ChatError::Cancelled);
            }
            if Instant::now() >= deadline {
                return Err(ChatError::Timeout);
            }
            if let Ok(bytes) = rx.try_recv() {
                output = Some(bytes.map_err(|_| ChatError::Unavailable)?);
            }
            if let Some(status) = child.try_wait().map_err(|_| ChatError::Unavailable)? {
                if !status.success() {
                    return Err(ChatError::Unavailable);
                }
                if let Some(bytes) = output {
                    return parse_version_output(&bytes);
                }
            }
            thread::sleep(super::POLL);
        }
    })();
    let _ = child.kill();
    let _ = child.wait();
    result
}

fn parse_version_output(bytes: &[u8]) -> Result<ProbedVersion, ChatError> {
    let (text, numbers) = parse_version(bytes).ok_or(ChatError::CodexVersionUnknown)?;
    Ok(ProbedVersion {
        text: text.to_owned(),
        numbers,
    })
}

fn parse_version(bytes: &[u8]) -> Option<(&str, (u32, u32, u32))> {
    if bytes.len() > 1024 {
        return None;
    }
    let text = std::str::from_utf8(bytes).ok()?.trim();
    let version = text
        .strip_prefix("codex-cli ")
        .or_else(|| text.strip_prefix("codex "))?;
    let (numbers, suffix) = version.split_at(version.find(['-', '+']).unwrap_or(version.len()));
    let (pre, build) = suffix.split_once('+').unwrap_or((suffix, ""));
    let identifiers = |value: &str| {
        value.split('.').all(|part| {
            !part.is_empty() && part.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-')
        })
    };
    if version.len() > 64
        || (!pre.is_empty() && !pre.strip_prefix('-').is_some_and(identifiers))
        || (suffix.contains('+') && !identifiers(build))
    {
        return None;
    }
    let mut parts = numbers.split('.');
    let mut number = || {
        let piece = parts.next()?;
        if piece.len() > 1 && piece.starts_with('0') {
            return None;
        }
        piece.parse::<u32>().ok()
    };
    let parsed = (number()?, number()?, number()?);
    parts.next().is_none().then_some((version, parsed))
}

#[cfg(test)]
#[cfg(unix)]
mod tests {
    use super::super::staged_harness;
    use super::*;

    #[test]
    fn discovers_an_explicit_then_adjacent_bundled_directory() {
        let root = env::temp_dir();
        let executable = root.join("runtime/CyberSpineResident.exe");
        let adjacent = root.join("runtime/codex");
        let explicit = root.join("custom-codex");
        assert_eq!(
            bundled_dirs(Some(explicit.clone().into_os_string()), Some(&executable)),
            vec![explicit, adjacent.clone()]
        );
        assert_eq!(
            bundled_dirs(None, Some(&executable)),
            vec![adjacent.clone()]
        );
        assert_eq!(
            bundled_dirs(Some(adjacent.clone().into_os_string()), Some(&executable)),
            vec![adjacent]
        );
    }

    #[test]
    fn packaged_harness_is_found_without_override_and_missing_harness_is_reported() {
        use super::super::{CodexSession, HARNESS_FILE, tests::STAGED_CONFIG};
        use std::{fs, time::Duration};

        let temp = SessionTemp::create(&env::temp_dir()).unwrap();
        let resident = temp.0.join("runtime/CyberSpineResident.exe");
        let harness = temp.0.join("runtime/codex");
        let bin = harness.join(HARNESS_FILE);
        fs::create_dir_all(harness.join("home")).unwrap();
        fs::write(harness.join("home/config.toml"), STAGED_CONFIG).unwrap();
        fs::write(&bin, b"fixture for discovery").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&bin, fs::Permissions::from_mode(0o700)).unwrap();
        }

        let discover = || ordered_candidates(Vec::new(), None, bundled_dirs(None, Some(&resident)));
        let candidates = discover();
        let [candidate] = candidates.as_slice() else {
            panic!("expected the package-relative Codex candidate");
        };
        assert_eq!(candidate.bin, bin);
        assert_eq!(candidate.source, Source::Bundled);
        assert_eq!(staged_harness(&harness).unwrap(), bin);

        fs::remove_file(&bin).unwrap();
        let missing = CodexSession::select(
            discover(),
            "fixture",
            None,
            Duration::from_secs(1),
            &Cancellation::default(),
        );
        assert!(matches!(missing.session, Err(ChatError::NotConfigured)));
    }

    #[test]
    fn parses_codex_versions_and_bounds_wire_output() {
        for (line, parsed) in [
            ("codex-cli 0.178.0\r\n", Some("0.178.0")),
            (
                "codex 0.180.0-alpha.2+vendor",
                Some("0.180.0-alpha.2+vendor"),
            ),
            ("codex-cli 0.177.99", Some("0.177.99")),
            ("codex-cli 1.0", None),
            ("codex-cli 0.0180.0", None),
            ("codex-cli 0.180.0-alpha..2", None),
            ("codex-cli 0.180.0++vendor", None),
            ("codex-cli 0.180.0\nother output", None),
            ("anything 0.180.0", None),
        ] {
            assert_eq!(
                parse_version_output(line.as_bytes())
                    .ok()
                    .map(|v| v.text)
                    .as_deref(),
                parsed,
                "{line}"
            );
        }
        assert!(matches!(
            parse_version_output(&[b' '; 1025]),
            Err(ChatError::CodexVersionUnknown)
        ));
    }

    #[cfg(unix)]
    #[test]
    fn orders_app_path_then_bundle_and_ignores_relative_path() {
        use std::{fs, os::unix::fs::PermissionsExt};
        let temp = SessionTemp::create(&env::temp_dir()).unwrap();
        for dir in ["app", "first", "second", "bundled", "bundled/home"] {
            fs::create_dir(temp.0.join(dir)).unwrap();
        }
        let app = temp.0.join("app/codex");
        let first = temp.0.join("first/codex");
        let second = temp.0.join("second/codex");
        let stage = temp.0.join("bundled");
        let bundled = stage.join(super::super::HARNESS_FILE);
        for bin in [&app, &first, &second, &bundled] {
            fs::write(bin, b"fixture").unwrap();
            fs::set_permissions(bin, fs::Permissions::from_mode(0o700)).unwrap();
        }
        fs::write(
            stage.join("home/config.toml"),
            super::super::tests::STAGED_CONFIG,
        )
        .unwrap();
        let path = env::join_paths([
            PathBuf::from("."),
            temp.0.join("first"),
            temp.0.join("app"),
            temp.0.join("second"),
        ])
        .unwrap();
        let results: Vec<_> = ordered_candidates(vec![app.clone()], Some(path), vec![stage])
            .into_iter()
            .map(|candidate| (candidate.bin, candidate.source))
            .collect();
        assert_eq!(
            results,
            [
                (app, Source::Installed),
                (first, Source::Installed),
                (second, Source::Installed),
                (bundled, Source::Bundled),
            ]
        );
        assert!(ordered_candidates(Vec::new(), Some(".".into()), Vec::new()).is_empty());
    }
}
