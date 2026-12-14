//! Native tray adapter for a host that already runs a Windows message loop.

use tray_icon::menu::{self, CheckMenuItem, Menu, MenuEvent, MenuId, MenuItem};
use tray_icon::{Icon, TrayIcon, TrayIconBuilder};

use crate::{TrayAdapter, TrayIntent, TrayMenu};

mod host;
mod status_window;
pub use host::run as run_host;

/// Handles the standalone tray's startup arguments, then runs the tray host.
pub fn run_with_args(args: &[std::ffi::OsString]) -> Result<(), Box<dyn std::error::Error>> {
    use crate::resident_launch;

    if let Some(launcher) = resident_launch::requested_launcher(args)? {
        resident_launch::start(launcher)?;
    }
    if let Some(_instance) = resident_launch::claim_tray()? {
        run_host()?;
    }
    Ok(())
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
