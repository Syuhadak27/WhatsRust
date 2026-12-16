//! Command bridge from the injected pages (WhatsApp Web, settings, lock)
//! to Rust. Every command returns a reply envelope
//! `{"ok": bool, "value": …, "error": …}`; the browser layer delivers
//! `value` (or the error) to the waiting `invoke()` promise in the page,
//! so commands that need a result actually get one — and failures are
//! visible instead of being swallowed as fake successes.

use cef::{ImplBrowser as _, ImplBrowserHost as _};

use crate::config::{AccountsFile, LockConfig, Settings, WindowState};
use serde_json::{json, Map, Value};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

pub const MSG_NOTIFY: &str = "notify";
pub const MSG_SET_UNREAD: &str = "set_unread";
pub const MSG_OPEN_EXTERNAL: &str = "open_external";
pub const MSG_SWIPREPLY: &str = "swipe_reply";

const PNG_SIG: [u8; 8] = [137, 80, 78, 71, 13, 10, 26, 10];
const ZOOM_STEPS: [f64; 13] = [0.5, 0.67, 0.75, 0.8, 0.85, 0.9, 1.0, 1.1, 1.15, 1.25, 1.5, 1.75, 2.0];
/// Keys get_settings injects for the UI's benefit; they are not settings
/// and must never be persisted back into settings.json.
const COMPUTED_KEYS: [&str; 8] = [
    "platform", "tiling_wm", "legacy_gpu", "menubar_supported",
    "single_window_supported", "single_window_active", "proxy_in_use", "proxy_supported",
];

fn ok(value: Value) -> Value {
    json!({ "ok": true, "value": value })
}

fn ok_null() -> Value {
    ok(Value::Null)
}

fn err(msg: impl Into<String>) -> Value {
    json!({ "ok": false, "error": msg.into() })
}

fn arg_str<'a>(msg: &'a Value, key: &str) -> &'a str {
    msg.get(key).and_then(|v| v.as_str()).unwrap_or("")
}

fn arg_bool(msg: &Value, key: &str) -> bool {
    msg.get(key).and_then(|v| v.as_bool()).unwrap_or(false)
}

fn factor_to_level(factor: f64) -> f64 {
    // CEF zoom levels step by a factor of 1.2 (0 = 100%).
    (factor.max(0.05)).ln() / 1.2f64.ln()
}

fn apply_zoom(factor: f64) {
    // set_zoom_level lives on the BrowserHost, not the Browser.
    let host = crate::app::state().lock().ok().and_then(|s| s.browser.clone()).and_then(|b| b.host());
    if let Some(h) = host {
        h.set_zoom_level(factor_to_level(factor));
    }
}

/// Persist settings and make them the live ones. Returns Err(text) when
/// the disk write fails so the UI can show it instead of claiming success.
fn store_settings(settings: &Settings) -> Result<(), String> {
    settings.save().map_err(|e| format!("Could not save settings: {e}"))?;
    if let Ok(mut s) = crate::app::state().lock() {
        s.settings = settings.clone();
        s.settings_version = s.settings_version.wrapping_add(1);
    }
    Ok(())
}

fn platform_name() -> &'static str {
    if cfg!(target_os = "macos") {
        "macos"
    } else if cfg!(target_os = "windows") {
        "windows"
    } else if cfg!(target_os = "linux") {
        "linux"
    } else {
        "other"
    }
}

pub fn get_settings_value() -> Value {
    let settings = crate::app::current_settings();
    let mut v = serde_json::to_value(&settings).unwrap_or_else(|_| json!({}));
    if let Value::Object(ref mut map) = v {
        let proxy_in_use = crate::app::state().lock().map(|s| s.proxy_in_use.clone()).unwrap_or_default();
        map.insert("platform".into(), Value::String(platform_name().into()));
        map.insert(
            "tiling_wm".into(),
            crate::app::tiling_wm_name().map(Value::String).unwrap_or(Value::Null),
        );
        map.insert("legacy_gpu".into(), Value::Bool(false));
        map.insert("menubar_supported".into(), Value::Bool(cfg!(target_os = "macos")));
        map.insert("single_window_supported".into(), Value::Bool(true));
        map.insert("single_window_active".into(), Value::Bool(true));
        map.insert("proxy_supported".into(), Value::Bool(true));
        map.insert("proxy_in_use".into(), Value::String(proxy_in_use));
    }
    v
}

fn strip_computed(settings: &mut Value) {
    if let Value::Object(map) = settings {
        for k in COMPUTED_KEYS {
            map.remove(k);
        }
    }
}

/// Validate/clamp a settings object coming from the UI. Returns restart
/// warnings to display; hard validation failures are Err so nothing is
/// saved half-broken.
fn sanitize_settings(s: &mut Settings) -> Result<Vec<String>, String> {
    let mut warnings = Vec::new();
    if !s.zoom.is_finite() || s.zoom <= 0.0 {
        s.zoom = 1.0;
    }
    s.zoom = s.zoom.clamp(0.25, 3.0);
    if !["pt-BR", "en"].contains(&s.language.as_str()) {
        s.language = "pt-BR".into();
    }
    if !["auto", "show", "hide"].contains(&s.title_bar.as_str()) {
        s.title_bar = "auto".into();
    }
    if !["auto", "software"].contains(&s.rendering.as_str()) {
        s.rendering = "auto".into();
    }
    if crate::util::parse_hhmm(&s.quiet_start).is_none() {
        s.quiet_start = "22:00".into();
    }
    if crate::util::parse_hhmm(&s.quiet_end).is_none() {
        s.quiet_end = "08:00".into();
    }
    s.sleep_idle_hours = s.sleep_idle_hours.min(720);
    if !s.single_window {
        // The CEF build has exactly one browser window.
        warnings.push("A janela única é o único modo neste build; a opção foi mantida ativada.".into());
        s.single_window = true;
    }
    let mode = s.proxy_mode.trim().to_ascii_lowercase();
    if !["off", "http", "socks5"].contains(&mode.as_str()) {
        return Err(format!("Invalid proxy mode: {}", s.proxy_mode));
    }
    s.proxy_mode = mode;
    s.proxy_host = s.proxy_host.trim().to_owned();
    if s.proxy_mode != "off" && (s.proxy_host.is_empty() || s.proxy_port == 0 || s.proxy_port > 65535) {
        return Err("Invalid proxy: a host and a valid port (1-65535) are required.".into());
    }
    if let Some(dir) = s.download_dir.as_deref() {
        let dir = dir.trim();
        if dir.is_empty() {
            s.download_dir = None;
        } else if !Path::new(dir).is_dir() {
            return Err(format!("Download folder does not exist: {dir}"));
        }
    }
    Ok(warnings)
}

