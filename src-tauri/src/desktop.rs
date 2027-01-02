use crate::{blocking, snapshot, store, Reply};
use anyhow::{ensure, Result};
use serde_json::{json, Value};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Mutex,
};
use tauri::{AppHandle, Emitter, Manager, WebviewWindow};

#[cfg(target_os = "macos")]
use std::ffi::{c_char, c_void, CStr};

#[cfg(target_os = "macos")]
unsafe extern "C" {
    fn tx_desktop_focus(window: *mut c_void);
    fn tx_desktop_appearance(window: *mut c_void, theme: u8, glass: bool);
    fn tx_build_number() -> *mut c_char;
    fn tx_native_alert(
        window: *mut c_void,
        data: *const u8,
        size: usize,
        context: *mut c_void,
        complete: extern "C" fn(*mut c_void, bool),
    );
}

#[derive(Default)]
pub struct Desktop {
    pub closing: AtomicBool,
    pub ready: AtomicBool,
    clipboard: Mutex<Option<arboard::Clipboard>>,
}

pub fn show(app: &AppHandle) {
    if let Some(window) = app.get_webview_window("main") {
        #[cfg(target_os = "macos")]
        let was_hidden = !window.is_visible().unwrap_or(true);
        #[cfg(target_os = "macos")]
        {
            let _ = app.set_dock_visibility(true);
            let _ = app.show();
        }
        let _ = window.show();
        let _ = window.unminimize();
        let _ = window.set_focus();
        #[cfg(target_os = "macos")]
        if was_hidden {
            let _ = app.run_on_main_thread(move || {
                if let Ok(native) = window.ns_window() {
                    // AppKit retains the visible window for the next run loop.
                    unsafe { tx_desktop_focus(native) };
                }
            });
        }
    }
}

pub fn ask_quit(app: &AppHandle) {
    // AppKit can ask for confirmation while the main window stays hidden.
    #[cfg(not(target_os = "macos"))]
    show(app);
    let _ = app.emit("app-quit", ());
}

#[tauri::command]
pub fn build_number() -> String {
    #[cfg(target_os = "macos")]
    unsafe {
        // The bridge returns a newly allocated UTF-8 copy of CFBundleVersion.
        let value = tx_build_number();
        if !value.is_null() {
            let number = CStr::from_ptr(value).to_string_lossy().into_owned();
            libc::free(value.cast());
            return number;
        }
    }
    String::new()
}

#[derive(serde::Deserialize, serde::Serialize)]
pub struct Alert {
    title: String,
    body: String,
    label: String,
    cancel: Option<String>,
    paste: Option<Value>,
    #[serde(default)]
    danger: bool,
}

#[tauri::command]
pub async fn native_alert(window: WebviewWindow, alert: Alert) -> Reply<bool> {
    if window.label() != "main" || alert.label.trim().is_empty() {
        return Err("Invalid alert".into());
    }
    #[cfg(target_os = "macos")]
    {
        use tokio::sync::oneshot;
        extern "C" fn complete(context: *mut c_void, answer: bool) {
            // AppKit invokes the completion exactly once, on dismissal.
            let sender = unsafe { Box::from_raw(context.cast::<oneshot::Sender<bool>>()) };
            let _ = sender.send(answer);
        }
        let data = serde_json::to_vec(&alert).map_err(|e| e.to_string())?;
        let (sender, answer) = oneshot::channel();
        let app = window.app_handle().clone();
        app.run_on_main_thread(move || {
            if let Ok(native) = window.ns_window() {
                // The bridge decodes the JSON synchronously, then retains only
                // the completion context until the user answers the sheet.
                unsafe {
                    tx_native_alert(
                        native,
                        data.as_ptr(),
                        data.len(),
                        Box::into_raw(Box::new(sender)).cast(),
                        complete,
                    );
                }
            }
        })
        .map_err(|e| e.to_string())?;
        answer.await.map_err(|e| e.to_string())
    }
    #[cfg(not(target_os = "macos"))]
    Err("Native alerts require macOS.".into())
}

