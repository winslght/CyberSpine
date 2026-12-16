//! Adapter for the two bundled Windows plugins while the shared host is landing.
//! The desktop loop owns delivery. The adapter only resolves control and status.

mod foreground;
#[cfg(windows)]
pub(super) use foreground::WindowsSource;
pub(super) use foreground::apply as apply_foreground;
#[cfg(windows)]
pub(super) mod window;

use cyberspine_ipc::today::{PerceptionPlugin, PluginState};
use std::{
    fs::File,
    io::{ErrorKind, Read},
    path::{Path, PathBuf},
};

pub(super) const WINDOW: &str = "window-perception";
pub(super) const FOREGROUND: &str = "foreground-perception";

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct Selection {
    pub(super) window: Option<PluginState>,
    pub(super) foreground: Option<PluginState>,
}

impl Selection {
    pub(super) fn for_platform(windows: bool, window: bool, foreground: bool) -> Self {
        if !windows {
            return Self::default();
        }
        let installed = |enabled| {
            Some(if enabled {
                PluginState::InstalledEnabled
            } else {
                PluginState::InstalledDisabled
            })
        };
        Self {
            window: installed(window),
            foreground: installed(foreground),
        }
    }

    #[cfg(any(windows, test))]
    pub(super) fn poll_window(self, collect: impl FnOnce()) {
        if PluginState::enabled(self.window) {
            collect();
        }
    }

    pub(super) fn inventory(self) -> Vec<PerceptionPlugin> {
        [
            self.window
                .map(|state| plugin(WINDOW, "窗口摘要", "读取当前窗口的摘要", "window", state)),
            self.foreground
                .map(|state| plugin(FOREGROUND, "前台应用", "记录当前使用的应用", "apps", state)),
        ]
        .into_iter()
        .flatten()
        .collect()
    }
}

fn plugin(
    id: &str,
    name: &str,
    description: &str,
    icon: &str,
    state: PluginState,
) -> PerceptionPlugin {
    PerceptionPlugin {
        id: id.into(),
        name: name.into(),
        description: description.into(),
        icon: icon.into(),
        version: "0.0.1.1".into(),
        category: "perception".into(),
        state,
    }
}

pub(super) struct Adapter {
    root: Option<PathBuf>,
    defaults: Selection,
}

impl Adapter {
    pub(super) fn new(root: Option<&Path>, defaults: Selection) -> Self {
        Self {
            root: root.map(|root| root.join("perception-plugins")),
            defaults,
        }
    }

    pub(super) fn controls(&self) -> Selection {
        Selection {
            window: self.read(WINDOW, self.defaults.window),
            foreground: self.read(FOREGROUND, self.defaults.foreground),
        }
    }

    fn read(&self, id: &str, default: Option<PluginState>) -> Option<PluginState> {
        let default = default?;
        let Some(root) = &self.root else {
            return Some(default);
        };
        match root.symlink_metadata() {
            Ok(meta) if meta.is_dir() && ordinary(&meta) => {}
            Err(error) if error.kind() == ErrorKind::NotFound => return Some(default),
            _ => return None,
        }
        let path = root.join(id);
        // These are bounded local control files. Ignore non-regular files, including
        // symlinks, and fail closed if a state cannot be read.
        let meta = match path.symlink_metadata() {
            Ok(meta) => meta,
            Err(error) if error.kind() == ErrorKind::NotFound => return Some(default),
            Err(_) => return None,
        };
        if !meta.is_file() || !ordinary(&meta) || meta.len() > 32 {
            return None;
        }
        let mut state = String::new();
        File::open(path)
            .ok()?
            .take(33)
            .read_to_string(&mut state)
            .ok()?;
        match state.trim() {
            "installed_enabled" => Some(PluginState::InstalledEnabled),
            "installed_disabled" => Some(PluginState::InstalledDisabled),
            "not_installed" => Some(PluginState::NotInstalled),
            _ => None,
        }
    }
}

fn ordinary(meta: &std::fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
        meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT == 0
    }
    #[cfg(not(windows))]
    {
        !meta.file_type().is_symlink()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::desktop_resident::{Clock, Control, Host, PollSelection, Session, tests::Scratch};
    use cyberspine_agent::resident::desktop::{PollSource, PollUnavailable};
    use std::{
        cell::Cell,
        fs,
        sync::{
            Arc, Mutex,
            atomic::{AtomicUsize, Ordering},
        },
        time::Instant,
    };

    #[test]
    fn per_plugin_controls_stop_calls_and_signals_and_resume_independently() {
        struct Collector(Arc<AtomicUsize>);
        impl PollSource for Collector {
            fn foreground_app(&mut self) -> Result<String, PollUnavailable> {
                self.0.fetch_add(1, Ordering::Relaxed);
                Ok("Editor.exe".into())
            }

            fn idle_seconds(&mut self) -> Result<u32, PollUnavailable> {
                panic!("idle was never enabled")
            }
        }

        let scratch = Scratch::new();
        let root = scratch.0.join("perception-plugins");
        fs::create_dir(&root).unwrap();
        let adapter = Adapter::new(Some(&scratch.0), Selection::for_platform(true, true, true));
        let at = |tick| Clock {
            unix_ms: 50_000 + tick,
            offset_minutes_east: 480,
        };
        let calls = Arc::new(AtomicUsize::new(0));
        let host = Host::start_with_desktop(
            at(0),
            vec![],
            Collector(calls.clone()),
            PollSelection {
                foreground: true,
                idle: false,
            },
        )
        .unwrap();
        let control = Control::new(Arc::new(Mutex::new(host)), Instant::now()).unwrap();
        control.lock().unwrap().1.plugins = adapter.controls();
        let window_reads = Cell::new(0);
        let window_signals = Cell::new(0);
        let tick = |tick| {
            let (mut host, mut gate) = control.lock().unwrap();
            let mut selection = adapter.controls();
            selection.foreground =
                apply_foreground(&mut host, &gate, at(tick), selection.foreground).unwrap();
            gate.update_plugins(selection);
            selection.poll_window(|| {
                window_reads.set(window_reads.get() + 1);
                window_signals.set(window_signals.get() + 1);
            });
            let inserted = host
                .poll_with_session(at(tick), tick, Session::Unlocked)
                .unwrap();
            (inserted, host.foreground_at(tick).is_some())
        };
        assert_eq!(tick(0), (0, true));

        fs::write(root.join(WINDOW), "installed_disabled").unwrap();
        assert_eq!(tick(1_000), (1, true));
        assert_eq!(window_reads.get(), 1);
        assert_eq!(window_signals.get(), 1);
        assert_eq!(calls.load(Ordering::Relaxed), 2);

        fs::write(root.join(FOREGROUND), "not_installed").unwrap();
        fs::write(root.join(WINDOW), "installed_enabled").unwrap();
        assert_eq!(tick(2_000), (0, false));
        assert_eq!(tick(3_000), (0, false));
        assert_eq!(window_reads.get(), 3);
        assert_eq!(window_signals.get(), 3);
        assert_eq!(calls.load(Ordering::Relaxed), 2);

        fs::write(root.join(FOREGROUND), "installed_enabled").unwrap();
        assert_eq!(tick(4_000), (0, true));
        assert_eq!(tick(5_000), (1, true));
        assert_eq!(calls.load(Ordering::Relaxed), 4);
        assert_eq!(window_reads.get(), 5);
        assert_eq!(window_signals.get(), 5);
        assert_eq!(control.lock().unwrap().1.plugins.inventory().len(), 2);
    }
}