fn open_external_url(url: &str) -> Result<(), String> {
    let url = url.trim();
    if url.is_empty() || url.len() > 4096 || url.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return Err("Invalid URL".into());
    }
    let scheme = crate::util::scheme_of(url);
    if !["http", "https", "mailto"].contains(&scheme.as_str()) {
        return Err(format!("URL scheme not allowed: {scheme}"));
    }
    if scheme != "mailto" && crate::util::host_of(url).is_empty() {
        return Err("Invalid URL".into());
    }
    open::that(url).map_err(|e| format!("Could not open URL: {e}"))
}

/// Spawn a fresh copy of this executable (optionally as another account)
/// and ask the current instance to quit. The relaunch token hands the
/// single-instance lock over so the child is not mistaken for a second
/// interactive launch.
fn relaunch_with_account(account: Option<&str>) -> Result<(), String> {
    let exe = std::env::current_exe().map_err(|e| format!("Cannot locate the executable: {e}"))?;
    let token = crate::paths::prepare_relaunch_token();
    let mut cmd = std::process::Command::new(&exe);
    cmd.env("WHATRUST_RELAUNCH_TOKEN", &token);
    match account {
        Some(id) => {
            cmd.env("WHATRUST_ACCOUNT", id);
        }
        None => match std::env::var("WHATRUST_ACCOUNT") {
            Ok(id) if !id.trim().is_empty() => {
                cmd.env("WHATRUST_ACCOUNT", id);
            }
            _ => {
                cmd.env_remove("WHATRUST_ACCOUNT");
            }
        },
    }
    // Never propagate the one-shot control flags: a child started from
    // `whatrust --toggle` would otherwise bounce the command back.
    const CONTROL_FLAGS: [&str; 6] = ["--toggle", "--show", "--hide", "--settings", "--quit", "--blur"];
    for arg in std::env::args().skip(1) {
        if !CONTROL_FLAGS.contains(&arg.as_str()) {
            cmd.arg(&arg);
        }
    }
    cmd.stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    cmd.spawn().map_err(|e| format!("Could not restart the app: {e}"))?;
    if let Ok(mut s) = crate::app::state().lock() {
        s.should_quit = true;
    }
    Ok(())
}

fn spawn_detached_account(account: &str) -> Result<(), String> {
    let exe = std::env::current_exe().map_err(|e| format!("Cannot locate the executable: {e}"))?;
    std::process::Command::new(&exe)
        .env("WHATRUST_ACCOUNT", account)
        .env_remove("WHATRUST_RELAUNCH_TOKEN")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .map_err(|e| format!("Could not open a separate window: {e}"))?;
    Ok(())
}

fn navigate(url: &str) {
    if let Ok(mut s) = crate::app::state().lock() {
        s.navigate_to = Some(url.to_owned());
    }
}

fn set_locked(locked: bool) {
    if let Ok(mut s) = crate::app::state().lock() {
        s.locked = locked;
        s.notif_epoch = s.notif_epoch.wrapping_add(1);
        if !locked {
            s.lock_attempts = 0;
            s.lockout_until = None;
        }
    }
    if locked {
        if let Some(url) = crate::paths::lock_ui_url() {
            navigate(&url);
        }
    } else {
        // Unlocking from the lock screen returns to WhatsApp.
        navigate("https://web.whatsapp.com");
    }
}

// ---------------------------------------------------------------------------
// Accounts

fn accounts_value() -> Value {
    let file = AccountsFile::load();
    let current = crate::paths::current_account_id();
    let live_unread = crate::app::state().lock().map(|s| s.unread).unwrap_or(0);
    let arr: Vec<Value> = file
        .accounts
        .iter()
        .map(|a| {
            json!({
                "id": a.id,
                "name": a.name,
                "photo": a.photo,
                "unread": if a.id == current { live_unread } else { a.unread },
                "is_default": a.id == file.default_id,
                "detached": a.detached,
            })
        })
        .collect();
    Value::Array(arr)
}

fn save_accounts(file: &AccountsFile) -> Result<(), Value> {
    file.save().map_err(|e| err(format!("Could not save the account list: {e}")))
}

fn valid_name(name: &str) -> Result<String, Value> {
    let name = name.trim();
    if name.is_empty() {
        return Err(err("Account name cannot be empty."));
    }
    if name.chars().count() > 100 || name.chars().any(|c| c.is_control()) {
        return Err(err("Invalid account name."));
    }
    Ok(name.to_owned())
}

fn new_account_id(file: &AccountsFile) -> String {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let mut n = nanos % 1_000_000_000;
    loop {
        let id = format!("acct-{n}");
        if file.get(&id).is_none() {
            return id;
        }
        n += 1;
    }
}

