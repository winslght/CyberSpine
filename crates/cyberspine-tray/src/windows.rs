//! Native tray adapter for a host that already runs a Windows message loop.

use tray_icon::menu::{self, CheckMenuItem, Menu, MenuEvent, MenuId, MenuItem};
use tray_icon::{Icon, TrayIcon, TrayIconBuilder};

use crate::{TrayAdapter, TrayIntent, TrayMenu};

mod diagnostics;
mod host;
mod lifecycle;
mod status_window;

/// Open the existing managed resident log without creating or modifying it.
pub fn open_resident_log() -> std::io::Result<std::fs::File> {
    diagnostics::open_resident_log()
}

/// Open the directory used by the tray's diagnostic files in Explorer.
pub fn open_log_directory() -> std::io::Result<()> {
    diagnostics::open_log_directory()
}

pub use crate::autostart::{Click as StartupClick, MenuState as StartupState};
pub use crate::host::recording_row;

/// Read or change the same current-user startup registration as the tray menu.
pub fn sign_in_startup(
    launcher: &std::path::Path,
    previous: Option<StartupState>,
    click: Option<StartupClick>,
) -> StartupState {
    let tray = launcher.with_file_name("cyberspine-tray.exe");
    let mut registration = crate::autostart::RunEntry {
        tray: &tray,
        launcher,
    };
    match click {
        Some(click) => StartupState::click(click, &mut registration),
        None => StartupState::read(&registration, previous),
    }
}

pub fn run_host() -> Result<(), Box<dyn std::error::Error>> {
    run_with_args(&[])
}

/// Starts the single tray and its managed resident, including on sign-in.
pub fn run_with_args(args: &[std::ffi::OsString]) -> Result<(), Box<dyn std::error::Error>> {
    use crate::resident_launch;

    let startup = resident_launch::StartupArgs::parse(args)?;
    let tray = std::env::current_exe()?;
    startup.validate_launcher(&resident_launch::sibling_launcher(&tray), |path| {
        path.canonicalize()
    })?;
    let trigger = host::duplicate_event().map_err(|error| {
        std::io::Error::new(
            error.kind(),
            format!("Cannot create duplicate-start signal ({})", error.kind()),
        )
    })?;
    let Some(_instance) = resident_launch::claim_tray().map_err(|error| {
        std::io::Error::new(
            error.kind(),
            format!("Cannot claim the tray instance ({})", error.kind()),
        )
    })?
    else {
        host::signal(&trigger);
        return Ok(());
    };
    host::run(&tray, &trigger, &startup.resident)
}

pub fn report_failure(error: &dyn std::error::Error) {
    diagnostics::fatal(&error.to_string());
}

pub struct WindowsTray {
    icon: TrayIcon,
    intents: Vec<(MenuId, TrayIntent)>,
}

impl WindowsTray {
    /// Call on the host's message-loop thread and keep the adapter on that thread.
    pub fn new(icon: Icon, menu: TrayMenu) -> Result<Self, Box<dyn std::error::Error>> {
        let tooltip = menu.tooltip_text();
        let (menu, intents) = build_menu(menu)?;
        let icon = create_icon(icon, tooltip, menu)?;
        Ok(Self { icon, intents })
    }

    /// Resolve a host-delivered event against the current menu's IDs.
    pub fn intent_for(&self, event: &MenuEvent) -> TrayIntent {
        self.intents
            .iter()
            .find_map(|(id, intent)| (id == &event.id).then_some(*intent))
            .unwrap_or(TrayIntent::None)
    }
}

impl TrayAdapter for WindowsTray {
    type Error = Box<dyn std::error::Error>;

    fn update_menu(&mut self, menu: TrayMenu) -> Result<(), Self::Error> {
        let tooltip = menu.tooltip_text();
        let (menu, intents) = build_menu(menu)?;
        self.icon.set_tooltip(Some(tooltip))?;
        self.icon.set_menu(Some(Box::new(menu)));
        self.intents = intents;
        Ok(())
    }
}

fn create_icon(icon: Icon, tooltip: &str, menu: Menu) -> tray_icon::Result<TrayIcon> {
    TrayIconBuilder::new()
        .with_icon(icon)
        .with_tooltip(tooltip)
        .with_menu(Box::new(menu))
        .with_menu_on_left_click(false)
        .build()
}

fn build_menu(model: TrayMenu) -> menu::Result<(Menu, Vec<(MenuId, TrayIntent)>)> {
    let menu = Menu::new();
    let mut intents = Vec::new();
    for entry in model.entries() {
        if let Some(checked) = entry.checked {
            let item = CheckMenuItem::new(entry.label, entry.enabled(), checked, None);
            menu.append(&item)?;
        } else {
            let item = MenuItem::new(entry.label, entry.enabled(), None);
            menu.append(&item)?;
            if entry.enabled() {
                intents.push((item.id().clone(), entry.intent()));
            }
        }
    }
    Ok((menu, intents))
}
