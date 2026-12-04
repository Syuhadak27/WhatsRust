use serde::{Deserialize, Serialize};

pub const MSG_NOTIFY: &str = "notify";
pub const MSG_SET_UNREAD: &str = "set_unread";
pub const MSG_OPEN_EXTERNAL: &str = "open_external";
pub const MSG_SWIPREPLY: &str = "swipe_reply";

#[derive(Debug, Deserialize)]
pub struct BridgeMessage {
    pub cmd: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub body: String,
    #[serde(default)]
    pub count: u32,
    #[serde(default)]
    pub url: String,
}

#[derive(Debug, Serialize)]
pub struct BridgeReply {
    pub ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

pub fn handle_message(msg: &BridgeMessage) -> BridgeReply {
    let raw = serde_json::to_value(msg).unwrap_or_default();
    handle_message_value(&raw)
}

pub fn handle_message_value(msg: &serde_json::Value) -> BridgeReply {
    let cmd = msg.get("cmd").and_then(|v| v.as_str()).unwrap_or("");
    match cmd {
        MSG_NOTIFY => {
            let title = msg.get("title").and_then(|v| v.as_str()).unwrap_or("");
            let body = msg.get("body").and_then(|v| v.as_str()).unwrap_or("");
            crate::notifications::show(title, body);
            BridgeReply { ok: true, error: None }
        }
        MSG_SET_UNREAD => {
            let count = msg.get("count").and_then(|v| v.as_u64()).unwrap_or(0) as u32;
            if let Ok(mut st) = crate::app::state().lock() { st.unread = count; }
            BridgeReply { ok: true, error: None }
        }
        MSG_OPEN_EXTERNAL => {
            let url = msg.get("url").and_then(|v| v.as_str()).unwrap_or("");
            if url.starts_with("http://") || url.starts_with("https://") || url.starts_with("mailto:") {
                let _ = open::that(url);
            }
            BridgeReply { ok: true, error: None }
        }
        MSG_SWIPREPLY => {
            // Handle swipe-to-reply gesture
            // The args contain { id: message_id, direction: "left"|"right" }
            BridgeReply { ok: true, error: None }
        }
        "open_app_panel" => {
            if let Some(url) = crate::paths::settings_ui_url() {
                if let Ok(mut st) = crate::app::state().lock() { st.navigate_to = Some(url); }
            }
            BridgeReply { ok: true, error: None }
        }
        "close_app_panel" => {
            if let Ok(mut st) = crate::app::state().lock() {
                st.navigate_to = Some("https://web.whatsapp.com".to_string());
            }
            BridgeReply { ok: true, error: None }
        }
        "set_settings" => {
            if let Some(s) = msg.get("settings") {
                if let Ok(settings) = serde_json::from_value::<crate::config::Settings>(s.clone()) {
                    let _ = settings.save();
                    return BridgeReply { ok: true, error: None };
                }
            }
            BridgeReply { ok: false, error: Some("invalid settings".into()) }
        }
        "set_unread" => {
            let count = msg.get("count").and_then(|v| v.as_u64()).unwrap_or(0) as u32;
            if let Ok(mut st) = crate::app::state().lock() { st.unread = count; }
            BridgeReply { ok: true, error: None }
        }
        _ => BridgeReply { ok: false, error: Some("unknown command".into()) },
    }
}
