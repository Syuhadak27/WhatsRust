use cef::*;
use std::sync::{Arc, Mutex};

use crate::app::SharedState;

/// Keeps the CEF framework loaded for the lifetime of the process.
/// Dropping the loader on macOS unloads libcef, so the main binary must
/// hold this value until after `shutdown()`.
#[cfg(target_os = "macos")]
pub struct Library(library_loader::LibraryLoader);
#[cfg(not(target_os = "macos"))]
pub struct Library;

pub fn load_cef() -> Library {
    #[cfg(target_os = "macos")]
    let library = {
        let exe = match std::env::current_exe() {
            Ok(p) => p,
            Err(e) => {
                eprintln!("whatRust: cannot locate the executable: {e}");
                std::process::exit(1);
            }
        };
        let loader = library_loader::LibraryLoader::new(&exe, false);
        if !loader.load() {
            eprintln!("whatRust: failed to load the Chromium Embedded Framework");
            std::process::exit(1);
        }
        Library(loader)
    };
    #[cfg(not(target_os = "macos"))]
    let library = Library;

    let _ = api_hash(sys::CEF_API_VERSION_LAST, 0);
    library
}

fn factor_to_level(factor: f64) -> f64 {
    factor.max(0.05).ln() / 1.2f64.ln()
}

/// The bridge transport installed in every privileged page. `invoke`
/// registers a pending promise, sends the command over the console
/// channel with an id, and the Rust reply (executed back into the page
/// by the console/process-message handlers) settles it — so commands
/// with results work and failures reject visibly instead of resolving
/// with a fake `{ok:true}`.
const TRANSPORT_JS: &str = r##"
window.__WR_pending = window.__WR_pending || {};
window.__WR_seq = window.__WR_seq || 0;
window.__WR_reply = function (id, ok, value) {
  var p = window.__WR_pending[id];
  if (!p) return;
  delete window.__WR_pending[id];
  if (ok) p.res(value);
  else p.rej(typeof value === "string" ? value : new Error(JSON.stringify(value || "command failed")));
};
function __wrInvoke(cmd, args) {
  return new Promise(function (res, rej) {
    var id = ++window.__WR_seq;
    window.__WR_pending[id] = { res: res, rej: rej };
    setTimeout(function () {
      if (window.__WR_pending[id]) {
        delete window.__WR_pending[id];
        rej(new Error(cmd + " timed out"));
      }
    }, 120000);
    try {
      console.log("__WR_CMD__:" + JSON.stringify(Object.assign({ cmd: cmd, __wr_id: id }, args || {})));
    } catch (e) {
      delete window.__WR_pending[id];
      rej(e);
    }
  });
}
window.whatRust = window.whatRust || {};
window.whatRust.invoke = __wrInvoke;
window.__TAURI__ = { core: { invoke: __wrInvoke }, event: { listen: function () { return Promise.resolve(function () {}); } } };
"##;

fn exec(frame: &Frame, code: &str, source_url: Option<&str>) {
    let code_cstr = CefString::from(code);
    let url_cstr = source_url.map(CefString::from);
    frame.execute_java_script(Some(&code_cstr), url_cstr.as_ref(), 0);
}

/// Deliver a bridge reply envelope to the page's pending invoke promise.
fn reply_to_frame(frame: &Frame, msg: &serde_json::Value, reply: &serde_json::Value) {
    let Some(id) = msg.get("__wr_id").and_then(|v| v.as_i64()) else { return };
    let ok = reply.get("ok").and_then(|v| v.as_bool()).unwrap_or(false);
    let value = if ok {
        reply.get("value").cloned().unwrap_or(serde_json::Value::Null)
    } else {
        reply
            .get("error")
            .cloned()
            .unwrap_or_else(|| serde_json::Value::String("command failed".into()))
    };
    let value_json = serde_json::to_string(&value).unwrap_or_else(|_| "null".into());
    let code = format!("window.__WR_reply&&window.__WR_reply({id},{ok},{value_json});");
    exec(frame, &code, None);
}

