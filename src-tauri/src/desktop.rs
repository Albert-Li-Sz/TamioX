use crate::{blocking, snapshot, store, Reply};
use anyhow::{ensure, Result};
use serde_json::{json, Value};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Mutex,
};
use tauri::{AppHandle, Emitter, Manager, WebviewWindow};

#[derive(Default)]
pub struct Desktop {
    pub closing: AtomicBool,
    pub ready: AtomicBool,
    clipboard: Mutex<Option<arboard::Clipboard>>,
}

pub fn show(app: &AppHandle) {
    if let Some(window) = app.get_webview_window("main") {
        #[cfg(target_os = "macos")]
        {
            let _ = app.set_dock_visibility(true);
            let _ = app.show();
        }
        let _ = window.show();
        let _ = window.unminimize();
        let _ = window.set_focus();
    }
}

pub fn ask_quit(app: &AppHandle) {
    show(app);
    let _ = app.emit("app-quit", ());
}

#[tauri::command]
pub fn desktop_ready(window: WebviewWindow) -> bool {
    window
        .state::<Desktop>()
        .ready
        .store(true, Ordering::Release);
    !window.is_visible().unwrap_or(true)
}

#[tauri::command]
pub fn quit_app(app: AppHandle) {
    app.state::<Desktop>()
        .closing
        .store(true, Ordering::Release);
    app.exit(0);
}

#[tauri::command]
pub async fn preferences(app: AppHandle) -> Reply<Value> {
    blocking(move || {
        Ok(snapshot(&app)?
            .local
            .remove("preferences")
            .unwrap_or(Value::Null))
    })
    .await
}

fn validate(changes: &Value) -> Result<()> {
    let Some(fields) = changes.as_object() else {
        anyhow::bail!("Invalid preferences.")
    };
    ensure!(
        changes.to_string().len() <= 512 * 1024,
        "Preferences are too large."
    );
    for (name, v) in fields {
        let valid = match name.as_str() {
            "terminal" => v.as_object().is_some_and(|o| {
                o.len() <= 128
                    && o.iter().all(|(k, v)| {
                        !k.is_empty()
                            && k.len() <= 64
                            && k.bytes()
                                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'-')
                            && v.as_str().is_some_and(|s| s.len() <= 256 * 1024)
                    })
            }),
            "timeout" => matches!(v.as_u64(), Some(2..=30)),
            "interval" => matches!(v.as_u64(), Some(3 | 5 | 10 | 15 | 30 | 60)),
            "font" => v.as_f64().is_some_and(|size| (4.0..=144.0).contains(&size)),
            "theme" => matches!(v.as_str(), Some("system" | "light" | "dark")),
            "language" => matches!(v.as_str(), Some("system" | "zh" | "en")),
            "redact" => matches!(v.as_str(), Some("none" | "sensitive" | "all")),
            "monitor" | "glass" | "openSession" | "confirmClose" | "hiddenFiles"
            | "clipboardWrite" => v.is_boolean(),
            _ => false,
        };
        ensure!(valid, "Invalid preferences.");
    }
    Ok(())
}

#[tauri::command]
pub async fn set_preferences(app: AppHandle, changes: Value) -> Reply<()> {
    blocking(move || {
        validate(&changes)?;
        let pause = changes.get("monitor").and_then(Value::as_bool) == Some(false);
        let catalog = store(&app)?.update(move |v| {
            let mut current = v
                .local
                .remove("preferences")
                .filter(Value::is_object)
                .unwrap_or_else(|| json!({}));
            if let Value::Object(fields) = changes {
                for (key, value) in fields {
                    current[key] = value;
                }
            }
            v.local.insert("preferences".into(), current);
            Ok(())
        })?;
        if pause {
            app.state::<crate::monitor::LiveMetrics>()
                .disable_background(&catalog);
        }
        Ok(())
    })
    .await
}

pub(crate) fn clipboard<T>(
    window: &WebviewWindow,
    op: impl FnOnce(&mut arboard::Clipboard) -> Result<T, arboard::Error>,
) -> Reply<T> {
    let err = || String::from("The system clipboard is unavailable.");
    if window.label() != "main" {
        return Err(err());
    }
    let state = window.state::<Desktop>();
    let mut slot = state.clipboard.lock().map_err(|_| err())?;
    if slot.is_none() {
        *slot = Some(arboard::Clipboard::new().map_err(|_| err())?);
    }
    op(slot.as_mut().ok_or_else(err)?).map_err(|_| err())
}

#[tauri::command]
pub fn clipboard_write(window: WebviewWindow, text: String) -> Reply<()> {
    clipboard(&window, |c| c.set_text(text))
}

#[tauri::command]
pub fn clipboard_read(window: WebviewWindow) -> Reply<String> {
    if !window.is_focused().unwrap_or(false) {
        return Err("Focus the window to paste.".into());
    }
    clipboard(&window, |c| c.get_text())
}

#[tauri::command]
pub fn set_glass(window: WebviewWindow, enabled: bool) -> Reply<()> {
    #[cfg(any(target_os = "macos", target_os = "windows"))]
    {
        use tauri::window::{Effect, EffectsBuilder};
        #[cfg(target_os = "macos")]
        let settings = EffectsBuilder::new()
            .effect(Effect::Sidebar)
            .state(tauri::window::EffectState::Active);
        #[cfg(target_os = "windows")]
        let settings =
            EffectsBuilder::new().effect(if windows_version::OsVersion::current().build >= 22000 {
                Effect::Mica
            } else {
                Effect::Acrylic
            });
        window
            .set_effects(enabled.then(|| settings.build()))
            .map_err(|e| e.to_string())?;
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    let _ = (window, enabled);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn preference_changes_cannot_write_service_permissions() {
        assert!(validate(&json!({"mcp":true})).is_err());
        assert!(validate(&json!({"terminal":{"__proto__":"bad"}})).is_err());
        assert!(validate(&json!({"interval":0})).is_err());
        assert!(validate(&json!({"timeout":-1})).is_err());
        assert!(validate(&json!({"terminal":{"font-size":"13","theme":"Light"},"font":13,"redact":"all","interval":3})).is_ok());
    }
}
