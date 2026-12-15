use std::path::{Path, PathBuf};
use std::sync::Once;

fn warn_fallback_once(what: &str) {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        eprintln!("whatRust: could not resolve the {what} directory; falling back to the current directory");
    });
}

pub fn app_data_dir() -> PathBuf {
    let base = dirs::data_local_dir().or_else(dirs::home_dir).unwrap_or_else(|| {
        warn_fallback_once("data");
        PathBuf::from(".")
    });
    base.join("whatRust")
}

pub fn config_dir() -> PathBuf {
    let base = dirs::config_dir().unwrap_or_else(|| {
        warn_fallback_once("config");
        PathBuf::from(".")
    });
    base.join("whatRust")
}

pub fn cache_dir() -> PathBuf {
    app_data_dir().join("cache")
}

pub fn profiles_dir() -> PathBuf {
    app_data_dir().join("profiles")
}

/// Account this process is running as: the `WHATRUST_ACCOUNT` override
/// (detached instances and relaunches), else the persisted active account,
/// else "default".
pub fn current_account_id() -> String {
    if let Ok(id) = std::env::var("WHATRUST_ACCOUNT") {
        let id = id.trim();
        if is_valid_account_id(id) {
            return id.to_owned();
        }
    }
    crate::config::peek_active_account_id()
        .filter(|id| is_valid_account_id(id))
        .unwrap_or_else(|| "default".to_owned())
}

pub fn is_valid_account_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 64
        && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

/// CEF cache/profile dir for an account. The default account keeps the
/// historical `cef/` directory so existing logins survive the upgrade;
/// every other account lives under `profiles/<id>/`.
pub fn profile_dir_for(account_id: &str) -> PathBuf {
    if account_id == "default" || !is_valid_account_id(account_id) {
        app_data_dir().join("cef")
    } else {
        profiles_dir().join(account_id)
    }
}

pub fn cef_cache_dir() -> PathBuf {
    profile_dir_for(&current_account_id())
}

pub fn settings_file() -> PathBuf {
    config_dir().join("settings.json")
}

pub fn window_state_file() -> PathBuf {
    config_dir().join("window-state.json")
}

pub fn accounts_file() -> PathBuf {
    config_dir().join("accounts.json")
}

pub fn lock_file() -> PathBuf {
    config_dir().join("lock.json")
}

pub fn log_file() -> PathBuf {
    app_data_dir().join("whatrust.log")
}

pub fn custom_icon_file() -> PathBuf {
    config_dir().join("custom-icon.png")
}

pub fn notif_icons_dir() -> PathBuf {
    cache_dir().join("notification-icons")
}

/// Cross-process commands (`whatrust --toggle` from a second invocation
/// writes here; the running instance polls and acts). Per account, so a
/// detached window toggles itself, not the main instance.
pub fn ipc_command_file() -> PathBuf {
    config_dir().join(format!("ipc-command-{}.json", current_account_id()))
}

/// Relaunch handover token (see `acquire_single_instance`).
pub fn relaunch_marker_file() -> PathBuf {
    config_dir().join("relaunch.token")
}

/// Per-account single-instance lock file.
pub fn lock_file_for(account_id: &str) -> PathBuf {
    let safe = if is_valid_account_id(account_id) { account_id } else { "default" };
    config_dir().join(format!("instance-{safe}.lock"))
}

pub fn ensure_dirs() -> std::io::Result<()> {
    for d in [
        config_dir(),
        app_data_dir(),
        cache_dir(),
        profiles_dir(),
        cef_cache_dir(),
        notif_icons_dir(),
    ] {
        std::fs::create_dir_all(d)?;
    }
    Ok(())
}

/// Resolve the settings UI index.html path (dev or packaged). Bundle and
/// exe-relative candidates come first; the cwd is only a last-resort dev
/// fallback, so launching from an untrusted directory can never shadow the
/// packaged UI.
pub fn settings_ui_index() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok();
    let exe_dir = exe.as_ref().and_then(|p| p.parent()).map(|p| p.to_path_buf());

    let mut candidates: Vec<PathBuf> = Vec::new();

    // macOS bundle: whatRust.app/Contents/Resources/settings-ui/index.html
    if let Some(ref dir) = exe_dir {
        candidates.push(dir.join("../Resources/settings-ui/index.html"));
        candidates.push(dir.join("settings-ui/index.html"));
        // Dev: exe in src-tauri/target/<profile>/, UI at repo root.
        candidates.push(dir.join("../../../settings-ui/index.html"));
        candidates.push(dir.join("../../../../settings-ui/index.html"));
    }
    if let Ok(cwd) = std::env::current_dir() {
        candidates.push(cwd.join("settings-ui/index.html"));
        candidates.push(cwd.join("../settings-ui/index.html"));
    }

    for p in candidates {
        if let Ok(p) = p.canonicalize() {
            if p.is_file() {
                return Some(p);
            }
        }
    }
    None
}

