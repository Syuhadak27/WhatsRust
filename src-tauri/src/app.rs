use crate::{
    config::{LockConfig, Settings, WindowState},
    tray::{Tray, TrayCommand},
};
use cef::*;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use winit::application::ApplicationHandler;
use winit::dpi::PhysicalSize;
use winit::event::WindowEvent;
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop};
use winit::keyboard::{KeyCode, ModifiersState, PhysicalKey};
use winit::window::{Window, WindowId};

#[derive(Debug)]
pub struct PendingIcon {
    /// sha256(title + \0 + body) hex prefix used as the cache file stem.
    pub key: String,
    pub at: Instant,
}

#[derive(Default)]
pub struct SharedState {
    pub unread: u32,
    pub visible: bool,
    pub should_quit: bool,
    /// Pending URL to navigate the main browser to (e.g. settings page).
    pub navigate_to: Option<String>,
    /// The main browser, handed to us by `LifeSpanHandler::on_after_created`.
    /// Kept here because CEF creates it asynchronously on macOS (see
    /// `create_browser`), so there is no return value to hold onto.
    pub browser: Option<Browser>,
    /// Latest client-area size in **physical** pixels, recorded by winit.
    pub window_size: Option<(u32, u32)>,
    /// Set by `Resized`; consumed outside the winit handler by `apply_resize`.
    pub pending_resize: bool,
    /// Set by `ScaleFactorChanged`; consumed by `apply_resize`.
    pub scale_changed: bool,
    /// The one live copy of the settings. Loaded once at startup and
    /// replaced (with `settings_version` bumped) by every `set_settings`
    /// from the UI, so toggles apply immediately instead of after restart.
    pub settings: Settings,
    pub settings_version: u64,
    /// Proxy the browser process actually started with ("" = none). The UI
    /// compares this against the saved proxy to know a restart is needed.
    pub proxy_in_use: String,
    /// CEF download id -> saved file path (for open/reveal commands).
    pub downloads: HashMap<i32, PathBuf>,
    /// Recent notification outcomes for the diagnostics page:
    /// {time (epoch s), account_id, status, reason}.
    pub notif_history: Vec<serde_json::Value>,
    /// Last integration report from the WhatsApp page (mounted/detector/…).
    pub integration: serde_json::Value,
    /// Sender icon handed over by `notification_icon`, waiting to be
    /// paired with the matching `notify` (Windows native-toast path).
    pub pending_icon: Option<PendingIcon>,
    /// App-lock state: true while the lock screen owns the browser.
    pub locked: bool,
    pub lock_attempts: u32,
    pub lockout_until: Option<Instant>,
    pub last_activity: Option<Instant>,
    /// Bumped on lock/unlock so stale page-side notification epochs die.
    pub notif_epoch: u64,
    /// Dropped files waiting for the debounce window, then streamed into
    /// the page through `__whatrustDropFeed`.
    pub pending_drops: Vec<PathBuf>,
    pub drop_deadline: Option<Instant>,
}

static STATE: std::sync::OnceLock<Arc<Mutex<SharedState>>> = std::sync::OnceLock::new();
pub fn state() -> Arc<Mutex<SharedState>> {
    STATE
        .get_or_init(|| {
            let settings = Settings::load();
            let proxy_in_use = settings.proxy_in_use();
            let lock_cfg = LockConfig::load();
            let locked = lock_cfg.enabled() && lock_cfg.lock_on_launch;
            Arc::new(Mutex::new(SharedState {
                visible: true,
                settings,
                proxy_in_use,
                locked,
                last_activity: Some(Instant::now()),
                ..Default::default()
            }))
        })
        .clone()
}

/// The current settings (fresh after every UI save).
pub fn current_settings() -> Settings {
    state()
        .lock()
        .map(|s| s.settings.clone())
        .unwrap_or_else(|_| Settings::load())
}

fn epoch_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// Append a line to the diagnostic log file (data dir/whatrust.log) and
/// echo it to stderr. This is the `dlog` channel for page diagnostics.
pub fn diagnostics_log(msg: &str) {
    let clean: String = msg.chars().map(|c| if c == '\n' || c == '\r' { ' ' } else { c }).take(500).collect();
    eprintln!("[whatRust] {clean}");
    use std::io::Write;
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(crate::paths::log_file()) {
        let _ = writeln!(f, "{} {clean}", epoch_secs());
    }
}

/// Record one notification outcome for the diagnostics page.
pub fn record_notification_history(status: &str, reason: Option<&str>) {
    let entry = serde_json::json!({
        "time": epoch_secs(),
        "account_id": crate::paths::current_account_id(),
        "status": status,
        "reason": reason,
    });
    if let Ok(mut s) = state().lock() {
        s.notif_history.push(entry);
        if s.notif_history.len() > 50 {
            s.notif_history.remove(0);
        }
    }
}

