//! Local plugin packages are declarative. Only registered adapters can execute.
use cyberspine_core::plugin::{Body, PROTOCOL, Priority, Signal, valid_id};
use cyberspine_ipc::{
    plugins::{Command, Failure, Handler, Operation, Reply},
    today::{PerceptionPlugin, PluginState},
};
use rusqlite::{Connection, OpenFlags, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    fs::OpenOptions,
    io::Read,
    path::{Path, PathBuf},
    sync::mpsc::{self, Receiver, SyncSender},
    time::{Duration, Instant},
};

const MANIFEST_LIMIT: usize = 2048;
// Registration is supplied by the desktop adapter, independently of package input.
pub(super) struct AdapterRegistration {
    pub id: &'static str,
    pub name: &'static str,
    pub description: &'static str,
    pub icon: &'static str,
    pub initial: Option<PluginState>,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Manifest {
    protocol: u8,
    id: String,
    name: String,
    description: String,
    icon: String,
    version: String,
    category: String,
    #[serde(default)]
    report_unavailable: bool,
}

impl Manifest {
    fn bundled(adapter: &AdapterRegistration) -> Self {
        Self {
            protocol: PROTOCOL,
            id: adapter.id.into(),
            name: adapter.name.into(),
            description: adapter.description.into(),
            icon: adapter.icon.into(),
            version: "0.0.1.1".into(),
            category: "perception".into(),
            report_unavailable: false,
        }
    }

    fn release(&self) -> Option<u32> {
        let patch = self.version.strip_prefix("0.0.1.")?;
        let number: u32 = patch.parse().ok()?;
        (number.to_string() == patch).then_some(number)
    }

    fn validate(&self, id: &str) -> bool {
        let display_text = |text: &str, limit| {
            !text.trim().is_empty() && text.len() <= limit && !text.chars().any(char::is_control)
        };
        self.protocol == PROTOCOL
            && valid_id(&self.id)
            && self.id == id
            && self.release().is_some()
            && self.category == "perception"
            && display_text(&self.name, 120)
            && display_text(&self.description, 240)
            && valid_id(&self.icon)
    }

    fn view(&self, state: PluginState) -> PerceptionPlugin {
        PerceptionPlugin {
            id: self.id.clone(),
            name: self.name.clone(),
            description: self.description.clone(),
            icon: self.icon.clone(),
            version: self.version.clone(),
            category: self.category.clone(),
            state,
        }
    }
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Installed {
    manifest: Manifest,
    enabled: bool,
}

struct Slot {
    bundled: Manifest,
    installed: Option<Installed>,
    generation: u64,
    latest: Option<Signal>,
    last_sequence: u64,
}

pub(super) struct PluginHost {
    catalog: PathBuf,
    db: Connection,
    slots: BTreeMap<&'static str, Slot>,
}

impl PluginHost {
    pub(super) fn open(root: &Path, adapters: &[AdapterRegistration]) -> Result<Self, Failure> {
        let path = root.join("plugins.db");
        if let Ok(meta) = path.symlink_metadata()
            && (!meta.is_file() || !ordinary(&meta))
        {
            return Err(Failure::Storage);
        }
        let mut db = Connection::open_with_flags(
            path,
            OpenFlags::default() | OpenFlags::SQLITE_OPEN_NOFOLLOW,
        )
        .map_err(|_| Failure::Storage)?;
        db.busy_timeout(Duration::from_millis(250))
            .map_err(|_| Failure::Storage)?;
        let tx = db.transaction().map_err(|_| Failure::Storage)?;
        tx.execute_batch(
            "CREATE TABLE IF NOT EXISTS plugin_v1 (id TEXT PRIMARY KEY, installed TEXT)",
        )
        .map_err(|_| Failure::Storage)?;
        let mut slots = BTreeMap::new();
        for adapter in adapters {
            let id = adapter.id;
            let initial = adapter.initial;
            let bundled = Manifest::bundled(adapter);
            let saved: Option<Option<String>> = tx
                .query_row(
                    "SELECT installed FROM plugin_v1 WHERE id = ?1",
                    [id],
                    |row| row.get(0),
                )
                .optional()
                .map_err(|_| Failure::Storage)?;
            let installed = match saved {
                Some(value) => value
                    .map(|json| {
                        let value: Installed =
                            serde_json::from_str(&json).map_err(|_| Failure::Storage)?;
                        value
                            .manifest
                            .validate(id)
                            .then_some(value)
                            .ok_or(Failure::Storage)
                    })
                    .transpose()?,
                None => {
                    let installed = match initial {
                        Some(PluginState::InstalledEnabled | PluginState::InstalledDisabled) => {
                            Some(Installed {
                                manifest: bundled.clone(),
                                enabled: PluginState::enabled(initial),
                            })
                        }
                        _ => None,
                    };
                    let json = encode(installed.as_ref())?;
                    tx.execute("INSERT INTO plugin_v1 VALUES (?1, ?2)", params![id, json])
                        .map_err(|_| Failure::Storage)?;
                    installed
                }
            };
            slots.insert(
                id,
                Slot {
                    bundled,
                    installed,
                    generation: 1,
                    latest: None,
                    last_sequence: 0,
                },
            );
        }
        tx.commit().map_err(|_| Failure::Storage)?;
        Ok(Self {
            catalog: root.join("plugin-catalog"),
            db,
            slots,
        })
    }