fn handle_account_command(cmd: &str, msg: &Value) -> Option<Value> {
    let id = arg_str(msg, "id").to_owned();
    match cmd {
        "list_accounts" | "switcher_accounts" => Some(ok(accounts_value())),
        "add_account" => {
            let name = match valid_name(arg_str(msg, "name")) {
                Ok(n) => n,
                Err(e) => return Some(e),
            };
            let mut file = AccountsFile::load();
            let new_id = new_account_id(&file);
            file.accounts.push(crate::config::Account {
                id: new_id.clone(),
                name,
                ..Default::default()
            });
            if let Some(e) = save_accounts(&file).err() {
                return Some(e);
            }
            let _ = std::fs::create_dir_all(crate::paths::profile_dir_for(&new_id));
            Some(ok_null())
        }
        "rename_account" => {
            let name = match valid_name(arg_str(msg, "name")) {
                Ok(n) => n,
                Err(e) => return Some(e),
            };
            let mut file = AccountsFile::load();
            match file.get_mut(&id) {
                Some(a) => a.name = name,
                None => return Some(err("Account not found.")),
            }
            Some(save_accounts(&file).map(|_| ok_null()).unwrap_or_else(|e| e))
        }
        "set_default_account" => {
            let mut file = AccountsFile::load();
            if file.get(&id).is_none() {
                return Some(err("Account not found."));
            }
            file.default_id = id;
            Some(save_accounts(&file).map(|_| ok_null()).unwrap_or_else(|e| e))
        }
        "reorder_accounts" => {
            let ids: Vec<String> = msg
                .get("ids")
                .and_then(|v| v.as_array())
                .map(|arr| arr.iter().filter_map(|v| v.as_str().map(str::to_owned)).collect())
                .unwrap_or_default();
            let mut file = AccountsFile::load();
            let mut sorted_new = ids.clone();
            let mut sorted_old: Vec<String> = file.accounts.iter().map(|a| a.id.clone()).collect();
            sorted_new.sort();
            sorted_old.sort();
            if sorted_new != sorted_old {
                return Some(err("Account list changed; reload and try again."));
            }
            let mut by_id: std::collections::HashMap<String, crate::config::Account> =
                file.accounts.into_iter().map(|a| (a.id.clone(), a)).collect();
            file.accounts = ids.iter().filter_map(|i| by_id.remove(i)).collect();
            Some(save_accounts(&file).map(|_| ok_null()).unwrap_or_else(|e| e))
        }
        "remove_account" => {
            let mut file = AccountsFile::load();
            if file.accounts.len() <= 1 {
                return Some(err("The last account cannot be removed."));
            }
            let Some(pos) = file.accounts.iter().position(|a| a.id == id) else {
                return Some(err("Account not found."));
            };
            let was_current = crate::paths::current_account_id() == id;
            file.accounts.remove(pos);
            file.normalize();
            if let Some(e) = save_accounts(&file).err() {
                return Some(e);
            }
            // The settings dialog promises the local session is deleted.
            if id != "default" {
                let _ = std::fs::remove_dir_all(crate::paths::profile_dir_for(&id));
            }
            if was_current {
                let target = file.active_id.clone();
                return Some(match relaunch_with_account(Some(&target)) {
                    Ok(()) => ok_null(),
                    Err(e) => err(e),
                });
            }
            Some(ok_null())
        }
        "open_account" | "switch_account" => {
            let mut file = AccountsFile::load();
            if file.get(&id).is_none() {
                return Some(err("Account not found."));
            }
            if crate::paths::current_account_id() == id {
                return Some(ok_null());
            }
            file.active_id = id.clone();
            if let Some(e) = save_accounts(&file).err() {
                return Some(e);
            }
            Some(match relaunch_with_account(Some(&id)) {
                Ok(()) => ok_null(),
                Err(e) => err(e),
            })
        }
        "detach_account" => {
            let mut file = AccountsFile::load();
            match file.get_mut(&id) {
                Some(a) => a.detached = true,
                None => return Some(err("Account not found.")),
            }
            if let Some(e) = save_accounts(&file).err() {
                return Some(e);
            }
            Some(match spawn_detached_account(&id) {
                Ok(()) => ok_null(),
                Err(e) => err(e),
            })
        }
        "attach_account" => {
            let mut file = AccountsFile::load();
            match file.get_mut(&id) {
                Some(a) => a.detached = false,
                None => return Some(err("Account not found.")),
            }
            file.active_id = id.clone();
            if let Some(e) = save_accounts(&file).err() {
                return Some(e);
            }
            if crate::paths::current_account_id() != id {
                return Some(match relaunch_with_account(Some(&id)) {
                    Ok(()) => ok_null(),
                    Err(e) => err(e),
                });
            }
            navigate("https://web.whatsapp.com");
            Some(ok_null())
        }
        "set_account_photo" => {
            let png: Vec<u8> = match msg.get("png").map(|v| serde_json::from_value::<Vec<u8>>(v.clone())) {
                Some(Ok(bytes)) => bytes,
                _ => return Some(err("Invalid photo data.")),
            };
            if png.len() > 5 * 1024 * 1024 || !png.starts_with(&PNG_SIG) {
                return Some(err("The photo must be a PNG up to 5 MB."));
            }
            let mut file = AccountsFile::load();
            if file.get(&id).is_none() {
                return Some(err("Account not found."));
            }
            let dir = crate::paths::profile_dir_for(&id);
            if let Err(e) = std::fs::create_dir_all(&dir).and_then(|_| std::fs::write(dir.join("photo.png"), &png)) {
                return Some(err(format!("Could not save the photo: {e}")));
            }
            let uri = format!("data:image/png;base64,{}", crate::util::b64_encode(&png));
            if let Some(a) = file.get_mut(&id) {
                a.photo = Some(uri);
            }
            Some(save_accounts(&file).map(|_| ok_null()).unwrap_or_else(|e| e))
        }
        "remove_account_photo" => {
            let mut file = AccountsFile::load();
            match file.get_mut(&id) {
                Some(a) => a.photo = None,
                None => return Some(err("Account not found.")),
            }
            let _ = std::fs::remove_file(crate::paths::profile_dir_for(&id).join("photo.png"));
            Some(save_accounts(&file).map(|_| ok_null()).unwrap_or_else(|e| e))
        }
        _ => None,
    }
}

// ---------------------------------------------------------------------------
// App lock

fn lock_status_value() -> Value {
    let cfg = LockConfig::load();
    json!({
        "enabled": cfg.enabled(),
        "biometric_available": false,
        "biometric_enabled": false,
        "lock_on_launch": cfg.lock_on_launch,
        "lock_on_hide": cfg.lock_on_hide,
        "idle_secs": cfg.idle_secs,
        "biometric_label": "Biometrics",
    })
}

fn valid_new_password(new: &str, confirm: &str) -> Result<(), Value> {
    if new.chars().count() < 6 {
        return Err(err("The password must be at least 6 characters."));
    }
    if new != confirm {
        return Err(err("Passwords do not match."));
    }
    Ok(())
}