/// Run JavaScript in the main frame (used for drop streaming, download
/// toasts and the blur hotkey). No-op until the browser exists.
pub fn execute_main_js(code: &str) {
    let browser = state().lock().ok().and_then(|s| s.browser.clone());
    if let Some(b) = browser {
        if let Some(frame) = b.main_frame() {
            frame.execute_java_script(
                Some(&CefString::from(code)),
                Some(&CefString::from("https://web.whatsapp.com")),
                0,
            );
        }
    }
}

fn mime_for(path: &std::path::Path) -> &'static str {
    match path.extension().and_then(|e| e.to_str()).map(|e| e.to_ascii_lowercase()).as_deref() {
        Some("png") => "image/png",
        Some("jpg") | Some("jpeg") => "image/jpeg",
        Some("gif") => "image/gif",
        Some("webp") => "image/webp",
        Some("bmp") => "image/bmp",
        Some("svg") => "image/svg+xml",
        Some("mp4") => "video/mp4",
        Some("mov") => "video/quicktime",
        Some("3gp") => "video/3gpp",
        Some("webm") => "video/webm",
        Some("mkv") => "video/x-matroska",
        Some("avi") => "video/x-msvideo",
        Some("pdf") => "application/pdf",
        Some("zip") => "application/zip",
        Some("mp3") => "audio/mpeg",
        Some("ogg") => "audio/ogg",
        Some("wav") => "audio/wav",
        Some("txt") => "text/plain",
        Some("json") => "application/json",
        _ => "application/octet-stream",
    }
}

static DROP_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

/// Stream OS-dropped (or clipboard-pasted) files into the WhatsApp page
/// through the `__whatrustDropFeed` protocol the bridge injector speaks:
/// begin/chunk(batched base64)/end per file, then one commit.
pub fn stream_files_to_page(paths: &[PathBuf]) {
    use serde_json::json;
    let drop_id = DROP_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let mut sent_any = false;
    let mut file_idx: u64 = 0;
    for path in paths {
        let Ok(meta) = std::fs::metadata(path) else { continue };
        if !meta.is_file() {
            continue;
        }
        if meta.len() > 200 * 1024 * 1024 {
            diagnostics_log(&format!("drop: skipping oversized file {}", path.display()));
            continue;
        }
        let Ok(bytes) = std::fs::read(path) else { continue };
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| "file".to_owned());
        let send = |v: serde_json::Value| {
            let code = format!(
                "window.__whatrustDropFeed&&window.__whatrustDropFeed({});",
                serde_json::to_string(&v).unwrap_or_default()
            );
            execute_main_js(&code);
        };
        send(json!({
            "op": "begin", "drop": drop_id, "file": file_idx,
            "name": name, "type": mime_for(path), "size": bytes.len(),
        }));
        let mut parts: Vec<serde_json::Value> = Vec::new();
        for chunk in bytes.chunks(48 * 1024) {
            parts.push(serde_json::Value::String(crate::util::b64_encode(chunk)));
            if parts.len() >= 6 {
                send(json!({"op": "chunk", "drop": drop_id, "file": file_idx, "parts": parts}));
                parts = Vec::new();
            }
        }
        if !parts.is_empty() {
            send(json!({"op": "chunk", "drop": drop_id, "file": file_idx, "parts": parts}));
        }
        send(json!({"op": "end", "drop": drop_id, "file": file_idx}));
        sent_any = true;
        file_idx += 1;
    }
    if sent_any {
        let code = format!(
            "window.__whatrustDropFeed&&window.__whatrustDropFeed({});",
            serde_json::to_string(&json!({"op": "commit", "drop": drop_id, "files": file_idx}))
                .unwrap_or_default()
        );
        execute_main_js(&code);
    }
}

/// Name of a detected tiling window manager (Linux), for the title-bar
/// setting subtitle and its "auto" behavior.
pub fn tiling_wm_name() -> Option<String> {
    if !cfg!(target_os = "linux") {
        return None;
    }
    for key in ["XDG_CURRENT_DESKTOP", "DESKTOP_SESSION", "XDG_SESSION_DESKTOP"] {
        if let Ok(v) = std::env::var(key) {
            let lower = v.to_ascii_lowercase();
            for wm in ["sway", "hyprland", "i3", "qtile", "bspwm", "awesome"] {
                if lower.contains(wm) {
                    return Some(v);
                }
            }
        }
    }
    None
}

/// Apply the custom app icon (Settings -> Appearance) to the window icon
/// on Windows/Linux. On macOS the Dock icon is bundle-bound and is left
/// alone.
fn apply_window_icon(window: &Arc<Window>, settings: &Settings) {
    if settings.custom_icon {
        if let Ok(bytes) = std::fs::read(crate::paths::custom_icon_file()) {
            if let Ok(img) = image::load_from_memory(&bytes) {
                let rgba = img.into_rgba8();
                let (w, h) = rgba.dimensions();
                if let Ok(icon) = winit::window::Icon::from_rgba(rgba.into_raw(), w, h) {
                    window.set_window_icon(Some(icon));
                }
            }
        }
    } else {
        window.set_window_icon(None);
    }
}

