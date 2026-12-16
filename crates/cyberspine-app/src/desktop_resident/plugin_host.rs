//! Local perception packages and their persisted lifecycle.
mod process;

use super::plugins::{APP_WINDOW, APP_WINDOW_NAME, FOREGROUND, WINDOW};
use cyberspine_core::plugin::{Body, PROTOCOL, Priority, Signal, valid_id};
use cyberspine_ipc::{
    plugins::{
        Command, Details, Failure, Handler, Operation, PluginPermissions, PluginProcess, Reply,
    },
    today::{PerceptionPlugin, PluginState},
};
use process::{Entry, Reading, Reason, Supervisor, Tick};
use rusqlite::{Connection, OpenFlags, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    fs::{self, OpenOptions},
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    entry: Option<Entry>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    permissions: Option<PluginPermissions>,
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
            entry: None,
            permissions: None,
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
        let shape = match (self.protocol, &self.entry, &self.permissions) {
            (PROTOCOL, None, None) => true,
            (2, Some(entry), Some(permissions)) => {
                id == FOREGROUND
                    && entry.valid()
                    && permissions.foreground_app
                    && !permissions.window_title
                    && !permissions.network
            }
            _ => false,
        };
        shape
            && valid_id(&self.id)
            && self.id == id
            && self.release().is_some()
            && self.category == "perception"
            && display_text(&self.name, 120)
            && display_text(&self.description, 240)
            && valid_id(&self.icon)
    }

    fn process_info(&self) -> Option<PluginProcess> {
        let entry = self.entry.as_ref()?;
        let mut text = String::new();
        if entry.interpreter.is_some() {
            text.push_str("Python 3 · ");
        }
        text.push_str(&entry.command);
        for arg in &entry.args {
            text.push(' ');
            text.push_str(&serde_json::Value::String(arg.clone()).to_string());
        }
        Some(PluginProcess {
            entry: text,
            permissions: self.permissions.clone()?,
        })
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
    // Old installs could have a saved window switch that was dormant under v2.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    window_with_process: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    stopped: Option<Reason>,
}