#[tauri::command]
pub fn desktop_ready(window: WebviewWindow) -> bool {
    #[cfg(target_os = "macos")]
    crate::updates::confirm_launch(window.app_handle());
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
            .get("preferences")
            .cloned()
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
            "interval" => matches!(v.as_u64(), Some(3..=3600)),
            "font" => v.as_f64().is_some_and(|size| (4.0..=144.0).contains(&size)),
            "theme" => matches!(v.as_str(), Some("system" | "light" | "dark")),
            "language" => matches!(v.as_str(), Some("system" | "zh" | "en")),
            "redact" => matches!(v.as_str(), Some("none" | "sensitive" | "all")),
            "monitor" | "glass" | "openSession" | "confirmClose" | "hiddenFiles"
            | "clipboardWrite" | "regionFlags" => v.is_boolean(),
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
        let interval = changes.get("interval").and_then(Value::as_u64);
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
        if let Some(seconds) = interval {
            app.state::<crate::monitor::LiveMetrics>()
                .set_interval(seconds);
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
pub fn clipboard_write(window: WebviewWindow, text: String, html: Option<String>) -> Reply<()> {
    clipboard(&window, |c| match html {
        Some(markup) => c.set_html(markup, (!text.is_empty()).then_some(text)),
        None => c.set_text(text),
    })
}

#[cfg(windows)]
fn clipboard_focused(window: &WebviewWindow) -> bool {
    use windows_sys::Win32::UI::WindowsAndMessaging::{GetGUIThreadInfo, IsChild, GUITHREADINFO};
    let Ok(hwnd) = window.hwnd() else {
        return false;
    };
    let mut info = GUITHREADINFO {
        cbSize: size_of::<GUITHREADINFO>() as u32,
        ..Default::default()
    };
    // WebView2 can give keyboard focus to a child of the Tauri window.
    // Query the foreground input queue and require both activation and focus.
    // SAFETY: info is a writable, correctly sized buffer. IsChild only inspects handles.
    unsafe {
        GetGUIThreadInfo(0, &mut info) != 0
            && !hwnd.0.is_null()
            && info.hwndActive == hwnd.0
            && (info.hwndFocus == hwnd.0 || IsChild(hwnd.0, info.hwndFocus) != 0)
    }
}

#[cfg(not(windows))]
fn clipboard_focused(window: &WebviewWindow) -> bool {
    window.is_focused().unwrap_or(false)
}

#[tauri::command]
pub fn clipboard_read(window: WebviewWindow) -> Reply<String> {
    if !clipboard_focused(&window) {
        return Err("Focus the window to paste.".into());
    }
    clipboard(&window, |c| c.get_text())
}

#[tauri::command]
pub fn set_glass(window: WebviewWindow, enabled: bool, theme: Option<String>) -> Reply<()> {
    #[cfg(not(target_os = "macos"))]
    let _ = theme;
    #[cfg(any(target_os = "macos", target_os = "windows"))]
    {
        use tauri::window::{Effect, EffectsBuilder};
        #[cfg(target_os = "macos")]
        let effects = {
            let appearance = match theme.as_deref() {
                Some("light") => 1,
                Some("dark") => 2,
                _ => 0,
            };
            let native = window.ns_window().map_err(|e| e.to_string())?;
            // Tauri dispatches synchronous desktop commands on the main thread.
            unsafe { tx_desktop_appearance(native, appearance, enabled) };
            Some(
                EffectsBuilder::new()
                    .effect(if enabled {
                        Effect::HudWindow
                    } else {
                        Effect::UnderWindowBackground
                    })
                    .state(tauri::window::EffectState::FollowsWindowActiveState)
                    .build(),
            )
        };
        #[cfg(target_os = "windows")]
        let effects = enabled.then(|| {
            EffectsBuilder::new()
                .effect(if windows_version::OsVersion::current().build >= 22000 {
                    Effect::Mica
                } else {
                    Effect::Acrylic
                })
                .build()
        });
        window.set_effects(effects).map_err(|e| e.to_string())?;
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