fn handle_lock_command(cmd: &str, msg: &Value) -> Option<Value> {
    match cmd {
        "get_lock_status" => Some(ok(lock_status_value())),
        "set_app_lock_password" => {
            if let Err(e) = valid_new_password(arg_str(msg, "new"), arg_str(msg, "confirm")) {
                return Some(e);
            }
            let mut cfg = LockConfig::load();
            cfg.password_hash = Some(crate::config::hash_password(arg_str(msg, "new")));
            cfg.lock_on_launch = true;
            Some(match cfg.save() {
                Ok(()) => ok_null(),
                Err(e) => err(format!("Could not save the lock settings: {e}")),
            })
        }
        "change_app_lock_password" => {
            let mut cfg = LockConfig::load();
            let stored = cfg.password_hash.clone().unwrap_or_default();
            if !crate::config::verify_password(arg_str(msg, "current"), &stored) {
                return Some(err("Current password is incorrect."));
            }
            if let Err(e) = valid_new_password(arg_str(msg, "new"), arg_str(msg, "confirm")) {
                return Some(e);
            }
            cfg.password_hash = Some(crate::config::hash_password(arg_str(msg, "new")));
            Some(match cfg.save() {
                Ok(()) => ok_null(),
                Err(e) => err(format!("Could not save the lock settings: {e}")),
            })
        }
        "disable_app_lock" => {
            let mut cfg = LockConfig::load();
            let stored = cfg.password_hash.clone().unwrap_or_default();
            if !crate::config::verify_password(arg_str(msg, "current"), &stored) {
                return Some(err("Current password is incorrect."));
            }
            cfg.password_hash = None;
            cfg.lock_on_hide = false;
            cfg.idle_secs = 0;
            Some(match cfg.save() {
                Ok(()) => ok_null(),
                Err(e) => err(format!("Could not save the lock settings: {e}")),
            })
        }
        "set_app_lock_options" => {
            let mut cfg = LockConfig::load();
            // The UI sends camelCase keys.
            if let Some(v) = msg.get("lockOnLaunch").and_then(|v| v.as_bool()) {
                cfg.lock_on_launch = v;
            }
            if let Some(v) = msg.get("lockOnHide").and_then(|v| v.as_bool()) {
                cfg.lock_on_hide = v;
            }
            if let Some(v) = msg.get("idleSecs").and_then(|v| v.as_u64()) {
                cfg.idle_secs = v.min(86400);
            }
            Some(match cfg.save() {
                Ok(()) => ok_null(),
                Err(e) => err(format!("Could not save the lock settings: {e}")),
            })
        }
        "set_biometric_enabled" | "unlock_biometric" => {
            // No biometric backend in this build: fail loudly (the UI
            // reverts its switch) instead of pretending it worked.
            Some(err("Biometric unlock is not available in this build."))
        }
        "lock_app" => {
            set_locked(true);
            Some(ok_null())
        }
        "unlock_password" => {
            let now = Instant::now();
            let throttled_msg: Option<String> = {
                let shared = crate::app::state();
                let until = shared.lock().map(|st| st.lockout_until).unwrap_or(None);
                until
                    .filter(|u| *u > now)
                    .map(|u| format!("throttled:{}", u.duration_since(now).as_secs_f64().ceil() as u64))
            };
            if let Some(msg) = throttled_msg {
                return Some(err(msg));
            }
            let cfg = LockConfig::load();
            let stored = cfg.password_hash.clone().unwrap_or_default();
            if !stored.is_empty() && crate::config::verify_password(arg_str(msg, "password"), &stored) {
                set_locked(false);
                Some(ok(Value::Bool(true)))
            } else {
                let throttled = if let Ok(mut st) = crate::app::state().lock() {
                    st.lock_attempts += 1;
                    if st.lock_attempts >= 5 {
                        st.lock_attempts = 0;
                        st.lockout_until = Some(Instant::now() + Duration::from_secs(30));
                        true
                    } else {
                        false
                    }
                } else {
                    false
                };
                if throttled {
                    Some(err("throttled:30"))
                } else {
                    Some(ok(Value::Bool(false)))
                }
            }
        }
        "reset_app_lock" => {
            if !arg_bool(msg, "confirmed") {
                return Some(err("Reset not confirmed."));
            }
            let _ = LockConfig::default().save();
            let _ = AccountsFile::default().save();
            let legacy = crate::paths::profile_dir_for("default");
            let _ = std::fs::remove_dir_all(&legacy);
            let _ = std::fs::remove_dir_all(crate::paths::profiles_dir());
            if let Ok(mut s) = crate::app::state().lock() {
                s.locked = false;
                s.lock_attempts = 0;
                s.lockout_until = None;
                s.notif_epoch = s.notif_epoch.wrapping_add(1);
            }
            Some(match relaunch_with_account(None) {
                Ok(()) => ok_null(),
                Err(e) => err(e),
            })
        }
        _ => None,
    }
}

// ---------------------------------------------------------------------------
// Platform helpers: file dialogs, autostart, clipboard

fn capture_text(program: &str, args: &[&str]) -> Result<Option<String>, String> {
    match std::process::Command::new(program).args(args).output() {
        Err(e) => Err(format!("{program} unavailable: {e}")),
        Ok(o) => {
            if o.status.success() {
                let t = String::from_utf8_lossy(&o.stdout).trim().to_owned();
                Ok(if t.is_empty() { None } else { Some(t) })
            } else {
                Ok(None)
            }
        }
    }
}

fn capture_bytes(program: &str, args: &[&str]) -> Option<Vec<u8>> {
    let o = std::process::Command::new(program).args(args).output().ok()?;
    if o.status.success() && !o.stdout.is_empty() {
        Some(o.stdout)
    } else {
        None
    }
}

/// Native folder picker. Ok(None) = user cancelled.
fn pick_directory() -> Result<Option<String>, String> {
    if cfg!(target_os = "macos") {
        capture_text("osascript", &["-e", "POSIX path of (choose folder with prompt \"Choose the download folder\")"])
    } else if cfg!(target_os = "windows") {
        capture_text(
            "powershell",
            &[
                "-NoProfile", "-STA", "-Command",
                "Add-Type -AssemblyName System.Windows.Forms; $d=New-Object System.Windows.Forms.FolderBrowserDialog; if($d.ShowDialog() -eq 'OK'){ $d.SelectedPath }",
            ],
        )
    } else if cfg!(target_os = "linux") {
        match capture_text("zenity", &["--file-selection", "--directory", "--title=Choose the download folder"]) {
            Ok(v) => Ok(v),
            Err(first) => match capture_text("kdialog", &["--getexistingdirectory", "."]) {
                Err(_) => Err(first),
                ok => ok,
            },
        }
    } else {
        Err("Folder picker is not available on this platform.".into())
    }
}