    fn local_package(&self, id: &str) -> Result<Option<Manifest>, Failure> {
        let directory = |path: &Path| match path.symlink_metadata() {
            Ok(meta) if meta.is_dir() && ordinary(&meta) => Ok(true),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
            _ => Err(Failure::InvalidPackage),
        };
        if !directory(&self.catalog)? || !directory(&self.catalog.join(id))? {
            return Ok(None);
        }
        let path = self.catalog.join(id).join("plugin.json");
        let mut options = OpenOptions::new();
        options.read(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
        }
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            use windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT;
            options.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
        }
        let file = options.open(path).map_err(|_| Failure::InvalidPackage)?;
        let meta = file.metadata().map_err(|_| Failure::InvalidPackage)?;
        if !meta.is_file() || !ordinary(&meta) || meta.len() > MANIFEST_LIMIT as u64 {
            return Err(Failure::InvalidPackage);
        }
        let mut bytes = Vec::new();
        file.take(MANIFEST_LIMIT as u64 + 1)
            .read_to_end(&mut bytes)
            .map_err(|_| Failure::InvalidPackage)?;
        if bytes.len() > MANIFEST_LIMIT {
            return Err(Failure::InvalidPackage);
        }
        let manifest: Manifest =
            serde_json::from_slice(&bytes).map_err(|_| Failure::InvalidPackage)?;
        manifest
            .validate(id)
            .then_some(Some(manifest))
            .ok_or(Failure::InvalidPackage)
    }