struct Change {
    id: &'static str,
    next: Option<Installed>,
    generation: u64,
    replaces_package: bool,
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
    packages: PathBuf,
    process: Supervisor,
    process_revision: Option<(cyberspine_ipc::ControlRevision, u64)>,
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
                                window_with_process: false,
                                stopped: None,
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
            packages: root.join("plugin-installed"),
            process: Supervisor::default(),
            process_revision: None,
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
        if !manifest.validate(id) {
            return Err(Failure::InvalidPackage);
        }
        if let Some(entry) = &manifest.entry {
            entry
                .program(&self.catalog.join(id))
                .map_err(|_| Failure::InvalidPackage)?;
        }
        Ok(Some(manifest))
    }

    pub(super) fn change(&mut self, command: Command) -> Result<(), Failure> {
        if command.id == APP_WINDOW {
            return self.change_app_window(command.operation);
        }
        let (&id, _) = self
            .slots
            .get_key_value(command.id.as_str())
            .ok_or(Failure::UnknownPlugin)?;
        let change = self.plan(id, command.operation)?;
        self.commit_changes(change.into_iter().collect())
    }

    fn plan(&self, id: &'static str, operation: Operation) -> Result<Option<Change>, Failure> {
        let slot = &self.slots[id];
        let installed = slot.installed.as_ref();
        let next = match operation {
            Operation::Install if installed.is_some() => return Err(Failure::AlreadyInstalled),
            Operation::Install => Some(Installed {
                manifest: self
                    .local_package(id)?
                    .unwrap_or_else(|| slot.bundled.clone()),
                enabled: false,
                window_with_process: false,
                stopped: None,
            }),
            Operation::Uninstall => {
                installed.ok_or(Failure::NotInstalled)?;
                None
            }
            Operation::Enable | Operation::Disable => {
                let mut next = installed.cloned().ok_or(Failure::NotInstalled)?;
                let enabled = operation == Operation::Enable;
                if next.enabled == enabled {
                    return Ok(None);
                }
                next.enabled = enabled;
                next.window_with_process = false;
                next.stopped = None;
                Some(next)
            }
            Operation::Upgrade => {
                let current = installed.ok_or(Failure::NotInstalled)?;
                let manifest = self
                    .local_package(id)?
                    .filter(|manifest| is_upgrade(&current.manifest, manifest))
                    .ok_or(Failure::NoUpgrade)?;
                Some(Installed {
                    manifest,
                    enabled: false,
                    window_with_process: false,
                    stopped: None,
                })
            }
        };
        Ok(Some(self.next_change(
            id,
            next,
            matches!(
                operation,
                Operation::Install | Operation::Upgrade | Operation::Uninstall
            ),
        )?))
    }

    fn next_change(
        &self,
        id: &'static str,
        next: Option<Installed>,
        replaces_package: bool,
    ) -> Result<Change, Failure> {
        Ok(Change {
            id,
            next,
            generation: self.slots[id]
                .generation
                .checked_add(1)
                .ok_or(Failure::Storage)?,
            replaces_package,
        })
    }

    fn change_app_window(&mut self, operation: Operation) -> Result<(), Failure> {
        let changes = self.plan_app_window(operation)?;
        self.commit_changes(changes)
    }

    fn plan_app_window(&self, operation: Operation) -> Result<Vec<Change>, Failure> {
        let mut changes = Vec::new();
        let mut upgrading = false;
        for id in [FOREGROUND, WINDOW] {
            let slot = &self.slots[id];
            let change = match (operation, &slot.installed) {
                (Operation::Enable, installed) => {
                    // When repairing an old partial install, only use built-in
                    // collectors for the missing pieces. Install is where the
                    // user sees and accepts any local process package.
                    let mut next = installed.clone().unwrap_or_else(|| Installed {
                        manifest: slot.bundled.clone(),
                        enabled: false,
                        window_with_process: false,
                        stopped: None,
                    });
                    let window_with_process = id == WINDOW && self.uses_process();
                    if next.enabled && next.window_with_process == window_with_process {
                        continue;
                    }
                    next.enabled = true;
                    next.window_with_process = window_with_process;
                    next.stopped = None;
                    Some(self.next_change(id, Some(next), installed.is_none())?)
                }
                (Operation::Disable | Operation::Uninstall | Operation::Upgrade, None)
                | (Operation::Install, Some(_)) => None,
                (Operation::Upgrade, Some(_)) => match self.plan(id, Operation::Upgrade) {
                    Ok(change) => {
                        upgrading = true;
                        change
                    }
                    Err(Failure::NoUpgrade) => self.plan(id, Operation::Disable)?,
                    Err(error) => return Err(error),
                },
                _ => self.plan(id, operation)?,
            };
            changes.extend(change);
        }
        if operation == Operation::Upgrade && !upgrading {
            return Err(Failure::NoUpgrade);
        }
        Ok(changes)
    }

    fn commit_changes(&mut self, changes: Vec<Change>) -> Result<(), Failure> {
        if changes.is_empty() {
            return Ok(());
        }
        let mut staged = Vec::new();
        let persist = (|| {
            for change in &changes {
                if change.replaces_package
                    && let Some(next) = change
                        .next
                        .as_ref()
                        .filter(|item| item.manifest.entry.is_some())
                {
                    staged.push(self.stage(&next.manifest)?);
                }
            }
            let transaction = self.db.transaction().map_err(|_| Failure::Storage)?;
            for change in &changes {
                Self::save(&transaction, change.id, change.next.as_ref())?;
            }
            transaction.commit().map_err(|_| Failure::Storage)
        })();
        if let Err(error) = persist {
            for path in staged {
                let _ = fs::remove_dir_all(path);
            }
            return Err(error);
        }

        for change in changes {
            let id = change.id;
            if id == FOREGROUND {
                self.stop_process(crate::mcp_stdio::clock().map_or(0, |now| now.unix_ms));
            }
            if change.replaces_package
                && let Some(previous) = self.slots[id]
                    .installed
                    .as_ref()
                    .filter(|item| item.manifest.entry.is_some())
            {
                let _ = fs::remove_dir_all(self.package_path(&previous.manifest));
            }
            let slot = self.slots.get_mut(id).expect("existing plugin");
            slot.installed = change.next;
            slot.generation = change.generation;
            slot.latest = None;
            slot.last_sequence = 0;
        }
        Ok(())
    }

    fn save(db: &Connection, id: &str, installed: Option<&Installed>) -> Result<(), Failure> {
        let rows = db
            .execute(
                "UPDATE plugin_v1 SET installed = ?2 WHERE id = ?1",
                params![id, encode(installed)?],
            )
            .map_err(|_| Failure::Storage)?;
        (rows == 1).then_some(()).ok_or(Failure::Storage)
    }

    fn package_path(&self, manifest: &Manifest) -> PathBuf {
        self.packages
            .join(format!("{}-{}", manifest.id, manifest.version))
    }

    fn stage(&self, manifest: &Manifest) -> Result<PathBuf, Failure> {
        match fs::create_dir(&self.packages) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(_) => return Err(Failure::Storage),
        }
        check_directory(&self.packages).map_err(|_| Failure::Storage)?;
        let path = self.package_path(manifest);
        // This release is not referenced by the current install. A leftover
        // directory can only be from an interrupted install or uninstall.
        match fs::remove_dir_all(&path) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(_) => return Err(Failure::Storage),
        }
        fs::create_dir(&path).map_err(|_| Failure::Storage)?;
        let result =
            process::copy_package(&self.catalog.join(&manifest.id), &path).and_then(|_| {
                manifest
                    .entry
                    .as_ref()
                    .expect("process package")
                    .program(&path)
            });
        if result.is_err() {
            let _ = fs::remove_dir_all(&path);
            return Err(Failure::InvalidPackage);
        }
        Ok(path)
    }

    pub(super) fn uses_process(&self) -> bool {
        self.slots[FOREGROUND]
            .installed
            .as_ref()
            .is_some_and(|item| item.manifest.entry.is_some())
    }

    pub(super) fn foreground_ready(&self) -> bool {
        self.state(FOREGROUND) == PluginState::InstalledEnabled
            && (!self.uses_process() || self.process.ready())
    }

    pub(super) fn stop_process(&mut self, wall: i64) {
        self.process.stop(wall);
    }

    pub(super) fn tick_process(
        &mut self,
        wall: i64,
        collect: bool,
        revision: Option<(cyberspine_ipc::ControlRevision, u64)>,
    ) -> Option<String> {
        if self.state(WINDOW) != PluginState::InstalledEnabled {
            self.stop_process(wall);
            return None;
        }
        if revision != self.process_revision {
            self.process.invalidate_sample();
            self.process_revision = revision;
        }
        let slot = self.slots.get(FOREGROUND)?;
        let installed = slot.installed.as_ref().filter(|item| item.enabled)?;
        installed.manifest.entry.as_ref()?;
        let root = self.package_path(&installed.manifest);
        let clean = check_directory(&self.packages)
            .and_then(|_| check_directory(&root))
            .is_ok();
        let slot = self.slots.get_mut(FOREGROUND).expect("foreground slot");
        let installed = slot.installed.as_ref().expect("installed");
        let entry = installed.manifest.entry.as_ref().expect("process entry");
        let reflex = installed.manifest.report_unavailable;
        let result = if clean {
            self.process.tick(
                &root,
                entry,
                FOREGROUND,
                &mut slot.generation,
                Tick {
                    wall,
                    collect,
                    reflex,
                },
            )
        } else {
            self.process.stop(wall);
            Err(Reason::CannotStart)
        };
        match result {
            Ok(Reading::App(app)) => Some(app),
            Ok(Reading::Reflex | Reading::Unavailable | Reading::NoSample) => None,
            Err(reason) => {
                let mut next = installed.clone();
                next.enabled = false;
                next.stopped = Some(reason);
                slot.installed = Some(next.clone());
                if Self::save(&self.db, FOREGROUND, Some(&next)).is_err() {
                    eprintln!("plugin_host could not save disabled state after process failure");
                }
                None
            }
        }
    }

    fn state(&self, id: &str) -> PluginState {
        match &self.slots[id].installed {
            Some(installed)
                if installed.enabled
                    && (id != WINDOW || installed.window_with_process || !self.uses_process()) =>
            {
                PluginState::InstalledEnabled
            }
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
            details: BTreeMap::new(),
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
            let manifest = if let Some(installed) = installed {
                if local
                    .as_ref()
                    .is_some_and(|next| is_upgrade(&installed.manifest, next))
                {
                    state = PluginState::UpgradeAvailable;
                }
                &installed.manifest
            } else {
                local.as_ref().unwrap_or(&slot.bundled)
            };
            reply.plugins.push(manifest.view(state));
            if show_upgrades && id == FOREGROUND {
                let process = manifest.process_info();
                let upgrade_process = if state == PluginState::UpgradeAvailable {
                    local.and_then(|next| next.process_info())
                } else {
                    None
                };
                let stopped = installed.and_then(|item| item.stopped);
                let notice = stopped
                    .map(|reason| format!("前台应用读取已停止。{}", reason.notice()))
                    .or_else(|| self.process.notice.map(|reason| reason.notice().into()));
                if process.is_some() || upgrade_process.is_some() || notice.is_some() {
                    reply.details.insert(
                        id.into(),
                        Details {
                            process,
                            upgrade_process,
                            notice,
                            ..Details::default()
                        },
                    );
                }
            }
        }
        reply
    }

    pub(super) fn store_inventory(&self, applied: impl Fn(&str) -> Option<PluginState>) -> Reply {
        let starting = [FOREGROUND, WINDOW]
            .iter()
            .all(|id| self.state(id) == PluginState::InstalledEnabled)
            && !self.foreground_ready();
        let foreground_state = applied(FOREGROUND).filter(|_| !starting);
        let window_state = applied(WINDOW);
        let mut reply = self.inventory(
            |id| match id {
                FOREGROUND => foreground_state.or_else(|| Some(self.state(id))),
                WINDOW => window_state.or_else(|| Some(self.state(id))),
                _ => applied(id),
            },
            true,
        );
        let [foreground, window] = reply.plugins.as_slice() else {
            return Reply::failed(Failure::Unavailable);
        };
        if foreground_state.is_none() || window_state.is_none() {
            // Keep the card actionable while runtime state cannot be confirmed.
            reply.error = Some(Failure::Busy);
            reply.enabled.retain(|id| match id.as_str() {
                FOREGROUND => foreground_state.is_some(),
                WINDOW => window_state.is_some(),
                _ => true,
            });
        }
        let state = if [foreground, window]
            .iter()
            .all(|item| item.state == PluginState::NotInstalled)
        {
            PluginState::NotInstalled
        } else if [foreground, window]
            .iter()
            .any(|item| item.state == PluginState::UpgradeAvailable)
        {
            PluginState::UpgradeAvailable
        } else if [FOREGROUND, WINDOW]
            .iter()
            .all(|id| reply.enabled.iter().any(|enabled| enabled == id))
        {
            PluginState::InstalledEnabled
        } else {
            PluginState::InstalledDisabled
        };
        let description = "记录正在使用的应用，读取当前窗口的摘要。";
        if let Some(mut details) = reply.details.remove(FOREGROUND) {
            if foreground.state == PluginState::NotInstalled && state != PluginState::NotInstalled {
                details.process = None;
            }
            reply.details.insert(APP_WINDOW.into(), details);
        }
        if (self.state(FOREGROUND) == PluginState::InstalledEnabled)
            != (self.state(WINDOW) == PluginState::InstalledEnabled)
        {
            reply
                .details
                .entry(APP_WINDOW.into())
                .or_default()
                .notice
                .get_or_insert_with(|| {
                    "之前只开了一项，后台已停止采集。打开卡片开关后，两项会一起开启。".into()
                });
        }
        let package_operation = if state == PluginState::NotInstalled {
            Operation::Install
        } else {
            Operation::Upgrade
        };
        if let Err(Failure::InvalidPackage) = self.plan_app_window(package_operation) {
            reply
                .details
                .entry(APP_WINDOW.into())
                .or_default()
                .package_error =
                Some("本地插件包无法读取或格式不对。请检查插件目录里的文件。".into());
        }
        reply.plugins = vec![PerceptionPlugin {
            id: APP_WINDOW.into(),
            name: APP_WINDOW_NAME.into(),
            description: description.into(),
            icon: "apps".into(),
            version: if foreground.state == PluginState::NotInstalled
                && window.state != PluginState::NotInstalled
            {
                window.version.clone()
            } else {
                foreground.version.clone()
            },
            category: "perception".into(),
            state,
        }];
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

fn is_upgrade(current: &Manifest, next: &Manifest) -> bool {
    next.protocol >= current.protocol && next.release() > current.release()
}

fn check_directory(path: &Path) -> std::io::Result<()> {
    let meta = path.symlink_metadata()?;
    if meta.is_dir() && ordinary(&meta) {
        Ok(())
    } else {
        Err(std::io::ErrorKind::InvalidInput.into())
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

    #[test]
    fn app_window_switch_recovers_partial_state_and_rolls_back_both_on_save_error() {
        let scratch = Scratch::new();
        let adapters = Selection::for_platform(true, false, true).registered();
        let mut host = PluginHost::open(&scratch.0, &adapters).unwrap();
        let change = |host: &mut PluginHost, operation| {
            host.change(Command {
                id: APP_WINDOW.into(),
                operation,
            })
        };
        let read = |host: &PluginHost| {
            let selection = Selection::for_collection(host, 1000);
            host.store_inventory(|id| selection.state(id))
        };
        let initial = read(&host);
        assert_eq!(initial.plugins.len(), 1);
        assert_eq!(initial.plugins[0].id, APP_WINDOW);
        assert!(initial.enabled.is_empty());

        let pending = host.store_inventory(|id| (id == FOREGROUND).then(|| host.state(id)));
        assert_eq!(pending.error, Some(Failure::Busy));
        assert_eq!(pending.plugins.len(), 1);
        assert_eq!(pending.enabled, [FOREGROUND]);

        change(&mut host, Operation::Disable).unwrap();
        assert!(read(&host).enabled.is_empty());
        change(&mut host, Operation::Enable).unwrap();
        assert_eq!(read(&host).enabled, [FOREGROUND, WINDOW]);
        host.db
            .execute_batch(
                "CREATE TEMP TRIGGER reject_window BEFORE UPDATE ON plugin_v1
             WHEN NEW.id = 'window-perception'
             BEGIN SELECT RAISE(ABORT, 'test storage error'); END;",
            )
            .unwrap();
        assert_eq!(change(&mut host, Operation::Disable), Err(Failure::Storage));
        assert_eq!(read(&host).enabled, [FOREGROUND, WINDOW]);
        drop(host);

        let mut host = PluginHost::open(&scratch.0, &adapters).unwrap();
        assert_eq!(read(&host).enabled, [FOREGROUND, WINDOW]);
        change(&mut host, Operation::Disable).unwrap();
        assert!(read(&host).enabled.is_empty());
        drop(host);
        assert!(
            read(&PluginHost::open(&scratch.0, &adapters).unwrap())
                .enabled
                .is_empty()
        );
    }

    #[test]
    fn app_window_store_reports_invalid_package_before_offering_changes() {
        let scratch = Scratch::new();
        let adapters = Selection::default().registered();
        let mut host = PluginHost::open(&scratch.0, &adapters).unwrap();
        let list = |host: &PluginHost| host.store_inventory(|id| Some(host.state(id)));
        let change = |host: &mut PluginHost, operation| {
            host.change(Command {
                id: APP_WINDOW.into(),
                operation,
            })
        };

        let path = manifest(&scratch.0, FOREGROUND, 12, false);
        fs::write(&path, "{}").unwrap();
        let reply = list(&host);
        assert_eq!(reply.plugins[0].state, PluginState::NotInstalled);
        assert!(reply.details[APP_WINDOW].package_error.is_some());
        assert_eq!(
            change(&mut host, Operation::Install),
            Err(Failure::InvalidPackage)
        );

        fs::remove_file(path).unwrap();
        fs::remove_dir(scratch.0.join("plugin-catalog").join(FOREGROUND)).unwrap();
        change(&mut host, Operation::Install).unwrap();
        assert_eq!(list(&host).plugins[0].version, "0.0.1.1");
        assert_eq!(
            change(&mut host, Operation::Upgrade),
            Err(Failure::NoUpgrade)
        );

        manifest(&scratch.0, FOREGROUND, 12, false);
        let path = manifest(&scratch.0, WINDOW, 12, false);
        fs::write(path, "{}").unwrap();
        let reply = list(&host);
        assert_eq!(reply.plugins[0].state, PluginState::UpgradeAvailable);
        assert_eq!(reply.plugins[0].version, "0.0.1.1");
        assert!(reply.details[APP_WINDOW].package_error.is_some());
        assert_eq!(
            change(&mut host, Operation::Upgrade),
            Err(Failure::InvalidPackage)
        );
        change(&mut host, Operation::Uninstall).unwrap();
        assert_eq!(list(&host).plugins[0].state, PluginState::NotInstalled);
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
            assert_eq!(list.plugins.len(), 1);
            assert_eq!(list.plugins[0].id, APP_WINDOW);
            assert_eq!(list.plugins[0].name, APP_WINDOW_NAME);
            assert_eq!(list.plugins[0].state, PluginState::NotInstalled);
            assert_eq!(list.plugins[0].version, "0.0.1.1");
            let update = |operation, expected| {
                let reply = client
                    .plugins(Some(Command {
                        id: APP_WINDOW.into(),
                        operation,
                    }))
                    .unwrap();
                assert_eq!(reply.error, None);
                assert_eq!(reply.plugins[0].state, expected);
                reply
            };
            let installed = update(Operation::Install, PluginState::InstalledDisabled);
            assert_eq!(installed.plugins[0].version, "0.0.1.1");
            assert!(installed.enabled.is_empty());
            assert_eq!(
                update(Operation::Enable, PluginState::InstalledEnabled).enabled,
                [FOREGROUND, WINDOW]
            );
            assert!(
                update(Operation::Disable, PluginState::InstalledDisabled)
                    .enabled
                    .is_empty()
            );
            manifest(root, FOREGROUND, 12, true);
            let available = client.plugins(None).unwrap();
            assert_eq!(available.plugins[0].state, PluginState::UpgradeAvailable);
            assert_eq!(available.plugins[0].version, "0.0.1.1");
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
                    id: APP_WINDOW.into(),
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
        #[cfg(target_os = "linux")]
        {
            let source = Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../examples/plugins/foreground-perception");
            let package = root.join("plugin-catalog").join(FOREGROUND);
            for file in ["plugin.json", "foreground.py"] {
                fs::copy(source.join(file), package.join(file)).unwrap();
            }
            exercise(&|client| {
                let list = client.plugins(None).unwrap();
                assert_eq!(
                    list.details[APP_WINDOW].process.as_ref().unwrap().entry,
                    "Python 3 · foreground.py"
                );
                for operation in [Operation::Install, Operation::Enable] {
                    let reply = client
                        .plugins(Some(Command {
                            id: APP_WINDOW.into(),
                            operation,
                        }))
                        .unwrap();
                    assert_eq!(
                        reply.error,
                        (operation == Operation::Enable).then_some(Failure::Busy)
                    );
                }
                let deadline = Instant::now() + Duration::from_secs(8);
                loop {
                    let list = client.plugins(None).unwrap();
                    let card = &list.plugins[0];
                    if let Some(reason) = list.details[APP_WINDOW].notice.as_deref() {
                        assert_eq!(card.state, PluginState::InstalledDisabled);
                        assert!(list.enabled.is_empty());
                        assert!(reason.contains(Reason::UnsupportedPlatform.notice()));
                        break;
                    }
                    assert!(
                        Instant::now() < deadline,
                        "reference process did not report platform status"
                    );
                }
            });
            exercise(&|client| {
                let list = client.plugins(None).unwrap();
                assert_eq!(list.plugins[0].state, PluginState::InstalledDisabled);
                assert!(list.enabled.is_empty());
                assert!(
                    list.details[APP_WINDOW]
                        .notice
                        .as_deref()
                        .unwrap()
                        .contains(Reason::UnsupportedPlatform.notice())
                );
                let stopped = client
                    .plugins(Some(Command {
                        id: APP_WINDOW.into(),
                        operation: Operation::Disable,
                    }))
                    .unwrap();
                assert_eq!(stopped.error, None);
                assert!(stopped.enabled.is_empty());
            });
        }
    }
}