pub struct WhatRustApp {
    window: Option<Arc<Window>>,
    tray: Option<Tray>,
    /// Last unread count pushed to the tray, so we don't rebuild the icon
    /// on every event-loop pump.
    tray_unread: u32,
    window_state: WindowState,
    modifiers: ModifiersState,
    applied_settings_version: u64,
    last_ipc_poll: Instant,
    was_minimized: bool,
    last_persist_at: Instant,
    persist_dirty: bool,
    last_idle_check: Instant,
}

impl WhatRustApp {
    pub fn new() -> Self {
        if let Err(e) = crate::paths::ensure_dirs() {
            eprintln!("whatRust: cannot create data dirs: {e}");
        }
        let now = Instant::now();
        Self {
            window: None,
            tray: None,
            tray_unread: 0,
            window_state: WindowState::load(),
            modifiers: ModifiersState::empty(),
            // u64::MAX forces one apply_external_settings pass on the
            // first pump (tray visibility, dock policy, decorations).
            applied_settings_version: u64::MAX,
            last_ipc_poll: now,
            was_minimized: false,
            last_persist_at: now,
            persist_dirty: false,
            last_idle_check: now,
        }
    }

    pub fn run(&mut self) {
        let mut event_loop = match EventLoop::new() {
            Ok(l) => l,
            Err(e) => {
                eprintln!("whatRust: cannot create the event loop: {e}");
                std::process::exit(1);
            }
        };
        // macOS uses the timed pump loop below; other platforms use
        // WaitWithTimeout (see about_to_wait) — never Poll, which would
        // spin a CPU core at idle.
        #[cfg(target_os = "macos")]
        event_loop.set_control_flow(ControlFlow::Wait);
        #[cfg(not(target_os = "macos"))]
        event_loop.set_control_flow(ControlFlow::WaitWithTimeout(Duration::from_millis(16)));

        #[cfg(target_os = "macos")]
        {
            // macOS: winit defers events that arrive while its `ApplicationHandler`
            // is borrowed via `CFRunLoopPerformBlock`. CEF's `DoMessageLoopWork`
            // enters a nested `NSRunLoop`, which executes those deferred blocks
            // *re-entrantly* and makes winit panic at
            // `event_handler.rs:135` ("tried to handle event while another event
            // is currently being handled") -> abort.
            //
            // Driving winit with `pump_app_events` unsets the handler as soon as
            // each pump returns. We then let CEF do its work while no winit
            // callback is active, so any event CEF's nested loop queues is
            // delivered on the next pump instead of re-entering the handler.
            use std::time::Duration;
            use winit::platform::pump_events::{EventLoopExtPumpEvents, PumpStatus};

            loop {
                let hidden = !state().lock().map(|s| s.visible).unwrap_or(true);
                let tick = if hidden { 20 } else { 8 };
                let status = event_loop.pump_app_events(Some(Duration::from_millis(tick)), self);
                // Apply resize/scale notifications before pumping CEF so the
                // browser paints at the correct size from the very first frame.
                self.apply_resize();
                // A single CefDoMessageLoopWork() call is only one iteration.
                // Pump a few iterations per slice so loading/rendering stays
                // responsive during startup without spinning an external loop.
                for _ in 0..(if hidden { 1 } else { 3 }) {
                    do_message_loop_work();
                }
                let quit = self.handle_pending_actions();
                if quit || matches!(status, PumpStatus::Exit(_)) {
                    break;
                }
            }
        }

        #[cfg(not(target_os = "macos"))]
        {
            if let Err(e) = event_loop.run_app(self) {
                eprintln!("whatRust: event loop failed: {e}");
                std::process::exit(1);
            }
        }
    }