fn is_local_ui_url(url: &str) -> bool {
    let Some(path) = crate::util::url_to_path(url) else { return false };
    let Ok(canonical) = path.canonicalize() else { return false };
    crate::paths::local_ui_files().contains(&canonical)
}

/// Only the real WhatsApp origin and our own local pages may invoke the
/// bridge. Anything else (a phishing redirect, a third-party iframe in
/// WhatsApp, …) gets no shim and no command execution.
fn url_allowed(url: &str) -> bool {
    crate::util::is_whatsapp_url(url) || is_local_ui_url(url)
}

fn frame_url(frame: &Frame) -> String {
    let u = frame.url();
    CefString::from(&u).to_string()
}

wrap_app! {
    pub struct BrowserApp {
        state: Arc<Mutex<SharedState>>,
    }

    impl App {
        fn on_before_command_line_processing(
            &self,
            _process_type: Option<&CefString>,
            command_line: Option<&mut CommandLine>,
        ) {
            if let Some(cmd) = command_line {
                // NOTE: we deliberately do NOT pass
                // disable-background-timer-throttling /
                // disable-backgrounding-occluded-windows /
                // disable-renderer-backgrounding. They pin the renderer at full
                // power while the window is hidden, which is the main reason RAM
                // and CPU never drop after "close to tray".
                let switches = [
                    // fewer processes / less duplicated memory
                    "disable-extensions",
                    "disable-component-update",
                    "disable-background-networking",
                    "disable-sync",
                    "no-pings",
                    "disable-breakpad",
                ];
                for s in switches {
                    cmd.append_switch(Some(&CefString::from(s)));
                }
                cmd.append_switch_with_value(
                    Some(&CefString::from("renderer-process-limit")),
                    Some(&CefString::from("1")),
                );
                // Site isolation stays ON (it was previously disabled,
                // which put every origin in one renderer process).
                cmd.append_switch_with_value(
                    Some(&CefString::from("disable-features")),
                    Some(&CefString::from("Translate,MediaRouter,OptimizationHints")),
                );
                // Cap V8 heap growth; WhatsApp Web stays well below this.
                cmd.append_switch_with_value(
                    Some(&CefString::from("js-flags")),
                    Some(&CefString::from("--max-old-space-size=768 --optimize-for-size")),
                );
                cmd.append_switch_with_value(
                    Some(&CefString::from("autoplay-policy")),
                    Some(&CefString::from("no-user-gesture-required")),
                );
                // Proxy from settings (read from disk: this hook also runs
                // in renderer processes, and the browser process has
                // already started with the saved values — the UI warns
                // that proxy changes need a restart).
                let settings = crate::config::Settings::load();
                let proxy = settings.proxy_in_use();
                if !proxy.is_empty() {
                    cmd.append_switch_with_value(
                        Some(&CefString::from("proxy-server")),
                        Some(&CefString::from(proxy.as_str())),
                    );
                }
                if settings.rendering == "software" {
                    cmd.append_switch(Some(&CefString::from("disable-gpu")));
                }
            }
        }

        fn browser_process_handler(&self) -> Option<BrowserProcessHandler> {
            Some(BrowserProcessHandlerImpl::new(self.state.clone()))
        }
    }
}

wrap_browser_process_handler! {
    struct BrowserProcessHandlerImpl {
        state: Arc<Mutex<SharedState>>,
    }

    impl BrowserProcessHandler {
        fn on_context_initialized(&self) {
            // Browser is created by winit/app flow in our app; nothing to do here.
        }
    }
}

