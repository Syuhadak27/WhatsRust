#![cfg(target_os = "macos")]
//! macOS-only integration: Dock visibility (menu-bar-only mode) via the
//! NSApp activation policy. The dependencies are declared in Cargo.toml
//! (objc2 + objc2-app-kit with the NSApplication feature).

use objc2_app_kit::{NSApplication, NSApplicationActivationPolicy};

/// Show the Dock icon with a regular activation policy, or hide it
/// (accessory policy: menu-bar/tray icon only, no Dock icon).
pub fn apply_dock_visibility(show_dock: bool) {
    let Some(mtm) = objc2::MainThreadMarker::new() else { return };
    let app = NSApplication::sharedApplication(mtm);
    app.setActivationPolicy(if show_dock {
        NSApplicationActivationPolicy::Regular
    } else {
        NSApplicationActivationPolicy::Accessory
    });
}