    fn create_browser(&mut self, event_loop: &ActiveEventLoop) {
        let logical_size = winit::dpi::LogicalSize::new(
            self.window_state.width.max(800),
            self.window_state.height.max(600),
        );
        let mut attrs = Window::default_attributes()
            .with_title("whatRust")
            .with_inner_size(logical_size);
        if let (Some(x), Some(y)) = (self.window_state.x, self.window_state.y) {
            // Discard a saved position that no longer intersects any
            // monitor (dock/monitor removed since it was saved), instead
            // of restoring the window somewhere unreachable.
            let monitors: Vec<(i32, i32, u32, u32)> = event_loop
                .available_monitors()
                .map(|m| (m.position().x, m.position().y, m.size().width, m.size().height))
                .collect();
            let intersects = monitors.iter().any(|&(mx, my, mw, mh)| {
                x.saturating_add(200) > mx
                    && y.saturating_add(200) > my
                    && x < mx.saturating_add(mw as i32)
                    && y < my.saturating_add(mh as i32)
            });
            if monitors.is_empty() || intersects {
                attrs = attrs.with_position(winit::dpi::PhysicalPosition::new(x, y));
            } else {
                eprintln!("whatRust: saved window position ({x},{y}) is off-screen; ignoring it");
            }
        }
        let window = match event_loop.create_window(attrs) {
            Ok(w) => Arc::new(w),
            Err(e) => {
                eprintln!("whatRust: cannot create the main window: {e}");
                std::process::exit(1);
            }
        };
        let settings = current_settings();
        let start_hidden = settings.menubar_only || settings.start_minimized;
        if start_hidden {
            window.set_visible(false);
            if let Ok(mut s) = state().lock() { s.visible = false; }
        } else if let Ok(mut s) = state().lock() { s.visible = true; }
        if self.window_state.maximized { window.set_maximized(true); }

        // Linux title-bar preference: "auto" hides decorations on tiling
        // window managers, which draw their own.
        if cfg!(target_os = "linux") {
            let hide = settings.title_bar == "hide"
                || (settings.title_bar == "auto" && tiling_wm_name().is_some());
            window.set_decorations(!hide);
        }

        apply_window_icon(&window, &settings);

        // Remember the real client-area size (physical px) before CEF is
        // created. Both WindowInfo.bounds and the initial was_resized() need
        // it; relying on CEF to pick up the NSView size misses DPI scaling and
        // any size change caused by set_maximized().
        let size = window.inner_size();
        if let Ok(mut s) = state().lock() {
            s.window_size = Some((size.width, size.height));
            s.pending_resize = true;
        }

        let window_info = window_info_for(&window, size, window.scale_factor());
        let browser_settings = BrowserSettings::default();
        let mut client = crate::browser::ClientImpl::new(state());
        // Locked-on-launch starts on the lock screen, never on WhatsApp.
        let start_url_str = {
            let lock_cfg = LockConfig::load();
            if lock_cfg.enabled() && lock_cfg.lock_on_launch {
                crate::paths::lock_ui_url()
            } else {
                None
            }
        };
        let start_url_string = start_url_str.unwrap_or_else(|| "https://web.whatsapp.com".to_owned());
        let url = CefString::from(start_url_string.as_str());

        // On macOS the synchronous creation API spins a nested `NSRunLoop`
        // while waiting for `OnAfterCreated`. `resumed()` is dispatched from
        // inside winit's handler, so that nested loop can run one of winit's
        // deferred events re-entrantly and abort the process. The asynchronous
        // variant does not block, and `LifeSpanHandler::on_after_created`
        // stores the resulting browser in `SharedState` for us.
        #[cfg(target_os = "macos")]
        browser_host_create_browser(
            Some(&window_info),
            Some(&mut client),
            Some(&url),
            Some(&browser_settings),
            None,
            None,
        );
        #[cfg(not(target_os = "macos"))]
        {
            let browser = browser_host_create_browser_sync(
                Some(&window_info),
                Some(&mut client),
                Some(&url),
                Some(&browser_settings),
                None,
                None,
            );
            if browser.is_none() {
                eprintln!("whatRust: CEF failed to create the browser window");
                diagnostics_log("browser creation returned None");
            }
            if let Ok(mut s) = state().lock() { s.browser = browser; }
        }

        self.window = Some(window);
    }

    fn toggle_visible(&mut self) {
        let visible = if let Ok(mut s) = state().lock() { s.visible = !s.visible; s.visible } else { true };
        self.apply_visibility(visible);
    }

    fn lock_now(&mut self) {
        if let Ok(mut s) = state().lock() {
            s.locked = true;
            s.notif_epoch = s.notif_epoch.wrapping_add(1);
        }
        if let Some(url) = crate::paths::lock_ui_url() {
            Self::navigate_browser(&url);
        }
    }

    /// Show/hide the native window AND tell CEF. Without `was_hidden`, the
    /// renderer keeps painting into a hidden NSView (RAM/CPU stay high), and
    /// after `set_visible(true)` the compositor never restarts -> black screen.
    fn apply_visibility(&mut self, visible: bool) {
        if !visible {
            // "Lock on hide": swap the page to the lock screen first, so
            // re-showing the window never flashes the conversation.
            let lock_cfg = LockConfig::load();
            let already_locked = state().lock().map(|s| s.locked).unwrap_or(false);
            if lock_cfg.enabled() && lock_cfg.lock_on_hide && !already_locked {
                self.lock_now();
            }
        }
        if let Ok(mut s) = state().lock() { s.visible = visible; }
        let browser = state().lock().ok().and_then(|s| s.browser.clone());
        if !visible {
            if let Some(w) = &self.window { w.set_visible(false); }
            if let Some(host) = browser.and_then(|b| b.host()) { host.was_hidden(1); }
        } else {
            if let Some(w) = &self.window {
                w.set_visible(true);
                w.set_minimized(false);
                w.focus_window();
            }
            if let Some(host) = browser.and_then(|b| b.host()) {
                host.was_hidden(0);
                host.was_resized();
                host.notify_screen_info_changed();
                host.set_focus(1);
            }
        }
    }

