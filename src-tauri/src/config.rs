use serde::{Deserialize, Serialize};
use std::path::Path;

/// Every setting the settings UI can send. Fields the UI does not know yet
/// are preserved verbatim through `extra` (flatten) instead of being
/// dropped on the next save — that silent-drop was losing most of the UI's
/// preferences on every save, because only six fields used to exist here.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub close_to_tray: bool,
    pub start_minimized: bool,
    pub autostart: bool,
    pub notifications: bool,
    pub notification_sound: bool,
    pub hotkey_enabled: bool,
    pub blur_hotkey_enabled: bool,
    pub menu_bar_icon: bool,
    pub menubar_only: bool,
    pub hide_dock_icon: bool,
    pub notify_when_focused: bool,
    pub notify_active_chat: bool,
    pub respect_muted: bool,
    pub quiet_hours: bool,
    pub single_window: bool,
    pub hide_app_banner: bool,
    pub page_overlays: bool,
    pub hotkey: String,
    pub blur_hotkey: String,
    pub zoom: f64,
    pub title_bar: String,
    pub rendering: String,
    pub language: String,
    pub download_dir: Option<String>,
    pub sleep_idle_hours: u64,
    pub quiet_start: String,
    pub quiet_end: String,
    pub proxy_mode: String,
    pub proxy_host: String,
    pub proxy_port: u32,
    pub custom_icon: bool,
    /// Unknown/future fields, kept so a save never discards settings this
    /// build does not model yet.
    #[serde(flatten)]
    pub extra: serde_json::Map<String, serde_json::Value>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            close_to_tray: true,
            start_minimized: false,
            autostart: false,
            notifications: true,
            notification_sound: true,
            hotkey_enabled: false,
            blur_hotkey_enabled: false,
            menu_bar_icon: true,
            menubar_only: false,
            hide_dock_icon: false,
            notify_when_focused: true,
            notify_active_chat: true,
            respect_muted: true,
            quiet_hours: false,
            // The CEF build has exactly one browser window; account
            // switching restarts into the target profile.
            single_window: true,
            hide_app_banner: true,
            page_overlays: true,
            hotkey: "CmdOrCtrl+Shift+W".into(),
            blur_hotkey: "CmdOrCtrl+Shift+B".into(),
            zoom: 1.0,
            title_bar: "auto".into(),
            rendering: "auto".into(),
            language: "pt-BR".into(),
            download_dir: None,
            sleep_idle_hours: 0,
            quiet_start: "22:00".into(),
            quiet_end: "08:00".into(),
            proxy_mode: "off".into(),
            proxy_host: String::new(),
            proxy_port: 0,
            custom_icon: false,
            extra: serde_json::Map::new(),
        }
    }
}

/// Effective proxy URL ("socks5://host:port"), or "" when no proxy applies.
pub fn proxy_url(mode: &str, host: &str, port: u32) -> String {
    if mode != "http" && mode != "socks5" {
        return String::new();
    }
    let host = host.trim().to_ascii_lowercase();
    if host.is_empty() || port == 0 {
        return String::new();
    }
    let shown = if host.contains(':') && !host.starts_with('[') { format!("[{host}]") } else { host };
    format!("{mode}://{shown}:{port}")
}

fn write_atomic(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, bytes)?;
    std::fs::rename(&tmp, path).inspect_err(|_| {
        let _ = std::fs::remove_file(&tmp);
    })
}

/// Load a JSON file, keeping a `.bak` copy when it exists but does not
/// parse, instead of silently resetting the user's data to defaults.
fn load_json<T: serde::de::DeserializeOwned>(path: &Path, fallback: T) -> T {
    let bytes = match std::fs::read(path) {
        Ok(b) => b,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return fallback,
        Err(e) => {
            eprintln!("whatRust: cannot read {} ({e}); using defaults", path.display());
            return fallback;
        }
    };
    match serde_json::from_slice(&bytes) {
        Ok(v) => v,
        Err(e) => {
            eprintln!("whatRust: {} is corrupt ({e}); backed up to .bak and using defaults", path.display());
            let bak = path.with_extension("json.bak");
            let _ = std::fs::copy(path, &bak);
            fallback
        }
    }
}

impl Settings {
    pub fn load() -> Self {
        load_json(&crate::paths::settings_file(), Self::default())
    }

    pub fn save(&self) -> std::io::Result<()> {
        let bytes = serde_json::to_vec_pretty(self)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
        write_atomic(&crate::paths::settings_file(), &bytes)
    }