    pub(super) fn change(&mut self, command: Command) -> Result<(), Failure> {
        let id = command.id.as_str();
        if !valid_id(id) {
            return Err(Failure::UnknownPlugin);
        }
        let slot = self.slots.get(id).ok_or(Failure::UnknownPlugin)?;
        let installed = slot.installed.as_ref();
        let next = match command.operation {
            Operation::Install if installed.is_some() => return Err(Failure::AlreadyInstalled),
            Operation::Install => Some(Installed {
                manifest: self
                    .local_package(id)?
                    .unwrap_or_else(|| slot.bundled.clone()),
                enabled: false,
            }),
            Operation::Uninstall => {
                installed.ok_or(Failure::NotInstalled)?;
                None
            }
            Operation::Enable | Operation::Disable => {
                let mut next = installed.cloned().ok_or(Failure::NotInstalled)?;
                let enabled = command.operation == Operation::Enable;
                if next.enabled == enabled {
                    return Ok(());
                }
                next.enabled = enabled;
                Some(next)
            }
            Operation::Upgrade => {
                let current = installed.ok_or(Failure::NotInstalled)?;
                let manifest = self
                    .local_package(id)?
                    .filter(|manifest| manifest.release() > current.manifest.release())
                    .ok_or(Failure::NoUpgrade)?;
                Some(Installed {
                    manifest,
                    enabled: false,
                })
            }
        };
        let generation = slot.generation.checked_add(1).ok_or(Failure::Storage)?;
        let written = self
            .db
            .execute(
                "UPDATE plugin_v1 SET installed = ?2 WHERE id = ?1",
                params![id, encode(next.as_ref())?],
            )
            .map_err(|_| Failure::Storage)?;
        if written != 1 {
            return Err(Failure::Storage);
        }
        let slot = self.slots.get_mut(id).expect("existing plugin");
        slot.installed = next;
        slot.generation = generation;
        slot.latest = None;
        slot.last_sequence = 0;
        Ok(())
    }

    fn state(&self, id: &str) -> PluginState {
        match &self.slots[id].installed {
            Some(installed) if installed.enabled => PluginState::InstalledEnabled,
            Some(_) => PluginState::InstalledDisabled,
            None => PluginState::NotInstalled,
        }
    }

    pub(super) fn control(&self, id: &str, unix_ms: i64) -> Option<Signal> {
        self.slots.get(id).map(|_| {
            self.signal(
                id,
                unix_ms,
                Priority::Control,
                Body::SetEnabled {
                    enabled: self.state(id) == PluginState::InstalledEnabled,
                },
            )
        })
    }

    pub(super) fn applied_state(&self, id: &str, signal: &Signal) -> Option<PluginState> {
        let slot = self.slots.get(id)?;
        if !signal.valid() || signal.plugin_id != id || signal.generation != slot.generation {
            return None;
        }
        match signal.body {
            Body::SetEnabled { enabled: true }
                if self.state(id) == PluginState::InstalledEnabled =>
            {
                Some(PluginState::InstalledEnabled)
            }
            Body::SetEnabled { enabled: false }
                if self.state(id) != PluginState::InstalledEnabled =>
            {
                Some(self.state(id))
            }
            _ => None,
        }
    }

    pub(super) fn inventory(
        &self,
        applied: impl Fn(&str) -> Option<PluginState>,
        show_upgrades: bool,
    ) -> Reply {
        let mut reply = Reply {
            plugins: vec![],
            enabled: vec![],
            error: None,
        };
        for (&id, slot) in &self.slots {
            let Some(mut state) = applied(id) else {
                reply.error = Some(Failure::Busy);
                continue;
            };
            let local = show_upgrades
                .then(|| self.local_package(id).ok().flatten())
                .flatten();
            let installed = slot.installed.as_ref();
            if state == PluginState::InstalledEnabled {
                reply.enabled.push(id.into());
            }
            if let Some(installed) = installed {
                if local
                    .as_ref()
                    .is_some_and(|next| next.release() > installed.manifest.release())
                {
                    state = PluginState::UpgradeAvailable;
                }
                reply.plugins.push(installed.manifest.view(state));
            } else {
                reply
                    .plugins
                    .push(local.unwrap_or_else(|| slot.bundled.clone()).view(state));
            }
        }
        reply
    }

    fn signal(&self, id: &str, unix_ms: i64, priority: Priority, body: Body) -> Signal {
        Signal {
            protocol: PROTOCOL,
            plugin_id: id.into(),
            generation: self.slots[id].generation,
            sequence: self.slots[id].last_sequence.saturating_add(1),
            priority,
            unix_ms,
            body,
        }
    }