/// Native open-file picker (`filter` is a description/pattern pair for the
/// platform dialog, e.g. ("PNG images", "*.png")). Ok(None) = cancelled.
fn pick_file(filter: Option<(&str, &str)>) -> Result<Option<String>, String> {
    if cfg!(target_os = "macos") {
        let script = match filter {
            Some((_, "public.png")) => {
                "POSIX path of (choose file with prompt \"Choose a PNG icon\" of type {\"public.png\"})"
            }
            _ => "POSIX path of (choose file with prompt \"Choose a file\")",
        };
        capture_text("osascript", &["-e", script])
    } else if cfg!(target_os = "windows") {
        let (desc, pat) = filter.unwrap_or(("All files", "*.*"));
        let script = format!(
            "Add-Type -AssemblyName System.Windows.Forms; $d=New-Object System.Windows.Forms.OpenFileDialog; $d.Filter='{desc} ({pat})|{pat}'; if($d.ShowDialog() -eq 'OK'){{ $d.FileName }}"
        );
        capture_text("powershell", &["-NoProfile", "-STA", "-Command", &script])
    } else if cfg!(target_os = "linux") {
        let mut args: Vec<&str> = vec!["--file-selection"];
        let filter_arg = filter.map(|(_, pat)| format!("--file-filter={pat}"));
        if let Some(f) = &filter_arg {
            args.push(f);
        }
        match capture_text("zenity", &args) {
            Ok(v) => Ok(v),
            Err(first) => match capture_text("kdialog", &["--getopenfilename", "."]) {
                Err(_) => Err(first),
                ok => ok,
            },
        }
    } else {
        Err("File picker is not available on this platform.".into())
    }
}

fn downloads_default_dir() -> PathBuf {
    if let Some(s) = crate::app::current_settings().download_dir {
        let p = PathBuf::from(s);
        if p.is_dir() {
            return p;
        }
    }
    dirs::download_dir()
        .or_else(dirs::home_dir)
        .map(|h| h.join("Downloads"))
        .unwrap_or_else(|| PathBuf::from("."))
}

/// Native save-file picker for the backup export. Ok(None) = cancelled.
fn pick_save_backup() -> Result<Option<String>, String> {
    let downloads = downloads_default_dir();
    if cfg!(target_os = "macos") {
        capture_text(
            "osascript",
            &[
                "-e",
                "set f to choose file name with prompt \"Save backup\" default name \"whatrust-backup.json\" default location (path to downloads folder)",
                "-e",
                "POSIX path of f",
            ],
        )
    } else if cfg!(target_os = "windows") {
        let script = format!(
            "Add-Type -AssemblyName System.Windows.Forms; $dir='{d}'; if(-not (Test-Path $dir)){{ $dir=$env:USERPROFILE }}; $d=New-Object System.Windows.Forms.SaveFileDialog; $d.FileName='whatrust-backup.json'; $d.InitialDirectory=$dir; if($d.ShowDialog() -eq 'OK'){{ $d.FileName }}",
            d = downloads.display().to_string().replace('\'', "''")
        );
        capture_text("powershell", &["-NoProfile", "-STA", "-Command", &script])
    } else if cfg!(target_os = "linux") {
        let target = downloads.join("whatrust-backup.json");
        let target = target.to_string_lossy().into_owned();
        match capture_text(
            "zenity",
            &["--file-selection", "--save", "--confirm-overwrite", &format!("--filename={target}")],
        ) {
            Ok(v) => Ok(v),
            Err(e) => Err(e),
        }
    } else {
        Err("File picker is not available on this platform.".into())
    }
}

fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

fn apply_autostart(enabled: bool) -> Result<(), String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let exe = exe.to_string_lossy();
    if cfg!(target_os = "macos") {
        let plist = dirs::home_dir()
            .ok_or("no home directory")?
            .join("Library/LaunchAgents/com.karem.whatrust.plist");
        if enabled {
            let body = format!(
                "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n<plist version=\"1.0\"><dict><key>Label</key><string>com.karem.whatrust</string><key>ProgramArguments</key><array><string>{}</string></array><key>RunAtLoad</key><true/></dict></plist>\n",
                xml_escape(&exe)
            );
            if let Some(parent) = plist.parent() {
                std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
            }
            std::fs::write(&plist, body).map_err(|e| e.to_string())
        } else {
            match std::fs::remove_file(&plist) {
                Ok(()) => Ok(()),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
                Err(e) => Err(e.to_string()),
            }
        }
    } else if cfg!(target_os = "windows") {
        let status = if enabled {
            std::process::Command::new("reg")
                .args([
                    "add", r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run",
                    "/v", "whatRust", "/t", "REG_SZ", "/d", &format!("\"{exe}\""), "/f",
                ])
                .status()
        } else {
            std::process::Command::new("reg")
                .args([
                    "delete", r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run",
                    "/v", "whatRust", "/f",
                ])
                .status()
        };
        match status {
            Ok(s) if s.success() => Ok(()),
            _ => Err("reg.exe failed".into()),
        }
    } else if cfg!(target_os = "linux") {
        let desktop = dirs::config_dir()
            .ok_or("no config directory")?
            .join("autostart/whatrust.desktop");
        if enabled {
            let body = format!(
                "[Desktop Entry]\nType=Application\nName=whatRust\nExec=\"{}\"\nTerminal=false\nX-GNOME-Autostart-enabled=true\n",
                exe.replace('"', "\\\"")
            );
            if let Some(parent) = desktop.parent() {
                std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
            }
            std::fs::write(&desktop, body).map_err(|e| e.to_string())
        } else {
            match std::fs::remove_file(&desktop) {
                Ok(()) => Ok(()),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
                Err(e) => Err(e.to_string()),
            }
        }
    } else {
        Err("Autostart is not available on this platform.".into())
    }
}

