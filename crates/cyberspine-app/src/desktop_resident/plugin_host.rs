//! Local perception packages and their persisted lifecycle.
mod process;

use super::plugins::{APP_WINDOW, APP_WINDOW_NAME, FOREGROUND, WINDOW};
use cyberspine_core::plugin::{Body, PROTOCOL, Priority, Signal, valid_id};
use cyberspine_ipc::{
    plugins::{
        Command, Details, Failure, Handler, Operation, PluginPermissions, PluginProcess, Reply,
        USAGE_RECORDING, USAGE_WINDOW_TITLES, UsageRecording,
    },
    today::{PerceptionPlugin, PluginState},
};
use process::{Entry, Reading, Reason, Supervisor, Tick};
use rusqlite::{
    Connection, OpenFlags, OptionalExtension, Transaction, TransactionBehavior, params,
};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    fs::{self, OpenOptions},
    io::{self, ErrorKind, Read},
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

#[derive(Clone, PartialEq, Eq, Deserialize, Serialize)]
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
    copy_local: bool,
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
    invitation_resolved: bool,
}

impl PluginHost {
    pub(super) fn open(root: &Path, adapters: &[AdapterRegistration]) -> Result<Self, Failure> {
        let packages = root.join("plugin-installed");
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
        let tx = db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|_| Failure::Storage)?;
        tx.execute_batch(
            "CREATE TABLE IF NOT EXISTS plugin_v1 (id TEXT PRIMARY KEY, installed TEXT);
             CREATE TABLE IF NOT EXISTS usage_invitation (
                 id INTEGER PRIMARY KEY CHECK (id = 1)
             )",
        )
        .map_err(|_| Failure::Storage)?;
        let schema: u32 = tx
            .pragma_query_value(None, "user_version", |row| row.get(0))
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
            let materialize_legacy = schema == 0 || saved.is_none();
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
            if let Some(item) = &installed {
                let path = package_path(&packages, &item.manifest);
                let retired = retired_path(&path);
                if check_directory(&packages).is_ok()
                    && check_directory(&retired).is_ok()
                    && path
                        .symlink_metadata()
                        .is_err_and(|error| error.kind() == ErrorKind::NotFound)
                {
                    fs::rename(retired, &path).map_err(|_| Failure::Storage)?;
                }
                if materialize_legacy && item.manifest.entry.is_none() {
                    // Older declarative installs held only a manifest in SQLite.
                    materialize_manifest(&packages, &item.manifest)?;
                }
            }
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
        if schema < 2 {
            let foreground = slots
                .get(FOREGROUND)
                .and_then(|slot| Self::installed_item(&packages, FOREGROUND, slot));
            let window = slots
                .get(WINDOW)
                .and_then(|slot| Self::installed_item(&packages, WINDOW, slot));
            let was_recording = foreground.is_some_and(|foreground| {
                foreground.enabled
                    && window.is_some_and(|window| {
                        window.enabled
                            && (window.window_with_process || foreground.manifest.entry.is_none())
                    })
            });
            // The old combined switch did not grant title-only consent. A
            // legacy foreground switch alone never admitted collection.
            for (id, enabled) in [(FOREGROUND, was_recording), (WINDOW, false)] {
                if let Some(item) = slots.get_mut(id).and_then(|slot| slot.installed.as_mut()) {
                    if schema == 0 && id == FOREGROUND && item.enabled {
                        // A fresh DB can be seeded by an explicit CLI opt-in.
                        continue;
                    }
                    item.enabled = enabled;
                    item.window_with_process = false;
                    Self::save(&tx, id, Some(item))?;
                }
            }
            if slots
                .get(FOREGROUND)
                .and_then(|slot| slot.installed.as_ref())
                .is_some_and(|item| item.enabled)
            {
                Self::resolve_invitation(&tx)?;
            }
            tx.pragma_update(None, "user_version", 2)
                .map_err(|_| Failure::Storage)?;
        }
        let invitation_resolved = tx
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM usage_invitation WHERE id = 1)",
                [],
                |row| row.get(0),
            )
            .map_err(|_| Failure::Storage)?;
        tx.commit().map_err(|_| Failure::Storage)?;
        Ok(Self {
            catalog: root.join("plugin-catalog"),
            packages,
            process: Supervisor::default(),
            process_revision: None,
            db,
            slots,
            invitation_resolved,
        })
    }

    fn local_package(&self, id: &str) -> Result<Option<Manifest>, Failure> {
        let path = self.catalog.join(id);
        if !directory_present(&self.catalog).map_err(|_| Failure::InvalidPackage)?
            || !directory_present(&path).map_err(|_| Failure::InvalidPackage)?
        {
            return Ok(None);
        }
        read_manifest(&path, id)
            .map(Some)
            .map_err(|_| Failure::InvalidPackage)
    }

    fn installed(&self, id: &str) -> Option<&Installed> {
        Self::installed_item(&self.packages, id, self.slots.get(id)?)
    }

    fn installed_item<'a>(packages: &Path, id: &str, slot: &'a Slot) -> Option<&'a Installed> {
        let item = slot.installed.as_ref()?;
        let path = package_path(packages, &item.manifest);
        check_directory(packages).ok()?;
        check_directory(&path).ok()?;
        (read_manifest(&path, id).ok()? == item.manifest).then_some(item)
    }

    pub(super) fn change(&mut self, command: Command) -> Result<(), Failure> {
        match (command.id.as_str(), command.operation) {
            (USAGE_RECORDING, Operation::InspectRecording) => return Ok(()),
            (USAGE_RECORDING, Operation::DismissInvitation) => {
                return self.commit_changes(Vec::new(), true);
            }
            (APP_WINDOW, operation)
            | (USAGE_RECORDING, operation @ (Operation::Enable | Operation::Disable)) => {
                return self.change_app_window(operation);
            }
            (USAGE_WINDOW_TITLES, Operation::Enable | Operation::Disable) => {
                return self.change(Command {
                    id: WINDOW.into(),
                    ..command
                });
            }
            _ => {}
        }
        let (&id, _) = self
            .slots
            .get_key_value(command.id.as_str())
            .ok_or(Failure::UnknownPlugin)?;
        if id == FOREGROUND && command.operation == Operation::Disable {
            return self.change_app_window(Operation::Disable);
        }
        if id == WINDOW
            && command.operation == Operation::Enable
            && self.state(FOREGROUND) != PluginState::InstalledEnabled
        {
            return Err(Failure::Unavailable);
        }
        let mut changes: Vec<_> = self.plan(id, command.operation)?.into_iter().collect();
        if id == FOREGROUND
            && matches!(command.operation, Operation::Uninstall | Operation::Upgrade)
            && self.slots[WINDOW].installed.is_some()
        {
            changes.extend(self.plan(WINDOW, Operation::Disable)?);
        }
        let resolves_invitation = id == FOREGROUND && command.operation == Operation::Enable;
        self.commit_changes(changes, resolves_invitation)
    }

    fn plan(&self, id: &'static str, operation: Operation) -> Result<Option<Change>, Failure> {
        let slot = &self.slots[id];
        let installed = self.installed(id);
        let mut copy_local = false;
        let next = match operation {
            Operation::InspectRecording | Operation::DismissInvitation => {
                return Err(Failure::UnknownPlugin);
            }
            Operation::Install if installed.is_some() => return Err(Failure::AlreadyInstalled),
            Operation::Install => {
                let local = self.local_package(id)?;
                copy_local = local.is_some();
                Some(Installed {
                    manifest: local.unwrap_or_else(|| slot.bundled.clone()),
                    enabled: false,
                    window_with_process: false,
                    stopped: None,
                })
            }
            Operation::Uninstall => {
                slot.installed.as_ref().ok_or(Failure::NotInstalled)?;
                None
            }
            Operation::Enable | Operation::Disable => {
                let enabled = operation == Operation::Enable;
                let current = if enabled {
                    installed
                } else {
                    slot.installed.as_ref()
                };
                let mut next = current.cloned().ok_or(Failure::NotInstalled)?;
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
                copy_local = true;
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
            copy_local,
        )?))
    }

    fn next_change(
        &self,
        id: &'static str,
        next: Option<Installed>,
        replaces_package: bool,
        copy_local: bool,
    ) -> Result<Change, Failure> {
        Ok(Change {
            id,
            next,
            generation: self.slots[id]
                .generation
                .checked_add(1)
                .ok_or(Failure::Storage)?,
            replaces_package,
            copy_local,
        })
    }

    fn change_app_window(&mut self, operation: Operation) -> Result<(), Failure> {
        let changes = self.plan_app_window(operation)?;
        self.commit_changes(
            changes,
            matches!(operation, Operation::Enable | Operation::Disable),
        )
    }

    fn plan_app_window(&self, operation: Operation) -> Result<Vec<Change>, Failure> {
        let mut changes = Vec::new();
        let mut upgrading = false;
        for id in [FOREGROUND, WINDOW] {
            let slot = &self.slots[id];
            let installed = self.installed(id);
            let change = match (operation, installed) {
                (Operation::Enable, None) if id == WINDOW && slot.installed.is_some() => None,
                (Operation::Enable, installed) => {
                    if installed.is_none() && slot.installed.is_some() {
                        return Err(Failure::NotInstalled);
                    }
                    // Preserve legacy partial installs using only bundled adapters.
                    let mut next = installed.cloned().unwrap_or_else(|| Installed {
                        manifest: slot.bundled.clone(),
                        enabled: false,
                        window_with_process: false,
                        stopped: None,
                    });
                    if installed.is_some() && (id == WINDOW || next.enabled) {
                        continue;
                    }
                    next.enabled = id == FOREGROUND;
                    next.window_with_process = false;
                    next.stopped = None;
                    Some(self.next_change(id, Some(next), installed.is_none(), false)?)
                }
                (Operation::Disable | Operation::Uninstall | Operation::Upgrade, _)
                    if slot.installed.is_none() =>
                {
                    None
                }
                (Operation::Install, Some(_)) => None,
                (Operation::Upgrade, None) => self.plan(id, Operation::Disable)?,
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
        match (operation, changes.is_empty(), upgrading) {
            (Operation::Upgrade, _, false) => Err(Failure::NoUpgrade),
            (Operation::Install, true, _) => Err(Failure::AlreadyInstalled),
            (Operation::Uninstall, true, _) => Err(Failure::NotInstalled),
            _ => Ok(changes),
        }
    }

    fn resolve_invitation(db: &Connection) -> Result<(), Failure> {
        db.execute("INSERT OR IGNORE INTO usage_invitation (id) VALUES (1)", [])
            .map(|_| ())
            .map_err(|_| Failure::Storage)
    }

    fn commit_changes(
        &mut self,
        changes: Vec<Change>,
        resolve_invitation: bool,
    ) -> Result<(), Failure> {
        let resolve_invitation = resolve_invitation && !self.invitation_resolved;
        if changes.is_empty() && !resolve_invitation {
            return Ok(());
        }
        if changes.iter().any(|change| change.id == FOREGROUND) {
            // Drop queued application events and release the process package
            // before moving directories or replying.
            self.stop_process(crate::mcp_stdio::clock().map_or(0, |now| now.unix_ms));
        }
        let mut staged = Vec::new();
        let mut retired = Vec::new();
        let persist = (|| {
            let transaction = Transaction::new_unchecked(&self.db, TransactionBehavior::Immediate)
                .map_err(|_| Failure::Storage)?;
            for change in &changes {
                if change.replaces_package {
                    if let Some(previous) = &self.slots[change.id].installed
                        && let Some(paths) = self.retire(&previous.manifest)?
                    {
                        retired.push(paths);
                    }
                    if let Some(next) = &change.next {
                        staged.push(self.stage(&next.manifest, change.copy_local)?);
                    }
                }
                Self::save(&transaction, change.id, change.next.as_ref())?;
            }
            if resolve_invitation {
                Self::resolve_invitation(&transaction)?;
            }
            transaction.commit().map_err(|_| Failure::Storage)
        })();
        if let Err(error) = persist {
            let mut recovered = true;
            for path in staged {
                recovered &= remove_package(&path).is_ok();
            }
            for (path, backup) in retired {
                recovered &= fs::rename(backup, path).is_ok();
            }
            return Err(if recovered { error } else { Failure::Storage });
        }

        self.invitation_resolved |= resolve_invitation;
        for change in changes {
            let slot = self.slots.get_mut(change.id).expect("existing plugin");
            slot.installed = change.next;
            slot.generation = change.generation;
            slot.latest = None;
            slot.last_sequence = 0;
        }
        let mut removed = true;
        for (_, backup) in retired {
            removed &= remove_package(&backup).is_ok();
        }
        removed.then_some(()).ok_or(Failure::PackageCleanup)
    }

    fn retire(&self, manifest: &Manifest) -> Result<Option<(PathBuf, PathBuf)>, Failure> {
        let path = package_path(&self.packages, manifest);
        if !directory_present(&self.packages).map_err(|_| Failure::Storage)?
            || !directory_present(&path).map_err(|_| Failure::Storage)?
        {
            return Ok(None);
        }
        let backup = retired_path(&path);
        remove_package(&backup).map_err(|_| Failure::Storage)?;
        fs::rename(&path, &backup).map_err(|_| Failure::Storage)?;
        Ok(Some((path, backup)))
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

    fn stage(&self, manifest: &Manifest, copy_local: bool) -> Result<PathBuf, Failure> {
        ensure_package_root(&self.packages)?;
        let path = package_path(&self.packages, manifest);
        remove_package(&path).map_err(|_| Failure::Storage)?;
        fs::create_dir(&path).map_err(|_| Failure::Storage)?;
        let result = (|| {
            let id = &manifest.id;
            if copy_local {
                check_directory(&self.catalog).map_err(|_| Failure::InvalidPackage)?;
                process::copy_package(&self.catalog.join(id), &path)
                    .map_err(|_| Failure::InvalidPackage)?;
            } else {
                write_manifest(&path, manifest)?;
            }
            if read_manifest(&path, id).ok().as_ref() != Some(manifest) {
                return Err(Failure::InvalidPackage);
            }
            Ok(())
        })();
        if let Err(error) = result {
            remove_package(&path).map_err(|_| Failure::Storage)?;
            return Err(error);
        }
        Ok(path)
    }

    pub(super) fn uses_process(&self) -> bool {
        self.installed(FOREGROUND)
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
        if self.state(FOREGROUND) != PluginState::InstalledEnabled {
            self.stop_process(wall);
            return None;
        }
        if revision != self.process_revision {
            self.process.invalidate_sample();
            self.process_revision = revision;
        }
        // state() above validates the installed directories and both switches.
        let slot = self.slots.get_mut(FOREGROUND).expect("foreground slot");
        let installed = slot.installed.as_ref().expect("installed");
        let entry = installed.manifest.entry.as_ref()?;
        let root = package_path(&self.packages, &installed.manifest);
        let result = self.process.tick(
            &root,
            entry,
            FOREGROUND,
            &mut slot.generation,
            Tick {
                wall,
                collect,
                reflex: installed.manifest.report_unavailable,
            },
        );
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
        match self.installed(id) {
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
            operation_applied: false,
            details: BTreeMap::new(),
            usage_recording: None,
        };
        for (&id, slot) in &self.slots {
            let Some(mut state) = applied(id) else {
                reply.error = Some(Failure::Busy);
                continue;
            };
            let local = show_upgrades
                .then(|| self.local_package(id).ok().flatten())
                .flatten();
            let installed = self.installed(id);
            if installed.is_none() {
                state = PluginState::NotInstalled;
            }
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

    pub(super) fn usage_recording(
        &self,
        applied: super::plugins::Selection,
        running: bool,
    ) -> UsageRecording {
        let enabled = self.state(FOREGROUND) == PluginState::InstalledEnabled;
        UsageRecording {
            enabled,
            recording: running && PluginState::enabled(applied.foreground),
            window_titles: enabled && self.state(WINDOW) == PluginState::InstalledEnabled,
            show_invitation: !enabled && !self.invitation_resolved,
        }
    }

    pub(super) fn store_inventory(&self, applied: impl Fn(&str) -> Option<PluginState>) -> Reply {
        let starting =
            self.state(FOREGROUND) == PluginState::InstalledEnabled && !self.foreground_ready();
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
        } else if reply.enabled.iter().any(|enabled| enabled == FOREGROUND) {
            PluginState::InstalledEnabled
        } else {
            PluginState::InstalledDisabled
        };
        let description = "记录前台应用及用时。可在对话页单独选择记录窗口标题。";
        if let Some(details) = reply.details.remove(FOREGROUND) {
            reply.details.insert(APP_WINDOW.into(), details);
        }
        let missing_member = [foreground, window]
            .iter()
            .any(|item| item.state == PluginState::NotInstalled);
        let details = reply.details.entry(APP_WINDOW.into()).or_default();
        details.missing_member = missing_member && state != PluginState::NotInstalled;
        if [FOREGROUND, WINDOW]
            .iter()
            .any(|id| self.slots[id].installed.is_some() && self.installed(id).is_none())
        {
            details.notice = Some("已安装的插件文件缺失或有改动。请重新安装。".into());
        }
        let versions: Vec<_> = [(FOREGROUND, foreground), (WINDOW, window)]
            .iter()
            .filter_map(|(id, item)| {
                (item.state == PluginState::UpgradeAvailable)
                    .then(|| self.local_package(id).ok().flatten())
                    .flatten()
                    .map(|manifest| manifest.version)
            })
            .collect();
        details.available_version = match versions.as_slice() {
            [] => None,
            [first, second] if first != second => {
                Some(format!("前台应用 {first}，窗口摘要 {second}"))
            }
            [first, ..] => Some(first.clone()),
        };
        if (missing_member
            && matches!(
                self.plan_app_window(Operation::Install),
                Err(Failure::InvalidPackage)
            ))
            || matches!(
                self.plan_app_window(Operation::Upgrade),
                Err(Failure::InvalidPackage)
            )
        {
            reply
                .details
                .entry(APP_WINDOW.into())
                .or_default()
                .package_error = Some(Failure::InvalidPackage.notice().into());
        }
        if reply
            .details
            .get(APP_WINDOW)
            .is_some_and(|details| *details == Details::default())
        {
            reply.details.remove(APP_WINDOW);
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
        if !signal.valid() || signal.plugin_id != adapter || self.installed(adapter).is_none() {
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

fn read_manifest(path: &Path, id: &str) -> io::Result<Manifest> {
    let invalid = || io::Error::from(ErrorKind::InvalidData);
    let file = open_package_file(&path.join("plugin.json"))?;
    if file.metadata()?.len() > MANIFEST_LIMIT as u64 {
        return Err(invalid());
    }
    let mut bytes = Vec::new();
    file.take(MANIFEST_LIMIT as u64 + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() > MANIFEST_LIMIT {
        return Err(invalid());
    }
    let manifest: Manifest = serde_json::from_slice(&bytes).map_err(|_| invalid())?;
    if !manifest.validate(id) {
        return Err(invalid());
    }
    if let Some(entry) = &manifest.entry {
        entry.program(path)?;
    }
    Ok(manifest)
}

fn open_package_file(path: &Path) -> io::Result<fs::File> {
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
    let file = options.open(path)?;
    let meta = file.metadata()?;
    if !meta.is_file() || !ordinary(&meta) {
        return Err(ErrorKind::InvalidInput.into());
    }
    Ok(file)
}

fn package_path(packages: &Path, manifest: &Manifest) -> PathBuf {
    packages.join(format!("{}-{}", manifest.id, manifest.version))
}

fn retired_path(path: &Path) -> PathBuf {
    let name = path.file_name().expect("package name").to_string_lossy();
    path.with_file_name(format!(".retired-{name}"))
}

fn ensure_package_root(path: &Path) -> Result<(), Failure> {
    match fs::create_dir(path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == ErrorKind::AlreadyExists => {
            check_directory(path).map_err(|_| Failure::Storage)
        }
        Err(_) => Err(Failure::Storage),
    }
}

fn directory_present(path: &Path) -> io::Result<bool> {
    match check_directory(path) {
        Ok(()) => Ok(true),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error),
    }
}

fn remove_package(path: &Path) -> io::Result<()> {
    if directory_present(path)? {
        fs::remove_dir_all(path)?;
    }
    Ok(())
}

fn write_manifest(path: &Path, manifest: &Manifest) -> Result<(), Failure> {
    let bytes = serde_json::to_vec(manifest).map_err(|_| Failure::Storage)?;
    fs::write(path.join("plugin.json"), bytes).map_err(|_| Failure::Storage)
}

fn materialize_manifest(packages: &Path, manifest: &Manifest) -> Result<(), Failure> {
    ensure_package_root(packages)?;
    let path = package_path(packages, manifest);
    match fs::create_dir(&path) {
        Ok(()) => {
            if let Err(error) = write_manifest(&path, manifest) {
                let _ = remove_package(&path);
                return Err(error);
            }
        }
        Err(error) if error.kind() == ErrorKind::AlreadyExists => {
            check_directory(&path).map_err(|_| Failure::Storage)?;
            if read_manifest(&path, &manifest.id).ok().as_ref() != Some(manifest) {
                return Err(Failure::Storage);
            }
        }
        Err(_) => return Err(Failure::Storage),
    }
    Ok(())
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

    fn change(host: &mut PluginHost, id: &str, operation: Operation) -> Result<(), Failure> {
        host.change(Command {
            id: id.into(),
            operation,
        })
    }

    fn installed_path(root: &Path, id: &str, patch: u32) -> PathBuf {
        root.join("plugin-installed")
            .join(format!("{id}-0.0.1.{patch}"))
    }

    #[test]
    fn installs_copies_upgrades_one_member_and_deletes_only_installed_files() {
        let scratch = Scratch::new();
        let root = &scratch.0;
        let source = manifest(root, FOREGROUND, 9, false);
        fs::write(source.with_file_name("readme.txt"), "old package").unwrap();
        manifest(root, WINDOW, 5, false);
        let adapters = Selection::default().registered();
        let mut host = PluginHost::open(root, &adapters).unwrap();
        change(&mut host, APP_WINDOW, Operation::Install).unwrap();
        let old = installed_path(root, FOREGROUND, 9);
        let window = installed_path(root, WINDOW, 5);
        assert_eq!(
            fs::read(old.join("plugin.json")).unwrap(),
            fs::read(&source).unwrap()
        );
        assert_eq!(
            fs::read_to_string(old.join("readme.txt")).unwrap(),
            "old package"
        );
        assert!(window.join("plugin.json").is_file());
        assert_eq!(host.state(FOREGROUND), PluginState::InstalledDisabled);

        change(&mut host, APP_WINDOW, Operation::Enable).unwrap();
        manifest(root, FOREGROUND, 10, true);
        fs::write(source.with_file_name("readme.txt"), "new package").unwrap();
        assert_eq!(
            fs::read_to_string(old.join("readme.txt")).unwrap(),
            "old package"
        );
        let list = host.store_inventory(|id| Some(host.state(id)));
        assert_eq!(
            list.details[APP_WINDOW].available_version.as_deref(),
            Some("0.0.1.10")
        );
        assert!(list.enabled.contains(&FOREGROUND.into()));
        change(&mut host, APP_WINDOW, Operation::Upgrade).unwrap();
        let new = installed_path(root, FOREGROUND, 10);
        assert!(!old.exists());
        assert!(window.join("plugin.json").is_file());
        assert_eq!(
            fs::read_to_string(new.join("readme.txt")).unwrap(),
            "new package"
        );
        assert_eq!(host.state(FOREGROUND), PluginState::InstalledDisabled);
        manifest(root, FOREGROUND, 9, false);
        assert_eq!(
            change(&mut host, APP_WINDOW, Operation::Upgrade),
            Err(Failure::NoUpgrade)
        );

        change(&mut host, APP_WINDOW, Operation::Uninstall).unwrap();
        assert!(!new.exists());
        assert!(!window.exists());
        assert!(source.is_file());
        assert_eq!(host.state(FOREGROUND), PluginState::NotInstalled);
    }

    #[test]
    fn missing_or_changed_installed_directory_overrides_saved_switches() {
        let scratch = Scratch::new();
        let root = &scratch.0;
        let adapters = Selection::default().registered();
        manifest(root, FOREGROUND, 5, false);
        let mut host = PluginHost::open(root, &adapters).unwrap();
        change(&mut host, APP_WINDOW, Operation::Install).unwrap();
        change(&mut host, APP_WINDOW, Operation::Enable).unwrap();
        fs::remove_dir_all(installed_path(root, FOREGROUND, 5)).unwrap();
        assert_eq!(host.state(FOREGROUND), PluginState::NotInstalled);
        assert!(!PluginState::enabled(
            Selection::for_collection(&host, 1000).window
        ));
        let reply = host.store_inventory(|id| Some(host.state(id)));
        assert!(reply.details[APP_WINDOW].missing_member);
        assert!(reply.enabled.is_empty() || !reply.enabled.iter().any(|id| id == FOREGROUND));
        assert_eq!(
            change(&mut host, APP_WINDOW, Operation::Enable),
            Err(Failure::NotInstalled)
        );
        drop(host);
        let mut host = PluginHost::open(root, &adapters).unwrap();
        assert_eq!(host.state(FOREGROUND), PluginState::NotInstalled);
        assert!(!installed_path(root, FOREGROUND, 5).exists());

        change(&mut host, APP_WINDOW, Operation::Install).unwrap();
        assert_eq!(host.state(FOREGROUND), PluginState::InstalledDisabled);
        change(&mut host, APP_WINDOW, Operation::Enable).unwrap();
        fs::write(
            installed_path(root, FOREGROUND, 5).join("plugin.json"),
            "{}",
        )
        .unwrap();
        assert_eq!(host.state(FOREGROUND), PluginState::NotInstalled);
        assert!(!PluginState::enabled(
            Selection::for_collection(&host, 1000).foreground
        ));
        change(&mut host, APP_WINDOW, Operation::Disable).unwrap();
        let restored = installed_path(root, FOREGROUND, 5).join("plugin.json");
        fs::copy(
            root.join("plugin-catalog")
                .join(FOREGROUND)
                .join("plugin.json"),
            &restored,
        )
        .unwrap();
        for id in [FOREGROUND, WINDOW] {
            assert_eq!(host.state(id), PluginState::InstalledDisabled);
        }
        fs::write(restored, "{}").unwrap();
        change(&mut host, APP_WINDOW, Operation::Install).unwrap();
        assert_eq!(host.state(FOREGROUND), PluginState::InstalledDisabled);
    }

    #[test]
    fn package_changes_restore_files_if_the_database_rejects_the_operation() {
        let scratch = Scratch::new();
        let root = &scratch.0;
        let adapters = Selection::default().registered();
        let mut host = PluginHost::open(root, &adapters).unwrap();
        manifest(root, FOREGROUND, 2, false);
        change(&mut host, APP_WINDOW, Operation::Install).unwrap();
        manifest(root, FOREGROUND, 3, false);
        manifest(root, WINDOW, 3, false);
        host.db
            .execute_batch(
                "CREATE TEMP TRIGGER reject_window BEFORE UPDATE ON plugin_v1
             WHEN NEW.id = 'window-perception'
             BEGIN SELECT RAISE(ABORT, 'test storage error'); END;",
            )
            .unwrap();

        for operation in [Operation::Upgrade, Operation::Uninstall] {
            assert_eq!(
                change(&mut host, APP_WINDOW, operation),
                Err(Failure::Storage)
            );
            assert!(
                installed_path(root, FOREGROUND, 2)
                    .join("plugin.json")
                    .is_file()
            );
            assert!(
                installed_path(root, WINDOW, 1)
                    .join("plugin.json")
                    .is_file()
            );
            assert!(!installed_path(root, FOREGROUND, 3).exists());
            assert!(!installed_path(root, WINDOW, 3).exists());
        }
    }

    #[test]
    fn reopen_restores_a_retired_directory_if_the_database_still_selects_it() {
        let scratch = Scratch::new();
        let root = &scratch.0;
        let adapters = Selection::for_platform(true, true, true).registered();
        drop(PluginHost::open(root, &adapters).unwrap());
        let path = installed_path(root, FOREGROUND, 1);
        let backup = retired_path(&path);
        fs::rename(&path, &backup).unwrap();

        let host = PluginHost::open(root, &adapters).unwrap();
        assert!(path.join("plugin.json").is_file());
        assert!(!backup.exists());
        assert_eq!(host.state(FOREGROUND), PluginState::InstalledEnabled);
    }

    #[test]
    fn bad_manifest_and_traversing_entry_leave_no_installed_package() {
        let scratch = Scratch::new();
        let root = &scratch.0;
        let adapters = Selection::default().registered();
        let mut host = PluginHost::open(root, &adapters).unwrap();
        let path = manifest(root, FOREGROUND, 2, false);
        let original: serde_json::Value =
            serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        let mut bad_version = original.clone();
        bad_version["version"] = serde_json::json!("0.0.1.02");
        let mut traversal = original;
        traversal["protocol"] = serde_json::json!(2);
        traversal["entry"] = serde_json::json!({"command": "../outside.py", "args": []});
        traversal["permissions"] = serde_json::json!({
            "foreground_app": true, "window_title": false, "network": false
        });
        fs::write(root.join("plugin-catalog").join("outside.py"), "").unwrap();
        for bad in [serde_json::json!({}), bad_version, traversal] {
            fs::write(&path, serde_json::to_vec(&bad).unwrap()).unwrap();
            assert_eq!(
                change(&mut host, APP_WINDOW, Operation::Install),
                Err(Failure::InvalidPackage)
            );
            assert!(!installed_path(root, FOREGROUND, 2).exists());
            assert!(!installed_path(root, WINDOW, 1).exists());
        }
    }

    #[cfg(unix)]
    #[test]
    fn package_links_are_rejected_on_install_and_never_followed_on_uninstall() {
        use std::os::unix::fs::symlink;
        let scratch = Scratch::new();
        let root = &scratch.0;
        let adapters = Selection::default().registered();
        let mut host = PluginHost::open(root, &adapters).unwrap();
        let source = manifest(root, FOREGROUND, 7, false);
        let outside = root.join("outside");
        fs::create_dir(&outside).unwrap();
        fs::write(outside.join("keep.txt"), "keep").unwrap();
        let link = source.with_file_name("link");
        symlink(&outside, &link).unwrap();
        assert_eq!(
            change(&mut host, APP_WINDOW, Operation::Install),
            Err(Failure::InvalidPackage)
        );
        assert!(!installed_path(root, FOREGROUND, 7).exists());
        fs::remove_file(link).unwrap();
        change(&mut host, APP_WINDOW, Operation::Install).unwrap();
        let installed = installed_path(root, FOREGROUND, 7);
        fs::remove_dir_all(&installed).unwrap();
        symlink(&outside, &installed).unwrap();
        assert_eq!(host.state(FOREGROUND), PluginState::NotInstalled);
        assert_eq!(
            change(&mut host, APP_WINDOW, Operation::Uninstall),
            Err(Failure::Storage)
        );
        assert_eq!(
            fs::read_to_string(outside.join("keep.txt")).unwrap(),
            "keep"
        );
        assert!(installed_path(root, WINDOW, 1).is_dir());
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
        assert_eq!(host.state(WINDOW), PluginState::InstalledDisabled);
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
    fn app_window_switch_rolls_back_both_on_save_error() {
        let scratch = Scratch::new();
        let adapters = Selection::for_platform(true, false, false).registered();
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
        assert!(pending.enabled.is_empty());

        change(&mut host, Operation::Disable).unwrap();
        assert!(read(&host).enabled.is_empty());
        change(&mut host, Operation::Enable).unwrap();
        assert_eq!(read(&host).enabled, [FOREGROUND]);
        host.change(Command {
            id: WINDOW.into(),
            operation: Operation::Enable,
        })
        .unwrap();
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
    fn usage_invitation_and_title_choices_survive_restart() {
        let scratch = Scratch::new();
        let adapters = Selection::for_platform(true, false, false).registered();
        let open = || PluginHost::open(&scratch.0, &adapters).unwrap();
        let status = |host: &PluginHost| {
            let applied = Selection::for_collection(host, 1000);
            host.usage_recording(applied, true)
        };
        let mut host = open();
        assert!(status(&host).show_invitation);
        assert!(!status(&host).enabled);
        assert!(!status(&host).window_titles);
        assert_eq!(
            change(&mut host, USAGE_WINDOW_TITLES, Operation::Enable),
            Err(Failure::Unavailable)
        );

        host.db
            .execute_batch(
                "CREATE TEMP TRIGGER reject_dismiss BEFORE INSERT ON usage_invitation
             BEGIN SELECT RAISE(ABORT, 'test storage error'); END;",
            )
            .unwrap();
        assert_eq!(
            change(&mut host, USAGE_RECORDING, Operation::Enable),
            Err(Failure::Storage)
        );
        assert!(!status(&host).enabled);
        assert!(status(&host).show_invitation);
        host.db
            .execute_batch("DROP TRIGGER reject_dismiss")
            .unwrap();

        change(&mut host, USAGE_RECORDING, Operation::DismissInvitation).unwrap();
        drop(host);
        let mut host = open();
        assert!(!status(&host).show_invitation);
        assert!(!status(&host).recording);
        change(&mut host, USAGE_RECORDING, Operation::Enable).unwrap();
        assert!(status(&host).recording);
        assert!(!status(&host).window_titles);

        change(&mut host, USAGE_WINDOW_TITLES, Operation::Enable).unwrap();
        drop(host);
        let mut host = open();
        assert!(status(&host).recording);
        assert!(status(&host).window_titles);

        change(&mut host, USAGE_RECORDING, Operation::Disable).unwrap();
        drop(host);
        let mut host = open();
        assert!(!status(&host).recording);
        assert!(!status(&host).window_titles);
        assert!(!status(&host).show_invitation);
        change(&mut host, USAGE_RECORDING, Operation::Enable).unwrap();
        assert!(status(&host).recording);
        assert!(!status(&host).window_titles);
    }

    #[test]
    fn legacy_pair_keeps_only_previously_active_application_recording() {
        for had_window in [false, true] {
            let scratch = Scratch::new();
            let adapters = Selection::for_platform(true, false, false).registered();
            let open = || PluginHost::open(&scratch.0, &adapters).unwrap();
            let mut host = open();
            change(&mut host, APP_WINDOW, Operation::Enable).unwrap();
            if had_window {
                change(&mut host, WINDOW, Operation::Enable).unwrap();
            }
            host.db.pragma_update(None, "user_version", 1).unwrap();
            host.db
                .execute_batch("DROP TABLE usage_invitation")
                .unwrap();
            drop(host);

            let host = open();
            let applied = Selection::for_collection(&host, 1000);
            let state = host.usage_recording(applied, true);
            assert_eq!(state.recording, had_window);
            assert_eq!(state.show_invitation, !had_window);
            assert!(!state.window_titles);
        }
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
            let usage = |operation| {
                let reply = client
                    .plugins(Some(Command {
                        id: USAGE_RECORDING.into(),
                        operation,
                    }))
                    .unwrap();
                assert_eq!(reply.error, None);
                reply.usage_recording.unwrap()
            };
            assert!(usage(Operation::InspectRecording).show_invitation);
            assert!(!usage(Operation::DismissInvitation).show_invitation);
            assert!(!usage(Operation::InspectRecording).enabled);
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
                assert!(reply.operation_applied);
                assert_eq!(reply.plugins[0].state, expected);
                reply
            };
            let installed = update(Operation::Install, PluginState::InstalledDisabled);
            assert_eq!(installed.plugins[0].version, "0.0.1.1");
            assert!(installed.enabled.is_empty());
            assert_eq!(
                update(Operation::Enable, PluginState::InstalledEnabled).enabled,
                [FOREGROUND]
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
                    assert!(reply.operation_applied);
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