    pub(super) fn observe(&mut self, id: &str, unix_ms: i64, available: bool) {
        let (priority, body) = if !available
            && self.slots[id]
                .installed
                .as_ref()
                .is_some_and(|installed| installed.manifest.report_unavailable)
        {
            (Priority::Urgent, Body::ReflexUnavailable)
        } else {
            (Priority::Normal, Body::Perception { available })
        };
        if self.slots[id]
            .latest
            .as_ref()
            .is_some_and(|last| last.body == body)
        {
            return;
        }
        self.receive(id, self.signal(id, unix_ms, priority, body));
    }

    fn receive(&mut self, adapter: &str, signal: Signal) -> bool {
        if !signal.valid() || signal.plugin_id != adapter {
            return false;
        }
        let Some(slot) = self.slots.get_mut(adapter) else {
            return false;
        };
        let Some(installed) = &slot.installed else {
            return false;
        };
        if !installed.enabled
            || slot.generation != signal.generation
            || signal.priority == Priority::Control
            || (signal.priority == Priority::Urgent && !installed.manifest.report_unavailable)
            || slot.last_sequence >= signal.sequence
        {
            return false;
        }
        if signal.priority == Priority::Urgent {
            println!("plugin_reflex id={adapter} sensor_unavailable");
        }
        slot.last_sequence = signal.sequence;
        slot.latest = Some(signal);
        true
    }