wrap_client! {
    pub struct ClientImpl {
        state: Arc<Mutex<SharedState>>,
    }

    impl Client {
        fn display_handler(&self) -> Option<DisplayHandler> {
            Some(DisplayHandlerImpl::new(self.state.clone()))
        }

        fn life_span_handler(&self) -> Option<LifeSpanHandler> {
            Some(LifeSpanHandlerImpl::new(self.state.clone()))
        }

        fn load_handler(&self) -> Option<LoadHandler> {
            Some(LoadHandlerImpl::new(self.state.clone()))
        }

        fn permission_handler(&self) -> Option<PermissionHandler> {
            Some(PermissionHandlerImpl::new(self.state.clone()))
        }

        fn download_handler(&self) -> Option<DownloadHandler> {
            Some(DownloadHandlerImpl::new(self.state.clone()))
        }

        fn request_handler(&self) -> Option<RequestHandler> {
            Some(RequestHandlerImpl::new(self.state.clone()))
        }

        fn on_process_message_received(
            &self,
            _browser: Option<&mut Browser>,
            frame: Option<&mut Frame>,
            _source_process: ProcessId,
            message: Option<&mut ProcessMessage>,
        ) -> i32 {
            let Some(msg) = message else { return 0 };
            let Some(frame) = frame else { return 0 };
            if !url_allowed(&frame_url(frame)) {
                return 0;
            }
            let name = CefString::from(&msg.name()).to_string();
            if name != "whatrust" {
                return 0;
            }
            let args = msg.argument_list();
            let Some(args) = args else { return 0 };
            let payload = CefString::from(&args.string(0)).to_string();
            if payload.len() <= 8 * 1024 * 1024 {
                if let Ok(parsed) = serde_json::from_str::<serde_json::Value>(&payload) {
                    let reply = crate::bridge::handle_message_value(&parsed);
                    reply_to_frame(frame, &parsed, &reply);
                }
            }
            1
        }
    }
}

wrap_display_handler! {
    struct DisplayHandlerImpl {
        state: Arc<Mutex<SharedState>>,
    }

    impl DisplayHandler {
        fn on_title_change(&self, browser: Option<&mut Browser>, title: Option<&CefString>) {
            // Only the WhatsApp page drives the unread badge; the
            // settings/lock pages have their own titles (no "(N)").
            if let Some(b) = browser {
                if let Some(f) = b.main_frame() {
                    if !crate::util::is_whatsapp_url(&frame_url(&f)) {
                        return;
                    }
                }
            }
            let title = title.map(CefString::to_string).unwrap_or_default();
            let count = crate::window_state::parse_unread_from_title(&title);
            if let Ok(mut st) = self.state.lock() {
                st.unread = count;
            }
        }

        fn on_console_message(
            &self,
            browser: Option<&mut Browser>,
            _level: LogSeverity,
            message: Option<&CefString>,
            source: Option<&CefString>,
            _line: ::std::os::raw::c_int,
        ) -> i32 {
            let Some(msg) = message else { return 0 };
            let s = msg.to_string();
            let Some(payload) = s.strip_prefix("__WR_CMD__:") else { return 0 };
            // Origin check: the console source URL must be WhatsApp or
            // one of our local pages. Pages at any other origin cannot
            // drive the bridge even though they can log this prefix.
            let allowed = match source {
                Some(src) if !src.to_string().is_empty() => url_allowed(&src.to_string()),
                _ => browser
                    .as_ref()
                    .and_then(|b| b.main_frame())
                    .map(|f| url_allowed(&frame_url(&f)))
                    .unwrap_or(false),
            };
            if !allowed {
                eprintln!("whatRust: blocked bridge command from disallowed origin");
                return 0;
            }
            if payload.len() > 8 * 1024 * 1024 {
                return 1;
            }
            if let Ok(parsed) = serde_json::from_str::<serde_json::Value>(payload) {
                let reply = crate::bridge::handle_message_value(&parsed);
                if let Some(b) = browser {
                    if let Some(f) = b.main_frame() {
                        reply_to_frame(&f, &parsed, &reply);
                    }
                }
            }
            1
        }
    }
}