    /// Tell CEF about size/scale changes. All CEF calls happen here with the
    /// state mutex released, so CEF callbacks (which also lock the state) can
    /// never deadlock against us. The pending flags are cleared *before*
    /// the CEF calls: a resize that lands during the (possibly re-entrant)
    /// CEF call sets them again instead of being silently dropped.
    fn apply_resize(&mut self) {
        let (browser, pending_resize, scale_changed) = {
            // Bind the Arc first: `state().lock()` alone would create a
            // temporary Arc that is dropped while the MutexGuard still
            // borrows from it (E0716).
            let shared = state();
            let Ok(mut s) = shared.lock() else { return };
            if !s.pending_resize && !s.scale_changed { return; }
            let snap = (s.browser.clone(), s.pending_resize, s.scale_changed);
            s.pending_resize = false;
            s.scale_changed = false;
            snap
        };

        let host = browser.as_ref().and_then(|b| b.host());
        match host {
            Some(host) => {
                if pending_resize {
                    host.was_resized();
                }
                if scale_changed {
                    host.notify_screen_info_changed();
                }
            }
            None => {
                // Browser/host not ready yet: put the flags back so the
                // next pump applies them once creation has finished.
                if let Ok(mut s) = state().lock() {
                    s.pending_resize |= pending_resize;
                    s.scale_changed |= scale_changed;
                }
            }
        }
    }

    /// Clone the browser out of shared state so CEF calls never happen while
    /// the state mutex is held (CEF handlers may synchronously call back into
    /// the same state).
    fn reload_browser() {
        let browser = state().lock().ok().and_then(|s| s.browser.clone());
        match browser {
            Some(b) => b.reload(),
            None => diagnostics_log("reload requested but the browser does not exist yet"),
        }
    }

    fn navigate_browser(url: &str) {
        let browser = state().lock().ok().and_then(|s| s.browser.clone());
        if let Some(b) = browser {
            if let Some(frame) = b.main_frame() {
                frame.load_url(Some(&CefString::from(url)));
            }
        }
    }

    /// Apply settings that changed in the UI and need live window/tray
    /// effects (dock visibility, tray visibility, decorations).
    fn apply_external_settings(&mut self) {
        let settings = current_settings();
        #[cfg(target_os = "macos")]
        crate::mac::apply_dock_visibility(!settings.menubar_only && !settings.hide_dock_icon);
        if let Some(tray) = &self.tray {
            // On Windows/Linux the tray is the only way back from
            // close-to-tray, so it stays visible there when that is on.
            let visible = settings.menu_bar_icon
                || settings.menubar_only
                || (settings.close_to_tray && !cfg!(target_os = "macos"));
            tray.set_visible(visible);
        }
        #[cfg(target_os = "linux")]
        if let Some(w) = &self.window {
            let hide = settings.title_bar == "hide"
                || (settings.title_bar == "auto" && tiling_wm_name().is_some());
            w.set_decorations(!hide);
        }
        if let Some(w) = &self.window {
            apply_window_icon(w, &settings);
        }
    }

    fn poll_ipc_command(&mut self) {
        if self.last_ipc_poll.elapsed() < Duration::from_millis(250) {
            return;
        }
        self.last_ipc_poll = Instant::now();
        let path = crate::paths::ipc_command_file();
        let Ok(bytes) = std::fs::read(&path) else { return };
        let _ = std::fs::remove_file(&path);
        let Ok(v) = serde_json::from_slice::<serde_json::Value>(&bytes) else { return };
        match v.get("cmd").and_then(|c| c.as_str()) {
            Some("toggle") => self.toggle_visible(),
            Some("show") => self.apply_visibility(true),
            Some("hide") => self.apply_visibility(false),
            Some("settings") => {
                self.apply_visibility(true);
                if let Some(url) = crate::paths::settings_ui_url() {
                    Self::navigate_browser(&url);
                }
            }
            Some("blur") => {
                execute_main_js("window.__whatrustPrivacy&&window.__whatrustPrivacy.toggle();");
            }
            Some("quit") => {
                if let Ok(mut s) = state().lock() { s.should_quit = true; }
            }
            _ => {}
        }
    }