/// A sibling file of the settings page (lock.html).
pub fn settings_ui_file(name: &str) -> Option<PathBuf> {
    let index = settings_ui_index()?;
    let path = index.parent()?.join(name);
    path.canonicalize().ok().filter(|p| p.is_file())
}

pub fn local_ui_files() -> Vec<PathBuf> {
    ["index.html", "lock.html"]
        .iter()
        .filter_map(|n| settings_ui_file(n))
        .collect()
}

/// Percent-encode a filesystem path as a `file://` URL (every byte that is
/// not unreserved or `/` gets encoded, so spaces, `#`, `?`, non-ASCII and
/// Windows backslashes all survive).
pub fn file_url(path: &Path) -> String {
    let raw = path.to_string_lossy().replace('\\', "/");
    let mut out = String::from("file://");
    // Windows drive paths need the empty-host third slash: file:///C:/...
    let b = raw.as_bytes();
    if b.len() > 2 && b[0].is_ascii_alphabetic() && b[1] == b':' && b[2] == b'/' {
        out.push('/');
    }
    for &b in raw.as_bytes() {
        let unreserved = b.is_ascii_alphanumeric()
            || matches!(b, b'-' | b'_' | b'.' | b'~' | b'/' | b':');
        if unreserved {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

pub fn settings_ui_url() -> Option<String> {
    settings_ui_index().map(|p| file_url(&p))
}

pub fn settings_ui_url_for(name: &str) -> Option<String> {
    settings_ui_file(name).map(|p| file_url(&p))
}

pub fn lock_ui_url() -> Option<String> {
    settings_ui_url_for("lock.html")
}

// ---------------------------------------------------------------------------
// Single instance. The lock file holds the owner's pid. A second launch
// finds a live pid, drops an IPC command for the owner and exits. A
// relaunch (account switch, restart) hands the lock over with a one-time
// marker file so the new process is not mistaken for a second instance.

fn pid_alive(pid: u32) -> bool {
    if pid == 0 {
        return false;
    }
    #[cfg(windows)]
    {
        let out = std::process::Command::new("tasklist")
            .args(["/FI", &format!("PID eq {pid}"), "/NH"])
            .output();
        match out {
            Ok(o) => {
                let text = String::from_utf8_lossy(&o.stdout);
                text.split_whitespace().any(|tok| tok == pid.to_string())
            }
            Err(_) => false,
        }
    }
    #[cfg(unix)]
    {
        std::process::Command::new("kill")
            .args(["-0", &pid.to_string()])
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .map(|s| s.success())
            .unwrap_or(false)
    }
    #[cfg(not(any(windows, unix)))]
    {
        let _ = pid;
        false
    }
}

fn read_lock_pid(path: &Path) -> Option<u32> {
    let text = std::fs::read_to_string(path).ok()?;
    text.split_whitespace().next()?.parse().ok()
}

fn write_lock_pid(path: &Path, pid: u32) {
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let _ = std::fs::write(path, format!("{pid}\n"));
}

/// Returns true when this process now owns the instance lock (and should
/// keep running), false when another live instance owns it (the caller
/// should exit). A relaunch token in the environment matching
/// `relaunch_marker_file()` transfers ownership from the exiting process.
pub fn acquire_single_instance() -> bool {
    let me = std::process::id();
    let lock = lock_file_for(&current_account_id());
    match std::fs::OpenOptions::new().write(true).create_new(true).open(&lock) {
        Ok(mut f) => {
            use std::io::Write;
            let _ = writeln!(f, "{me}");
            true
        }
        Err(_) => {
            // Lock exists: decide whether the owner is alive.
            let owner = read_lock_pid(&lock);
            let alive = owner.map(pid_alive).unwrap_or(false);
            if !alive {
                // Stale lock from a crashed/exited process: take over.
                write_lock_pid(&lock, me);
                return true;
            }
            if let Ok(token) = std::env::var("WHATRUST_RELAUNCH_TOKEN") {
                let marker = std::fs::read_to_string(relaunch_marker_file())
                    .map(|s| s.trim().to_owned())
                    .unwrap_or_default();
                if !token.is_empty() && marker == token {
                    let _ = std::fs::remove_file(relaunch_marker_file());
                    write_lock_pid(&lock, me);
                    return true;
                }
            }
            false
        }
    }
}

/// Prepare a relaunch handover: write the marker the child will present.
pub fn prepare_relaunch_token() -> String {
    let token = crate::util::sha256_hex(
        format!(
            "{}:{}:{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0),
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_secs())
                .unwrap_or(0)
        )
        .as_bytes(),
    );
    let _ = std::fs::write(relaunch_marker_file(), &token);
    token
}