wrap_life_span_handler! {
    struct LifeSpanHandlerImpl {
        state: Arc<Mutex<SharedState>>,
    }

    impl LifeSpanHandler {
        fn on_after_created(&self, browser: Option<&mut Browser>) {
            // The browser is created asynchronously on macOS, so this is the
            // only place we can get a handle to it. Ignore popups/devtools and
            // keep the main browser in shared state for reload/quit handling.
            let Some(browser) = browser else { return };
            if browser.is_popup() != 0 { return; }
            if let Ok(mut s) = self.state.lock() {
                s.browser = Some((*browser).clone());
            }
        }

        fn on_before_popup(
            &self,
            _browser: Option<&mut Browser>,
            _frame: Option<&mut Frame>,
            _popup_id: ::std::os::raw::c_int,
            target_url: Option<&CefString>,
            _target_frame_name: Option<&CefString>,
            _target_disposition: WindowOpenDisposition,
            _user_gesture: ::std::os::raw::c_int,
            _popup_features: Option<&PopupFeatures>,
            _window_info: Option<&mut WindowInfo>,
            _client: Option<&mut Option<Client>>,
            _settings: Option<&mut BrowserSettings>,
            _extra_info: Option<&mut Option<DictionaryValue>>,
            _no_javascript_access: Option<&mut ::std::os::raw::c_int>,
        ) -> i32 {
            if let Some(url) = target_url {
                let u = url.to_string();
                let scheme = crate::util::scheme_of(&u);
                let ok_scheme = ["http", "https", "mailto"].contains(&scheme.as_str())
                    && (scheme == "mailto" || !crate::util::host_of(&u).is_empty())
                    && !u.chars().any(|c| c.is_control() || c.is_whitespace());
                if ok_scheme {
                    let _ = open::that(&u);
                }
            }
            1
        }
    }
}

wrap_permission_handler! {
    struct PermissionHandlerImpl {
        state: Arc<Mutex<SharedState>>,
    }

    impl PermissionHandler {
        fn on_request_media_access_permission(
            &self,
            _browser: Option<&mut Browser>,
            _frame: Option<&mut Frame>,
            requesting_origin: Option<&CefString>,
            requested_permissions: u32,
            callback: Option<&mut MediaAccessCallback>,
        ) -> i32 {
            let origin = requesting_origin.map(CefString::to_string).unwrap_or_default();
            // Exact-host check: "web.whatsapp.com.evil.example" and
            // "web.whatsapp.com@evil.example" must not pass.
            let allow = crate::util::scheme_of(&origin) == "https"
                && crate::util::host_of(&origin) == "web.whatsapp.com";
            if let Some(cb) = callback {
                if allow {
                    cb.cont(requested_permissions);
                } else {
                    cb.cont(0);
                }
            }
            1
        }
    }
}