    pub fn proxy_in_use(&self) -> String {
        proxy_url(&self.proxy_mode, &self.proxy_host, self.proxy_port)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct WindowState {
    pub x: Option<i32>,
    pub y: Option<i32>,
    pub width: u32,
    pub height: u32,
    pub maximized: bool,
    pub fullscreen: bool,
}

impl WindowState {
    pub fn load() -> Self {
        load_json(
            &crate::paths::window_state_file(),
            Self { width: 1200, height: 800, ..Default::default() },
        )
    }
    pub fn save(&self) -> std::io::Result<()> {
        let bytes = serde_json::to_vec_pretty(self)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
        write_atomic(&crate::paths::window_state_file(), &bytes)
    }
}

// ---------------------------------------------------------------------------
// Accounts. A "account" is a separate CEF profile (its own cache dir).
// Switching accounts persists the choice and relaunches the app into that
// profile; the CEF cache path is fixed at process start, so no in-process
// switch is possible.

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Account {
    pub id: String,
    pub name: String,
    /// `data:image/png;base64,…` avatar shown in the settings UI.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub photo: Option<String>,
    #[serde(skip_serializing_if = "is_zero")]
    pub unread: u32,
    #[serde(skip_serializing_if = "is_false")]
    pub detached: bool,
}

fn is_zero(n: &u32) -> bool {
    *n == 0
}

fn is_false(b: &bool) -> bool {
    !*b
}

impl Default for Account {
    fn default() -> Self {
        Self {
            id: "default".into(),
            name: "WhatsApp".into(),
            photo: None,
            unread: 0,
            detached: false,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct AccountsFile {
    pub accounts: Vec<Account>,
    pub active_id: String,
    pub default_id: String,
}

impl Default for AccountsFile {
    fn default() -> Self {
        Self {
            accounts: vec![Account::default()],
            active_id: "default".into(),
            default_id: "default".into(),
        }
    }
}

impl AccountsFile {
    pub fn load() -> Self {
        let mut f = load_json(&crate::paths::accounts_file(), Self::default());
        f.normalize();
        f
    }

    pub fn save(&self) -> std::io::Result<()> {
        let bytes = serde_json::to_vec_pretty(self)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
        write_atomic(&crate::paths::accounts_file(), &bytes)
    }

    /// Guarantee the invariants the rest of the app assumes: at least one
    /// account, and active/default pointing at accounts that exist.
    pub fn normalize(&mut self) {
        if self.accounts.is_empty() {
            self.accounts.push(Account::default());
        }
        if !self.accounts.iter().any(|a| a.id == self.default_id) {
            self.default_id = self.accounts[0].id.clone();
        }
        if !self.accounts.iter().any(|a| a.id == self.active_id) {
            self.active_id = self.default_id.clone();
        }
    }

    pub fn get(&self, id: &str) -> Option<&Account> {
        self.accounts.iter().find(|a| a.id == id)
    }

    pub fn get_mut(&mut self, id: &str) -> Option<&mut Account> {
        self.accounts.iter_mut().find(|a| a.id == id)
    }
}

/// The account id recorded on disk without creating/normalizing anything
/// (used by paths before the app has fully started).
pub fn peek_active_account_id() -> Option<String> {
    let bytes = std::fs::read(crate::paths::accounts_file()).ok()?;
    let v: serde_json::Value = serde_json::from_slice(&bytes).ok()?;
    v.get("active_id")?.as_str().map(str::to_owned)
}

// ---------------------------------------------------------------------------
// App lock. The password is stored as a salted, iterated SHA-256 hex pair
// ("salt_hex:hash_hex"). This gates access to the windows only — it does
// not encrypt anything on disk (the settings UI says so too).

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct LockConfig {
    pub password_hash: Option<String>,
    pub lock_on_launch: bool,
    pub lock_on_hide: bool,
    pub idle_secs: u64,
    pub biometric_enabled: bool,
}

impl Default for LockConfig {
    fn default() -> Self {
        Self {
            password_hash: None,
            lock_on_launch: true,
            lock_on_hide: false,
            idle_secs: 0,
            biometric_enabled: false,
        }
    }
}

impl LockConfig {
    pub fn load() -> Self {
        load_json(&crate::paths::lock_file(), Self::default())
    }

    pub fn save(&self) -> std::io::Result<()> {
        let bytes = serde_json::to_vec_pretty(self)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
        write_atomic(&crate::paths::lock_file(), &bytes)
    }

    pub fn enabled(&self) -> bool {
        self.password_hash.as_deref().is_some_and(|h| !h.is_empty())
    }
}

const HASH_ROUNDS: usize = 2000;

fn hash_with_salt(salt: &[u8], password: &str) -> String {
    let mut data: Vec<u8> = salt.to_vec();
    data.extend_from_slice(password.as_bytes());
    let mut digest = crate::util::sha256(&data);
    for _ in 1..HASH_ROUNDS {
        let mut next = Vec::with_capacity(digest.len() + salt.len());
        next.extend_from_slice(&digest);
        next.extend_from_slice(salt);
        digest = crate::util::sha256(&next);
    }
    digest.iter().map(|b| format!("{b:02x}")).collect()
}

fn hex_decode(s: &str) -> Option<Vec<u8>> {
    if s.len() % 2 != 0 {
        return None;
    }
    (0..s.len() / 2)
        .map(|i| u8::from_str_radix(&s[i * 2..i * 2 + 2], 16).ok())
        .collect()
}

fn to_hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// Random-enough salt: /dev/urandom where available, otherwise a mix of
/// time, pid and a counter fed through SHA-256.
pub fn new_salt() -> Vec<u8> {
    #[cfg(unix)]
    {
        use std::io::Read;
        if let Ok(mut f) = std::fs::File::open("/dev/urandom") {
            let mut buf = [0u8; 16];
            if f.read_exact(&mut buf).is_ok() {
                return buf.to_vec();
            }
        }
    }
    static COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let n = COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0);
    let seed = now ^ (std::process::id() as u64).wrapping_mul(0x9e37_79b9_7f4a_7c15) ^ n.wrapping_mul(0x2545_f491_4f6c_dd1d);
    crate::util::sha256(&seed.to_be_bytes())[..16].to_vec()
}

/// Hash a new password for storage ("salt_hex:hash_hex").
pub fn hash_password(password: &str) -> String {
    let salt = new_salt();
    format!("{}:{}", to_hex(&salt), hash_with_salt(&salt, password))
}

pub fn verify_password(password: &str, stored: &str) -> bool {
    let Some((salt_hex, hash_hex)) = stored.split_once(':') else { return false };
    let Some(salt) = hex_decode(salt_hex) else { return false };
    hash_with_salt(&salt, password) == hash_hex
}
