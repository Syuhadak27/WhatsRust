#![cfg_attr(target_os = "windows", windows_subsystem = "windows")]

mod app;
mod bridge;
mod browser;
mod config;
mod icons;
mod notifications;
mod paths;
mod tray;
mod util;
mod window_state;
#[cfg(target_os = "macos")]
mod mac;

use cef::*;

/// One-shot control flags for a second invocation: `whatrust --toggle`
/// (bind this to an OS shortcut for a global show/hide hotkey), `--show`,
/// `--hide`, `--settings`, `--blur`, `--quit`.
fn control_command(args: &[String]) -> Option<&'static str> {
    for arg in args {
        match arg.as_str() {
            "--toggle" => return Some("toggle"),
            "--show" => return Some("show"),
            "--hide" => return Some("hide"),
            "--settings" => return Some("settings"),
            "--blur" => return Some("blur"),
            "--quit" => return Some("quit"),
            _ => {}
        }
    }
    None
}

fn write_ipc_command(cmd: &str) {
    let line = serde_json::json!({
        "cmd": cmd,
        "ts": std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0),
    });
    if let Ok(text) = serde_json::to_string(&line) {
        let _ = std::fs::write(crate::paths::ipc_command_file(), text);
    }
}

fn main() {
    if let Err(e) = paths::ensure_dirs() {
        eprintln!("whatRust: cannot create data directories: {e}");
    }
    let argv: Vec<String> = std::env::args().collect();
    let is_cef_subprocess = argv.iter().any(|a| a.starts_with("--type="));

    // Single instance (browser/main process only; CEF children carry
    // --type= and skip this). A second launch forwards its control
    // command to the running instance and exits; a relaunch presents
    // its handover token inside acquire_single_instance and proceeds.
    if !is_cef_subprocess && !paths::acquire_single_instance() {
        let cmd = control_command(&argv).unwrap_or("show");
        write_ipc_command(cmd);
        eprintln!("whatRust is already running (command '{cmd}' sent to it).");
        return;
    }

    let _library = browser::load_cef();

    let args = args::Args::new();
    let Some(cmd_line) = args.as_cmd_line() else {
        eprintln!("whatRust: failed to parse command line arguments");
        std::process::exit(1);
    };

    let switch = CefString::from("type");
    let is_browser_process = cmd_line.has_switch(Some(&switch)) != 1;
    let ret = execute_process(Some(args.as_main_args()), None, std::ptr::null_mut());
    if is_browser_process {
        if ret != -1 {
            eprintln!("whatRust: CEF execute_process failed for the browser process (ret={ret})");
            std::process::exit(1);
        }
    } else {
        if ret < 0 {
            eprintln!("whatRust: CEF execute_process failed for a sub-process (ret={ret})");
            std::process::exit(1);
        }
        return;
    }

    let cache = paths::cef_cache_dir();
    if let Err(e) = std::fs::create_dir_all(&cache) {
        eprintln!("whatRust: cannot create the CEF cache directory {}: {e}", cache.display());
        std::process::exit(1);
    }
    let cache_str = cache.to_string_lossy().to_string();
    let exe_dir = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.to_path_buf()))
        .unwrap_or_else(|| std::path::PathBuf::from("."));
    let res = exe_dir.to_string_lossy().to_string();
    let locales = exe_dir.join("locales").to_string_lossy().to_string();

    let settings = Settings {
        no_sandbox: !cfg!(feature = "sandbox") as _,
        windowless_rendering_enabled: 0,
        external_message_pump: 0,
        multi_threaded_message_loop: 0,
        log_severity: LogSeverity::WARNING,
        root_cache_path: cache_str.as_str().into(),
        cache_path: cache_str.as_str().into(),
        persist_session_cookies: 1,
        ..Default::default()
    };

    // macOS resolves resources/locales from inside
    // `Chromium Embedded Framework.framework/Resources` automatically and
    // finds the helper apps in `Contents/Frameworks`. Pointing these at
    // `Contents/MacOS` would prevent CEF from starting.
    #[cfg(not(target_os = "macos"))]
    {
        settings.resources_dir_path = res.as_str().into();
        settings.locales_dir_path = locales.as_str().into();
    }
    #[cfg(target_os = "macos")]
    let _ = (res, locales);

    let mut app = browser::BrowserApp::new(app::state());
    let init_ret = initialize(
        Some(args.as_main_args()),
        Some(&settings),
        Some(&mut app),
        std::ptr::null_mut(),
    );
    if init_ret != 1 {
        eprintln!("whatRust: CEF initialization failed (ret={init_ret}); is another instance using the profile at {}?", cache.display());
        std::process::exit(1);
    }

    let mut whatrust = app::WhatRustApp::new();
    whatrust.run();

    shutdown();
}
