use std::path::PathBuf;

/// Show a native toast. Honors the master notifications toggle, the
/// focused-window and quiet-hours settings, and the app lock, recording
/// every outcome in the in-memory diagnostics history the settings page
/// displays. `force` (the test notification) bypasses the
/// focused/quiet-hours gates but not the master toggle or the lock.
pub fn show_with_icon(title: &str, body: &str, icon_path: Option<PathBuf>, force: bool) {
    let settings = crate::app::current_settings();
    let (visible, locked) = crate::app::state()
        .lock()
        .map(|s| (s.visible, s.locked))
        .unwrap_or((true, false));

    let reject = |reason: &str| {
        crate::app::record_notification_history("suppressed", Some(reason));
    };

    if locked {
        reject("locked");
        return;
    }
    if !settings.notifications {
        reject("notifications_disabled");
        return;
    }
    if !force && visible && !settings.notify_when_focused {
        reject("foreground_disabled");
        return;
    }
    if !force && settings.quiet_hours {
        if let Some((h, m)) = crate::util::local_hhmm() {
            let now = h * 60 + m;
            let start = crate::util::parse_hhmm(&settings.quiet_start).unwrap_or(22 * 60);
            let end = crate::util::parse_hhmm(&settings.quiet_end).unwrap_or(8 * 60);
            if crate::util::in_window(now, start, end) {
                reject("quiet_hours");
                return;
            }
        }
    }

    let title = title.trim();
    let body = body.trim();
    let mut n = notify_rust::Notification::new();
    n.summary(if title.is_empty() { "whatRust" } else { title })
        .body(body)
        .appname("whatRust");
    #[cfg(not(target_os = "macos"))]
    {
        // Every toast carries the badge notification icon (icon-2 design);
        // a per-message sender picture no longer replaces it. Falls back
        // to the sender icon, then the theme name, if the bundled icon
        // cannot be written to disk.
        let effective = crate::icons::notification_icon_path().or(icon_path);
        match effective.as_ref() {
            Some(p) => {
                n.icon(p.to_string_lossy().as_ref());
            }
            None => {
                n.icon("whatrust");
            }
        }
    }
    #[cfg(target_os = "macos")]
    let _ = &icon_path; // macOS toasts use the app bundle icon (new icon.icns)
    match n.show() {
        Ok(_) => crate::app::record_notification_history("activated", None),
        Err(e) => {
            eprintln!("whatRust: notification failed: {e}");
            crate::app::record_notification_history("failed", Some("send_failed"));
            crate::app::diagnostics_log(&format!("notification failed: {e}"));
        }
    }
}

pub fn show(title: &str, body: &str) {
    show_with_icon(title, body, None, false);
}