/// Image on the system clipboard as base64 PNG, "" when there is none.
/// On Linux a copied-files clipboard (text/uri-list) is streamed into the
/// page through the drop feed instead and also returns "".
fn clipboard_image_b64() -> String {
    let valid = |bytes: Vec<u8>| -> Option<String> {
        if bytes.starts_with(&PNG_SIG) && bytes.len() <= 25 * 1024 * 1024 {
            Some(crate::util::b64_encode(&bytes))
        } else {
            None
        }
    };
    if cfg!(target_os = "macos") {
        if let Some(b) = capture_bytes("pngpaste", &["-"]) {
            if let Some(s) = valid(b) {
                return s;
            }
        }
        // Fallback: AppleScript writes the clipboard PNG to a temp file.
        let apple = "set outPath to POSIX path of (path to temporary folder) & \"whatrust-clipboard.png\"\n\
                     set pngData to (the clipboard as «class PNGf»)\n\
                     open for access file outPath with write permission\n\
                     write pngData to file outPath\n\
                     close access file outPath\n\
                     return outPath";
        if capture_text("osascript", &["-e", apple]).is_ok() {
            let bytes = std::fs::read(std::env::temp_dir().join("whatrust-clipboard.png")).unwrap_or_default();
            if let Some(s) = valid(bytes) {
                return s;
            }
        }
        return String::new();
    }
    if cfg!(target_os = "windows") {
        let script = "Add-Type -AssemblyName System.Windows.Forms; $img=[System.Windows.Forms.Clipboard]::GetImage(); if($img -eq $null){ exit 2 }; $tmp=[IO.Path]::Combine($env:TEMP,'whatrust-clipboard.png'); $img.Save($tmp,[System.Drawing.Imaging.ImageFormat]::Png); Write-Output $tmp";
        if let Ok(Some(path)) = capture_text("powershell", &["-NoProfile", "-STA", "-Command", script]) {
            let bytes = std::fs::read(path.trim()).unwrap_or_default();
            return valid(bytes).unwrap_or_default();
        }
        return String::new();
    }
    if cfg!(target_os = "linux") {
        if let Some(b) = capture_bytes("wl-paste", &["--type", "image/png"]) {
            if let Some(s) = valid(b) {
                return s;
            }
        }
        if let Some(b) = capture_bytes("xclip", &["-selection", "clipboard", "-t", "image/png", "-o"]) {
            if let Some(s) = valid(b) {
                return s;
            }
        }
        // Files copied in a file manager arrive as text/uri-list.
        let uri_text = capture_bytes("wl-paste", &["--type", "text/uri-list"])
            .or_else(|| capture_bytes("xclip", &["-selection", "clipboard", "-t", "text/uri-list", "-o"]));
        if let Some(bytes) = uri_text {
            let text = String::from_utf8_lossy(&bytes);
            let paths: Vec<PathBuf> = text
                .lines()
                .map(str::trim)
                .filter(|l| l.starts_with("file://"))
                .filter_map(crate::util::url_to_path)
                .filter(|p| p.is_file())
                .collect();
            if !paths.is_empty() {
                crate::app::stream_files_to_page(&paths);
            }
        }
        return String::new();
    }
    String::new()
}

// ---------------------------------------------------------------------------
// Notification icons

fn icon_key(title: &str, body: &str) -> String {
    crate::util::sha256_hex(format!("{title}\0{body}").as_bytes())[..16].to_owned()
}

fn store_icon_b64(title: &str, body: &str, b64: &str) -> Option<PathBuf> {
    let bytes = crate::util::b64_decode(b64)?;
    if bytes.len() > 2 * 1024 * 1024 || !bytes.starts_with(&PNG_SIG) {
        return None;
    }
    let dir = crate::paths::notif_icons_dir();
    std::fs::create_dir_all(&dir).ok()?;
    let path = dir.join(format!("{}.png", icon_key(title, body)));
    std::fs::write(&path, bytes).ok()?;
    Some(path)
}

// ---------------------------------------------------------------------------

