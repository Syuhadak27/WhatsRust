use std::path::PathBuf;
use std::sync::OnceLock;

pub const TRAY_NORMAL: &[u8] = include_bytes!("../icons/tray.png");
pub const TRAY_UNREAD: &[u8] = include_bytes!("../icons/tray-unread.png");
#[cfg(target_os = "macos")]
pub const TRAY_NORMAL_MAC: &[u8] = include_bytes!("../icons/tray-macos-template.png");
#[cfg(target_os = "macos")]
pub const TRAY_UNREAD_MAC: &[u8] = include_bytes!("../icons/tray-macos-template-unread.png");

pub fn tray_icon(unread: bool) -> &'static [u8] {
    #[cfg(target_os = "macos")]
    { if unread { TRAY_UNREAD_MAC } else { TRAY_NORMAL_MAC } }
    #[cfg(not(target_os = "macos"))]
    { if unread { TRAY_UNREAD } else { TRAY_NORMAL } }
}

pub fn load_rgba(bytes: &[u8]) -> Option<(Vec<u8>, u32, u32)> {
    let img = image::load_from_memory(bytes).ok()?.into_rgba8();
    let (w, h) = img.dimensions();
    Some((img.into_raw(), w, h))
}

/// Icon shown on every native notification toast: the app mark with the
/// red unread badge (generated from the root `icon-2.png` design).
pub const NOTIFICATION_ICON: &[u8] = include_bytes!("../icons/notification.png");

/// Materialize the embedded notification icon to the cache directory
/// (notify-rust needs a real file path on Linux/Windows) and return it.
pub fn notification_icon_path() -> Option<PathBuf> {
    static PATH: OnceLock<Option<PathBuf>> = OnceLock::new();
    PATH.get_or_init(|| {
        let dir = crate::paths::notif_icons_dir();
        std::fs::create_dir_all(&dir).ok()?;
        let path = dir.join("app-notification.png");
        std::fs::write(&path, NOTIFICATION_ICON).ok()?;
        Some(path)
    })
    .clone()
}
