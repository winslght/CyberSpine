//! Native tray adapter for a host that already runs a Windows message loop.

use tray_icon::menu::{self, CheckMenuItem, Menu, MenuEvent, MenuId, MenuItem};
use tray_icon::{Icon, TrayIcon, TrayIconBuilder};

use crate::{TrayAdapter, TrayIntent, TrayMenu};

pub struct WindowsTray {
    icon: TrayIcon,
    intents: Vec<(MenuId, TrayIntent)>,
}

impl WindowsTray {
    /// Call on the host's message-loop thread and keep the adapter on that thread.
    pub fn new(icon: Icon, menu: TrayMenu) -> Result<Self, Box<dyn std::error::Error>> {
        let tooltip = menu.tooltip_text();
        let (menu, intents) = build_menu(menu)?;
        let icon = TrayIconBuilder::new()
            .with_icon(icon)
            .with_tooltip(tooltip)
            .with_menu(Box::new(menu))
            .with_menu_on_left_click(false)
            .build()?;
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