wrap_download_handler! {
    struct DownloadHandlerImpl {
        state: Arc<Mutex<SharedState>>,
    }

    impl DownloadHandler {
        fn on_before_download(
            &self,
            _browser: Option<&mut Browser>,
            download_item: Option<&mut DownloadItem>,
            suggested_name: Option<&CefString>,
            callback: Option<&mut BeforeDownloadCallback>,
        ) -> i32 {
            let raw_name = suggested_name.map(|s| s.to_string()).unwrap_or_default();
            // Basename only: a suggested name must never escape the
            // chosen download directory.
            let file_name = std::path::Path::new(&raw_name)
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .filter(|n| !n.is_empty() && n != "." && n != "..")
                .unwrap_or_else(|| "download".to_owned());
            let settings = crate::app::current_settings();
            let dir = match settings.download_dir.as_deref().map(str::trim).filter(|d| !d.is_empty()) {
                Some(d) if std::path::Path::new(d).is_dir() => std::path::PathBuf::from(d),
                _ => dirs::download_dir()
                    .or_else(dirs::home_dir)
                    .map(|h| h.join("Downloads"))
                    .unwrap_or_else(|| std::path::PathBuf::from(".")),
            };
            let _ = std::fs::create_dir_all(&dir);
            let mut dest = dir.join(&file_name);
            if dest.exists() {
                let stem = dest.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "download".to_owned());
                let ext = dest.extension().map(|e| format!(".{}", e.to_string_lossy())).unwrap_or_default();
                let mut n = 1;
                loop {
                    dest = dir.join(format!("{stem} ({n}){ext}"));
                    if !dest.exists() {
                        break;
                    }
                    n += 1;
                }
            }
            let id = download_item.as_ref().map(|i| i.id() as i32).unwrap_or(-1);
            if let Ok(mut s) = self.state.lock() {
                s.downloads.insert(id, dest.clone());
            }
            if let Some(cb) = callback {
                let path_str = dest.to_string_lossy().into_owned();
                cb.cont(Some(&CefString::from(path_str.as_str())), 0);
            }
            1
        }

        fn on_download_updated(
            &self,
            browser: Option<&mut Browser>,
            download_item: Option<&mut DownloadItem>,
            _callback: Option<&mut DownloadItemCallback>,
        ) {
            let Some(item) = download_item else { return };
            let complete = item.is_complete() != 0;
            let canceled = item.is_canceled() != 0;
            if !complete && !canceled {
                return;
            }
            let id = item.id() as i32;
            let full_path = CefString::from(&item.full_path()).to_string();
            let name = if full_path.is_empty() {
                CefString::from(&item.suggested_file_name()).to_string()
            } else {
                std::path::Path::new(&full_path)
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default()
            };
            let name_json = serde_json::to_string(&name).unwrap_or_else(|_| "\"download\"".into());
            let code = if complete {
                format!("window.__whatrustDownloadDone&&window.__whatrustDownloadDone({{ok:true,id:{id},name:{name_json},canOpen:true}});")
            } else {
                format!("window.__whatrustDownloadDone&&window.__whatrustDownloadDone({{ok:false,id:{id}}}));")
            };
            if let Some(b) = browser {
                if let Some(f) = b.main_frame() {
                    exec(&f, &code, Some("https://web.whatsapp.com"));
                }
            }
        }
    }
}

wrap_request_handler! {
    struct RequestHandlerImpl {
        state: Arc<Mutex<SharedState>>,
    }

    impl RequestHandler {
        fn on_render_process_terminated(
            &self,
            browser: Option<&mut Browser>,
            _status: TerminationStatus,
            _error_code: ::std::os::raw::c_int,
            _error_string: Option<&CefString>,
        ) {
            // A crashed renderer used to leave a permanently black
            // window. Reload the page in the same browser instead.
            let _ = &self.state;
            crate::app::diagnostics_log("render process terminated; reloading the page");
            if let Some(b) = browser {
                b.reload();
            }
        }
    }
}

fn inject_local_ui(frame: &Frame) {
    let settings = crate::app::current_settings();
    let settings_json = serde_json::to_string(&crate::bridge::get_settings_value()).unwrap_or_else(|_| "{}".into());
    let lang_json = serde_json::to_string(&settings.language).unwrap_or_else(|_| "\"pt-BR\"".into());
    let shim = format!(
        r#"(function(){{
  if (window.__WR_CEF__) return;
  window.__WR_CEF__ = true;
  window.__WHATRUST_SINGLE__ = true;
  window.__WHATRUST_WINDOWS__ = {windows};
  window.__WR_LANG = {lang_json};
  window.__WR_SETTINGS__ = {settings_json};
{TRANSPORT_JS}
  try {{ if (typeof load === 'function') load(); }} catch (e) {{}}
  try {{ if (typeof loadAccounts === 'function') loadAccounts(); }} catch (e) {{}}
  try {{ if (typeof loadLock === 'function') loadLock(); }} catch (e) {{}}
}})();"#,
        windows = cfg!(target_os = "windows"),
        lang_json = lang_json,
        settings_json = settings_json,
        TRANSPORT_JS = TRANSPORT_JS,
    );
    exec(frame, &shim, None);
}