    fn check_idle_lock(&mut self) {
        if self.last_idle_check.elapsed() < Duration::from_secs(1) {
            return;
        }
        self.last_idle_check = Instant::now();
        // winit 0.30 has no Minimized window event; poll the window
        // state so `visible` (the tray toggle source of truth) stays
        // in sync with OS-level minimize/restore.
        let minimized = self.window.as_ref().and_then(|w| w.is_minimized()).unwrap_or(false);
        if minimized != self.was_minimized {
            self.was_minimized = minimized;
            if let Ok(mut s) = state().lock() { s.visible = !minimized; }
        }
        let lock_cfg = LockConfig::load();
        if !lock_cfg.enabled() || lock_cfg.idle_secs == 0 {
            return;
        }
        let (locked, idle_for) = state().lock().map(|s| {
            (
                s.locked,
                s.last_activity.map(|t| t.elapsed()).unwrap_or_default(),
            )
        }).unwrap_or((true, Duration::ZERO));
        if !locked && idle_for > Duration::from_secs(lock_cfg.idle_secs) {
            self.lock_now();
        }
    }

    fn handle_pending_actions(&mut self) -> bool {
        self.poll_ipc_command();

        // Settings changed by the UI since we last applied them?
        let version = state().lock().map(|s| s.settings_version).unwrap_or(0);
        if version != self.applied_settings_version {
            self.applied_settings_version = version;
            self.apply_external_settings();
        }

        // Debounced drop: files dropped in a burst stream together.
        let ready_drops: Vec<PathBuf> = {
            let mut out = Vec::new();
            if let Ok(mut s) = state().lock() {
                if let Some(deadline) = s.drop_deadline {
                    if Instant::now() >= deadline && !s.pending_drops.is_empty() {
                        out = std::mem::take(&mut s.pending_drops);
                        s.drop_deadline = None;
                    }
                }
            }
            out
        };
        if !ready_drops.is_empty() {
            stream_files_to_page(&ready_drops);
        }

        self.check_idle_lock();

        // Debounced window-state persistence (at most ~2 writes/sec while
        // dragging, instead of one per resize/move event).
        if self.persist_dirty && self.last_persist_at.elapsed() >= Duration::from_millis(500) {
            self.persist_window_state();
        }

        if let Some(tray) = &self.tray {
            match tray.poll_event() {
                Some(TrayCommand::Show) => self.toggle_visible(),
                Some(TrayCommand::Settings) => {
                    self.apply_visibility(true);
                    if let Some(url) = crate::paths::settings_ui_url() {
                        Self::navigate_browser(&url);
                    }
                }
                Some(TrayCommand::Reload) => Self::reload_browser(),
                Some(TrayCommand::Quit) => {
                    self.persist_window_state();
                    if let Ok(mut s) = state().lock() { s.should_quit = true; }
                }
                None => {}
            }
        }

        let (unread, quit, navigate_to) = if let Ok(mut s) = state().lock() {
            (s.unread, s.should_quit, s.navigate_to.take())
        } else { (0, false, None) };

        if quit { self.persist_window_state(); }
        if let Some(url) = navigate_to { Self::navigate_browser(&url); }
        if unread != self.tray_unread {
            self.tray_unread = unread;
            if let Some(tray) = &self.tray { tray.set_unread(unread); }
        }
        quit
    }

    fn persist_window_state(&mut self) {
        self.persist_dirty = false;
        self.last_persist_at = Instant::now();
        let Some(w) = &self.window else { return };
        // Persist LOGICAL size (the restore side builds a LogicalSize);
        // storing physical pixels shrank/grew the window on every launch
        // at 125-200% scaling.
        let scale = w.scale_factor();
        let scale = if scale > 0.0 { scale } else { 1.0 };
        let size = w.inner_size();
        let pos = w.outer_position().ok();
        self.window_state.maximized = w.is_maximized();
        if !self.window_state.maximized {
            self.window_state.width = (size.width as f64 / scale).round().max(1.0) as u32;
            self.window_state.height = (size.height as f64 / scale).round().max(1.0) as u32;
        }
        if let Some(p) = pos { self.window_state.x = Some(p.x); self.window_state.y = Some(p.y); }
        if let Err(e) = self.window_state.save() {
            eprintln!("whatRust: cannot save window state: {e}");
        }
    }

    fn touch_activity(&self) {
        if let Ok(mut s) = state().lock() {
            s.last_activity = Some(Instant::now());
        }
    }
}

/// Does a winit keyboard event satisfy a stored accelerator string
/// ("CmdOrCtrl+Shift+W")? CmdOrCtrl means Meta on macOS, Ctrl elsewhere;
/// Super/Cmd always mean the Meta key.
fn matches_accelerator(accel: &str, mods: ModifiersState, key: PhysicalKey) -> bool {
    let PhysicalKey::Code(keycode) = key else { return false };
    let mut want_ctrl = false;
    let mut want_alt = false;
    let mut want_shift = false;
    let mut want_meta = false;
    let mut want_key: Option<KeyCode> = None;
    for token in accel.split('+') {
        let t = token.trim();
        match t {
            "CmdOrCtrl" => {
                if cfg!(target_os = "macos") { want_meta = true; } else { want_ctrl = true; }
            }
            "Ctrl" | "Control" => want_ctrl = true,
            "Alt" => want_alt = true,
            "Shift" => want_shift = true,
            "Super" | "Cmd" | "Meta" | "Command" => want_meta = true,
            _ => {
                if let Some(kc) = keycode_for_token(t) {
                    want_key = Some(kc);
                }
            }
        }
    }
    let Some(want) = want_key else { return false };
    if want != keycode {
        return false;
    }
    let meta_down = mods.contains(ModifiersState::SUPER);
    mods.contains(ModifiersState::CONTROL) == want_ctrl
        && mods.contains(ModifiersState::ALT) == want_alt
        && mods.contains(ModifiersState::SHIFT) == want_shift
        && meta_down == want_meta
}