pub fn handle_message_value(msg: &Value) -> Value {
    let cmd = msg.get("cmd").and_then(|v| v.as_str()).unwrap_or("");
    // Account and lock commands are grouped in their own handlers.
    if let Some(reply) = handle_account_command(cmd, msg) {
        return reply;
    }
    if let Some(reply) = handle_lock_command(cmd, msg) {
        return reply;
    }
    match cmd {
        MSG_NOTIFY => {
            let title = arg_str(msg, "title");
            let body = arg_str(msg, "body");
            let mut icon_path: Option<PathBuf> = None;
            if let Some(b64) = msg.get("icon").and_then(|v| v.as_str()) {
                if !b64.is_empty() {
                    icon_path = store_icon_b64(title, body, b64);
                }
            }
            if icon_path.is_none() {
                // Paired icon handed over earlier by notification_icon.
                let key = icon_key(title, body);
                let fresh = crate::app::state().lock().map(|s| {
                    s.pending_icon.as_ref().is_some_and(|p| p.key == key && p.at.elapsed() < Duration::from_secs(10))
                }).unwrap_or(false);
                if fresh {
                    let candidate = crate::paths::notif_icons_dir().join(format!("{key}.png"));
                    if candidate.is_file() {
                        icon_path = Some(candidate);
                    }
                }
            }
            crate::notifications::show_with_icon(title, body, icon_path, false);
            ok_null()
        }
        "notification_icon" => {
            let title = arg_str(msg, "title");
            let body = arg_str(msg, "body");
            let key = icon_key(title, body);
            if let Some(b64) = msg.get("icon").and_then(|v| v.as_str()) {
                if !b64.is_empty() {
                    let _ = store_icon_b64(title, body, b64);
                }
            }
            if let Ok(mut s) = crate::app::state().lock() {
                s.pending_icon = Some(crate::app::PendingIcon { key, at: Instant::now() });
            }
            ok_null()
        }
        "test_notification" => {
            crate::notifications::show_with_icon("whatRust", "Test notification", None, true);
            ok(Value::String("Test sent".into()))
        }
        MSG_SET_UNREAD => {
            let count = if let Some(c) = msg.get("count").and_then(|v| v.as_u64()) {
                c as u32
            } else if let Some(title) = msg.get("title").and_then(|v| v.as_str()) {
                crate::window_state::parse_unread_from_title(title)
            } else {
                0
            };
            if let Ok(mut s) = crate::app::state().lock() {
                s.unread = count;
            }
            ok_null()
        }
        MSG_OPEN_EXTERNAL => match open_external_url(arg_str(msg, "url")) {
            Ok(()) => ok_null(),
            Err(e) => err(e),
        },
        "open_contributor" => {
            let login = arg_str(msg, "login");
            let valid = !login.is_empty()
                && login.len() <= 39
                && !login.starts_with('-')
                && !login.ends_with('-')
                && login.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-');
            if !valid {
                return err("Invalid contributor login.");
            }
            match open_external_url(&format!("https://github.com/{login}")) {
                Ok(()) => ok_null(),
                Err(e) => err(e),
            }
        }
        MSG_SWIPREPLY => {
            // The gesture itself (and the actual Reply action) is done by
            // integration.js in the page; this records the signal.
            crate::app::diagnostics_log(&format!(
                "swipe_reply id={} direction={}",
                arg_str(msg, "id"),
                arg_str(msg, "direction")
            ));
            ok_null()
        }
        "dlog" => {
            crate::app::diagnostics_log(arg_str(msg, "msg"));
            ok_null()
        }
        "zoom_step" => {
            let action = arg_str(msg, "action");
            let mut settings = crate::app::current_settings();
            let current = settings.zoom;
            let nearest = ZOOM_STEPS
                .iter()
                .enumerate()
                .min_by(|(_, a), (_, b)| {
                    (**a - current).abs().partial_cmp(&(**b - current).abs()).unwrap_or(std::cmp::Ordering::Equal)
                })
                .map(|(i, _)| i)
                .unwrap_or(6);
            let idx = match action {
                "in" => (nearest + 1).min(ZOOM_STEPS.len() - 1),
                "out" => nearest.saturating_sub(1),
                "reset" => 6,
                _ => return err(format!("Unknown zoom action: {action}")),
            };
            let factor = ZOOM_STEPS[idx];
            settings.zoom = factor;
            match store_settings(&settings) {
                Ok(()) => {
                    apply_zoom(factor);
                    ok(json!({ "zoom": factor }))
                }
                Err(e) => err(e),
            }
        }
        "get_settings" => ok(get_settings_value()),
        "set_settings" => {
            let Some(raw) = msg.get("settings").cloned() else {
                return err("invalid settings");
            };
            let mut raw = raw;
            strip_computed(&mut raw);
            let mut settings: Settings = match serde_json::from_value(raw) {
                Ok(s) => s,
                Err(e) => return err(format!("invalid settings: {e}")),
            };
            let previous = crate::app::current_settings();
            let mut warnings = match sanitize_settings(&mut settings) {
                Ok(w) => w,
                Err(e) => return err(e),
            };
            // Restart-needed observations, compared with what is running.
            let new_proxy = crate::config::proxy_url(&settings.proxy_mode, &settings.proxy_host, settings.proxy_port);
            let running_proxy = crate::app::state().lock().map(|s| s.proxy_in_use.clone()).unwrap_or_default();
            if new_proxy != running_proxy {
                warnings.push("O proxy só vale após reiniciar o whatRust.".into());
            }
            if settings.rendering != previous.rendering {
                warnings.push("O modo de renderização só vale após reiniciar o whatRust.".into());
            }
            if settings.autostart != previous.autostart {
                if let Err(e) = apply_autostart(settings.autostart) {
                    warnings.push(format!("Não foi possível atualizar o autostart: {e}"));
                }
            }
            let zoom_changed = (settings.zoom - previous.zoom).abs() > f64::EPSILON;
            match store_settings(&settings) {
                Ok(()) => {
                    if zoom_changed {
                        apply_zoom(settings.zoom);
                    }
                    if warnings.is_empty() {
                        ok(Value::Null)
                    } else {
                        ok(Value::String(warnings.join("; ")))
                    }
                }
                Err(e) => err(e),
            }
        }
        "open_app_panel" => {
            if let Some(url) = crate::paths::settings_ui_url() {
                navigate(&url);
            }
            ok_null()
        }
        "close_app_panel" => {
            navigate("https://web.whatsapp.com");
            ok_null()
        }
        "restart_app" => match relaunch_with_account(None) {
            Ok(()) => ok_null(),
            Err(e) => err(e),
        },
        "integration_state" => {
            let (epoch, locked) = crate::app::state()
                .lock()
                .map(|s| (s.notif_epoch, s.locked))
                .unwrap_or((0, false));
            ok(json!({
                "accounts": accounts_value(),
                "current_id": crate::paths::current_account_id(),
                "native_notifications": cfg!(target_os = "windows"),
                "notification_epoch": epoch,
                "notifications_locked": locked,
            }))
        }
        "report_integration" => {
            let report = json!({
                "mounted": arg_bool(msg, "mounted"),
                "detector": arg_bool(msg, "detector"),
                "loaded": arg_bool(msg, "loaded"),
                "theme": arg_str(msg, "theme"),
            });
            if let Ok(mut s) = crate::app::state().lock() {
                s.integration = report;
            }
            ok_null()
        }
        "report_message_signal" => {
            let signal = msg.get("signal").cloned().unwrap_or(Value::Null);
            if let Ok(mut s) = crate::app::state().lock() {
                if !s.integration.is_object() {
                    s.integration = json!({});
                }
                if let Value::Object(map) = &mut s.integration {
                    map.insert("last_signal".into(), signal);
                }
            }
            ok_null()
        }
        "notification_diagnostics" => {
            let file = AccountsFile::load();
            let current = crate::paths::current_account_id();
            let (mounted, detector, recent) = crate::app::state()
                .lock()
                .map(|s| {
                    let m = s.integration.get("mounted").and_then(|v| v.as_bool()).unwrap_or(false);
                    let d = s.integration.get("detector").and_then(|v| v.as_bool()).unwrap_or(false);
                    (m, d, s.notif_history.clone())
                })
                .unwrap_or((false, false, Vec::new()));
            let mut adapters = Map::new();
            adapters.insert(format!("wa-{current}"), json!({ "mounted": mounted, "detector": detector }));
            let mut native = Map::new();
            native.insert(current.clone(), Value::Bool(cfg!(target_os = "windows")));
            ok(json!({
                "version": env!("CARGO_PKG_VERSION"),
                "accounts": file.accounts.iter().map(|a| json!({ "id": a.id, "name": a.name })).collect::<Vec<_>>(),
                "adapters": adapters,
                "native": native,
                "recent": recent,
            }))
        }
        "open_notification_settings" => {
            let spawned = if cfg!(target_os = "macos") {
                std::process::Command::new("open")
                    .arg("x-apple.systempreferences:com.apple.preference.notifications")
                    .spawn()
                    .is_ok()
            } else if cfg!(target_os = "windows") {
                std::process::Command::new("explorer")
                    .arg("ms-settings:notifications")
                    .spawn()
                    .is_ok()
            } else if cfg!(target_os = "linux") {
                std::process::Command::new("gnome-control-center")
                    .arg("notifications")
                    .spawn()
                    .is_ok()
                    || std::process::Command::new("xdg-open")
                        .arg("https://www.freedesktop.org/wiki/Specifications/notification-spec/")
                        .spawn()
                        .is_ok()
            } else {
                false
            };
            if spawned {
                ok_null()
            } else {
                err("Could not open the OS notification settings.")
            }
        }
        "pick_download_dir" => match pick_directory() {
            Ok(Some(dir)) => {
                let dir = dir.trim_end_matches('/').to_owned();
                let dir = if dir.is_empty() { "/".to_owned() } else { dir };
                ok(Value::String(dir))
            }
            Ok(None) => ok(Value::Null),
            Err(e) => err(e),
        },
        "choose_app_icon" => match pick_file(Some(("PNG images", "*.png"))) {
            Ok(Some(path)) => {
                let bytes = match std::fs::read(&path) {
                    Ok(b) => b,
                    Err(e) => return err(format!("Could not read the icon: {e}")),
                };
                if bytes.len() > 5 * 1024 * 1024 {
                    return err("The icon must be at most 5 MB.");
                }
                match image::load_from_memory(&bytes) {
                    Ok(img) => {
                        let (w, h) = (img.width(), img.height());
                        if w != h || !(32..=1024).contains(&w) {
                            return err("The icon must be a square image between 32 and 1024 px.");
                        }
                    }
                    Err(_) => return err("The chosen file is not a valid image."),
                }
                if let Err(e) = std::fs::write(crate::paths::custom_icon_file(), &bytes) {
                    return err(format!("Could not save the icon: {e}"));
                }
                let mut settings = crate::app::current_settings();
                settings.custom_icon = true;
                match store_settings(&settings) {
                    Ok(()) => ok(Value::Bool(true)),
                    Err(e) => err(e),
                }
            }
            Ok(None) => ok(Value::Bool(false)),
            Err(e) => err(e),
        },
        "reset_app_icon" => {
            let _ = std::fs::remove_file(crate::paths::custom_icon_file());
            let mut settings = crate::app::current_settings();
            settings.custom_icon = false;
            match store_settings(&settings) {
                Ok(()) => ok(Value::Bool(true)),
                Err(e) => err(e),
            }
        }
        "export_backup" => {
            let mut backup_settings = serde_json::to_value(crate::app::current_settings()).unwrap_or(json!({}));
            strip_computed(&mut backup_settings);
            let backup = json!({
                "settings": backup_settings,
                "accounts": serde_json::to_value(AccountsFile::load()).unwrap_or(json!({})),
                "window_state": serde_json::to_value(WindowState::load()).unwrap_or(json!({})),
            });
            let text = match serde_json::to_string_pretty(&backup) {
                Ok(t) => t,
                Err(e) => return err(format!("Could not build the backup: {e}")),
            };
            let target: PathBuf = match pick_save_backup() {
                Ok(Some(p)) => PathBuf::from(p),
                Ok(None) => return ok(Value::Bool(false)),
                Err(_) => downloads_default_dir().join("whatrust-backup.json"),
            };
            if let Some(parent) = target.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            match std::fs::write(&target, text) {
                Ok(()) => ok(Value::Bool(true)),
                Err(e) => err(format!("Could not write the backup: {e}")),
            }
        }
        "import_backup" => {
            let picked = match pick_file(None) {
                Ok(v) => v,
                Err(_) => {
                    let fallback = downloads_default_dir().join("whatrust-backup.json");
                    if fallback.is_file() {
                        Some(fallback.to_string_lossy().into_owned())
                    } else {
                        None
                    }
                }
            };
            let Some(path) = picked else {
                return ok(Value::Null);
            };
            let bytes = match std::fs::read(&path) {
                Ok(b) => b,
                Err(e) => return err(format!("Could not read the backup: {e}")),
            };
            if bytes.len() > 10 * 1024 * 1024 {
                return err("Backup file is too large.");
            }
            let backup: Value = match serde_json::from_slice(&bytes) {
                Ok(v) => v,
                Err(e) => return err(format!("Invalid backup file: {e}")),
            };
            if let Some(raw) = backup.get("settings").cloned() {
                let mut raw = raw;
                strip_computed(&mut raw);
                let mut settings: Settings = match serde_json::from_value(raw) {
                    Ok(s) => s,
                    Err(e) => return err(format!("Invalid settings in backup: {e}")),
                };
                if let Err(e) = sanitize_settings(&mut settings) {
                    return err(e);
                }
                if let Err(e) = store_settings(&settings) {
                    return err(e);
                }
            }
            let mut added = 0u32;
            if let Some(raw) = backup.get("accounts").cloned() {
                if let Ok(incoming) = serde_json::from_value::<AccountsFile>(raw) {
                    let mut file = AccountsFile::load();
                    for account in incoming.accounts {
                        if file.get(&account.id).is_none() {
                            file.accounts.push(account);
                            added += 1;
                        }
                    }
                    file.normalize();
                    if let Some(e) = save_accounts(&file).err() {
                        return e;
                    }
                }
            }
            ok(Value::Number(added.into()))
        }
        "open_download" | "reveal_download" => {
            let id = msg.get("id").and_then(|v| v.as_i64()).unwrap_or(-1) as i32;
            let path = crate::app::state().lock().ok().and_then(|s| s.downloads.get(&id).cloned());
            let Some(path) = path else {
                return err("Download not found.");
            };
            if !path.is_file() {
                return err("Downloaded file no longer exists.");
            }
            if cmd == "open_download" {
                match open::that(&path) {
                    Ok(()) => ok_null(),
                    Err(e) => err(format!("Could not open the file: {e}")),
                }
            } else {
                let spawned = if cfg!(target_os = "macos") {
                    std::process::Command::new("open").arg("-R").arg(&path).spawn().is_ok()
                } else if cfg!(target_os = "windows") {
                    std::process::Command::new("explorer")
                        .arg(format!("/select,{}", path.display()))
                        .spawn()
                        .is_ok()
                } else {
                    let dir = path.parent().map(Path::to_path_buf).unwrap_or_default();
                    std::process::Command::new("xdg-open").arg(dir).spawn().is_ok()
                };
                if spawned {
                    ok_null()
                } else {
                    err("Could not open the download folder.")
                }
            }
        }
        "paste_clipboard" => ok(Value::String(clipboard_image_b64())),
        _ => err("unknown command"),
    }
}
