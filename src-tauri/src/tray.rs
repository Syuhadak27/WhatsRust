use tray_icon::{
    menu::{Menu, MenuEvent, MenuItem, PredefinedMenuItem},
    Icon, MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent,
};

pub struct Tray {
    pub tray: TrayIcon,
    pub show_item: MenuItem,
    pub settings_item: MenuItem,
    pub reload_item: MenuItem,
    pub quit_item: MenuItem,
}

pub enum TrayCommand {
    Show,
    Settings,
    Reload,
    Quit,
}

impl Tray {
    pub fn new() -> Result<Self, Box<dyn std::error::Error>> {
        let menu = Menu::new();
        let show_item = MenuItem::new("Show / Hide", true, None);
        let settings_item = MenuItem::new("Settings...", true, None);
        let reload_item = MenuItem::new("Reload", true, None);
        let quit_item = MenuItem::new("Quit", true, None);
        menu.append(&show_item)?;
        menu.append(&settings_item)?;
        menu.append(&PredefinedMenuItem::separator())?;
        menu.append(&reload_item)?;
        menu.append(&PredefinedMenuItem::separator())?;
        menu.append(&quit_item)?;

        let (rgba, w, h) = crate::icons::load_rgba(crate::icons::tray_icon(false)).ok_or("icon")?;
        let icon = Icon::from_rgba(rgba, w, h)?;
        let tray = TrayIconBuilder::new()
            .with_menu(Box::new(menu))
            .with_tooltip("whatRust")
            .with_icon(icon)
            .with_icon_as_template(cfg!(target_os = "macos"))
            .build()?;

        Ok(Self { tray, show_item, settings_item, reload_item, quit_item })
    }

    /// Push the unread count to the tray: swaps the badge icon and puts the
    /// number in the tooltip (the icon alone is easy to miss).
    pub fn set_unread(&self, count: u32) {
        if let Some((rgba, w, h)) = crate::icons::load_rgba(crate::icons::tray_icon(count > 0)) {
            if let Ok(icon) = Icon::from_rgba(rgba, w, h) {
                let _ = self.tray.set_icon(Some(icon));
                let _ = self.tray.set_icon_as_template(cfg!(target_os = "macos"));
            }
        }
        let tooltip = if count > 0 {
            let shown = if count > 99 { "99+".to_owned() } else { count.to_string() };
            format!("whatRust — {shown} unread")
        } else {
            "whatRust".to_owned()
        };
        let _ = self.tray.set_tooltip(Some(tooltip));
    }

    pub fn set_visible(&self, visible: bool) {
        let _ = self.tray.set_visible(visible);
    }

    pub fn poll_event(&self) -> Option<TrayCommand> {
        if let Ok(event) = MenuEvent::receiver().try_recv() {
            if event.id == self.show_item.id() { return Some(TrayCommand::Show); }
            if event.id == self.settings_item.id() { return Some(TrayCommand::Settings); }
            if event.id == self.reload_item.id() { return Some(TrayCommand::Reload); }
            if event.id == self.quit_item.id() { return Some(TrayCommand::Quit); }
        }
        // Left-click on the tray icon itself toggles the window (right
        // button opens the menu on most platforms and must not toggle).
        if let Ok(event) = TrayIconEvent::receiver().try_recv() {
            if let TrayIconEvent::Click { button, button_state, .. } = event {
                if button == MouseButton::Left && button_state == MouseButtonState::Up {
                    return Some(TrayCommand::Show);
                }
            }
        }
        None
    }
}