fn keycode_for_token(token: &str) -> Option<KeyCode> {
    let upper = token.to_ascii_uppercase();
    let single = upper.chars().collect::<Vec<_>>();
    if single.len() == 1 {
        let c = single[0];
        return match c {
            'A' => Some(KeyCode::KeyA), 'B' => Some(KeyCode::KeyB), 'C' => Some(KeyCode::KeyC),
            'D' => Some(KeyCode::KeyD), 'E' => Some(KeyCode::KeyE), 'F' => Some(KeyCode::KeyF),
            'G' => Some(KeyCode::KeyG), 'H' => Some(KeyCode::KeyH), 'I' => Some(KeyCode::KeyI),
            'J' => Some(KeyCode::KeyJ), 'K' => Some(KeyCode::KeyK), 'L' => Some(KeyCode::KeyL),
            'M' => Some(KeyCode::KeyM), 'N' => Some(KeyCode::KeyN), 'O' => Some(KeyCode::KeyO),
            'P' => Some(KeyCode::KeyP), 'Q' => Some(KeyCode::KeyQ), 'R' => Some(KeyCode::KeyR),
            'S' => Some(KeyCode::KeyS), 'T' => Some(KeyCode::KeyT), 'U' => Some(KeyCode::KeyU),
            'V' => Some(KeyCode::KeyV), 'W' => Some(KeyCode::KeyW), 'X' => Some(KeyCode::KeyX),
            'Y' => Some(KeyCode::KeyY), 'Z' => Some(KeyCode::KeyZ),
            '0' => Some(KeyCode::Digit0), '1' => Some(KeyCode::Digit1), '2' => Some(KeyCode::Digit2),
            '3' => Some(KeyCode::Digit3), '4' => Some(KeyCode::Digit4), '5' => Some(KeyCode::Digit5),
            '6' => Some(KeyCode::Digit6), '7' => Some(KeyCode::Digit7), '8' => Some(KeyCode::Digit8),
            '9' => Some(KeyCode::Digit9),
            _ => None,
        };
    }
    if let Some(num) = upper.strip_prefix('F').and_then(|n| n.parse::<u32>().ok()) {
        return match num {
            1 => Some(KeyCode::F1), 2 => Some(KeyCode::F2), 3 => Some(KeyCode::F3),
            4 => Some(KeyCode::F4), 5 => Some(KeyCode::F5), 6 => Some(KeyCode::F6),
            7 => Some(KeyCode::F7), 8 => Some(KeyCode::F8), 9 => Some(KeyCode::F9),
            10 => Some(KeyCode::F10), 11 => Some(KeyCode::F11), 12 => Some(KeyCode::F12),
            13 => Some(KeyCode::F13), 14 => Some(KeyCode::F14), 15 => Some(KeyCode::F15),
            16 => Some(KeyCode::F16), 17 => Some(KeyCode::F17), 18 => Some(KeyCode::F18),
            19 => Some(KeyCode::F19), 20 => Some(KeyCode::F20), 21 => Some(KeyCode::F21),
            22 => Some(KeyCode::F22), 23 => Some(KeyCode::F23), 24 => Some(KeyCode::F24),
            _ => None,
        };
    }
    match upper.as_str() {
        "SPACE" => Some(KeyCode::Space),
        "UP" => Some(KeyCode::ArrowUp),
        "DOWN" => Some(KeyCode::ArrowDown),
        "LEFT" => Some(KeyCode::ArrowLeft),
        "RIGHT" => Some(KeyCode::ArrowRight),
        _ => None,
    }
}