    pub(super) fn clear_live(&mut self) {
        for slot in self.slots.values_mut() {
            slot.latest = None;
        }
    }
}

pub(super) fn ordinary(meta: &std::fs::Metadata) -> bool {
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

fn encode(installed: Option<&Installed>) -> Result<Option<String>, Failure> {
    installed
        .map(serde_json::to_string)
        .transpose()
        .map_err(|_| Failure::Storage)
}

#[derive(Debug)]
pub(super) struct Request {
    pub command: Option<Command>,
    pub reply: SyncSender<Reply>,
    pub deadline: Instant,
}

pub(super) struct PluginService(SyncSender<Request>);

impl PluginService {
    pub(super) fn channel() -> (Self, Receiver<Request>) {
        let (send, receive) = mpsc::sync_channel(4);
        (Self(send), receive)
    }
}

impl Handler for PluginService {
    fn plugins(&self, command: Option<Command>) -> Reply {
        let (reply, response) = mpsc::sync_channel(1);
        let timeout = Duration::from_secs(3);
        let request = Request {
            command,
            reply,
            deadline: Instant::now() + timeout,
        };
        if let Err(error) = self.0.try_send(request) {
            return Reply::failed(match error {
                mpsc::TrySendError::Full(_) => Failure::Busy,
                mpsc::TrySendError::Disconnected(_) => Failure::Unavailable,
            });
        }
        response
            .recv_timeout(timeout)
            .unwrap_or_else(|_| Reply::failed(Failure::Busy))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::desktop_resident::{
        plugins::{self, FOREGROUND, Selection, WINDOW},
        tests::Scratch,
    };
    use std::fs;

    fn manifest(root: &Path, id: &str, patch: u32, reflex: bool) -> PathBuf {
        let directory = root.join("plugin-catalog").join(id);
        fs::create_dir_all(&directory).unwrap();
        let path = directory.join("plugin.json");
        let mut manifest = Manifest::bundled(&Selection::default().registered()[0]);
        manifest.id = id.into();
        manifest.version = format!("0.0.1.{patch}");
        manifest.report_unavailable = reflex;
        fs::write(&path, serde_json::to_vec(&manifest).unwrap()).unwrap();
        path
    }

    #[test]
    fn validates_packages_and_revokes_old_signals_without_touching_history() {
        let scratch = Scratch::new();
        let root = &scratch.0;
        let mut host = PluginHost::open(root, &Selection::default().registered()).unwrap();
        let change = |host: &mut PluginHost, operation| {
            host.change(Command {
                id: FOREGROUND.into(),
                operation,
            })
        };
        let caller = |host: &PluginHost| Selection::for_host(host, 1_000);
        let history = root.join("history");
        fs::write(&history, "existing record").unwrap();
        let package = manifest(root, FOREGROUND, 1, false);
        change(&mut host, Operation::Install).unwrap();
        change(&mut host, Operation::Enable).unwrap();
        let first = host.signal(
            FOREGROUND,
            1_000,
            Priority::Normal,
            Body::Perception { available: true },
        );
        assert!(host.receive(FOREGROUND, first.clone()));
        assert!(!host.receive(WINDOW, first.clone()));
        assert!(!host.receive(FOREGROUND, first.clone()));
        let mut bad = first.clone();
        bad.sequence += 1;
        bad.priority = Priority::Urgent;
        assert!(!host.receive(FOREGROUND, bad));
        let denied = host.signal(FOREGROUND, 1_001, Priority::Urgent, Body::ReflexUnavailable);
        assert!(!host.receive(FOREGROUND, denied));
        let old_control = host.control(FOREGROUND, 1_002).unwrap();
        assert!(!host.receive(FOREGROUND, old_control.clone()));
        let mut signal = serde_json::to_value(&old_control).unwrap();
        signal["body"] = serde_json::json!({"kind": "open", "target": "registered-workspace"});
        assert!(serde_json::from_value::<Signal>(signal).is_err());
        for id in [
            "../window-perception",
            "Window-perception",
            "window--perception",
            "window_perception",
        ] {
            assert_eq!(
                host.change(Command {
                    id: id.into(),
                    operation: Operation::Install
                }),
                Err(Failure::UnknownPlugin),
            );
        }
        assert_eq!(
            change(&mut host, Operation::Upgrade),
            Err(Failure::NoUpgrade)
        );
        for json in [
            r#"{"id":"../foreground-perception"}"#,
            r#"{"id":"foreground-perception","id":"window-perception"}"#,
            r#"{"protocol":1,"id":"foreground-perception","name":"应用","description":"记录应用","icon":"apps","version":"1.2.3","category":"perception"}"#,
            r#"{"protocol":1,"id":"foreground-perception","name":"应用","description":"记录应用","icon":"apps","version":"0.0.1.2","category":"perception","command":"open"}"#,
        ] {
            fs::write(&package, json).unwrap();
            assert_eq!(
                change(&mut host, Operation::Upgrade),
                Err(Failure::InvalidPackage)
            );
            assert_eq!(host.state(FOREGROUND), PluginState::InstalledEnabled);
        }

        manifest(root, FOREGROUND, 2, true);
        let visible = host.inventory(|id| caller(&host).state(id), true);
        assert_eq!(visible.plugins[0].state, PluginState::UpgradeAvailable);
        assert_eq!(visible.enabled, [FOREGROUND]);
        change(&mut host, Operation::Upgrade).unwrap();
        assert_eq!(host.state(FOREGROUND), PluginState::InstalledDisabled);
        assert!(host.slots[FOREGROUND].latest.is_none());
        change(&mut host, Operation::Enable).unwrap();
        assert_eq!(host.applied_state(FOREGROUND, &old_control), None);
        assert!(!host.receive(FOREGROUND, first));
        host.observe(FOREGROUND, 1_100, false);
        assert!(matches!(
            host.slots[FOREGROUND].latest.as_ref().unwrap().body,
            Body::ReflexUnavailable
        ));
        let replay = host.slots[FOREGROUND].latest.clone().unwrap();
        host.clear_live();
        assert!(!host.receive(FOREGROUND, replay));
        // A wall-clock rollback cannot strand the newer availability reading.
        host.observe(FOREGROUND, 999, true);
        assert!(matches!(
            host.slots[FOREGROUND].latest.as_ref().unwrap().body,
            Body::Perception { available: true }
        ));
        change(&mut host, Operation::Uninstall).unwrap();
        assert!(host.slots[FOREGROUND].latest.is_none());
        assert_eq!(fs::read_to_string(history).unwrap(), "existing record");
        assert_eq!(host.slots[WINDOW].generation, 1);
    }

    #[test]
    fn migrates_legacy_once_and_keeps_independent_state_on_reopen() {
        let scratch = Scratch::new();
        let root = &scratch.0;
        fs::create_dir(root.join("perception-plugins")).unwrap();
        let marker = root.join("perception-plugins").join(FOREGROUND);
        fs::write(&marker, "installed_disabled").unwrap();
        let open = || {
            let controls =
                plugins::Adapter::new(Some(root), Selection::for_platform(true, true, true));
            PluginHost::open(root, &controls.controls().registered()).unwrap()
        };
        let mut host = open();
        assert_eq!(host.state(FOREGROUND), PluginState::InstalledDisabled);
        assert_eq!(host.state(WINDOW), PluginState::InstalledEnabled);
        host.change(Command {
            id: FOREGROUND.into(),
            operation: Operation::Uninstall,
        })
        .unwrap();
        drop(host);
        fs::write(marker, "installed_enabled").unwrap();
        assert_eq!(open().state(FOREGROUND), PluginState::NotInstalled);
    }

    #[cfg(unix)]
    #[test]
    fn resident_applies_changes_over_authenticated_ipc_and_persists_upgrade() {
        use cyberspine_ipc::{ReadClient, Role, test_support};
        use std::{
            sync::atomic::{AtomicBool, Ordering},
            thread,
        };

        let scratch = Scratch::new();
        let root = &scratch.0;
        let exercise = |user: &dyn Fn(ReadClient<test_support::PipeConnector>)| {
            let (server, client) = test_support::connected(Role::Ui).unwrap();
            let client = client.with_frame_timeout(Duration::from_secs(4));
            let options = super::super::Options::parse(
                &["--ipc".into(), root.to_str().unwrap().into()],
                "--ipc",
            )
            .unwrap();
            let stop = AtomicBool::new(false);
            thread::scope(|scope| {
                let worker = scope
                    .spawn(|| super::super::run(server, || stop.load(Ordering::Relaxed), options));
                let result =
                    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| user(client)));
                stop.store(true, Ordering::Relaxed);
                worker.join().unwrap().unwrap();
                result.unwrap();
            });
        };
        exercise(&|client| {
            let list = client.plugins(None).unwrap();
            assert_eq!(list.plugins[0].state, PluginState::NotInstalled);
            let update = |operation, expected| {
                let reply = client
                    .plugins(Some(Command {
                        id: FOREGROUND.into(),
                        operation,
                    }))
                    .unwrap();
                assert_eq!(reply.error, None);
                assert_eq!(reply.plugins[0].state, expected);
                reply
            };
            update(Operation::Install, PluginState::InstalledDisabled);
            update(Operation::Enable, PluginState::InstalledEnabled);
            update(Operation::Disable, PluginState::InstalledDisabled);
            manifest(root, FOREGROUND, 12, true);
            assert_eq!(
                client.plugins(None).unwrap().plugins[0].state,
                PluginState::UpgradeAvailable
            );
            let reply = update(Operation::Upgrade, PluginState::InstalledDisabled);
            assert_eq!(reply.plugins[0].version, "0.0.1.12");
            update(Operation::Enable, PluginState::InstalledEnabled);
        });
        exercise(&|client| {
            let list = client.plugins(None).unwrap();
            assert_eq!(list.plugins[0].state, PluginState::InstalledEnabled);
            assert_eq!(list.plugins[0].version, "0.0.1.12");
            let reply = client
                .plugins(Some(Command {
                    id: FOREGROUND.into(),
                    operation: Operation::Uninstall,
                }))
                .unwrap();
            assert_eq!(reply.error, None);
            assert_eq!(reply.plugins[0].state, PluginState::NotInstalled);
        });
        exercise(&|client| {
            assert_eq!(
                client.plugins(None).unwrap().plugins[0].state,
                PluginState::NotInstalled
            );
        });
    }
}