fn inject_whatsapp(frame: &Frame) {
    let settings = crate::app::current_settings();
    let lang = if settings.language == "en" { "en" } else { "pt" };
    let lang_json = serde_json::to_string(&lang).unwrap_or_else(|_| "\"pt\"".into());
    let blur_json = serde_json::to_string(&settings.blur_hotkey).unwrap_or_else(|_| "\"CmdOrCtrl+Shift+B\"".into());
    let idle_ms = if settings.sleep_idle_hours > 0 {
        settings.sleep_idle_hours.saturating_mul(3600).saturating_mul(1000)
    } else {
        20_000
    };
    let shim = format!(
        r#"(function(){{
  if (window.__WR_CEF__) return;
  window.__WR_CEF__ = true;
  window.__WHATRUST_SINGLE__ = true;
  window.__WHATRUST_WINDOWS__ = {windows};
  window.__WR_LANG = {lang_json};
  window.__WR_NOTIFICATION_SOUND__ = {sound};
  window.__WR_BLUR_HOTKEY__ = {blur_json};
  window.__WR_BLUR_HOTKEY_ENABLED__ = {blur_enabled};
  window.__whatrustIdleAudioMs = {idle_ms};
  window.__WHATRUST_NO_OVERLAY = {no_overlay};
  window.__WR_RUST_DROP__ = true;
{TRANSPORT_JS}
}})();"#,
        windows = cfg!(target_os = "windows"),
        lang_json = lang_json,
        sound = settings.notification_sound,
        blur_json = blur_json,
        blur_enabled = settings.blur_hotkey_enabled,
        idle_ms = idle_ms,
        no_overlay = !settings.page_overlays,
        TRANSPORT_JS = TRANSPORT_JS,
    );
    exec(frame, &shim, Some("https://web.whatsapp.com"));
    // Early injection matters: bridge.js/media.js/privacy.js patch
    // Notification/Audio/Worker and upsell.js hooks WhatsApp's module
    // loader, all of which must land before the page's own scripts run.
    // Called at on_load_start; the JS-side guards make the on_load_end
    // re-injection below a harmless fallback when this ran too early.
    for src in [
        include_str!("../resources/bridge.js"),
        include_str!("../resources/media.js"),
        include_str!("../resources/privacy.js"),
        include_str!("../resources/integration.js"),
    ] {
        exec(frame, src, Some("https://web.whatsapp.com"));
    }
    if settings.hide_app_banner {
        let upsell = include_str!("../resources/upsell.js");
        exec(frame, upsell, Some("https://web.whatsapp.com"));
    }
}

wrap_load_handler! {
    struct LoadHandlerImpl {
        state: Arc<Mutex<SharedState>>,
    }

    impl LoadHandler {
        fn on_load_start(
            &self,
            _browser: Option<&mut Browser>,
            frame: Option<&mut Frame>,
            _transition_type: TransitionType,
        ) {
            let Some(frame) = frame else { return };
            if frame.is_main() == 0 { return; }
            let url = frame_url(frame);
            if is_local_ui_url(&url) {
                inject_local_ui(frame);
            } else if crate::util::is_whatsapp_url(&url) {
                inject_whatsapp(frame);
            }
            // Any other origin gets no shim and no scripts.
        }

        fn on_load_end(
            &self,
            browser: Option<&mut Browser>,
            frame: Option<&mut Frame>,
            _http_status_code: ::std::os::raw::c_int,
        ) {
            let Some(frame) = frame else { return };
            if frame.is_main() == 0 { return; }
            let url = frame_url(frame);
            if is_local_ui_url(&url) {
                inject_local_ui(frame);
                return;
            }
            if !crate::util::is_whatsapp_url(&url) {
                return;
            }
            // Fallback re-injection (JS guards prevent duplicates) for
            // the case on_load_start ran before the V8 context existed.
            inject_whatsapp(frame);
            // Apply the saved zoom to the freshly loaded page.
            let zoom = crate::app::current_settings().zoom;
            if let Some(b) = browser {
                if let Some(h) = b.host() {
                    h.set_zoom_level(factor_to_level(zoom));
                }
            }
        }
    }
}