impl ApplicationHandler for WhatRustApp {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.window.is_none() {
            match Tray::new() {
                Ok(t) => self.tray = Some(t),
                Err(e) => {
                    // No tray: close-to-tray is disabled in CloseRequested
                    // (the `self.tray.is_some()` guard), so the window can
                    // never hide itself with no way back.
                    eprintln!("whatRust: tray init failed ({e}); close-to-tray disabled");
                    diagnostics_log(&format!("tray init failed: {e}"));
                }
            }
            self.create_browser(event_loop);
        }
    }

    fn window_event(&mut self, event_loop: &ActiveEventLoop, _id: WindowId, event: WindowEvent) {
        match event {
            WindowEvent::CloseRequested => {
                self.persist_window_state();
                let settings = current_settings();
                if settings.close_to_tray && self.tray.is_some() {
                    self.apply_visibility(false);
                } else {
                    // No tray to come back from: closing quits.
                    if let Ok(mut s) = state().lock() { s.should_quit = true; }
                    event_loop.exit();
                }
            }
            WindowEvent::Resized(size) => {
                if let Ok(mut s) = state().lock() {
                    s.window_size = Some((size.width, size.height));
                    s.pending_resize = true;
                }
                self.persist_dirty = true;
            }
            WindowEvent::ScaleFactorChanged { .. } => {
                if let Ok(mut s) = state().lock() {
                    s.scale_changed = true;
                    s.pending_resize = true;
                }
                self.persist_dirty = true;
            }
            WindowEvent::Moved(_) => {
                self.persist_dirty = true;
            }
            WindowEvent::Focused(focused) => {
                if focused {
                    if let Ok(mut s) = state().lock() { s.visible = true; }
                    self.touch_activity();
                }
            }
            WindowEvent::ModifiersChanged(m) => {
                self.modifiers = m.state();
            }
            WindowEvent::KeyboardInput { event: kev, .. } => {
                self.touch_activity();
                if kev.state == winit::event::ElementState::Pressed {
                    let settings = current_settings();
                    if settings.hotkey_enabled
                        && matches_accelerator(&settings.hotkey, self.modifiers, kev.physical_key)
                    {
                        self.toggle_visible();
                    } else if settings.blur_hotkey_enabled
                        && matches_accelerator(&settings.blur_hotkey, self.modifiers, kev.physical_key)
                    {
                        execute_main_js("window.__whatrustPrivacy&&window.__whatrustPrivacy.toggle();");
                    }
                }
            }
            WindowEvent::DroppedFile(path) => {
                self.touch_activity();
                if let Ok(mut s) = state().lock() {
                    s.pending_drops.push(path);
                    s.drop_deadline = Some(Instant::now() + Duration::from_millis(250));
                }
            }
            WindowEvent::CursorMoved { .. }
            | WindowEvent::MouseInput { .. }
            | WindowEvent::MouseWheel { .. }
            | WindowEvent::Touch(_) => {
                self.touch_activity();
            }
            _ => {}
        }
    }

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        // On non-macOS there is no external pump loop, so drive CEF and the
        // deferred resize notifications from here. The event loop runs
        // with WaitWithTimeout(16ms) instead of Poll: we still wake ~60
        // times a second to pump CEF (including while hidden in the
        // tray), but the core actually sleeps between turns.
        #[cfg(not(target_os = "macos"))]
        {
            do_message_loop_work();
            self.apply_resize();
        }
        let quit = self.handle_pending_actions();
        if quit { event_loop.exit(); }
    }
}

fn window_info_for(
    window: &Arc<Window>,
    size: PhysicalSize<u32>,
    scale_factor: f64,
) -> WindowInfo {
    use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
    let mut info = WindowInfo::default();
    let handle = match window.window_handle() {
        Ok(h) => h.as_raw(),
        Err(e) => {
            eprintln!("whatRust: cannot read the window handle ({e}); CEF window may not attach");
            return info;
        }
    };
    match handle {
        #[cfg(target_os = "windows")]
        RawWindowHandle::Win32(h) => { info.window = h.hwnd.get() as _; }
        #[cfg(target_os = "macos")]
        RawWindowHandle::AppKit(h) => { info.parent_view = h.ns_view.as_ptr() as _; }
        #[cfg(target_os = "linux")]
        RawWindowHandle::Xlib(h) => { info.parent_window = h.window as _; }
        #[cfg(target_os = "linux")]
        RawWindowHandle::Xcb(h) => { info.parent_window = h.window.get() as _; }
        #[cfg(target_os = "linux")]
        RawWindowHandle::Wayland(_) => {
            eprintln!("whatRust: Wayland window handle is not supported by the CEF embedding; run under X11/XWayland");
        }
        _ => {}
    }
    // WindowInfo::default() has a 0x0 bounds rect. Hand CEF the real client
    // area so the browser view is created at full size instead of a tiny
    // 1x1 view in the top-left corner. CEF's macOS API takes DIP (points),
    // while Windows/X11 take device pixels.
    #[cfg(target_os = "macos")]
    let (width, height) = {
        let scale = if scale_factor > 0.0 { scale_factor } else { 1.0 };
        (
            (size.width as f64 / scale).round() as i32,
            (size.height as f64 / scale).round() as i32,
        )
    };
    #[cfg(not(target_os = "macos"))]
    let (width, height) = {
        let _ = scale_factor;
        (size.width as i32, size.height as i32)
    };

    info.bounds = Rect { x: 0, y: 0, width, height };
    info
}
