//! Desktop sensor registrations and one-time migration from the legacy controls.

mod foreground;
pub(super) use foreground::Input as ForegroundInput;
#[cfg(any(windows, test))]
pub(super) use foreground::Source as ForegroundSource;
pub(super) use foreground::apply as apply_foreground;
#[cfg(windows)]
pub(super) mod window;

use super::plugin_host::ordinary;
use cyberspine_agent::resident::desktop::PollSelection;
use cyberspine_ipc::today::PluginState;
use std::{
    fs::File,
    io::{ErrorKind, Read},
    path::{Path, PathBuf},
};

pub(super) const APP_WINDOW: &str = "app-window-perception";
pub(super) const APP_WINDOW_NAME: &str = "应用及窗口感知";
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

    pub(super) fn registered(self) -> [super::plugin_host::AdapterRegistration; 2] {
        use super::plugin_host::AdapterRegistration;
        [
            AdapterRegistration {
                id: FOREGROUND,
                name: APP_WINDOW_NAME,
                description: "从前台窗口识别正在使用的应用，写入活动记录。",
                icon: "apps",
                initial: self.foreground,
            },
            AdapterRegistration {
                id: WINDOW,
                name: "窗口标题",
                description: "在使用记录开启时，单独选择记录前台窗口标题。",
                icon: "window",
                initial: self.window,
            },
        ]
    }

    pub(super) fn for_host(host: &super::plugin_host::PluginHost, unix_ms: i64) -> Self {
        let state = |id| host.applied_state(id, &host.control(id, unix_ms)?);
        Self {
            foreground: state(FOREGROUND),
            window: state(WINDOW),
        }
    }

    pub(super) fn for_collection(host: &super::plugin_host::PluginHost, unix_ms: i64) -> Self {
        let requested = Self::for_host(host, unix_ms);
        if host.foreground_ready() {
            requested
        } else {
            requested.without_collection()
        }
    }

    pub(super) fn without_collection(self) -> Self {
        let stop = |state| match state {
            Some(PluginState::InstalledEnabled) => Some(PluginState::InstalledDisabled),
            other => other,
        };
        Self {
            foreground: stop(self.foreground),
            window: stop(self.window),
        }
    }

    pub(super) fn desktop_poll(self, idle: bool) -> PollSelection {
        PollSelection {
            foreground: PluginState::enabled(self.foreground),
            idle,
        }
    }

    pub(super) fn state(self, id: &str) -> Option<PluginState> {
        match id {
            FOREGROUND => self.foreground,
            WINDOW => self.window,
            _ => None,
        }
    }

    #[cfg(any(windows, test))]
    pub(super) fn poll_window(self, collect: impl FnOnce()) {
        if PluginState::enabled(self.window) {
            collect();
        }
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
        let window = self.read(WINDOW, self.defaults.window);
        let foreground = self.read(FOREGROUND, self.defaults.foreground);
        let legacy = Selection { window, foreground };
        if PluginState::enabled(window) || PluginState::enabled(self.defaults.foreground) {
            legacy
        } else {
            legacy.without_collection()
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::desktop_resident::plugin_host::PluginHost;
    use crate::desktop_resident::{
        Activity, Clock, Control, DispatchPollSource, Host, Session, SituationSignals, poll,
        tests::Scratch, today,
    };
    use cyberspine_agent::resident::desktop::{PollSource, PollUnavailable};
    use cyberspine_ipc::{
        ControlRevision,
        plugins::{Command, Operation},
    };
    use std::{
        cell::Cell,
        sync::{
            Arc, Mutex,
            atomic::{AtomicUsize, Ordering},
        },
        time::Instant,
    };

    #[test]
    fn cold_start_reads_saved_switch_and_records_app_changes() {
        struct Collector(u8);

        impl PollSource for Collector {
            fn foreground_app(&mut self) -> Result<String, PollUnavailable> {
                self.0 += 1;
                Ok(if self.0 <= 6 {
                    "Editor.exe"
                } else {
                    "Terminal.exe"
                }
                .into())
            }

            fn idle_seconds(&mut self) -> Result<u32, PollUnavailable> {
                Ok(0)
            }
        }

        let scratch = Scratch::new();
        // Enable through the real host, then reopen with both install defaults off.
        let registrations = Selection::for_platform(true, false, false).registered();
        let mut plugins = PluginHost::open(&scratch.0, &registrations).unwrap();
        plugins
            .change(Command {
                id: FOREGROUND.into(),
                operation: Operation::Enable,
            })
            .unwrap();
        drop(plugins);

        let at = |tick| Clock {
            unix_ms: 144_000_000 + tick,
            offset_minutes_east: 480,
        };
        let plugins = PluginHost::open(&scratch.0, &registrations).unwrap();
        let initial = Selection::for_host(&plugins, at(0).unix_ms);
        assert_eq!(initial.window, Some(PluginState::InstalledDisabled));
        let activity = Arc::new(Mutex::new(Activity::Unknown));
        let source = DispatchPollSource {
            source: Collector(0),
            activity: activity.clone(),
        };
        let mut host =
            Host::start_with_desktop(at(0), vec![], source, initial.desktop_poll(true)).unwrap();
        let timeline = today::Timeline::open(&scratch.0, at(0)).unwrap();
        let revision = ControlRevision::new_instance().unwrap();
        for tick in (0..=11_000).step_by(1_000) {
            let sampled = poll(
                &mut host,
                at(tick),
                tick,
                Session::Unlocked,
                SituationSignals::default(),
                None,
                &activity,
            )
            .unwrap();
            let reading = today::unlocked_reading(sampled.telemetry, host.foreground_at(tick));
            assert!(matches!(reading, Some(today::Reading::App(_))));
            timeline.observe(at(tick), tick, revision, reading);
        }

        let names = |timeline: &today::Timeline| {
            timeline
                .distribution(at(12_000))
                .unwrap()
                .activity
                .recent
                .into_iter()
                .map(|segment| segment.app.unwrap())
                .collect::<Vec<_>>()
        };
        assert_eq!(names(&timeline), ["Terminal.exe", "Editor.exe"]);
        timeline.interrupt(at(12_000));
        drop(timeline);
        assert_eq!(
            names(&today::Timeline::open(&scratch.0, at(12_000)).unwrap()),
            ["Terminal.exe", "Editor.exe"]
        );
    }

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
        let plugins = std::cell::RefCell::new(
            PluginHost::open(
                &scratch.0,
                &Selection::for_platform(true, true, true).registered(),
            )
            .unwrap(),
        );
        let change = |plugins: &mut PluginHost, id: &str, operation| {
            plugins
                .change(Command {
                    id: id.into(),
                    operation,
                })
                .unwrap();
        };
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
        control.lock().unwrap().1.plugins = Selection::for_host(&plugins.borrow(), 50_000);
        let window_reads = Cell::new(0);
        let window_signals = Cell::new(0);
        let tick = |tick| {
            let (mut host, mut gate) = control.lock().unwrap();
            let mut selection = Selection::for_collection(&plugins.borrow(), 50_000);
            selection.foreground =
                apply_foreground(&mut host, &gate, at(tick), selection.foreground).unwrap();
            gate.update_plugins(selection);
            selection.poll_window(|| {
                window_reads.set(window_reads.get() + 1);
                window_signals.set(window_signals.get() + 1);
            });
            host.poll_with_session(at(tick), tick, Session::Unlocked)
                .unwrap();
            host.foreground_at(tick).is_some()
        };
        assert!(tick(0));
        assert_eq!(window_reads.get(), 0);
        change(&mut plugins.borrow_mut(), WINDOW, Operation::Enable);
        assert!(tick(1_000));

        change(&mut plugins.borrow_mut(), WINDOW, Operation::Disable);
        assert!(tick(2_000));
        assert_eq!(window_reads.get(), 1);
        assert_eq!(window_signals.get(), 1);
        assert_eq!(calls.load(Ordering::Relaxed), 3);

        change(&mut plugins.borrow_mut(), WINDOW, Operation::Enable);
        change(&mut plugins.borrow_mut(), APP_WINDOW, Operation::Disable);
        assert!(!tick(3_000));
        assert!(!tick(4_000));
        assert_eq!(window_reads.get(), 1);
        assert_eq!(window_signals.get(), 1);
        assert_eq!(calls.load(Ordering::Relaxed), 3);

        change(&mut plugins.borrow_mut(), APP_WINDOW, Operation::Enable);
        assert!(tick(5_000));
        assert!(tick(6_000));
        assert_eq!(calls.load(Ordering::Relaxed), 5);
        assert_eq!(window_reads.get(), 1);
        assert_eq!(window_signals.get(), 1);

        change(&mut plugins.borrow_mut(), APP_WINDOW, Operation::Disable);
        assert!(!tick(7_000));
        assert!(!tick(8_000));
        assert_eq!(calls.load(Ordering::Relaxed), 5);
        assert_eq!(window_reads.get(), 1);
        assert_eq!(window_signals.get(), 1);
        assert_eq!(
            plugins
                .borrow()
                .inventory(|id| { control.lock().unwrap().1.plugins.state(id) }, true)
                .plugins
                .len(),
            2
        );
    }
}
