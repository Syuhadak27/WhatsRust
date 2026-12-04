use std::path::PathBuf;

pub fn app_data_dir() -> PathBuf {
    let base = dirs::data_local_dir().or_else(dirs::home_dir).unwrap_or_else(|| PathBuf::from("."));
    base.join("whatRust")
}

pub fn config_dir() -> PathBuf {
    let base = dirs::config_dir().unwrap_or_else(|| PathBuf::from("."));
    base.join("whatRust")
}

pub fn cache_dir() -> PathBuf { app_data_dir().join("cache") }
pub fn cef_cache_dir() -> PathBuf { app_data_dir().join("cef") }
pub fn profiles_dir() -> PathBuf { app_data_dir().join("profiles") }
pub fn settings_file() -> PathBuf { config_dir().join("settings.json") }
pub fn window_state_file() -> PathBuf { config_dir().join("window-state.json") }

pub fn ensure_dirs() -> std::io::Result<()> {
    for d in [config_dir(), app_data_dir(), cache_dir(), cef_cache_dir(), profiles_dir()] {
        std::fs::create_dir_all(d)?;
    }
    Ok(())
}

/// Resolve the settings UI index.html path (dev or packaged).
pub fn settings_ui_index() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok();
    let exe_dir = exe.as_ref().and_then(|p| p.parent()).map(|p| p.to_path_buf());

    let mut candidates: Vec<PathBuf> = Vec::new();

    // macOS bundle: whatRust.app/Contents/Resources/settings-ui/index.html
    if let Some(ref dir) = exe_dir {
        candidates.push(dir.join("../Resources/settings-ui/index.html"));
        candidates.push(dir.join("settings-ui/index.html"));
    }

    // Dev: src-tauri/../settings-ui/index.html (cwd or exe relative)
    if let Ok(cwd) = std::env::current_dir() {
        candidates.push(cwd.join("settings-ui/index.html"));
        candidates.push(cwd.join("../settings-ui/index.html"));
    }
    if let Some(ref dir) = exe_dir {
        candidates.push(dir.join("../../settings-ui/index.html"));
        candidates.push(dir.join("../../../settings-ui/index.html"));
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

pub fn settings_ui_url() -> Option<String> {
    settings_ui_index().map(|p| {
        let raw = p.to_string_lossy().to_string();
        // Percent-encode spaces and other unsafe chars minimally for file:// URL
        let encoded = raw
            .replace('%', "%25")
            .replace(' ', "%20")
            .replace('#', "%23")
            .replace('?', "%3F");
        format!("file://{}", encoded)
    })
}
